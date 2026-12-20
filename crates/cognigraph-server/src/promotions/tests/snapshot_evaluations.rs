//! Snapshot validation must consider the job that will exist after import.
use super::*;
use crate::jobs::JOB_BODIES_COLLECTION as BODIES;

mod header_repair;
mod partial;

struct Fixture {
    state: AppState,
    raw: Arc<dyn GraphBackend>,
    id: String,
    header: Value,
    body: Value,
    cas_root: TestArtifactCasRoot,
    attestor: TestGovernancePrincipal,
    policy: PolicyGovernanceBinding,
}

impl Fixture {
    async fn new() -> Self {
        let cas_root = TestArtifactCasRoot::new();
        let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
        let mut state = AppState::new_shared(raw.clone());
        state.artifact_cas = Some(Arc::new(
            LocalArtifactCas::open(&cas_root.0, 1_u64 << 30).unwrap(),
        ));
        state.artifact_executable_digest = Some(current_executable_digest().await.unwrap());
        let (policy, _, root) = governed_policy_binding(&state).await;
        let attestor = register_test_governance_principal(
            &state,
            &root,
            KeyPurpose::ArtifactAttestor,
            Role::ArtifactAttestor,
            "m21-artifact-attestor-principal",
            "m21-artifact-attestor-user",
        )
        .await;
        let context = stored_consumed_context(
            &state,
            &cas_root.0,
            &attestor,
            "m21-baseline",
            &policy,
            None,
        )
        .await;
        let id = submit_evaluation(&state, "repair", context).await;
        assert!(state.jobs.drain_tenant(TENANT).await);
        let header = raw
            .get_document(JOBS_COLLECTION, &id)
            .await
            .unwrap()
            .unwrap();
        let body = raw.get_document(BODIES, &id).await.unwrap().unwrap();
        state.promotions.ensure_repository(TENANT).await.unwrap();
        Self {
            state,
            raw,
            id,
            header,
            body,
            cas_root,
            attestor,
            policy,
        }
    }

    fn malformed(&self) -> Value {
        let mut bad = self.body.clone();
        bad["_execution"]["eval"]["questions"][0]["expected_facts"] = json!(["private-bad-fact"]);
        bad
    }

    async fn import(&self, rows: &[(&str, &Value)]) -> Result<(), CogniGraphError> {
        let mut snapshot = json!({"collections":{
            "marker":{"type":"document","documents":{"m":{"flag":true}}}
        }});
        for (collection, row) in rows {
            snapshot["collections"][*collection] =
                json!({"type":"document","documents":{(&self.id):row}});
        }
        self.state
            .promotions
            .import_snapshot(TENANT, INCARNATION, snapshot)
            .await
    }

    async fn refuse(&self, rows: &[(&str, &Value)]) -> CogniGraphError {
        let before = self.raw.export_snapshot().await.unwrap();
        let error = self.import(rows).await.unwrap_err();
        assert_eq!(self.raw.export_snapshot().await.unwrap(), before);
        self.state
            .promotions
            .ensure_mutations_healthy(TENANT)
            .unwrap();
        self.state.jobs.health().unwrap();
        error
    }

    async fn reconcile(&self, dry_run: bool) -> Result<(), CogniGraphError> {
        let mut cursor = None;
        loop {
            let page = self
                .state
                .jobs
                .reconcile(TENANT, INCARNATION, dry_run, 10, cursor.as_deref())
                .await?;
            cursor = page.next_cursor;
            if cursor.is_none() {
                return Ok(());
            }
        }
    }

    fn stored_conflict(&self, err: CogniGraphError) {
        assert!(
            matches!(&err, CogniGraphError::DocumentConflict(reason)
            if reason.contains(&self.id) && !reason.contains("private-bad-fact")),
            "{err}"
        );
    }
}

