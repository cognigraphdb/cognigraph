//! Governed reads and admissions do not grow with stored history, and one
//! tenant's governed work does not queue another tenant's.

use super::*;

pub(super) fn stable() -> PromotionTarget {
    PromotionTarget {
        space_type: SPACE.into(),
        channel: "stable".into(),
    }
}

/// The transition lock is per tenant: a tenant holding it does not hold up
/// another tenant's head read, and still serializes its own.
#[tokio::test]
async fn one_tenants_transition_does_not_block_another_tenant() {
    let state = AppState::new_shared(Arc::new(NativeBackend::new()));
    let manager = state.promotions.clone();
    let held = manager.transition_lock.lock("tenant-a").await;

    let other = tokio::time::timeout(
        Duration::from_secs(5),
        manager.current("tenant-b", INCARNATION, &stable()),
    )
    .await;
    assert!(matches!(other, Ok(Ok(None))), "{other:?}");

    let same = tokio::time::timeout(
        Duration::from_millis(200),
        manager.current("tenant-a", INCARNATION, &stable()),
    )
    .await;
    assert!(same.is_err(), "the same tenant's read waits for its lock");
    drop(held);
    assert!(matches!(
        manager.current("tenant-a", INCARNATION, &stable()).await,
        Ok(None)
    ));
    assert!(manager.transition_lock.try_lock("tenant-a").is_ok());
}

/// A retired tenant's lock is forgotten once nobody holds it, so the map of
/// locks does not grow with every tenant ever served.
#[tokio::test]
async fn retiring_a_tenant_forgets_its_free_lock() {
    let state = AppState::new_shared(Arc::new(NativeBackend::new()));
    let manager = state.promotions.clone();
    drop(manager.transition_lock.lock("gone").await);
    let held = manager.transition_lock.lock("busy").await;
    assert_eq!(manager.transition_lock.len(), 2);
    manager.retire_tenant("gone");
    manager.retire_tenant("busy");
    assert_eq!(manager.transition_lock.len(), 1, "a held lock is kept");
    drop(held);
    manager.retire_tenant("busy");
    assert_eq!(manager.transition_lock.len(), 0);
}

/// A tenant with one promoted head, built through the real flow.
pub(super) async fn promoted(label: &str) -> (AppState, Arc<PromotionManager>, String) {
    let state = seeded(label).await;
    let manager = state.promotions.clone();
    let evidence = register(&state, label).await.unwrap();
    manager
        .promote(
            TENANT,
            INCARNATION,
            &evidence.record.id,
            admin(),
            &format!("{label}-promote"),
            PromoteRequest {
                expected_head_decision_id: None,
                reason: "candidate A passed the frozen gates".into(),
            },
        )
        .await
        .unwrap();
    (state, manager, evidence.record.id)
}

/// A store with the expected fact of the fixture's evaluation.
pub(super) async fn seeded(label: &str) -> AppState {
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    raw.ensure_collection("facts", CollectionType::Edge)
        .await
        .unwrap();
    raw.create_edge(
        "facts",
        json!({
            "_key": format!("{label}-fact"),
            "_from": "entities/meridian",
            "_to": "entities/compound-x",
            "relation_type": "SUPPLIES",
            "space_id": SPACE,
            "evidence_chunk_id": format!("{label}-chunk-1"),
        }),
    )
    .await
    .unwrap();
    AppState::new_shared(raw)
}

/// Register candidate A against baseline 0 for the stable target.
pub(super) async fn register(
    state: &AppState,
    label: &str,
) -> Result<PromotionMutation<PromotionEvidence>, CogniGraphError> {
    let baseline = promotion_context("baseline-0", &eval_spec());
    let candidate = promotion_context("candidate-a", &eval_spec());
    let request = RegisterEvidenceRequest {
        baseline_original_job_id: submit_evaluation(
            state,
            &format!("{label}-b1"),
            baseline.clone(),
        )
        .await,
        baseline_replay_job_id: submit_evaluation(state, &format!("{label}-b2"), baseline).await,
        candidate_original_job_id: submit_evaluation(
            state,
            &format!("{label}-c1"),
            candidate.clone(),
        )
        .await,
        candidate_replay_job_id: submit_evaluation(state, &format!("{label}-c2"), candidate).await,
        expected_head_decision_id: None,
    };
    state
        .promotions
        .register_evidence(
            TENANT,
            INCARNATION,
            admin(),
            &format!("{label}-evidence"),
            request,
        )
        .await
}

