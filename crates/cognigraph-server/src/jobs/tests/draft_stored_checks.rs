//! What a draft job requires of its stored draft beyond the checkpoint
//! arithmetic. Both lists must be stored, since a missing one reads as
//! empty. A reviewer's acceptance of the finished draft, landing before the
//! job reports, does not fail the job that wrote it.

use super::draft_resume::{
    SPACE, document_answers, error_text, failed_with_answers, resume, stored_draft_of,
};
use super::*;

/// Accepts the stored draft as the accept route does: the space type is
/// created from the draft's own lists and the draft is marked accepted.
async fn accept(raw: &NativeBackend) {
    let draft = stored_draft_of(raw).await;
    let space: SpaceType = serde_json::from_value(draft.clone()).unwrap();
    let mut accepted = serde_json::to_value(&space).unwrap();
    accepted["_key"] = json!(SPACE);
    accepted["drafted_by"] = draft["drafted_by"].clone();
    accepted["accepted_by"] = json!("reviewer");
    accepted["accepted_at"] = json!(1);
    raw.create_document(SPACE_TYPES, accepted).await.unwrap();
    raw.update_document(
        SPACE_TYPE_DRAFTS,
        SPACE,
        json!({ "status": "accepted", "accepted_by": "reviewer", "accepted_at": 1 }),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_draft_accepted_between_its_last_write_and_the_report_still_succeeds() {
    let ((raw, state, id), answers) = failed_with_answers("accepted-before-report").await;
    wait_unscheduled(&state).await;
    *answers.0.lock().unwrap() = document_answers();
    // The last batch has written the finished draft and waits before its
    // checkpoint. The reviewer accepts in that moment.
    state.jobs.hold_next_checkpoint();
    state
        .jobs
        .retry(
            state.clone(),
            "default",
            "default",
            &id,
            JobActor::request(None),
            "resume-into-acceptance",
            RetryMode::Resume,
            None,
        )
        .await
        .unwrap();
    state.jobs.wait_for_held_checkpoint().await;
    assert_eq!(stored_draft_of(&raw).await["status"], "draft");
    accept(&raw).await;
    let accepted = stored_draft_of(&raw).await;
    state.jobs.release_held_checkpoint();

    let job = wait_terminal(&state, &id).await;
    assert_eq!(job.status, JobStatus::Succeeded, "{}", error_text(&job));
    let result = job.result.as_ref().unwrap();
    assert_eq!(result["documents"], 2);
    assert_eq!(
        result["entities"],
        accepted["entities"].as_array().unwrap().len()
    );
    assert_eq!(
        result["relation_rules"],
        accepted["relation_rules"].as_array().unwrap().len()
    );
    assert_ne!(result["entities"], 0);
    assert_eq!(stored_draft_of(&raw).await, accepted);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_resume_refuses_a_stored_draft_without_one_of_its_lists() {
    for field in ["entities", "relation_rules"] {
        let ((raw, state, id), answers) = failed_with_answers("resume-lost-list").await;
        wait_unscheduled(&state).await;
        let mut draft = stored_draft_of(&raw).await;
        draft.as_object_mut().unwrap().remove(field);
        raw.replace_document(SPACE_TYPE_DRAFTS, SPACE, draft)
            .await
            .unwrap();
        let before = stored_draft_of(&raw).await;
        assert!(before.get(field).is_none(), "{field}");
        *answers.0.lock().unwrap() = document_answers();

        let job = resume(&state, &id).await;
        assert_eq!(job.status, JobStatus::Failed, "{field}");
        let error = error_text(&job);
        assert!(error.contains("does not match job"), "{field}: {error}");
        // No provider call was spent and the draft is as it was.
        assert_eq!(answers.0.lock().unwrap().len(), 2, "{field}");
        assert_eq!(stored_draft_of(&raw).await, before);
        state.jobs.shutdown().await;
    }
}
