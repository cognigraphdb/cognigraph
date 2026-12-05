//! Password changes, Admin resets, session revocation and bootstrap
//! passwords that change between starts.

use std::sync::Arc;

use cognigraph_auth::{AuthProvider, BootstrapOutcome, Role, jwt};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;

const SECRET: &str = "password-session-secret";

async fn provider() -> (Arc<NativeBackend>, AuthProvider) {
    let backend = Arc::new(NativeBackend::new());
    let auth = AuthProvider::new(backend.clone()).await.unwrap();
    (backend, auth)
}

async fn epoch_of(auth: &AuthProvider, key: &str) -> u64 {
    auth.session_user(key).await.unwrap().unwrap().1
}

#[tokio::test]
async fn a_user_changes_their_own_password_with_the_current_one() {
    let (_, auth) = provider().await;
    let vera = auth
        .create_user("vera", "first-password", Role::Viewer)
        .await
        .unwrap();
    let grant = auth.create_token(&vera.key, "ci", None).await.unwrap();

    let wrong = auth
        .change_own_password(&vera.key, "not-the-password", "second-password")
        .await
        .unwrap_err();
    assert!(wrong.to_string().contains("current password"), "{wrong}");
    assert_eq!(
        epoch_of(&auth, &vera.key).await,
        0,
        "a refused change revokes nothing"
    );
    auth.verify_password("vera", "first-password")
        .await
        .unwrap();

    auth.change_own_password(&vera.key, "first-password", "second-password")
        .await
        .unwrap();
    assert!(
        auth.verify_password("vera", "first-password")
            .await
            .is_err()
    );
    auth.verify_password("vera", "second-password")
        .await
        .unwrap();
    assert_eq!(epoch_of(&auth, &vera.key).await, 1);
    // API tokens are separate credentials and survive the change.
    assert_eq!(
        auth.validate_token(&grant.token).await.unwrap().username,
        "vera"
    );
}

#[tokio::test]
async fn an_empty_new_password_is_refused_and_changes_nothing() {
    let (_, auth) = provider().await;
    let vera = auth
        .create_user("vera", "pw-1", Role::Viewer)
        .await
        .unwrap();
    for empty in ["", "   "] {
        assert!(
            auth.change_own_password(&vera.key, "pw-1", empty)
                .await
                .is_err()
        );
        assert!(auth.reset_password(&vera.key, empty).await.is_err());
    }
    auth.verify_password("vera", "pw-1").await.unwrap();
    assert_eq!(epoch_of(&auth, &vera.key).await, 0);
}

#[tokio::test]
async fn an_admin_reset_replaces_the_password_and_keeps_tokens() {
    let (_, auth) = provider().await;
    let vera = auth
        .create_user("vera", "pw-1", Role::Viewer)
        .await
        .unwrap();
    let grant = auth.create_token(&vera.key, "ci", None).await.unwrap();
    auth.reset_password(&vera.key, "pw-2").await.unwrap();
    assert!(auth.verify_password("vera", "pw-1").await.is_err());
    auth.verify_password("vera", "pw-2").await.unwrap();
    assert_eq!(epoch_of(&auth, &vera.key).await, 1);
    auth.validate_token(&grant.token).await.unwrap();
    assert!(auth.reset_password("missing", "pw").await.is_err());
}

#[tokio::test]
async fn revoking_sessions_moves_the_epoch_and_keeps_the_password() {
    let (_, auth) = provider().await;
    let vera = auth
        .create_user("vera", "pw-1", Role::Viewer)
        .await
        .unwrap();
    auth.revoke_sessions(&vera.key).await.unwrap();
    auth.revoke_sessions(&vera.key).await.unwrap();
    assert_eq!(epoch_of(&auth, &vera.key).await, 2);
    auth.verify_password("vera", "pw-1").await.unwrap();
    assert!(auth.revoke_sessions("missing").await.is_err());
}