fn reconciliations(manager: &PromotionManager) -> u64 {
    manager.metrics.reconciliations.load(Ordering::Relaxed)
}

/// Once a target's history is validated, head reads answer from the head
/// projection until a governed write in the tenant; full validation stays
/// in the reconcile route (and status, recovery and import).
#[test]
fn a_repeated_head_read_does_not_revalidate_the_history() {
    lifecycle(|| async {
        let (_state, manager, evidence_id) = promoted("cached-head").await;
        let head = manager
            .current(TENANT, INCARNATION, &stable())
            .await
            .unwrap()
            .expect("promoted head");
        let validated = reconciliations(&manager);
        for _ in 0..3 {
            let again = manager
                .current(TENANT, INCARNATION, &stable())
                .await
                .unwrap();
            assert_eq!(again.as_ref(), Some(&head));
        }
        assert_eq!(
            reconciliations(&manager),
            validated,
            "no history revalidation"
        );

        // A decision is a governed write: the next read validates again,
        // once.
        manager
            .decide(
                TENANT,
                INCARNATION,
                &evidence_id,
                admin(),
                "cached-head-reject",
                PromotionAction::Reject,
                "audit-only rejection".into(),
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let written = reconciliations(&manager);
        manager
            .current(TENANT, INCARNATION, &stable())
            .await
            .unwrap();
        manager
            .current(TENANT, INCARNATION, &stable())
            .await
            .unwrap();
        assert_eq!(reconciliations(&manager), written + 1);

        // The explicit reconcile route validates in full every time.
        for _ in 0..2 {
            manager
                .reconcile(TENANT, INCARNATION, &stable(), true)
                .await
                .unwrap();
        }
        assert_eq!(reconciliations(&manager), written + 3);
    });
}

/// The cached state is the tenant's own: another tenant's write does not
/// drop it, and the integrity latch does.
#[test]
fn the_validated_state_is_dropped_by_the_latch_and_not_by_other_tenants() {
    lifecycle(|| async {
        let (_state, manager, _) = promoted("cached-scope").await;
        manager
            .current(TENANT, INCARNATION, &stable())
            .await
            .unwrap();
        let validated = reconciliations(&manager);
        manager.validated.invalidate("another-tenant");
        manager
            .current(TENANT, INCARNATION, &stable())
            .await
            .unwrap();
        assert_eq!(reconciliations(&manager), validated);

        // Reads are still served while the tenant is latched, but from a
        // fresh full validation, not from what was remembered before.
        manager.record_integrity_error(TENANT, &conflict("synthetic integrity failure"));
        manager
            .current(TENANT, INCARNATION, &stable())
            .await
            .unwrap();
        assert_eq!(reconciliations(&manager), validated + 1);
    });
}

fn remembered(manager: &PromotionManager) -> bool {
    let key = head_key(TENANT, INCARNATION, &stable()).unwrap();
    manager
        .validated
        .target_reconciled(TENANT, INCARNATION, &key)
}

/// Retiring a tenant, importing a snapshot and changing the governance root
/// each drop what was validated, so a same-name tenant, imported records or
/// another trust root are validated afresh.
#[test]
fn retirement_import_and_a_root_change_drop_the_validated_state() {
    lifecycle(|| async {
        let (_state, manager, _) = promoted("cached-drops").await;
        let remember = || async {
            manager
                .current(TENANT, INCARNATION, &stable())
                .await
                .unwrap();
            assert!(remembered(&manager));
        };

        remember().await;
        manager.retire_tenant(TENANT);
        assert!(!remembered(&manager), "retirement");

        remember().await;
        let snapshot = manager.backend.export_snapshot().await.unwrap();
        manager
            .import_snapshot(TENANT, INCARNATION, snapshot)
            .await
            .unwrap();
        assert!(!remembered(&manager), "snapshot import");

        remember().await;
        manager.configure_governance_root(None).unwrap();
        assert!(!remembered(&manager), "governance root change");
    });
}

/// An answer computed while the tenant's state was dropped is not kept: a
/// write that lands during a validation wins over the validation's result.
#[test]
fn an_answer_computed_across_a_drop_is_not_remembered() {
    let state = ValidatedState::default();
    let target = "target";
    let at = state.epoch(TENANT);
    state.invalidate(TENANT);
    state.remember_target(TENANT, at, INCARNATION, target);
    assert!(!state.target_reconciled(TENANT, INCARNATION, target));
    state.remember_deployment_chains(TENANT, at, INCARNATION, Default::default());
    assert!(state.deployment_chains(TENANT, INCARNATION).is_none());

    let at = state.epoch(TENANT);
    state.invalidate_all();
    state.remember_target(TENANT, at, INCARNATION, target);
    assert!(!state.target_reconciled(TENANT, INCARNATION, target));

    let at = state.epoch(TENANT);
    state.remember_target(TENANT, at, INCARNATION, target);
    state.remember_deployment_chains(TENANT, at, INCARNATION, Default::default());
    assert!(state.target_reconciled(TENANT, INCARNATION, target));
    assert!(state.deployment_chains(TENANT, INCARNATION).is_some());
    assert!(
        state
            .deployment_chains(TENANT, "other-incarnation")
            .is_none()
    );
    state.invalidate_all();
    assert!(!state.target_reconciled(TENANT, INCARNATION, target));
    assert!(state.deployment_chains(TENANT, INCARNATION).is_none());
}

/// A target's evidence bundles are capped like its non-actionable decisions.
#[test]
fn evidence_bundles_per_target_are_capped() {
    assert!(ensure_evidence_capacity(MAX_EVIDENCE_PER_TARGET - 1).is_ok());
    assert!(matches!(
        ensure_evidence_capacity(MAX_EVIDENCE_PER_TARGET),
        Err(CogniGraphError::DocumentConflict(message))
            if message.contains("evidence bundle limit")
    ));
}

/// A target's non-actionable decisions (rejections, blocked promotions) are
/// capped, so a caller posting them in a loop cannot grow the history every
/// reconciliation of the target reads. A rejection is also final for its
/// bundle, so a second one on the same bundle is refused before the cap.
#[test]
fn non_actionable_decisions_per_target_are_capped() {
    assert!(ensure_non_actionable_capacity(MAX_NON_ACTIONABLE_DECISIONS_PER_TARGET - 1).is_ok());
    assert!(matches!(
        ensure_non_actionable_capacity(MAX_NON_ACTIONABLE_DECISIONS_PER_TARGET),
        Err(CogniGraphError::DocumentConflict(message))
            if message.contains("non-actionable")
    ));
    lifecycle(|| async {
        let (_state, manager, evidence_id) = promoted("capped").await;
        let reject = |key: &'static str| {
            manager.decide(
                TENANT,
                INCARNATION,
                &evidence_id,
                admin(),
                key,
                PromotionAction::Reject,
                "audit-only rejection".into(),
                None,
                None,
                None,
            )
        };
        reject("capped-reject-0").await.unwrap();
        assert!(matches!(
            reject("capped-reject-1").await,
            Err(CogniGraphError::DocumentConflict(message)) if message.contains("was rejected")
        ));
        let result = manager
            .reconcile(TENANT, INCARNATION, &stable(), true)
            .await
            .unwrap();
        assert_eq!(result.decisions_scanned, 1);
        assert_eq!(result.non_actionable_scanned, 1);
    });
}

