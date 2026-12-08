//! Principal identifiers have one canonical spelling (NFC, no surrounding
//! whitespace, lower case), and one user account holds one principal.
//!
//! A new registration must already be canonical. Records stored before the
//! rule still load, and separation of duties compares canonical forms, so a
//! stored `Ops-Lead ` and a new `ops-lead` are the same principal.

use super::*;

/// A root-certified registration of a fresh key for `principal_id`, owned by
/// `user_key` acting as `role`.
async fn try_register(
    state: &AppState,
    root: &SigningKeyMaterial,
    purpose: KeyPurpose,
    role: Role,
    principal_id: &str,
    user_key: &str,
    label: &str,
) -> Result<GovernanceKeyRecord, CogniGraphError> {
    let signing_key = SigningKeyMaterial::generate(purpose).unwrap();
    let verification_key = signing_key.verification_key().unwrap();
    let now = now_millis();
    let statement = GovernanceStatement::new(
        KEY_REGISTRATION_DOMAIN,
        TENANT,
        INCARNATION,
        KeyRegistrationPayload {
            registration_id: key_registration_id(TENANT, INCARNATION, &verification_key.key_id),
            principal_id: principal_id.into(),
            subject_user_key: user_key.into(),
            verification_key,
            not_before_ms: now.saturating_sub(1),
            not_after_ms: None,
            signed_at_ms: now,
        },
    );
    state
        .promotions
        .register_governance_key(
            TENANT,
            INCARNATION,
            GovernanceActor::from_user(governance_user(Role::Admin, "governance-admin")),
            governance_user(role, user_key),
            &format!("register-{label}"),
            RegisterGovernanceKeyRequest {
                root_signature: root.sign(&statement).unwrap(),
                possession_signature: signing_key.sign(&statement).unwrap(),
                statement,
            },
        )
        .await
        .map(|mutation| mutation.record)
}

fn rooted_state(raw: Arc<dyn GraphBackend>) -> (AppState, SigningKeyMaterial) {
    let state = AppState::new_shared(raw);
    let root = SigningKeyMaterial::generate(KeyPurpose::TrustRoot).unwrap();
    state
        .promotions
        .configure_governance_root(Some(&root.public_key))
        .unwrap();
    (state, root)
}

#[tokio::test]
async fn a_new_principal_id_must_already_be_canonical() {
    let (state, root) = rooted_state(Arc::new(NativeBackend::new()));
    for (n, spelling) in [
        "Ops-Lead",
        "ops-lead ",
        " ops-lead",
        "OPS-LEAD",
        "\u{2003}Ops-lead",
    ]
    .into_iter()
    .enumerate()
    {
        let error = try_register(
            &state,
            &root,
            KeyPurpose::PolicyAuthor,
            Role::PolicyAuthor,
            spelling,
            &format!("spelling-user-{n}"),
            &format!("spelling-{n}"),
        )
        .await
        .unwrap_err();
        match error {
            CogniGraphError::ValidationError(message) => assert!(
                message.contains("principal_id")
                    && message.contains("canonical")
                    && message.contains("\"ops-lead\""),
                "{spelling:?}: {message}"
            ),
            other => panic!("{spelling:?}: expected a validation error, got {other:?}"),
        }
    }
    // Upper case outside ASCII folds too.
    let error = try_register(
        &state,
        &root,
        KeyPurpose::PolicyAuthor,
        Role::PolicyAuthor,
        "\u{c9}quipe",
        "accented-user",
        "accented",
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&error, CogniGraphError::ValidationError(message) if message.contains("\"\u{e9}quipe\"")),
        "{error:?}"
    );

    let accepted = try_register(
        &state,
        &root,
        KeyPurpose::PolicyAuthor,
        Role::PolicyAuthor,
        "ops-lead",
        "canonical-user",
        "canonical",
    )
    .await
    .unwrap();
    assert_eq!(accepted.principal_id, "ops-lead");
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn crossing_duties_compares_canonical_principal_ids_with_stored_spellings() {
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    let (state, root) = rooted_state(raw.clone());
    // The first registration creates the governance collections.
    try_register(
        &state,
        &root,
        KeyPurpose::PolicyApprover,
        Role::PolicyApprover,
        "unrelated-approver",
        "unrelated-user",
        "unrelated",
    )
    .await
    .unwrap();
    // A record accepted before identifiers had a canonical form.
    let legacy = staged_test_governance_principal(
        &root,
        KeyPurpose::PolicyAuthor,
        Role::PolicyAuthor,
        "Ops-Lead ",
        "legacy-author-user",
        "legacy-author",
    );
    raw.create_document(
        GOVERNANCE_KEYS_COLLECTION,
        serde_json::to_value(&legacy.record).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        state
            .promotions
            .list_governance_keys(TENANT, INCARNATION, 20, None)
            .await
            .unwrap()
            .records
            .len(),
        2,
        "the stored non-canonical record still loads"
    );

    let error = try_register(
        &state,
        &root,
        KeyPurpose::Promoter,
        Role::Promoter,
        "ops-lead",
        "new-promoter-user",
        "crossing",
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&error, CogniGraphError::DocumentConflict(message) if message.contains("crossing duties")),
        "{error:?}"
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn one_user_key_cannot_hold_two_principals() {
    let (state, root) = rooted_state(Arc::new(NativeBackend::new()));
    try_register(
        &state,
        &root,
        KeyPurpose::PolicyAuthor,
        Role::PolicyAuthor,
        "first-author",
        "shared-user",
        "first",
    )
    .await
    .unwrap();

    // The same role under a second principal, and the account after a role
    // change, registering as a promoter under another principal.
    for (purpose, role, principal, label) in [
        (
            KeyPurpose::PolicyAuthor,
            Role::PolicyAuthor,
            "second-author",
            "same-role",
        ),
        (
            KeyPurpose::Promoter,
            Role::Promoter,
            "later-promoter",
            "role-change",
        ),
    ] {
        let error = try_register(
            &state,
            &root,
            purpose,
            role,
            principal,
            "shared-user",
            label,
        )
        .await
        .unwrap_err();
        match error {
            CogniGraphError::DocumentConflict(message) => assert!(
                message.contains("subject user key") && message.contains("another principal"),
                "{label}: {message}"
            ),
            other => panic!("{label}: expected a conflict, got {other:?}"),
        }
    }

    // A further key of the same principal (a rotation) is still accepted.
    let rotated = try_register(
        &state,
        &root,
        KeyPurpose::PolicyAuthor,
        Role::PolicyAuthor,
        "first-author",
        "shared-user",
        "rotation",
    )
    .await
    .unwrap();
    assert_eq!(rotated.principal_id, "first-author");
    state.jobs.shutdown().await;
}
