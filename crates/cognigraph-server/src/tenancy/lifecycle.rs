//! Tenant deletion that survives failure, and explicit adoption of store
//! files on creation.
//!
//! A deletion is recorded on the tenant record first (suspended, with
//! `deleting_since`), in one control-store write. The tenant's files then
//! move into quarantine with the database last, and only after that do the
//! record and its users go. A failure or a stop at any step leaves a fenced
//! record that the next DELETE or the next start finishes; it never leaves a
//! live store file that nothing owns.
//!
//! A store file without a record is therefore either a leftover from an
//! older version or one an operator placed to recover or migrate a tenant.
//! Creation cannot tell them apart, so it attaches such files only when the
//! request asks to adopt them.

use cognigraph_auth::{AuthProvider, DEFAULT_TENANT};
use cognigraph_core::{CogniGraphError, Result};

use super::{TenantRegistry, safe_tenant_file};
use crate::state::AppState;

/// Moves one tenant entry into quarantine. Production renames in place;
/// tests inject failures.
pub type Mover =
    Box<dyn Fn(&std::path::Path, &std::path::Path) -> std::io::Result<()> + Send + Sync>;

pub(super) fn rename_in_place() -> Mover {
    Box::new(|from, to| std::fs::rename(from, to))
}

impl TenantRegistry {
    #[cfg(test)]
    pub(crate) fn with_mover(mut self, mover: Mover) -> Self {
        self.mover = mover;
        self
    }

    /// The tenant's live entries in the data directory: text-index
    /// directories and their unfinished copies, vector sidecars and
    /// unfinished vector builds in name order, then `{tenant}.redb` last. Quarantined entries never match
    /// (tenant names cannot contain `.`). Empty without a data directory.
    pub fn live_store_files(&self, tenant: &str) -> Result<Vec<String>> {
        let database = safe_tenant_file(tenant)?;
        let Some(dir) = &self.data_dir else {
            return Ok(Vec::new());
        };
        let derivative_prefix = format!("{tenant}.");
        let mut files = Vec::new();
        let mut has_database = false;
        for entry in std::fs::read_dir(dir).map_err(super::io_err)? {
            let name = entry
                .map_err(super::io_err)?
                .file_name()
                .to_string_lossy()
                .into_owned();
            if name == database {
                has_database = true;
            } else if name.starts_with(&derivative_prefix)
                && (name.ends_with(".vectors")
                    || name.ends_with(".vectors.tmp")
                    || name.ends_with(".tantivy")
                    || name.ends_with(".tantivy.tmp"))
            {
                files.push(name);
            }
        }
        files.sort();
        if has_database {
            files.push(database);
        }
        Ok(files)
    }
}

/// The first phase of a deletion requested over HTTP, under the lifecycle
/// lock: record the intent and fence the tenant's jobs and promotions. The
/// caller then waits for a running step outside the lock and finishes with
/// `delete_tenant_durably`. Returns whether a record existed.
pub(crate) async fn begin_tenant_deletion(
    state: &AppState,
    auth: &AuthProvider,
    name: &str,
) -> Result<bool> {
    let existed = auth.begin_tenant_deletion(name).await?.is_some();
    state.jobs.fence_tenant(name).await;
    state.promotions.pause_tenant(name).await;
    Ok(existed)
}

/// Delete `name` so that a failure at any step leaves it suspended, marked
/// and finishable: intent, fence, quarantine (database last), then the
/// record and users. Process-local job and promotion state is retired on
/// every call, so a retry after a partial failure still clears it. Returns
/// whether a record existed and the quarantined entry names.
pub(crate) async fn delete_tenant_durably(
    state: &AppState,
    auth: &AuthProvider,
    name: &str,
) -> Result<(bool, Vec<String>)> {
    let existed = auth.begin_tenant_deletion(name).await?.is_some();
    // Wait until the worker has checkpointed and released this tenant. Only
    // then may the store be quarantined.
    state.jobs.pause_tenant(name).await;
    state.promotions.pause_tenant(name).await;
    let quarantined = match &state.tenant_registry {
        Some(registry) => registry.retire_store(name)?,
        None => Vec::new(),
    };
    let removed = auth.delete_tenant(name).await?;
    state.jobs.retire_tenant(name);
    state.promotions.retire_tenant(name);
    state.tenant_recovery.retire(name);
    Ok((existed || removed, quarantined))
}

/// Finish every deletion a previous process began but did not complete.
/// Runs at start-up, before durable job recovery. A tenant whose deletion
/// still fails stays suspended and marked; its outcome carries the error.
pub async fn complete_interrupted_deletions(
    state: &AppState,
) -> Result<Vec<(String, Result<Vec<String>>)>> {
    let Some(auth) = state.auth.as_deref() else {
        return Ok(Vec::new());
    };
    let _guard = state.tenant_lifecycle_lock.lock().await;
    let mut outcomes = Vec::new();
    for tenant in auth.list_tenants().await? {
        if tenant.deleting_since.is_none() {
            continue;
        }
        let outcome = delete_tenant_durably(state, auth, &tenant.name)
            .await
            .map(|(_, quarantined)| quarantined);
        outcomes.push((tenant.name, outcome));
    }
    Ok(outcomes)
}

/// Refuse to create a tenant record over store files the caller did not ask
/// to adopt, and refuse an adoption with no database to adopt. The default
/// tenant's store is always attached implicitly and is exempt.
pub(crate) fn check_store_files(
    registry: Option<&TenantRegistry>,
    name: &str,
    adopt: bool,
) -> Result<()> {
    // Invalid names are refused by tenant creation with its own message.
    let (false, Ok(database)) = (name == DEFAULT_TENANT, safe_tenant_file(name)) else {
        return Ok(());
    };
    let files = match registry {
        Some(registry) => registry.live_store_files(name)?,
        None => Vec::new(),
    };
    if adopt {
        if !files.contains(&database) {
            return Err(CogniGraphError::ValidationError(format!(
                "adopt_existing_store is set, but COGNIGRAPH_DATA_DIR holds no `{database}` for tenant `{name}`"
            )));
        }
        return Ok(());
    }
    if !files.is_empty() {
        return Err(CogniGraphError::DocumentConflict(format!(
            "tenant `{name}` has no record, but COGNIGRAPH_DATA_DIR holds its store files ({}); \
             set adopt_existing_store to attach them, or move them away first",
            files.join(", ")
        )));
    }
    Ok(())
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod tests;
