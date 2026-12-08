//! Host-level rows and the snapshot routes. A server without multi-tenancy
//! keeps its control records (users, tokens, tenant records) in its one
//! store, so a snapshot of that store would carry the host-admin's
//! credentials, and an import could write host-level rows that the user
//! routes refuse to create. The snapshot routes belong to a tenant Admin:
//! export leaves host-level rows out, and import refuses a snapshot that
//! carries one. Host-level rows are host-admin users, their API tokens,
//! tenant records and tenant work markers. A user row that would replace a
//! host-admin or take its reserved bootstrap name in the default tenant is
//! refused too. Tenant users and their tokens still round-trip; the
//! host-admin of a restored server comes from its bootstrap variable.

use std::collections::HashSet;

use cognigraph_auth::{
    AuthProvider, BOOTSTRAP_HOST_ADMIN, DEFAULT_TENANT, Role, TENANT_WORK_COLLECTION,
    TENANTS_COLLECTION, TOKENS_COLLECTION, USERS_COLLECTION,
};
use cognigraph_core::snapshot::DocumentFilter;
use cognigraph_core::{CogniGraphError, Result};
use serde_json::Value;

const HOST_ADMIN_ROLE: &str = "host-admin";

/// The host-admin users of the control store, read when a snapshot route
/// starts. Host-admins are created only by the bootstrap at startup (the
/// user routes refuse the role), so the set does not change while an
/// export runs.
pub(crate) struct HostRows {
    host_users: HashSet<String>,
}

impl HostRows {
    pub(crate) async fn read(auth: Option<&AuthProvider>) -> Result<Self> {
        let host_users = match auth {
            Some(auth) => auth
                .list_users()
                .await?
                .into_iter()
                .filter(|user| user.role == Role::HostAdmin)
                .map(|user| user.key)
                .collect(),
            None => HashSet::new(),
        };
        Ok(Self { host_users })
    }

    /// The export leaves out every host-level row.
    pub(crate) fn export_filter(&self) -> DocumentFilter {
        let host_users = self.host_users.clone();
        DocumentFilter::new(
            [
                USERS_COLLECTION,
                TOKENS_COLLECTION,
                TENANTS_COLLECTION,
                TENANT_WORK_COLLECTION,
            ],
            move |collection, key, document| match collection {
                USERS_COLLECTION => {
                    !(role(document) == Some(HOST_ADMIN_ROLE) || host_users.contains(key))
                }
                TOKENS_COLLECTION => {
                    !token_owner(document).is_some_and(|owner| host_users.contains(owner))
                }
                _ => false,
            },
        )
    }

    /// Refuse a snapshot that carries a host-level row, naming the first one.
    pub(crate) fn refuse_import(&self, snapshot: &Value) -> Result<()> {
        let Some(collections) = snapshot.get("collections").and_then(Value::as_object) else {
            return Ok(());
        };
        let documents = |name: &str| {
            collections
                .get(name)
                .and_then(|entry| entry.get("documents"))
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
        };
        for (key, document) in documents(USERS_COLLECTION) {
            let replaces_host = self.host_users.contains(key)
                || document_key(document).is_some_and(|own| self.host_users.contains(own));
            let why = if role(document) == Some(HOST_ADMIN_ROLE) {
                Some("a host-admin user".to_string())
            } else if replaces_host {
                Some("it would replace the host-admin".to_string())
            } else if reserved_name(document) {
                Some(format!(
                    "the username `{BOOTSTRAP_HOST_ADMIN}` is reserved for the host-admin in the default tenant"
                ))
            } else {
                None
            };
            if let Some(why) = why {
                return Err(refused(USERS_COLLECTION, key, &why));
            }
        }
        for (key, document) in documents(TOKENS_COLLECTION) {
            if token_owner(document).is_some_and(|owner| self.host_users.contains(owner)) {
                return Err(refused(TOKENS_COLLECTION, key, "a host-admin's token"));
            }
        }
        for name in [TENANTS_COLLECTION, TENANT_WORK_COLLECTION] {
            if let Some((key, _)) = documents(name).next() {
                return Err(refused(name, key, "a tenant record"));
            }
        }
        Ok(())
    }
}

fn role(document: &Value) -> Option<&str> {
    document.get("role").and_then(Value::as_str)
}

fn document_key(document: &Value) -> Option<&str> {
    document.get("_key").and_then(Value::as_str)
}

fn token_owner(document: &Value) -> Option<&str> {
    document.get("user_key").and_then(Value::as_str)
}

fn reserved_name(document: &Value) -> bool {
    document.get("username").and_then(Value::as_str) == Some(BOOTSTRAP_HOST_ADMIN)
        && document
            .get("tenant")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_TENANT)
            == DEFAULT_TENANT
}

fn refused(collection: &str, key: &str, why: &str) -> CogniGraphError {
    CogniGraphError::ValidationError(format!(
        "snapshot row `{collection}/{key}` is host-level ({why}); a snapshot cannot carry \
         host-admin users, their tokens or tenant records, and a restored server's host-admin \
         comes from COGNIGRAPH_HOST_ADMIN_PASSWORD"
    ))
}
