//! What an operator is told when a tenant's recovery fails: the record that
//! does not parse by collection and key, in the server log and in the
//! tenant's pause reason; both errors when jobs and promotions fail; and
//! nothing of what a record holds.

use std::sync::{Arc, Mutex};

use cognigraph_core::{CogniGraphError, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::json;

use super::isolation_tests::{Disk, corrupt_job, plant, start, two_tenants};
use super::{both, recover_at_startup, retry_failed_recovery, tenant_failure};
use crate::artifact_attestations::ARTIFACT_ATTESTATIONS_COLLECTION;
use crate::governance::{
    GOVERNANCE_KEY_REVOCATIONS_COLLECTION, GOVERNANCE_KEYS_COLLECTION, POLICY_APPROVALS_COLLECTION,
    POLICY_REVISIONS_COLLECTION,
};
use crate::jobs::{JOB_ARCHIVE_COLLECTION, JOBS_COLLECTION};
use crate::promotions::{DECISIONS_COLLECTION, EVIDENCE_COLLECTION, scoped_key};
use crate::semantic_repairs::{
    SEMANTIC_REPAIR_REVIEWS_COLLECTION, SEMANTIC_REPAIR_REVISIONS_COLLECTION,
};
use crate::state::AppState;

/// The log lines of this thread, while the guard lives.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    fn capture() -> (Self, tracing::subscriber::DefaultGuard) {
        let log = Self::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        (log, tracing::subscriber::set_default(subscriber))
    }

    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }

    /// The one line that reports the failed recovery.
    fn failure(&self) -> String {
        let text = self.text();
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| line.contains("tenant recovery failed"))
            .collect();
        assert_eq!(lines.len(), 1, "{text}");
        lines[0].to_string()
    }
}

/// Start over `disk` and return the state and what startup recovery logged.
async fn recovered(control: &Arc<NativeBackend>, disk: &Disk) -> (AppState, Log) {
    let state = start(control, disk).await;
    let (log, guard) = Log::capture();
    recover_at_startup(&state).await.unwrap();
    drop(guard);
    assert_eq!(state.tenant_recovery.failed(), ["tbad"]);
    (state, log)
}

#[tokio::test]
async fn a_job_record_that_does_not_parse_is_named() {
    for collection in [JOBS_COLLECTION, JOB_ARCHIVE_COLLECTION] {
        let control = Arc::new(NativeBackend::new());
        let disk = Disk::default();
        let (bad, _) = two_tenants(&control, &disk).await;
        plant(
            &disk,
            "tbad",
            collection,
            json!({"_key": "broken", "status": "succeeded"}),
        )
        .await;
        let (state, log) = recovered(&control, &disk).await;
        let named = format!("stored record `{collection}/broken` does not parse: missing field");
        let line = log.failure();
        assert!(line.contains(&named), "{line}");
        assert!(line.contains("tbad") && !line.contains("promotion recovery failed"));
        let reason = state.jobs.pause_reason("tbad").unwrap();
        assert!(reason.contains(&named), "{reason}");
        // The retry reports the same, as an unreadable record (503).
        let error = retry_failed_recovery(&state, "tbad", &bad)
            .await
            .unwrap_err();
        assert!(
            matches!(&error, CogniGraphError::UnreadableRecord(m) if m.contains(&named)),
            "{error:?}"
        );
        state.jobs.shutdown().await;
    }
}

