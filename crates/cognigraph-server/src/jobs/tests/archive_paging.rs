//! Archive pagination when the caller leaves the cutoff to the server.

use super::*;

/// Runs one evaluation job to completion, then replaces its hot row with
/// copies under chosen keys so the scan order is known.
async fn terminal_rows(state: &AppState, rows: &[(String, Option<u64>)]) {
    let submission = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "archive-paging",
            JobKind::ConstructEvaluate,
            eval_input("archive-paging"),
        )
        .await
        .unwrap();
    let finished = wait_terminal(state, &submission.job.id).await;
    wait_unscheduled(state).await;
    for (id, finished_at_ms) in rows {
        let mut row = finished.clone();
        row.header.id = id.clone();
        row.finished_at_ms = finished_at_ms.or(finished.finished_at_ms);
        state.jobs.create_raw("default", &row).await.unwrap();
    }
    CURRENT_TENANT
        .scope(
            "default".into(),
            state
                .jobs
                .raw_backend
                .delete_document(JOBS_COLLECTION, &finished.header.id),
        )
        .await
        .unwrap();
}

async fn archive_page(
    state: &AppState,
    before_ms: Option<u64>,
    cursor: Option<&str>,
) -> Result<ArchiveResult, CogniGraphError> {
    // The implicit cutoff moves with the clock; make sure it does between pages.
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    state
        .jobs
        .archive_terminal(
            "default",
            "default",
            JobActor::request(None),
            before_ms,
            Some(1),
            cursor,
            false,
            None,
        )
        .await
}

#[tokio::test]
async fn archive_cursor_can_be_followed_when_the_cutoff_is_left_to_the_server() {
    let state = seeded().await;
    let ids: Vec<_> = (0..3).map(|i| (format!("page-{i}"), None)).collect();
    terminal_rows(&state, &ids).await;
    state.jobs.retention_secs.store(0, Ordering::Relaxed);

    let mut cursor: Option<String> = None;
    let mut cutoffs = Vec::new();
    let mut archived = 0;
    for _ in 0..8 {
        let page = archive_page(&state, None, cursor.as_deref())
            .await
            .expect("a cursor returned by the server must be accepted on the next page");
        cutoffs.push(page.before_ms);
        archived += page.archived;
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert!(cursor.is_none(), "paging must finish");
    assert_eq!(archived, 3);
    assert!(
        cutoffs.iter().all(|cutoff| *cutoff == cutoffs[0]),
        "every page keeps the cutoff resolved on the first page: {cutoffs:?}"
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn archive_cursor_reaches_eligible_jobs_behind_a_window_of_ineligible_rows() {
    let state = seeded().await;
    let future = now_millis() + 3_600_000;
    // With `limit = 1` one scan covers 64 rows, so these fill the first window.
    let mut rows: Vec<_> = (0..64)
        .map(|i| (format!("aa-{i:03}"), Some(future)))
        .collect();
    rows.push(("zz-eligible".into(), None));
    terminal_rows(&state, &rows).await;
    state.jobs.retention_secs.store(0, Ordering::Relaxed);

    let first = archive_page(&state, None, None).await.unwrap();
    assert_eq!(first.scanned, 64);
    assert_eq!(first.eligible, 0);
    let cursor = first
        .next_cursor
        .expect("a full window of ineligible rows still returns a cursor");
    let second = archive_page(&state, None, Some(&cursor)).await.unwrap();
    assert_eq!(second.archived, 1);
    assert_eq!(second.before_ms, first.before_ms);
    assert!(
        state
            .jobs
            .get_raw("default", "zz-eligible")
            .await
            .unwrap()
            .is_none()
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn archive_cursor_refuses_a_different_explicit_cutoff_and_accepts_the_same_one() {
    let state = seeded().await;
    let ids: Vec<_> = (0..3).map(|i| (format!("bound-{i}"), None)).collect();
    terminal_rows(&state, &ids).await;
    let cutoff = now_millis() + 1;

    let first = archive_page(&state, Some(cutoff), None).await.unwrap();
    assert_eq!(first.before_ms, cutoff);
    let cursor = first.next_cursor.unwrap();
    assert!(matches!(
        archive_page(&state, Some(cutoff - 1), Some(&cursor)).await,
        Err(CogniGraphError::ValidationError(message)) if message.contains("archive cursor")
    ));
    let dry_run = state
        .jobs
        .archive_terminal(
            "default",
            "default",
            JobActor::request(None),
            None,
            Some(1),
            Some(&cursor),
            true,
            None,
        )
        .await;
    assert!(
        matches!(dry_run, Err(CogniGraphError::ValidationError(_))),
        "a cursor from a real run is not valid for a dry run"
    );
    let second = archive_page(&state, Some(cutoff), Some(&cursor))
        .await
        .unwrap();
    assert_eq!(second.archived, 1);
    assert_eq!(second.before_ms, cutoff);
    state.jobs.shutdown().await;
}