#[tokio::test]
async fn sign_in_reports_the_current_epoch_and_other_users_are_untouched() {
    let (_, auth) = provider().await;
    let vera = auth
        .create_user("vera", "pw-1", Role::Viewer)
        .await
        .unwrap();
    let otto = auth
        .create_user("otto", "pw-o", Role::Editor)
        .await
        .unwrap();
    assert_eq!(auth.sign_in("vera", "pw-1").await.unwrap().1, 0);
    auth.reset_password(&vera.key, "pw-2").await.unwrap();
    let (user, epoch) = auth.sign_in("vera", "pw-2").await.unwrap();
    assert_eq!((user.key.as_str(), epoch), (vera.key.as_str(), 1));
    assert!(auth.sign_in("vera", "pw-1").await.is_err());
    assert_eq!(epoch_of(&auth, &otto.key).await, 0);
}

#[tokio::test]
async fn a_user_record_without_an_epoch_is_epoch_zero() {
    let (backend, auth) = provider().await;
    let vera = auth
        .create_user("vera", "pw-1", Role::Viewer)
        .await
        .unwrap();
    let mut stored = backend
        .get_document("_users", &vera.key)
        .await
        .unwrap()
        .unwrap();
    stored.as_object_mut().unwrap().remove("session_epoch");
    backend
        .replace_document("_users", &vera.key, stored)
        .await
        .unwrap();
    assert_eq!(epoch_of(&auth, &vera.key).await, 0);
    auth.revoke_sessions(&vera.key).await.unwrap();
    assert_eq!(epoch_of(&auth, &vera.key).await, 1);
}

#[tokio::test]
async fn a_changed_bootstrap_password_is_applied_and_revokes_sessions() {
    let (_, auth) = provider().await;
    let variable = "COGNIGRAPH_ADMIN_PASSWORD";
    assert_eq!(
        auth.bootstrap_admin("first", variable).await.unwrap(),
        BootstrapOutcome::Created
    );
    assert_eq!(
        auth.bootstrap_admin("first", variable).await.unwrap(),
        BootstrapOutcome::Unchanged
    );
    let admin = auth.verify_password("admin", "first").await.unwrap();
    let grant = auth.create_token(&admin.key, "ops", None).await.unwrap();
    assert_eq!(epoch_of(&auth, &admin.key).await, 0);

    assert_eq!(
        auth.bootstrap_admin("rotated", variable).await.unwrap(),
        BootstrapOutcome::Applied
    );
    assert!(auth.verify_password("admin", "first").await.is_err());
    auth.verify_password("admin", "rotated").await.unwrap();
    assert_eq!(epoch_of(&auth, &admin.key).await, 1);
    auth.validate_token(&grant.token).await.unwrap();
    assert_eq!(auth.list_users().await.unwrap().len(), 1);
}

#[tokio::test]
async fn the_host_admin_bootstrap_is_the_host_level_reset() {
    let (_, auth) = provider().await;
    let variable = "COGNIGRAPH_HOST_ADMIN_PASSWORD";
    assert_eq!(
        auth.bootstrap_host_admin("first", variable).await.unwrap(),
        BootstrapOutcome::Created
    );
    assert_eq!(
        auth.bootstrap_host_admin("first", variable).await.unwrap(),
        BootstrapOutcome::Unchanged
    );
    assert_eq!(
        auth.bootstrap_host_admin("rotated", variable)
            .await
            .unwrap(),
        BootstrapOutcome::Applied
    );
    let host = auth.verify_password("host-admin", "rotated").await.unwrap();
    assert_eq!(host.role, Role::HostAdmin);
    assert_eq!(epoch_of(&auth, &host.key).await, 1);
}