#[tokio::test]
async fn both_errors_are_logged_when_jobs_and_promotions_fail() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (bad, _) = two_tenants(&control, &disk).await;
    corrupt_job(&disk).await;
    let decision = scoped_key("tbad", &bad, "d", "corrupt");
    let garbage = json!({"_key": decision, "garbage": true});
    plant(&disk, "tbad", DECISIONS_COLLECTION, garbage).await;

    let (state, log) = recovered(&control, &disk).await;
    let job = format!("stored record `{JOBS_COLLECTION}/broken` does not parse");
    let promotion = format!("stored record `{DECISIONS_COLLECTION}/{decision}` does not parse");
    let line = log.failure();
    let at = |text: &str| line.find(text).unwrap_or_else(|| panic!("{text}: {line}"));
    assert!(at("durable job recovery failed") < at(&job));
    assert!(at(&job) < at("promotion recovery failed"));
    assert!(at("promotion recovery failed") < at(&promotion));
    // What the retry and the refused preview answer has both as well; the
    // pause reason is about the jobs.
    let kept = state.tenant_recovery.failure("tbad", &bad).unwrap();
    assert!(kept.contains(&job) && kept.contains(&promotion), "{kept}");
    let reason = state.jobs.pause_reason("tbad").unwrap();
    assert!(
        reason.contains(&job) && !reason.contains(&promotion),
        "{reason}"
    );

    // With the job repaired only the promotion error is left.
    disk.store("tbad")
        .delete_document(JOBS_COLLECTION, "broken")
        .await
        .unwrap();
    let (log, guard) = Log::capture();
    let error = retry_failed_recovery(&state, "tbad", &bad)
        .await
        .unwrap_err();
    drop(guard);
    let line = log.failure();
    assert!(line.contains(&promotion) && !line.contains("durable job recovery"));
    assert!(!error.to_string().contains(&job), "{error}");
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn what_a_record_holds_is_not_logged() {
    const SECRET: &str = "Meridian pays 41 million, expected in March";
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (bad, _) = two_tenants(&control, &disk).await;
    plant(
        &disk,
        "tbad",
        JOBS_COLLECTION,
        json!({"_key": "broken", "id": "broken", "schema_version": SECRET}),
    )
    .await;
    let decision = scoped_key("tbad", &bad, "d", "corrupt");
    plant(
        &disk,
        "tbad",
        DECISIONS_COLLECTION,
        json!({"_key": decision, "schema_version": SECRET}),
    )
    .await;
    let (state, log) = recovered(&control, &disk).await;
    let line = log.failure();
    for collection in [JOBS_COLLECTION, DECISIONS_COLLECTION] {
        assert!(line.contains(collection), "{line}");
    }
    assert!(
        line.contains("does not parse: invalid type: string, expected u32"),
        "{line}"
    );
    let told = [
        log.text(),
        state.jobs.pause_reason("tbad").unwrap(),
        state.tenant_recovery.failure("tbad", &bad).unwrap(),
        // Logged by the readiness probe.
        state.jobs.health().unwrap_err(),
        state.promotions.health().unwrap_err(),
    ];
    for text in told {
        assert!(
            !text.contains("Meridian") && !text.contains("March"),
            "{text}"
        );
    }
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn every_promotion_authority_record_is_named_and_not_quoted() {
    for (collection, kind) in [
        (EVIDENCE_COLLECTION, "e"),
        (DECISIONS_COLLECTION, "d"),
        (GOVERNANCE_KEYS_COLLECTION, "gk"),
        (GOVERNANCE_KEY_REVOCATIONS_COLLECTION, "gkr"),
        (POLICY_REVISIONS_COLLECTION, "pr"),
        (POLICY_APPROVALS_COLLECTION, "pa"),
        (ARTIFACT_ATTESTATIONS_COLLECTION, "aa"),
        (SEMANTIC_REPAIR_REVISIONS_COLLECTION, "srr"),
        (SEMANTIC_REPAIR_REVIEWS_COLLECTION, "srrv"),
    ] {
        let control = Arc::new(NativeBackend::new());
        let disk = Disk::default();
        let (bad, _) = two_tenants(&control, &disk).await;
        let key = scoped_key("tbad", &bad, kind, "corrupt");
        plant(
            &disk,
            "tbad",
            collection,
            json!({"_key": key, "schema_version": "Meridian", "candidate": {}}),
        )
        .await;
        let (state, log) = recovered(&control, &disk).await;
        let line = log.failure();
        let named = format!("stored record `{collection}/{key}` does not parse: ");
        assert!(line.contains(&named), "{line}");
        assert!(!log.text().contains("Meridian"), "{line}");
        let health = state.promotions.health().unwrap_err();
        assert!(!health.contains("Meridian"), "{health}");
        state.jobs.shutdown().await;
    }
}

#[test]
fn two_errors_keep_the_kind_of_the_first() {
    use CogniGraphError::{BackendError, ConnectionError, DocumentConflict, UnreadableRecord};
    let second = || tenant_failure("promotion", "t", DocumentConflict("b".into()));
    let joined = |first| both(tenant_failure("durable job", "t", first), second());
    let unreadable = joined(UnreadableRecord("a".into()));
    let unavailable = joined(ConnectionError("a".into()));
    let other = joined(BackendError("a".into()));
    assert!(matches!(unreadable, UnreadableRecord(_)));
    assert!(matches!(unavailable, ConnectionError(_)));
    assert!(matches!(other, BackendError(_)));
    for error in [unreadable, unavailable, other] {
        let text = error.to_string();
        let first = text.find("durable job recovery failed for tenant `t`");
        let second = text.find("promotion recovery failed for tenant `t`");
        assert!(first.is_some() && first < second, "{text}");
    }
}
