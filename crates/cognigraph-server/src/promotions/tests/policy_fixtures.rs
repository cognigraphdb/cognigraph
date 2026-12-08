//! Policy fixtures.

use super::*;
use crate::governance::{PolicyApprovalRecord, PolicyRevisionRecord};

pub(super) async fn governed_policy_binding(
    state: &AppState,
) -> (
    PolicyGovernanceBinding,
    TestGovernancePrincipal,
    SigningKeyMaterial,
) {
    let root = SigningKeyMaterial::generate(KeyPurpose::TrustRoot).unwrap();
    state
        .promotions
        .configure_governance_root(Some(&root.public_key))
        .unwrap();
    let author = register_test_governance_principal(
        state,
        &root,
        KeyPurpose::PolicyAuthor,
        Role::PolicyAuthor,
        "test-author-principal",
        "test-author-user",
    )
    .await;
    let approver = register_test_governance_principal(
        state,
        &root,
        KeyPurpose::PolicyApprover,
        Role::PolicyApprover,
        "test-approver-principal",
        "test-approver-user",
    )
    .await;
    let promoter = register_test_governance_principal(
        state,
        &root,
        KeyPurpose::Promoter,
        Role::Promoter,
        "test-promoter-principal",
        "test-promoter-user",
    )
    .await;

    let binding =
        approved_policy_binding(state, author, approver, policy(), "test-governed-policy").await;
    (binding, promoter, root)
}
/// `resolved_policy` for the stable channel, authored by `author` and
/// approved by `approver`; `label` names the idempotency keys.
pub(super) async fn approved_policy_binding(
    state: &AppState,
    author: TestGovernancePrincipal,
    approver: TestGovernancePrincipal,
    resolved_policy: ResolvedPromotionPolicy,
    label: &str,
) -> PolicyGovernanceBinding {
    pinned_policy_binding(state, author, approver, resolved_policy, label, None).await
}
/// [`approved_policy_binding`] whose signed revision pins `minimum` as the
/// oldest authority generation it accepts.
pub(super) async fn pinned_policy_binding(
    state: &AppState,
    author: TestGovernancePrincipal,
    approver: TestGovernancePrincipal,
    resolved_policy: ResolvedPromotionPolicy,
    label: &str,
    minimum: Option<AuthorityGeneration>,
) -> PolicyGovernanceBinding {
    let policy_record =
        create_pinned_policy_revision(state, author, resolved_policy, label, minimum).await;
    let approval = approve_test_policy_revision(state, approver, &policy_record, label).await;
    state
        .promotions
        .policy_binding(TENANT, INCARNATION, &approval.approval_id)
        .await
        .unwrap()
}
/// `resolved_policy` for the stable target, signed by `author`.
pub(super) async fn create_test_policy_revision(
    state: &AppState,
    author: TestGovernancePrincipal,
    resolved_policy: ResolvedPromotionPolicy,
    label: &str,
) -> PolicyRevisionRecord {
    create_pinned_policy_revision(state, author, resolved_policy, label, None).await
}
/// [`create_test_policy_revision`] pinning `minimum`.
pub(super) async fn create_pinned_policy_revision(
    state: &AppState,
    author: TestGovernancePrincipal,
    resolved_policy: ResolvedPromotionPolicy,
    label: &str,
    minimum: Option<AuthorityGeneration>,
) -> PolicyRevisionRecord {
    let target = PromotionTarget {
        space_type: SPACE.into(),
        channel: "stable".into(),
    };
    let policy_statement = GovernanceStatement::new(
        POLICY_REVISION_DOMAIN,
        TENANT,
        INCARNATION,
        PolicyRevisionPayload {
            policy_revision_id: policy_revision_id(TENANT, INCARNATION, &target, &resolved_policy)
                .unwrap(),
            target: target.clone(),
            resolved_policy_digest: canonical_digest(&resolved_policy).unwrap(),
            resolved_policy,
            author_registration_id: author.record.registration_id.clone(),
            author_principal_id: author.record.principal_id.clone(),
            signed_at_ms: now_millis(),
            minimum_authority_generation: minimum,
        },
    );
    state
        .promotions
        .create_policy_revision(
            TENANT,
            INCARNATION,
            author.actor,
            &format!("create-{label}"),
            CreatePolicyRevisionRequest {
                author_signature: author.signing_key.sign(&policy_statement).unwrap(),
                statement: policy_statement,
            },
        )
        .await
        .unwrap()
        .record
}
/// `policy_record` approved by `approver`.
pub(super) async fn approve_test_policy_revision(
    state: &AppState,
    approver: TestGovernancePrincipal,
    policy_record: &PolicyRevisionRecord,
    label: &str,
) -> PolicyApprovalRecord {
    let approval_statement = GovernanceStatement::new(
        POLICY_APPROVAL_DOMAIN,
        TENANT,
        INCARNATION,
        PolicyApprovalPayload {
            approval_id: approval_id(TENANT, INCARNATION, &policy_record.policy_revision_id),
            policy_revision_id: policy_record.policy_revision_id.clone(),
            policy_revision_digest: policy_record.policy_revision_digest.clone(),
            target: policy_record.target.clone(),
            resolved_policy_digest: policy_record.resolved_policy_digest.clone(),
            author_principal_id: policy_record.author_principal_id.clone(),
            approver_registration_id: approver.record.registration_id.clone(),
            approver_principal_id: approver.record.principal_id.clone(),
            decision: "approve".into(),
            reason: "independent test approval".into(),
            signed_at_ms: now_millis(),
        },
    );
    state
        .promotions
        .approve_policy_revision(
            TENANT,
            INCARNATION,
            approver.actor,
            &format!("approve-{label}"),
            ApprovePolicyRevisionRequest {
                approval_signature: approver.signing_key.sign(&approval_statement).unwrap(),
                statement: approval_statement,
            },
        )
        .await
        .unwrap()
        .record
}