/// Registering evidence checks the evidence of its own target, not every
/// bundle of the tenant: an unreadable bundle of another target neither
/// blocks it nor is read by it (status still reports it).
#[test]
fn evidence_registration_reads_only_its_target() {
    lifecycle(|| async {
        let state = seeded("own-target").await;
        let foreign = scoped_key(TENANT, INCARNATION, "e", "foreign-target-bundle");
        state.promotions.ensure_repository(TENANT).await.unwrap();
        state
            .promotions
            .backend
            .create_document(
                EVIDENCE_COLLECTION,
                json!({
                    "_key": foreign,
                    "tenant": TENANT,
                    "tenant_incarnation": INCARNATION,
                    "target": {"space_type": "other-space", "channel": "stable"},
                    "garbage": true,
                }),
            )
            .await
            .unwrap();
        let registered = register(&state, "own-target").await.unwrap();
        state.promotions.ensure_mutations_healthy(TENANT).unwrap();
        // The filtered read finds the target's own bundles.
        let own = state
            .promotions
            .target_evidence(TENANT, INCARNATION, &stable())
            .await
            .unwrap();
        assert_eq!(
            own.iter()
                .map(|record| record.id.clone())
                .collect::<Vec<_>>(),
            [registered.record.id]
        );
    });
}