#[test]
fn detached_repair_validates_the_execution_before_any_write() {
    lifecycle(|| async {
        let f = Fixture::new().await;
        let bad = f.malformed();
        for collection in [JOBS_COLLECTION, JOB_ARCHIVE_COLLECTION] {
            if collection == JOB_ARCHIVE_COLLECTION {
                f.state
                    .jobs
                    .archive_terminal(
                        TENANT,
                        INCARNATION,
                        JobActor::request(None),
                        Some(u64::MAX),
                        None,
                        None,
                        false,
                        None,
                    )
                    .await
                    .unwrap();
                // A copy-first archive may leave the original hot header
                // behind. Refuse a divergent pair before restoring the body.
                f.raw.delete_document(BODIES, &f.id).await.unwrap();
                let mut divergent = f.header.clone();
                divergent["created_at_ms"] = json!(7);
                f.raw
                    .create_document(JOBS_COLLECTION, divergent)
                    .await
                    .unwrap();
                assert!(matches!(
                    f.refuse(&[(BODIES, &f.body)]).await,
                    CogniGraphError::DocumentConflict(_)
                ));
                f.raw
                    .replace_document(JOBS_COLLECTION, &f.id, f.header.clone())
                    .await
                    .unwrap();
                f.import(&[(BODIES, &f.body)]).await.unwrap();
                f.reconcile(false).await.unwrap();
                assert!(
                    f.raw
                        .get_document(JOBS_COLLECTION, &f.id)
                        .await
                        .unwrap()
                        .is_none()
                );
            }
            let header = f
                .raw
                .get_document(collection, &f.id)
                .await
                .unwrap()
                .unwrap();
            for unreadable in [false, true] {
                if unreadable {
                    let mut garbage = f.body.clone();
                    garbage["_execution"] = json!("broken");
                    f.raw
                        .replace_document(BODIES, &f.id, garbage)
                        .await
                        .unwrap();
                } else {
                    f.raw.delete_document(BODIES, &f.id).await.unwrap();
                }
                for rows in [
                    vec![(BODIES, &bad), (collection, &header)],
                    vec![(BODIES, &bad)],
                ] {
                    assert!(matches!(
                        f.refuse(&rows).await,
                        CogniGraphError::ValidationError(_)
                    ));
                }
                f.import(&[(BODIES, &f.body)]).await.unwrap();
                let job = f.state.jobs.get(TENANT, INCARNATION, &f.id).await.unwrap();
                assert_eq!(job.public_value()["input"], f.body["input"]);
                f.reconcile(false).await.unwrap();
                let mut other = f.body.clone();
                other["_execution"]["extra"] = json!("different");
                assert!(matches!(
                    f.refuse(&[(BODIES, &other)]).await,
                    CogniGraphError::DocumentConflict(_)
                ));
            }
        }
        f.state.jobs.shutdown().await;
    });
}

#[test]
fn header_only_replay_distinguishes_stored_execution_and_incoming_header() {
    lifecycle(|| async {
        let f = Fixture::new().await;
        let replay = [(JOBS_COLLECTION, &f.header)];
        let mut wrong = f.header.clone();
        wrong["input_digest"] = json!("0".repeat(64));
        assert!(matches!(
            f.refuse(&[(JOBS_COLLECTION, &wrong)]).await,
            CogniGraphError::DocumentConflict(_)
        ));
        let mut bad = f.body.clone();
        bad["_execution"] = json!("broken");
        f.raw.replace_document(BODIES, &f.id, bad).await.unwrap();
        assert!(matches!(
            f.refuse(&replay).await,
            CogniGraphError::UnreadableRecord(_)
        ));
        f.raw.delete_document(BODIES, &f.id).await.unwrap();
        assert!(matches!(
            f.refuse(&replay).await,
            CogniGraphError::DocumentConflict(_)
        ));
        f.raw.create_document(BODIES, f.malformed()).await.unwrap();
        f.stored_conflict(f.refuse(&replay).await);
        f.raw
            .replace_document(BODIES, &f.id, f.body.clone())
            .await
            .unwrap();
        f.import(&replay).await.unwrap();
        f.state.jobs.shutdown().await;
    });
}

