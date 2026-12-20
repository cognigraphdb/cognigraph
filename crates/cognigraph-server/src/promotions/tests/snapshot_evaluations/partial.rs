//! Exercise the two import orders and the same records during recovery.
use super::*;

async fn replay(f: &Fixture) {
    let submission = f
        .state
        .jobs
        .submit(
            f.state.clone(),
            TENANT.into(),
            INCARNATION.into(),
            JobActor::request(None),
            "repair",
            JobKind::ConstructEvaluate,
            f.body["input"].clone(),
        )
        .await
        .unwrap();
    assert!(submission.replayed);
    assert_eq!(submission.job.id, f.id);
}

#[test]
fn a_body_arriving_first_cannot_freeze_an_invalid_evaluation() {
    lifecycle(|| async {
        let f = Fixture::new().await;
        f.raw.delete_document(JOBS_COLLECTION, &f.id).await.unwrap();
        f.raw.delete_document(BODIES, &f.id).await.unwrap();
        let mut changed = f.body.clone();
        changed["_execution"]["eval"]["questions"][0]["id"] = json!("changed");
        let mut missing = f.body.clone();
        missing["_execution"]["promotion_context"] = Value::Null;
        let mut different = f.body.clone();
        different["input"]["eval"]["questions"][0]["id"] = json!("changed");
        let mut wrong_space = f.body.clone();
        wrong_space["input"]["space_type"] = json!("other");
        let mut wrong_kind = f.body.clone();
        wrong_kind["_execution"] = json!({
            "kind": "draft", "space_type": "people", "documents": [],
            "sample_cap": 5, "batch_size": 1
        });
        for bad in [
            f.malformed(),
            changed,
            missing,
            different,
            wrong_space,
            wrong_kind,
        ] {
            assert!(matches!(
                f.refuse(&[(BODIES, &bad)]).await,
                CogniGraphError::ValidationError(_)
            ));
            f.import(&[(JOBS_COLLECTION, &f.header), (BODIES, &f.body)])
                .await
                .unwrap();
            f.reconcile(false).await.unwrap();
            replay(&f).await;
            f.raw.delete_document(JOBS_COLLECTION, &f.id).await.unwrap();
            f.raw.delete_document(BODIES, &f.id).await.unwrap();
        }
        for omitted in [false, true] {
            let mut resolved = f.body.clone();
            resolved["input"]["eval"] = Value::Null;
            if omitted {
                resolved["input"].as_object_mut().unwrap().remove("eval");
            }
            f.import(&[(BODIES, &resolved)]).await.unwrap();
            f.raw.delete_document(BODIES, &f.id).await.unwrap();
        }
        f.import(&[(BODIES, &f.body)]).await.unwrap();
        let different = crate::jobs::join_body(f.header.clone(), &f.malformed()).unwrap();
        f.stored_conflict(f.refuse(&[(JOBS_COLLECTION, &different)]).await);
        f.import(&[(JOBS_COLLECTION, &f.header)]).await.unwrap();
        f.reconcile(false).await.unwrap();
        replay(&f).await;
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
        let archive = f
            .raw
            .get_document(JOB_ARCHIVE_COLLECTION, &f.id)
            .await
            .unwrap()
            .unwrap();
        f.raw
            .delete_document(JOB_ARCHIVE_COLLECTION, &f.id)
            .await
            .unwrap();
        let different = crate::jobs::join_body(archive.clone(), &f.malformed()).unwrap();
        f.stored_conflict(f.refuse(&[(JOB_ARCHIVE_COLLECTION, &different)]).await);
        f.import(&[(JOB_ARCHIVE_COLLECTION, &archive)])
            .await
            .unwrap();
        f.reconcile(false).await.unwrap();
        replay(&f).await;
        f.state.jobs.shutdown().await;
    });
}

#[test]
fn failed_and_canceled_headers_must_preserve_replay() {
    lifecycle(|| async {
        let f = Fixture::new().await;
        for status in [JobStatus::Failed, JobStatus::Canceled] {
            let mut good = f.header.clone();
            good.as_object_mut().unwrap().remove("result");
            good["status"] = json!(status);
            f.import(&[(JOBS_COLLECTION, &good)]).await.unwrap();
            replay(&f).await;
            let mut bad = good.clone();
            bad["input_digest"] = json!("0".repeat(64));
            f.stored_conflict(f.refuse(&[(JOBS_COLLECTION, &bad)]).await);
            f.stored_conflict(
                f.refuse(&[(JOBS_COLLECTION, &bad), (BODIES, &f.body)])
                    .await,
            );
            replay(&f).await;
            for dry_run in [true, false] {
                f.raw
                    .replace_document(JOBS_COLLECTION, &f.id, bad.clone())
                    .await
                    .unwrap();
                let before = f.raw.export_snapshot().await.unwrap();
                f.stored_conflict(f.reconcile(dry_run).await.unwrap_err());
                assert_eq!(f.raw.export_snapshot().await.unwrap(), before);
                assert!(f.state.jobs.health().is_err());
                f.raw
                    .replace_document(JOBS_COLLECTION, &f.id, good.clone())
                    .await
                    .unwrap();
                f.reconcile(false).await.unwrap();
                f.state.jobs.health().unwrap();
                replay(&f).await;
            }
        }
        f.state.jobs.shutdown().await;
    });
}

#[test]
fn qualified_input_digests_allow_replay_and_matching_body_repair() {
    lifecycle(|| async {
        let f = Fixture::new().await;
        let mut header = f.header.clone();
        let digest = f.header["input_digest"].as_str().unwrap();
        header["input_digest"] = json!(format!("sha256:{digest}"));
        f.import(&[(JOBS_COLLECTION, &header)]).await.unwrap();
        replay(&f).await;
        f.raw.delete_document(BODIES, &f.id).await.unwrap();
        f.import(&[(BODIES, &f.body)]).await.unwrap();
        f.reconcile(false).await.unwrap();
        replay(&f).await;
        header["input_digest"] = json!(format!("sha256:sha256:{digest}"));
        f.stored_conflict(f.refuse(&[(JOBS_COLLECTION, &header)]).await);
        f.state.jobs.shutdown().await;
    });
}
