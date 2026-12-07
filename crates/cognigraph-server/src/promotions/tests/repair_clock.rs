//! Acceptance time for semantic repair: a revision is not accepted before the
//! head it is based on, a review not before its revision, and a review may be
//! signed within the allowed clock skew before its revision.

use super::*;

/// The clock skew governance allows between a signer and the server.
const ALLOWED_SKEW_MS: u64 = 5 * 60 * 1_000;

#[test]
fn a_review_may_be_signed_within_the_allowed_skew_before_its_revision() {
    lifecycle(review_skew);
}

#[test]
fn a_repair_revision_is_refused_while_the_clock_is_behind_the_promotion_head() {
    lifecycle(revision_behind_head);
}

#[test]
fn a_review_is_refused_while_the_clock_is_behind_its_revision() {
    lifecycle(review_behind_revision);
}

async fn review_skew() {
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    let state = AppState::new_shared(raw.clone());
    let (binding, _promoter, root) = governed_policy_binding(&state).await;
    let author = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::PolicyAuthor,
        Role::PolicyAuthor,
        "skew-repair-author-principal",
        "skew-repair-author-user",
    )
    .await;
    let approver = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::PolicyApprover,
        Role::PolicyApprover,
        "skew-repair-approver-principal",
        "skew-repair-approver-user",
    )
    .await;
    let target = governed_context("skew", &binding).target;
    let manager = &state.promotions;

    // The server runs one second ahead of the approver's host.
    let signer_now = now_millis();
    manager.clock.set_wall(signer_now + 1_000);
    let near = create_test_semantic_repair_revision(
        &state,
        &author,
        &target,
        None,
        semantic_repair_candidate("skew-near", &target),
        "skew-near-revision",
    )
    .await;
    assert!(near.created_at_ms > signer_now);
    let review = review_semantic_repair(&state, &approver, &near, signer_now, "skew-near-review")
        .await
        .expect("a review signed within the allowed skew is accepted");
    assert!(review.signed_at_ms < near.created_at_ms);
    // A live check imports this store into a real server.
    if let Some(export_root) = std::env::var_os("COGNIGRAPH_PROMOTION_LIVE_FIXTURE_DIR") {
        let export_root = PathBuf::from(export_root);
        fs::create_dir_all(&export_root).unwrap();
        let snapshot = raw.export_snapshot().await.unwrap();
        fs::write(
            export_root.join("skew-snapshot.json"),
            serde_json::to_vec(&snapshot).unwrap(),
        )
        .unwrap();
        fs::write(export_root.join("governance-root.txt"), &root.public_key).unwrap();
    }

    // A server more than the allowed skew ahead names both timestamps.
    manager
        .clock
        .set_wall(signer_now + ALLOWED_SKEW_MS + 60_000);
    let far = create_test_semantic_repair_revision(
        &state,
        &author,
        &target,
        None,
        semantic_repair_candidate("skew-far", &target),
        "skew-far-revision",
    )
    .await;
    let error = review_semantic_repair(&state, &approver, &far, signer_now, "skew-far-review")
        .await
        .expect_err("a review signed long before its revision is refused");
    let message = error.to_string();
    assert!(message.contains(&signer_now.to_string()), "{message}");
    assert!(
        message.contains(&far.created_at_ms.to_string()),
        "{message}"
    );

    manager
        .validate_historical_promotion_authority_locked(
            TENANT,
            INCARNATION,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .await
        .expect("the accepted review is valid history");
    state.jobs.shutdown().await;
}

async fn revision_behind_head() {
    let state = read_cost::seeded("clock-head").await;
    let manager = state.promotions.clone();
    // The head is accepted two minutes ahead of the wall clock.
    manager.clock.set_wall(now_millis() + 120_000);
    let evidence = read_cost::register(&state, "clock-head").await.unwrap();
    manager
        .promote(
            TENANT,
            INCARNATION,
            &evidence.record.id,
            admin(),
            "clock-head-promote",
            PromoteRequest {
                expected_head_decision_id: None,
                reason: "candidate A passed the frozen gates".into(),
            },
        )
        .await
        .unwrap();
    let target = read_cost::stable();
    let head = manager
        .current(TENANT, INCARNATION, &target)
        .await
        .unwrap()
        .unwrap();
    // A restart on the true wall clock, behind that head.
    manager.clock.forget_floor();
    manager.clock.set_wall(0);
    let (_binding, _promoter, root) = governed_policy_binding(&state).await;
    let author = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::PolicyAuthor,
        Role::PolicyAuthor,
        "clock-head-author-principal",
        "clock-head-author-user",
    )
    .await;
    let request = || {
        signed_semantic_repair_revision_request(
            &author,
            &target,
            Some(&head.applied_decision_id),
            semantic_repair_candidate("clock-head-repair", &target),
        )
    };
    let error = manager
        .create_semantic_repair_revision(
            TENANT,
            INCARNATION,
            author.actor.clone(),
            "clock-head-revision",
            request(),
        )
        .await
        .expect_err("a revision cannot predate the head it is based on");
    let message = error.to_string();
    assert!(message.contains("server clock"), "{message}");
    assert!(
        message.contains(&head.updated_at_ms.to_string()),
        "{message}"
    );
    let revision = manager
        .create_semantic_repair_revision(
            TENANT,
            INCARNATION,
            author.actor.clone(),
            "clock-head-revision",
            request(),
        )
        .await
        .expect("having read the head, acceptance time is held after it")
        .record;
    assert!(revision.created_at_ms >= head.updated_at_ms);
    state.jobs.shutdown().await;
}

async fn review_behind_revision() {
    let state = AppState::new_shared(Arc::new(NativeBackend::new()));
    let (binding, _promoter, root) = governed_policy_binding(&state).await;
    let author = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::PolicyAuthor,
        Role::PolicyAuthor,
        "behind-revision-author-principal",
        "behind-revision-author-user",
    )
    .await;
    let approver = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::PolicyApprover,
        Role::PolicyApprover,
        "behind-revision-approver-principal",
        "behind-revision-approver-user",
    )
    .await;
    let target = governed_context("behind-revision", &binding).target;
    let manager = &state.promotions;
    // The revision is accepted two minutes ahead of the wall clock.
    manager.clock.set_wall(now_millis() + 120_000);
    let revision = create_test_semantic_repair_revision(
        &state,
        &author,
        &target,
        None,
        semantic_repair_candidate("behind-revision", &target),
        "behind-revision-revision",
    )
    .await;
    // A restart on the true wall clock, behind that revision.
    manager.clock.forget_floor();
    manager.clock.set_wall(0);
    let error = review_semantic_repair(
        &state,
        &approver,
        &revision,
        now_millis(),
        "behind-revision-review",
    )
    .await
    .expect_err("a review cannot be accepted before its revision");
    let message = error.to_string();
    assert!(message.contains("server clock"), "{message}");
    assert!(
        message.contains(&revision.created_at_ms.to_string()),
        "{message}"
    );
    state.jobs.shutdown().await;
}