#[test]
fn reconciliation_classifies_contradictory_execution_and_recovers_health() {
    lifecycle(|| async {
        let f = Fixture::new().await;
        let mut bad = f.body.clone();
        bad["_execution"]["eval"]["questions"][0]["id"] = json!("renamed");
        assert!(matches!(
            f.refuse(&[(JOBS_COLLECTION, &f.header), (BODIES, &bad)])
                .await,
            CogniGraphError::ValidationError(_)
        ));
        for dry_run in [true, false] {
            f.raw
                .replace_document(BODIES, &f.id, bad.clone())
                .await
                .unwrap();
            let before = f.raw.export_snapshot().await.unwrap();
            f.stored_conflict(f.reconcile(dry_run).await.unwrap_err());
            assert_eq!(f.raw.export_snapshot().await.unwrap(), before);
            assert!(f.state.jobs.health().is_err());
            f.raw
                .replace_document(BODIES, &f.id, f.body.clone())
                .await
                .unwrap();
            f.reconcile(false).await.unwrap();
            f.state.jobs.health().unwrap();
        }
        f.state.jobs.shutdown().await;
    });
}

#[test]
fn detached_import_does_not_blame_the_caller_for_a_stored_result() {
    lifecycle(|| async {
        let f = Fixture::new().await;
        let mut wrong = f.header.clone();
        wrong["result"]
            .as_object_mut()
            .unwrap()
            .remove("artifact_consumption");
        assert!(matches!(
            f.refuse(&[(JOBS_COLLECTION, &wrong)]).await,
            CogniGraphError::ValidationError(_)
        ));
        f.raw.delete_document(BODIES, &f.id).await.unwrap();
        f.raw
            .replace_document(JOBS_COLLECTION, &f.id, wrong)
            .await
            .unwrap();
        f.stored_conflict(f.refuse(&[(BODIES, &f.body)]).await);
        f.raw
            .replace_document(JOBS_COLLECTION, &f.id, f.header.clone())
            .await
            .unwrap();
        f.import(&[(BODIES, &f.body)]).await.unwrap();
        f.reconcile(false).await.unwrap();
        f.state.jobs.shutdown().await;
    });
}

#[test]
fn detached_import_checks_an_existing_inline_job_before_commit() {
    lifecycle(|| async {
        let f = Fixture::new().await;
        f.raw.delete_document(BODIES, &f.id).await.unwrap();
        let bad = f.malformed();
        let mut inline = crate::jobs::join_body(f.header.clone(), &bad).unwrap();
        f.raw
            .replace_document(JOBS_COLLECTION, &f.id, inline.clone())
            .await
            .unwrap();
        f.stored_conflict(f.refuse(&[(BODIES, &bad)]).await);
        inline["_execution"] = f.body["_execution"].clone();
        f.raw
            .replace_document(JOBS_COLLECTION, &f.id, inline)
            .await
            .unwrap();
        f.import(&[(BODIES, &f.body)]).await.unwrap();
        f.reconcile(false).await.unwrap();
        f.state.jobs.shutdown().await;
    });
}

#[test]
fn verified_evaluation_cannot_be_imported_as_another_kind() {
    lifecycle(|| async {
        let f = Fixture::new().await;
        for status in [JobStatus::Failed, JobStatus::Canceled] {
            let mut row = f.header.clone();
            row.as_object_mut().unwrap().remove("result");
            row["status"] = json!(status);
            row["kind"] = json!(JobKind::ConstructIngest);
            f.stored_conflict(f.refuse(&[(JOBS_COLLECTION, &row)]).await);
            row["kind"] = json!(JobKind::ConstructEvaluate);
            f.import(&[(JOBS_COLLECTION, &row)]).await.unwrap();
            f.reconcile(false).await.unwrap();
        }
        f.state.jobs.shutdown().await;
    });
}