#[tokio::test]
async fn an_account_owned_by_a_variable_is_not_changed_through_the_api() {
    let (_, auth) = provider().await;
    auth.bootstrap_admin("first", "COGNIGRAPH_ADMIN_PASSWORD")
        .await
        .unwrap();
    auth.bootstrap_host_admin("host-first", "COGNIGRAPH_HOST_ADMIN_PASSWORD")
        .await
        .unwrap();
    let admin = auth.verify_password("admin", "first").await.unwrap();
    let host = auth
        .verify_password("host-admin", "host-first")
        .await
        .unwrap();

    for (key, variable) in [
        (&admin.key, "COGNIGRAPH_ADMIN_PASSWORD"),
        (&host.key, "COGNIGRAPH_HOST_ADMIN_PASSWORD"),
    ] {
        let own = auth
            .change_own_password(key, "first", "other")
            .await
            .unwrap_err()
            .to_string();
        assert!(own.contains(variable), "{own}");
        let reset = auth
            .reset_password(key, "other")
            .await
            .unwrap_err()
            .to_string();
        assert!(reset.contains(variable), "{reset}");
    }
    assert_eq!(epoch_of(&auth, &admin.key).await, 0);
    auth.verify_password("admin", "first").await.unwrap();
    // Revoking sessions is still allowed: it does not touch the password.
    auth.revoke_sessions(&admin.key).await.unwrap();

    // A provider that was not given the variable leaves the account to the API.
    let unmanaged = auth.password_managed_by("vera");
    assert_eq!(unmanaged, None);
    assert_eq!(
        auth.password_managed_by("admin").as_deref(),
        Some("COGNIGRAPH_ADMIN_PASSWORD")
    );
}

#[test]
fn a_session_carries_the_epoch_it_was_issued_at() {
    let user = cognigraph_auth::User {
        key: "u1".into(),
        username: "vera".into(),
        role: Role::Viewer,
        tenant: "default".into(),
    };
    let session = jwt::verify(&jwt::issue(&user, 7, SECRET, 60), SECRET).unwrap();
    assert_eq!(session.epoch, 7);
    assert_eq!(session.user.username, "vera");
}

#[test]
fn a_session_issued_before_epochs_existed_is_epoch_zero() {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use hmac::{Hmac, KeyInit, Mac};

    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(
        r#"{"sub":"u1","username":"vera","role":"viewer","tenant":"default","iat":1,"exp":99999999999}"#,
    );
    let message = format!("{header}.{payload}");
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
    mac.update(message.as_bytes());
    let token = format!(
        "{message}.{}",
        URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
    );
    assert_eq!(jwt::verify(&token, SECRET).unwrap().epoch, 0);
}

#[tokio::test]
async fn after_a_restart_the_variable_still_owns_the_existing_accounts() {
    let (backend, first) = provider().await;
    first
        .bootstrap_admin("first", "COGNIGRAPH_ADMIN_PASSWORD")
        .await
        .unwrap();
    first
        .bootstrap_host_admin("host-first", "COGNIGRAPH_HOST_ADMIN_PASSWORD")
        .await
        .unwrap();
    // A new provider over the same store is the next start of the server.
    for (password, outcome) in [
        ("first", BootstrapOutcome::Unchanged),
        ("second", BootstrapOutcome::Applied),
    ] {
        let restarted = AuthProvider::new(backend.clone()).await.unwrap();
        assert_eq!(
            restarted
                .bootstrap_admin(password, "COGNIGRAPH_ADMIN_PASSWORD")
                .await
                .unwrap(),
            outcome
        );
        restarted
            .bootstrap_host_admin("host-first", "COGNIGRAPH_HOST_ADMIN_PASSWORD")
            .await
            .unwrap();
        for (username, variable) in [
            ("admin", "COGNIGRAPH_ADMIN_PASSWORD"),
            ("host-admin", "COGNIGRAPH_HOST_ADMIN_PASSWORD"),
        ] {
            assert_eq!(
                restarted.password_managed_by(username).as_deref(),
                Some(variable),
                "{username} after a restart with {password}"
            );
        }
        let admin = restarted.verify_password("admin", password).await.unwrap();
        let refused = restarted
            .reset_password(&admin.key, "from-api")
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains("COGNIGRAPH_ADMIN_PASSWORD"), "{refused}");
    }
}

#[tokio::test]
async fn an_admin_name_held_by_another_role_is_left_alone() {
    let (_, auth) = provider().await;
    auth.create_user("admin", "viewer-password", Role::Viewer)
        .await
        .unwrap();
    assert_eq!(
        auth.bootstrap_admin("configured", "COGNIGRAPH_ADMIN_PASSWORD")
            .await
            .unwrap(),
        BootstrapOutcome::Unchanged
    );
    auth.verify_password("admin", "viewer-password")
        .await
        .unwrap();
    assert_eq!(auth.password_managed_by("admin"), None);
}
