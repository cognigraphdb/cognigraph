//! Usernames are unique per tenant: the same name in two tenants are two
//! accounts, a create never reveals a name held in another tenant, sign-in
//! finds the account by tenant (or, without one, by the password), and the
//! bootstrap names are reserved so a start never finds them taken.

use std::sync::Arc;

use cognigraph_auth::{AuthProvider, BootstrapOutcome, DEFAULT_TENANT, Role, USERS_COLLECTION};
use cognigraph_core::{CogniGraphError, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::json;

async fn provider() -> (Arc<NativeBackend>, AuthProvider) {
    let backend = Arc::new(NativeBackend::new());
    let auth = AuthProvider::new(backend.clone()).await.unwrap();
    auth.create_tenant("acme", None).await.unwrap();
    auth.create_tenant("bravo", None).await.unwrap();
    (backend, auth)
}

/// A user record written as an older server would have, bypassing the
/// name rules the provider now applies.
async fn legacy_user(backend: &NativeBackend, username: &str, role: &str, tenant: &str) {
    backend
        .create_document(
            USERS_COLLECTION,
            json!({ "username": username, "password_hash": "x", "role": role, "tenant": tenant }),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn the_same_name_in_two_tenants_is_two_accounts() {
    let (_, auth) = provider().await;
    let acme = auth
        .create_user_in("ann", "acme-password", Role::Editor, "acme")
        .await
        .unwrap();
    let bravo = auth
        .create_user_in("ann", "bravo-password", Role::Viewer, "bravo")
        .await
        .unwrap();
    assert_ne!(acme.key, bravo.key);
    let default = auth
        .create_user("ann", "default-password", Role::Viewer)
        .await
        .unwrap();
    assert_eq!(default.tenant, DEFAULT_TENANT);

    // Within one tenant the name is still unique.
    let duplicate = auth
        .create_user_in("ann", "other", Role::Viewer, "acme")
        .await
        .unwrap_err();
    assert!(
        matches!(duplicate, CogniGraphError::DocumentConflict(_)),
        "{duplicate}"
    );
}

#[tokio::test]
async fn sign_in_with_a_tenant_finds_that_tenants_account() {
    let (_, auth) = provider().await;
    auth.create_user_in("ann", "shared", Role::Editor, "acme")
        .await
        .unwrap();
    auth.create_user_in("ann", "shared", Role::Viewer, "bravo")
        .await
        .unwrap();
    let (user, _) = auth
        .sign_in_at(Some("bravo"), "ann", "shared")
        .await
        .unwrap();
    assert_eq!((user.tenant.as_str(), user.role), ("bravo", Role::Viewer));
    let (user, _) = auth
        .sign_in_at(Some("acme"), "ann", "shared")
        .await
        .unwrap();
    assert_eq!((user.tenant.as_str(), user.role), ("acme", Role::Editor));
    // The right password for another tenant's account does not sign in here.
    assert!(
        auth.sign_in_at(Some(DEFAULT_TENANT), "ann", "shared")
            .await
            .is_err()
    );
    assert!(
        auth.sign_in_at(Some("nowhere"), "ann", "shared")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn sign_in_without_a_tenant_uses_the_account_the_password_opens() {
    let (_, auth) = provider().await;
    auth.create_user_in("ann", "acme-password", Role::Editor, "acme")
        .await
        .unwrap();
    auth.create_user_in("ann", "bravo-password", Role::Viewer, "bravo")
        .await
        .unwrap();
    let (user, _) = auth.sign_in("ann", "bravo-password").await.unwrap();
    assert_eq!(user.tenant, "bravo");
    let (user, _) = auth.sign_in("ann", "acme-password").await.unwrap();
    assert_eq!(user.tenant, "acme");
    let wrong = auth
        .sign_in("ann", "neither")
        .await
        .unwrap_err()
        .to_string();
    assert!(wrong.contains("invalid credentials"), "{wrong}");
}

#[tokio::test]
async fn one_password_opening_two_accounts_needs_the_tenant() {
    let (_, auth) = provider().await;
    auth.create_user_in("ann", "shared", Role::Editor, "acme")
        .await
        .unwrap();
    auth.create_user_in("ann", "shared", Role::Viewer, "bravo")
        .await
        .unwrap();
    let ambiguous = auth.sign_in("ann", "shared").await.unwrap_err().to_string();
    assert!(ambiguous.contains("tenant"), "{ambiguous}");
    // A wrong password still reads as ordinary bad credentials, so the
    // ambiguity is only visible to someone who holds the password.
    let wrong = auth.sign_in("ann", "nope").await.unwrap_err().to_string();
    assert!(wrong.contains("invalid credentials"), "{wrong}");
}

#[tokio::test]
async fn host_admin_is_reserved_in_every_tenant_whether_or_not_it_exists() {
    let (_, auth) = provider().await;
    for _ in 0..2 {
        for (tenant, role) in [
            ("acme", Role::Admin),
            ("acme", Role::Viewer),
            // Even the HostAdmin role holds it only in the default tenant.
            ("acme", Role::HostAdmin),
            (DEFAULT_TENANT, Role::Admin),
            (DEFAULT_TENANT, Role::Editor),
        ] {
            let refused = auth
                .create_user_in("host-admin", "password", role, tenant)
                .await
                .unwrap_err()
                .to_string();
            assert!(refused.contains("reserved"), "{tenant} {role:?}: {refused}");
        }
        // Same answer once the bootstrap account exists.
        auth.bootstrap_host_admin("host-password", "COGNIGRAPH_HOST_ADMIN_PASSWORD")
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn admin_is_reserved_for_an_admin_in_the_default_tenant_only() {
    let (_, auth) = provider().await;
    let refused = auth
        .create_user("admin", "password", Role::Viewer)
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("reserved"), "{refused}");
    // Another tenant may name its own user `admin`, with any role.
    auth.create_user_in("admin", "password", Role::Editor, "acme")
        .await
        .unwrap();
    // ... and the default bootstrap is unaffected by it.
    assert_eq!(
        auth.bootstrap_admin("configured", "COGNIGRAPH_ADMIN_PASSWORD")
            .await
            .unwrap(),
        BootstrapOutcome::Created
    );
    let (user, _) = auth
        .sign_in_at(Some(DEFAULT_TENANT), "admin", "configured")
        .await
        .unwrap();
    assert_eq!(user.role, Role::Admin);
}

#[tokio::test]
async fn the_managed_password_rule_covers_only_the_bootstrap_account() {
    let (_, auth) = provider().await;
    auth.bootstrap_admin("configured", "COGNIGRAPH_ADMIN_PASSWORD")
        .await
        .unwrap();
    let acme_admin = auth
        .create_user_in("admin", "first", Role::Admin, "acme")
        .await
        .unwrap();
    auth.reset_password(&acme_admin.key, "second")
        .await
        .unwrap();
    auth.sign_in_at(Some("acme"), "admin", "second")
        .await
        .unwrap();
}

#[tokio::test]
async fn bootstrap_admin_refuses_an_admin_name_held_by_another_role() {
    let (backend, auth) = provider().await;
    legacy_user(&backend, "admin", "viewer", DEFAULT_TENANT).await;
    let refused = auth
        .bootstrap_admin("configured", "COGNIGRAPH_ADMIN_PASSWORD")
        .await
        .unwrap_err();
    assert!(
        matches!(refused, CogniGraphError::DocumentConflict(_)),
        "{refused}"
    );
    let text = refused.to_string();
    assert!(
        text.contains("`admin`") && text.contains("viewer"),
        "{text}"
    );
    assert!(text.contains("COGNIGRAPH_ADMIN_PASSWORD"), "{text}");
}

#[tokio::test]
async fn bootstrap_host_admin_refuses_a_host_admin_name_held_by_another_role() {
    let (backend, auth) = provider().await;
    legacy_user(&backend, "host-admin", "editor", DEFAULT_TENANT).await;
    let refused = auth
        .bootstrap_host_admin("host-password", "COGNIGRAPH_HOST_ADMIN_PASSWORD")
        .await
        .unwrap_err();
    assert!(
        matches!(refused, CogniGraphError::DocumentConflict(_)),
        "{refused}"
    );
    let text = refused.to_string();
    assert!(
        text.contains("`host-admin`") && text.contains("editor"),
        "{text}"
    );
    assert!(text.contains("COGNIGRAPH_HOST_ADMIN_PASSWORD"), "{text}");
}

#[tokio::test]
async fn a_bootstrap_name_held_in_another_tenant_does_not_block_the_bootstrap() {
    let (backend, auth) = provider().await;
    // Records an older server could hold: tenant users with the bootstrap names.
    legacy_user(&backend, "host-admin", "admin", "acme").await;
    legacy_user(&backend, "admin", "viewer", "acme").await;
    assert_eq!(
        auth.bootstrap_host_admin("host-password", "COGNIGRAPH_HOST_ADMIN_PASSWORD")
            .await
            .unwrap(),
        BootstrapOutcome::Created
    );
    assert_eq!(
        auth.bootstrap_admin("configured", "COGNIGRAPH_ADMIN_PASSWORD")
            .await
            .unwrap(),
        BootstrapOutcome::Created
    );
    let (host, _) = auth.sign_in("host-admin", "host-password").await.unwrap();
    assert_eq!(host.role, Role::HostAdmin);
}

#[tokio::test]
async fn an_unreadable_record_is_reported_when_nothing_else_opens() {
    let (backend, auth) = provider().await;
    legacy_user(&backend, "zoe", "viewer", "acme").await;
    let unreadable = auth
        .sign_in("zoe", "anything")
        .await
        .unwrap_err()
        .to_string();
    assert!(unreadable.contains("stored hash invalid"), "{unreadable}");
    // A readable account of the same name in another tenant still opens.
    auth.create_user_in("zoe", "bravo-password", Role::Viewer, "bravo")
        .await
        .unwrap();
    let (user, _) = auth.sign_in("zoe", "bravo-password").await.unwrap();
    assert_eq!(user.tenant, "bravo");
}
