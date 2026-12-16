//! Backend-agnostic authentication and RBAC.
//!
//! Users and API tokens are stored in the `_users` / `_tokens` collections
//! through the `GraphBackend` trait, so every backend gets auth for free.
//! Passwords are argon2-hashed; tokens are random `cg_…` strings of which
//! only the SHA-256 hash is stored.

use std::collections::HashMap;
use std::sync::Arc;

use cognigraph_core::{
    CogniGraphError, CollectionType, FieldPredicate, GraphBackend, IndexDef, IndexType,
    PredicateOp, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub mod jwt;
mod password;

pub const USERS_COLLECTION: &str = "_users";
pub const TOKENS_COLLECTION: &str = "_tokens";
/// Tenant records. Lives beside users and
/// tokens in the CONTROL store — never inside tenant data.
pub const TENANTS_COLLECTION: &str = "_tenants";
/// Tenants that may hold recoverable work (queued or running durable jobs),
/// one document per tenant name, beside the tenant records in the control
/// store. Created on first use, so a single-store deployment never has it.
pub const TENANT_WORK_COLLECTION: &str = "_tenant_work";
/// The marker document that says the tenant markers are complete. Tenant
/// names cannot contain `_`, so it never collides with a tenant.
const WORK_MARKERS_COMPLETE: &str = "_complete";
/// The implicit tenant: deployments that never create tenant records
/// behave exactly as before tenancy existed.
pub const DEFAULT_TENANT: &str = "default";

/// The default tenant's bootstrap Admin. Only an Admin may hold this name
/// in the default tenant; other tenants may use it freely.
pub const BOOTSTRAP_ADMIN: &str = "admin";

/// The bootstrap HostAdmin. Reserved in every tenant: only the HostAdmin
/// in the default tenant may hold it.
pub const BOOTSTRAP_HOST_ADMIN: &str = "host-admin";

/// The longest lifetime an API token or a session may be given: 100 years
/// of 365 days. A lifetime of 0 means a token never expires.
pub const MAX_TOKEN_TTL_SECS: u64 = 100 * 365 * 24 * 60 * 60;

/// The fewest characters a password set through the API may have. A
/// password set by a configuration variable is the operator's choice.
pub const MIN_PASSWORD_CHARS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    Admin,
    Editor,
    Viewer,
    ScriptRunner,
    /// Tenant-local M19 role that authors immutable promotion-policy drafts.
    /// It deliberately cannot approve policy or make promotion decisions.
    PolicyAuthor,
    /// Tenant-local M19 role that independently approves signed policy.
    /// It deliberately cannot author policy or make promotion decisions.
    PolicyApprover,
    /// Tenant-local M19 role that makes promotion decisions under an
    /// independently approved policy.
    Promoter,
    /// Tenant-local M20 role that attests external evaluation-artifact
    /// content. It deliberately cannot author or approve policy, decide
    /// promotions, or access tenant data.
    ArtifactAttestor,
    /// Control-store-level role: tenant lifecycle ONLY (create, suspend,
    /// delete, quotas). Deliberately has no data scopes — host-admin
    /// manages tenants, it does not read their graphs.
    HostAdmin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    DocumentsRead,
    DocumentsWrite,
    GraphRead,
    GraphWrite,
    Search,
    LuaExecute,
    Admin,
    /// Read tenant-local promotion evidence, policy, decisions, and heads.
    PromotionRead,
    /// Author immutable promotion-policy drafts.
    PolicyAuthor,
    /// Approve promotion policy independently of its author.
    PolicyApprove,
    /// Promote, reject, or roll back evaluated candidates.
    PromotionDecide,
    /// Bootstrap and operate the tenant governance trust registry.
    GovernanceTrust,
    /// Submit content-addressed attestations for external evaluation artifacts.
    ArtifactAttest,
    /// Tenant lifecycle management (host-admin only).
    TenantAdmin,
}

impl Role {
    pub fn scopes(self) -> &'static [Scope] {
        match self {
            Role::Admin => &[
                Scope::DocumentsRead,
                Scope::DocumentsWrite,
                Scope::GraphRead,
                Scope::GraphWrite,
                Scope::Search,
                Scope::LuaExecute,
                Scope::Admin,
                Scope::PromotionRead,
                Scope::GovernanceTrust,
            ],
            Role::Editor => &[
                Scope::DocumentsRead,
                Scope::DocumentsWrite,
                Scope::GraphRead,
                Scope::GraphWrite,
                Scope::Search,
                Scope::LuaExecute,
            ],
            Role::Viewer => &[Scope::DocumentsRead, Scope::GraphRead, Scope::Search],
            Role::ScriptRunner => &[
                Scope::DocumentsRead,
                Scope::GraphRead,
                Scope::Search,
                Scope::LuaExecute,
            ],
            Role::PolicyAuthor => &[Scope::PromotionRead, Scope::PolicyAuthor],
            Role::PolicyApprover => &[Scope::PromotionRead, Scope::PolicyApprove],
            Role::Promoter => &[Scope::PromotionRead, Scope::PromotionDecide],
            Role::ArtifactAttestor => &[Scope::PromotionRead, Scope::ArtifactAttest],
            Role::HostAdmin => &[Scope::TenantAdmin],
        }
    }

    pub fn grants(self, scope: Scope) -> bool {
        self.scopes().contains(&scope)
    }
}

fn default_tenant() -> String {
    DEFAULT_TENANT.to_string()
}

pub(crate) fn default_tenant_string() -> String {
    DEFAULT_TENANT.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub key: String,
    pub username: String,
    pub role: Role,
    /// The one tenant this user belongs to (v1: exactly one). Legacy
    /// user documents without the field are the implicit default
    /// tenant — back-compat is absolute.
    #[serde(default = "default_tenant")]
    pub tenant: String,
}

/// A tenant record in the control store. Quotas remain an extensible JSON
/// object; the durable-job scheduler enforces `max_active_jobs` while unknown
/// keys remain round-trippable for later governance phases.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tenant {
    pub name: String,
    /// Immutable lifecycle identity. Tenant names may be reused after
    /// deletion, so durable work must bind to this value rather than the
    /// display name alone. Legacy records deserialize with an empty value;
    /// callers derive a stable legacy identity from `created_at`.
    #[serde(default)]
    pub incarnation: String,
    pub status: TenantStatus,
    #[serde(default)]
    pub created_at: u64,
    /// Extensible quota object. `max_active_jobs` is enforced by M17; other
    /// keys are stored verbatim until their owning subsystem adopts them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quotas: Option<Value>,
    /// Set (seconds since the epoch) when a deletion begins, before any of
    /// the tenant's files move. A record carrying it is suspended, cannot be
    /// reactivated or recreated, and is finished by the next DELETE or the
    /// next start. Absent on every live tenant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleting_since: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TenantStatus {
    Active,
    Suspended,
}

/// Authentication and user management over any `GraphBackend`.
pub struct AuthProvider {
    backend: Arc<dyn GraphBackend>,
    lifecycle_lock: tokio::sync::Mutex<()>,
    /// Serialises password and session-epoch writes, which read the stored
    /// epoch before writing the next one.
    credentials_lock: tokio::sync::Mutex<()>,
    /// Usernames whose password a configuration variable owns (username to
    /// variable name), recorded by the bootstraps.
    managed: std::sync::Mutex<HashMap<String, String>>,
    /// Serialises work-marker writes.
    work_lock: tokio::sync::Mutex<()>,
    /// Tenants this provider has durably marked; skips repeated writes.
    marked: std::sync::Mutex<std::collections::HashSet<String>>,
}

/// What a bootstrap did with the configured password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootstrapOutcome {
    /// The account did not exist and was created with the password.
    Created,
    /// The stored password already verifies against the configured one.
    Unchanged,
    /// The configured password differed; it replaced the stored one and
    /// the account's sessions were revoked.
    Applied,
}

fn auth_err(message: impl Into<String>) -> CogniGraphError {
    CogniGraphError::AuthError(message.into())
}

fn hash_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    // digest 0.11 dropped LowerHex on the output array; encode manually.
    hasher
        .finalize()
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            use std::fmt::Write;
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// A tenant without a record: not found, as the routes report it, never a
/// credential failure.
fn unknown_tenant(name: &str) -> CogniGraphError {
    CogniGraphError::DocumentNotFound {
        collection: "tenants".into(),
        key: name.into(),
    }
}

fn being_deleted(name: &str) -> CogniGraphError {
    CogniGraphError::DocumentConflict(format!(
        "tenant `{name}` is being deleted; repeat DELETE /api/tenants/{name} to finish"
    ))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A freshly issued (or rotated) API token. The plaintext is shown exactly
/// once and never stored — only its SHA-256 hash is.
#[derive(Debug, Clone, Serialize)]
pub struct TokenGrant {
    /// The token record's key (used to revoke or rotate it later).
    pub key: String,
    /// The plaintext `cg_…` token.
    pub token: String,
    /// Unix seconds after which the token stops validating; `None` = never.
    pub expires_at: Option<u64>,
}

impl AuthProvider {
    pub async fn new(backend: Arc<dyn GraphBackend>) -> Result<Self> {
        backend
            .ensure_collection(USERS_COLLECTION, CollectionType::Document)
            .await?;
        backend
            .ensure_collection(TOKENS_COLLECTION, CollectionType::Document)
            .await?;
        backend
            .ensure_collection(TENANTS_COLLECTION, CollectionType::Document)
            .await?;
        // A sign-in reads the accounts of one name and a token check one
        // record, through these, instead of listing the collection.
        backend
            .ensure_index(USERS_COLLECTION, &lookup_index("username", false))
            .await?;
        backend
            .ensure_index(TOKENS_COLLECTION, &lookup_index("token_hash", true))
            .await?;
        Ok(Self {
            backend,
            lifecycle_lock: tokio::sync::Mutex::new(()),
            credentials_lock: tokio::sync::Mutex::new(()),
            managed: std::sync::Mutex::new(HashMap::new()),
            work_lock: tokio::sync::Mutex::new(()),
            marked: std::sync::Mutex::new(std::collections::HashSet::new()),
        })
    }

    /// Ensure the default tenant's `admin` user exists with the given
    /// password (bootstrap).
    ///
    /// The configuration variable named by `variable` owns the password: a
    /// value that does not verify against the stored hash replaces it and
    /// revokes the account's sessions, and the API refuses to change it
    /// while the provider runs. A user named `admin` in another tenant is a
    /// different account and is left alone; a default-tenant `admin` with
    /// another role (possible only in data written before the name was
    /// reserved) is refused as a conflict naming the variable.
    pub async fn bootstrap_admin(
        &self,
        password: &str,
        variable: &str,
    ) -> Result<BootstrapOutcome> {
        self.bootstrap(BOOTSTRAP_ADMIN, Role::Admin, password, variable)
            .await
    }

    /// Ensure the control-plane-only bootstrap HostAdmin exists. Its password
    /// is configured separately from the default tenant Admin so the two
    /// authorities do not share credentials. The variable owns the password
    /// as for [`Self::bootstrap_admin`]; changing it and restarting is the
    /// host-level reset of the `host-admin` password.
    pub async fn bootstrap_host_admin(
        &self,
        password: &str,
        variable: &str,
    ) -> Result<BootstrapOutcome> {
        self.bootstrap(BOOTSTRAP_HOST_ADMIN, Role::HostAdmin, password, variable)
            .await
    }

    async fn bootstrap(
        &self,
        username: &str,
        role: Role,
        password: &str,
        variable: &str,
    ) -> Result<BootstrapOutcome> {
        let outcome = match self.find_user(DEFAULT_TENANT, username).await? {
            None => {
                self.create_user(username, password, role).await?;
                BootstrapOutcome::Created
            }
            Some(document) => match user_from_doc(&document) {
                Some(user) if user.role == role => {
                    self.apply_bootstrap_password(&document, password).await?
                }
                found => {
                    let held = found.map_or_else(
                        || "a malformed record".to_string(),
                        |user| format!("role `{}`", role_name(user.role)),
                    );
                    return Err(CogniGraphError::DocumentConflict(format!(
                        "{variable} is set, but the bootstrap username `{username}` is held by {held} \
                         in the default tenant instead of `{}`; rename or delete that user, or unset {variable}",
                        role_name(role)
                    )));
                }
            },
        };
        self.manage(username, variable);
        Ok(outcome)
    }

    fn manage(&self, username: &str, variable: &str) {
        self.managed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(username.to_string(), variable.to_string());
    }

    /// The configuration variable that owns the password of this
    /// default-tenant user, if any. Users of other tenants are never managed.
    pub fn password_managed_by(&self, username: &str) -> Option<String> {
        self.managed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(username)
            .cloned()
    }

    fn refuse_managed(&self, document: &Value) -> Result<()> {
        let username = document.get("username").and_then(Value::as_str);
        let in_default = document.get("tenant").and_then(Value::as_str) == Some(DEFAULT_TENANT);
        match username
            .filter(|_| in_default)
            .and_then(|name| self.password_managed_by(name))
        {
            Some(variable) => Err(CogniGraphError::Forbidden(format!(
                "the password of `{}` is set by {variable}; change {variable} and restart the server",
                username.unwrap_or_default()
            ))),
            None => Ok(()),
        }
    }

    async fn apply_bootstrap_password(
        &self,
        document: &Value,
        password: &str,
    ) -> Result<BootstrapOutcome> {
        if password::matches(stored_hash(document)?, password).await? {
            return Ok(BootstrapOutcome::Unchanged);
        }
        let key = document_key(document)?;
        let _guard = self.credentials_lock.lock().await;
        self.write_password(&key, password).await?;
        Ok(BootstrapOutcome::Applied)
    }

    /// Change the caller's own password. The current password must verify;
    /// the user's sessions are revoked, API tokens are kept.
    pub async fn change_own_password(&self, key: &str, current: &str, new: &str) -> Result<()> {
        let _guard = self.credentials_lock.lock().await;
        let document = self.user_document(key).await?;
        self.refuse_managed(&document)?;
        if !password::matches(stored_hash(&document)?, current).await? {
            return Err(auth_err("the current password is not correct"));
        }
        self.write_password(key, new).await
    }

    /// Replace a user's password without the current one (Admin reset).
    /// The user's sessions are revoked, API tokens are kept.
    pub async fn reset_password(&self, key: &str, new: &str) -> Result<()> {
        let _guard = self.credentials_lock.lock().await;
        let document = self.user_document(key).await?;
        self.refuse_managed(&document)?;
        self.write_password(key, new).await
    }

    /// End every session issued to this user so far. API tokens are
    /// separate credentials and are revoked one by one.
    pub async fn revoke_sessions(&self, key: &str) -> Result<()> {
        let _guard = self.credentials_lock.lock().await;
        let document = self.user_document(key).await?;
        self.backend
            .update_document(
                USERS_COLLECTION,
                key,
                json!({ "session_epoch": session_epoch(&document) + 1 }),
            )
            .await?;
        Ok(())
    }

    async fn user_document(&self, key: &str) -> Result<Value> {
        self.backend
            .get_document(USERS_COLLECTION, key)
            .await?
            .ok_or_else(|| CogniGraphError::DocumentNotFound {
                collection: USERS_COLLECTION.into(),
                key: key.into(),
            })
    }

    /// Store a new password hash and move the session epoch past every
    /// session issued so far. Callers hold `credentials_lock`.
    async fn write_password(&self, key: &str, password: &str) -> Result<()> {
        if password.trim().is_empty() {
            return Err(CogniGraphError::ValidationError(
                "the new password must not be empty".into(),
            ));
        }
        let document = self.user_document(key).await?;
        let hash = password::hash(password).await?;
        self.backend
            .update_document(
                USERS_COLLECTION,
                key,
                json!({
                    "password_hash": hash,
                    "session_epoch": session_epoch(&document) + 1,
                }),
            )
            .await?;
        Ok(())
    }

    /// Provision the first tenant-local Admin through HostAdmin control-plane
    /// authority. The lock prevents concurrent requests from creating two
    /// initial Admins; once one exists, ordinary tenant-local user management
    /// owns all further provisioning.
    pub async fn bootstrap_tenant_admin(
        &self,
        tenant: &str,
        username: &str,
        password: &str,
    ) -> Result<User> {
        let _guard = self.lifecycle_lock.lock().await;
        self.tenant_allowed(tenant).await?;
        if self
            .list_users()
            .await?
            .iter()
            .any(|user| user.tenant == tenant && user.role == Role::Admin)
        {
            return Err(CogniGraphError::DocumentConflict(format!(
                "tenant `{tenant}` already has an Admin"
            )));
        }
        self.create_user_in_unlocked(username, password, Role::Admin, tenant)
            .await
    }

    pub async fn create_user(&self, username: &str, password: &str, role: Role) -> Result<User> {
        self.create_user_in(username, password, role, DEFAULT_TENANT)
            .await
    }

    pub async fn create_user_in(
        &self,
        username: &str,
        password: &str,
        role: Role,
        tenant: &str,
    ) -> Result<User> {
        let _guard = self.lifecycle_lock.lock().await;
        if role != Role::HostAdmin {
            self.tenant_allowed(tenant).await?;
        }
        self.create_user_in_unlocked(username, password, role, tenant)
            .await
    }

    async fn create_user_in_unlocked(
        &self,
        username: &str,
        password: &str,
        role: Role,
        tenant: &str,
    ) -> Result<User> {
        check_username(username)?;
        reserved_name(username, role, tenant)?;
        if self.find_user(tenant, username).await?.is_some() {
            return Err(CogniGraphError::DocumentConflict(format!(
                "user `{username}` already exists"
            )));
        }
        let hash = password::hash(password).await?;
        let id = self
            .backend
            .create_document(
                USERS_COLLECTION,
                json!({
                    "username": username,
                    "password_hash": hash,
                    "role": serde_json::to_value(role)?,
                    "tenant": tenant,
                }),
            )
            .await?;
        Ok(User {
            key: id.key,
            username: username.to_string(),
            role,
            tenant: tenant.to_string(),
        })
    }

    // ---- Recoverable-work markers (control store) ----

    /// Record that `tenant` may hold recoverable work. Callers mark before
    /// writing the work, so a crash leaves at most a stale marker, never a
    /// missing one.
    pub async fn mark_pending_work(&self, tenant: &str) -> Result<()> {
        if self.is_marked(tenant) {
            return Ok(());
        }
        let _guard = self.work_lock.lock().await;
        self.ensure_work_collection().await?;
        if self
            .backend
            .get_document(TENANT_WORK_COLLECTION, tenant)
            .await?
            .is_none()
        {
            self.backend
                .create_document(
                    TENANT_WORK_COLLECTION,
                    json!({ "_key": tenant, "marked_at": now_secs() }),
                )
                .await?;
        }
        self.marked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(tenant.to_string());
        Ok(())
    }

    fn is_marked(&self, tenant: &str) -> bool {
        self.marked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(tenant)
    }

    /// Remove the marker of a tenant that holds no recoverable work. Only
    /// call this while no work for the tenant can be marked or written: the
    /// server holds the lock its job admissions take.
    pub async fn clear_pending_work(&self, tenant: &str) -> Result<()> {
        let _guard = self.work_lock.lock().await;
        self.marked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(tenant);
        match self
            .backend
            .delete_document(TENANT_WORK_COLLECTION, tenant)
            .await
        {
            Ok(_) | Err(CogniGraphError::CollectionNotFound(_)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Declare the markers complete: every tenant with recoverable work is
    /// marked. Until then [`Self::pending_work`] returns `None`.
    pub async fn pending_work_complete(&self) -> Result<()> {
        let _guard = self.work_lock.lock().await;
        self.ensure_work_collection().await?;
        if self
            .backend
            .get_document(TENANT_WORK_COLLECTION, WORK_MARKERS_COMPLETE)
            .await?
            .is_none()
        {
            self.backend
                .create_document(
                    TENANT_WORK_COLLECTION,
                    json!({ "_key": WORK_MARKERS_COMPLETE, "at": now_secs() }),
                )
                .await?;
        }
        Ok(())
    }

    /// The marked tenants, or `None` when the markers are not known to be
    /// complete (never declared, as in a store written by an older version).
    pub async fn pending_work(&self) -> Result<Option<std::collections::BTreeSet<String>>> {
        let documents = match self
            .backend
            .list_documents(TENANT_WORK_COLLECTION, None, None)
            .await
        {
            Ok(documents) => documents,
            Err(CogniGraphError::CollectionNotFound(_)) => return Ok(None),
            Err(error) => return Err(error),
        };
        let keys: std::collections::BTreeSet<String> = documents
            .iter()
            .filter_map(|document| document.get("_key").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        if !keys.contains(WORK_MARKERS_COMPLETE) {
            return Ok(None);
        }
        Ok(Some(
            keys.into_iter()
                .filter(|key| key != WORK_MARKERS_COMPLETE)
                .collect(),
        ))
    }

    async fn ensure_work_collection(&self) -> Result<()> {
        self.backend
            .ensure_collection(TENANT_WORK_COLLECTION, CollectionType::Document)
            .await
    }

    // ---- Tenant lifecycle (control-store records; TenantAdmin scope) ----

    pub async fn create_tenant(&self, name: &str, quotas: Option<Value>) -> Result<Tenant> {
        let _guard = self.lifecycle_lock.lock().await;
        if name != name.to_lowercase()
            || name.is_empty()
            || name.len() > 63
            || !name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            || name.starts_with('-')
        {
            return Err(CogniGraphError::ValidationError(
                "tenant name must be 1-63 chars of [a-z0-9-], not starting with '-'".into(),
            ));
        }
        if let Some(existing) = self.get_tenant(name).await?
            && existing.deleting_since.is_some()
        {
            return Err(being_deleted(name));
        }
        let tenant = Tenant {
            name: name.to_string(),
            incarnation: if name == DEFAULT_TENANT {
                DEFAULT_TENANT.to_string()
            } else {
                Uuid::new_v4().to_string()
            },
            status: TenantStatus::Active,
            created_at: now_secs(),
            quotas,
            deleting_since: None,
        };
        let mut doc = serde_json::to_value(&tenant)?;
        doc["_key"] = json!(name);
        self.backend
            .create_document(TENANTS_COLLECTION, doc)
            .await?;
        Ok(tenant)
    }

    /// The tenant's record. A record that exists but cannot be read is an
    /// error, never `None`: the gate would otherwise admit the default
    /// tenant or call another one unknown.
    pub async fn get_tenant(&self, name: &str) -> Result<Option<Tenant>> {
        self.backend
            .get_document(TENANTS_COLLECTION, name)
            .await?
            .map(tenant_from_doc)
            .transpose()
    }

    /// Every tenant record; one that cannot be read fails the whole list
    /// rather than dropping out of it.
    pub async fn list_tenants(&self) -> Result<Vec<Tenant>> {
        self.backend
            .list_documents(TENANTS_COLLECTION, None, None)
            .await?
            .into_iter()
            .map(tenant_from_doc)
            .collect()
    }

    pub async fn set_tenant_status(&self, name: &str, status: TenantStatus) -> Result<Tenant> {
        let _guard = self.lifecycle_lock.lock().await;
        let mut tenant = self
            .get_tenant(name)
            .await?
            .ok_or_else(|| unknown_tenant(name))?;
        if tenant.deleting_since.is_some() && status == TenantStatus::Active {
            return Err(being_deleted(name));
        }
        tenant.status = status;
        self.backend
            .update_document(
                TENANTS_COLLECTION,
                name,
                json!({ "status": serde_json::to_value(status)? }),
            )
            .await?;
        Ok(tenant)
    }

    pub async fn set_tenant_quotas(&self, name: &str, quotas: Option<Value>) -> Result<Tenant> {
        let _guard = self.lifecycle_lock.lock().await;
        let mut tenant = self
            .get_tenant(name)
            .await?
            .ok_or_else(|| unknown_tenant(name))?;
        tenant.quotas = quotas.clone();
        self.backend
            .update_document(
                TENANTS_COLLECTION,
                name,
                json!({ "quotas": quotas.unwrap_or(Value::Null) }),
            )
            .await?;
        Ok(tenant)
    }

    /// Delete the tenant record AND its users (with their tokens).
    /// Leaving the users would revive their credentials the moment the
    /// name is recreated. The tenant's
    /// data store is the server's to retire — the control store knows
    /// nothing about files.
    /// Record the intent to delete `name` and suspend it, in one write,
    /// before any of its files move. Returns `None` when there is no record.
    /// A repeated call keeps the first intent.
    pub async fn begin_tenant_deletion(&self, name: &str) -> Result<Option<Tenant>> {
        let _guard = self.lifecycle_lock.lock().await;
        if name == DEFAULT_TENANT {
            return Err(CogniGraphError::ValidationError(
                "the default tenant cannot be deleted — suspend it instead".into(),
            ));
        }
        let Some(mut tenant) = self.get_tenant(name).await? else {
            return Ok(None);
        };
        tenant.status = TenantStatus::Suspended;
        let since = *tenant.deleting_since.get_or_insert_with(now_secs);
        self.backend
            .update_document(
                TENANTS_COLLECTION,
                name,
                json!({
                    "status": serde_json::to_value(TenantStatus::Suspended)?,
                    "deleting_since": since,
                }),
            )
            .await?;
        Ok(Some(tenant))
    }

    pub async fn delete_tenant(&self, name: &str) -> Result<bool> {
        let _guard = self.lifecycle_lock.lock().await;
        if name == DEFAULT_TENANT {
            return Err(CogniGraphError::ValidationError(
                "the default tenant cannot be deleted — suspend it instead".into(),
            ));
        }
        for user in self.list_users().await? {
            if user.tenant == name {
                self.remove_user(&user.key).await?;
            }
        }
        self.backend.delete_document(TENANTS_COLLECTION, name).await
    }

    /// The per-request tenant gate (middleware): the implicit default
    /// tenant is always allowed unless a record explicitly suspends it;
    /// any other tenant must have an ACTIVE record.
    pub async fn tenant_allowed(&self, tenant: &str) -> Result<()> {
        match self.get_tenant(tenant).await? {
            Some(record) if record.status == TenantStatus::Active => Ok(()),
            Some(_) => Err(CogniGraphError::Forbidden(format!(
                "tenant `{tenant}` is suspended"
            ))),
            None if tenant == DEFAULT_TENANT => Ok(()),
            None => Err(CogniGraphError::Forbidden(format!(
                "unknown tenant `{tenant}`"
            ))),
        }
    }

    /// Every user; one whose record cannot be read fails the whole list
    /// rather than dropping out of it.
    pub async fn list_users(&self) -> Result<Vec<User>> {
        let docs = self
            .backend
            .list_documents(USERS_COLLECTION, None, None)
            .await?;
        docs.iter().map(readable_user).collect()
    }

    /// Resolve a user by its stable control-store key.
    ///
    /// Privileged routes use this to revalidate JWT-embedded identity against
    /// current user state before acting. API-token authentication already does
    /// the same lookup as part of token validation.
    pub async fn get_user(&self, key: &str) -> Result<Option<User>> {
        Ok(self.session_user(key).await?.map(|(user, _)| user))
    }

    /// Resolve a user and its current session epoch in one read. Session
    /// admission refuses a JWT whose epoch is behind this one.
    pub async fn session_user(&self, key: &str) -> Result<Option<(User, u64)>> {
        self.backend
            .get_document(USERS_COLLECTION, key)
            .await?
            .map(|document| Ok((readable_user(&document)?, session_epoch(&document))))
            .transpose()
    }

    /// Delete a user and revoke their tokens. The last Admin of a tenant is
    /// kept: without one nobody could administer the tenant's users through
    /// the API. The check and the deletion share the lifecycle lock, so two
    /// Admins deleting each other at once leave one.
    pub async fn delete_user(&self, key: &str) -> Result<bool> {
        let _guard = self.lifecycle_lock.lock().await;
        if let Some(user) = self.get_user(key).await?
            && user.role == Role::Admin
            && self
                .list_users()
                .await?
                .iter()
                .filter(|other| other.tenant == user.tenant && other.role == Role::Admin)
                .count()
                <= 1
        {
            return Err(CogniGraphError::DocumentConflict(format!(
                "`{}` is the last Admin of tenant `{}`; create another Admin first",
                user.username, user.tenant
            )));
        }
        self.remove_user(key).await
    }

    /// Delete a user and their tokens without the last-Admin check (tenant
    /// deletion removes every user). Callers hold the lifecycle lock.
    async fn remove_user(&self, key: &str) -> Result<bool> {
        // Revoke the user's tokens as well.
        for token in self
            .backend
            .list_documents(TOKENS_COLLECTION, None, None)
            .await?
        {
            if token.get("user_key").and_then(Value::as_str) == Some(key)
                && let Some(token_key) = token.get("_key").and_then(Value::as_str)
            {
                self.backend
                    .delete_document(TOKENS_COLLECTION, token_key)
                    .await?;
            }
        }
        self.backend.delete_document(USERS_COLLECTION, key).await
    }

    /// Every user record with this name, in any tenant.
    async fn users_named(&self, username: &str) -> Result<Vec<Value>> {
        self.backend
            .list_documents_filtered(
                USERS_COLLECTION,
                &[equals("username", username)],
                None,
                None,
                None,
            )
            .await
    }

    /// The user with this name in this tenant. Names are unique per tenant.
    async fn find_user(&self, tenant: &str, username: &str) -> Result<Option<Value>> {
        Ok(self
            .users_named(username)
            .await?
            .into_iter()
            .find(|doc| doc.get("tenant").and_then(Value::as_str) == Some(tenant)))
    }

    pub async fn verify_password(&self, username: &str, password: &str) -> Result<User> {
        Ok(self.sign_in(username, password).await?.0)
    }

    /// Verify a username and password and return the user with the session
    /// epoch a session issued now must carry. Without a tenant, the account
    /// is the one, in any tenant, that the password opens; see
    /// [`Self::sign_in_at`].
    pub async fn sign_in(&self, username: &str, password: &str) -> Result<(User, u64)> {
        self.sign_in_at(None, username, password).await
    }

    /// Sign in to `tenant`'s account of this name or, with `None`, to the
    /// one account of this name whose password matches. When the password
    /// opens accounts in several tenants the caller must name the tenant;
    /// that answer is given only to a caller who holds the password, so a
    /// wrong password never reveals where else the name exists.
    pub async fn sign_in_at(
        &self,
        tenant: Option<&str>,
        username: &str,
        password: &str,
    ) -> Result<(User, u64)> {
        let mut opened = Vec::new();
        // An unreadable record must not lock out another tenant's account
        // of the same name; it is reported only when nothing opened.
        let mut unreadable = None;
        let mut candidates = 0;
        for doc in self.users_named(username).await? {
            let in_tenant = doc.get("tenant").and_then(Value::as_str);
            if tenant.is_some_and(|tenant| in_tenant != Some(tenant)) {
                continue;
            }
            candidates += 1;
            let verified = match stored_hash(&doc) {
                Ok(stored) => password::matches(stored, password).await,
                Err(error) => Err(error),
            };
            match verified {
                Ok(true) => opened.push(doc),
                Ok(false) => {}
                Err(error) => unreadable = Some(error),
            }
        }
        // A name with no account here costs a verification too, so the
        // answer's timing does not tell which names exist.
        if candidates == 0 {
            password::verify_nothing(password).await?;
        }
        let doc = match opened.len() {
            0 => return Err(unreadable.unwrap_or_else(|| auth_err("invalid credentials"))),
            1 => opened.remove(0),
            _ => return Err(CogniGraphError::TenantRequired),
        };
        let user = user_from_doc(&doc).ok_or_else(|| auth_err("user record is corrupt"))?;
        Ok((user, session_epoch(&doc)))
    }

    /// Create an API token for a user. `ttl_secs` of `None` or `Some(0)`
    /// means non-expiring (the policy default lives with the caller — the
    /// server resolves `COGNIGRAPH_TOKEN_TTL_SECS` before calling this).
    pub async fn create_token(
        &self,
        user_key: &str,
        name: &str,
        ttl_secs: Option<u64>,
    ) -> Result<TokenGrant> {
        self.backend
            .get_document(USERS_COLLECTION, user_key)
            .await?
            .ok_or_else(|| auth_err(format!("user `{user_key}` not found")))?;
        let plaintext = format!("cg_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let created_at = now_secs();
        let expires_at = token_expiry(created_at, ttl_secs)?;
        let id = self
            .backend
            .create_document(
                TOKENS_COLLECTION,
                json!({
                    "user_key": user_key,
                    "name": name,
                    "token_hash": hash_token(&plaintext),
                    "created_at": created_at,
                    "expires_at": expires_at,
                }),
            )
            .await?;
        Ok(TokenGrant {
            key: id.key,
            token: plaintext,
            expires_at,
        })
    }

    /// Replace a token's secret in place: same record and key, fresh
    /// plaintext and expiry window. The old plaintext stops validating the
    /// moment the update lands, so references to the token key stay valid
    /// while the credential itself is rotated.
    pub async fn rotate_token(&self, token_key: &str, ttl_secs: Option<u64>) -> Result<TokenGrant> {
        self.backend
            .get_document(TOKENS_COLLECTION, token_key)
            .await?
            .ok_or_else(|| auth_err(format!("token `{token_key}` not found")))?;
        let plaintext = format!("cg_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let created_at = now_secs();
        let expires_at = token_expiry(created_at, ttl_secs)?;
        self.backend
            .update_document(
                TOKENS_COLLECTION,
                token_key,
                json!({
                    "token_hash": hash_token(&plaintext),
                    "created_at": created_at,
                    "expires_at": expires_at,
                }),
            )
            .await?;
        Ok(TokenGrant {
            key: token_key.to_string(),
            token: plaintext,
            expires_at,
        })
    }

    pub async fn revoke_token(&self, token_key: &str) -> Result<bool> {
        self.backend
            .delete_document(TOKENS_COLLECTION, token_key)
            .await
    }

    /// Return the stable user key that owns a token record.
    ///
    /// The plaintext token and its hash are never exposed. A corrupt record is
    /// an authentication-store error rather than an apparent absence.
    pub async fn token_owner(&self, token_key: &str) -> Result<Option<String>> {
        let Some(record) = self
            .backend
            .get_document(TOKENS_COLLECTION, token_key)
            .await?
        else {
            return Ok(None);
        };
        let owner = record
            .get("user_key")
            .and_then(Value::as_str)
            .ok_or_else(|| auth_err("token record is corrupt"))?;
        Ok(Some(owner.to_string()))
    }

    /// Probe the store that holds users, tokens and tenants.
    pub async fn ping(&self) -> Result<()> {
        self.backend.ping().await
    }

    /// Resolve a bearer token to its user, or fail with an auth error.
    /// Expired tokens fail exactly like revoked ones (no oracle for
    /// attackers, and the record stays visible in `list_tokens` for audit).
    pub async fn validate_token(&self, token: &str) -> Result<User> {
        let wanted = hash_token(token);
        let record = self
            .backend
            .list_documents_filtered(
                TOKENS_COLLECTION,
                &[equals("token_hash", &wanted)],
                None,
                Some(1),
                None,
            )
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| auth_err("invalid or revoked token"))?;
        if let Some(expires_at) = record.get("expires_at").and_then(Value::as_u64)
            && now_secs() > expires_at
        {
            return Err(auth_err("invalid or revoked token"));
        }
        let user_key = record
            .get("user_key")
            .and_then(Value::as_str)
            .ok_or_else(|| auth_err("token record is corrupt"))?;
        let doc = self
            .backend
            .get_document(USERS_COLLECTION, user_key)
            .await?
            .ok_or_else(|| auth_err("token user no longer exists"))?;
        user_from_doc(&doc).ok_or_else(|| auth_err("user record is corrupt"))
    }

    pub async fn list_tokens(&self, user_key: &str) -> Result<Vec<HashMap<String, Value>>> {
        let docs = self
            .backend
            .list_documents(TOKENS_COLLECTION, None, None)
            .await?;
        Ok(docs
            .into_iter()
            .filter(|doc| doc.get("user_key").and_then(Value::as_str) == Some(user_key))
            .map(|doc| {
                // Never expose the hash.
                let expires_at = doc.get("expires_at").and_then(Value::as_u64);
                [
                    (
                        "key".to_string(),
                        doc.get("_key").cloned().unwrap_or(Value::Null),
                    ),
                    (
                        "name".to_string(),
                        doc.get("name").cloned().unwrap_or(Value::Null),
                    ),
                    (
                        "created_at".to_string(),
                        doc.get("created_at").cloned().unwrap_or(Value::Null),
                    ),
                    (
                        "expires_at".to_string(),
                        expires_at.map(Value::from).unwrap_or(Value::Null),
                    ),
                    (
                        "expired".to_string(),
                        Value::Bool(expires_at.is_some_and(|at| now_secs() > at)),
                    ),
                ]
                .into_iter()
                .collect()
            })
            .collect())
    }
}

/// Refuse a bootstrap name for an account the bootstrap would not create.
/// The answer depends on the name, role and tenant only, never on which
/// accounts exist.
/// Refuse a password shorter than [`MIN_PASSWORD_CHARS`] characters. The
/// server applies it to every password set through the API; a password set
/// by a configuration variable is not checked.
pub fn check_new_password(password: &str) -> Result<()> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(CogniGraphError::ValidationError(format!(
            "a password must have at least {MIN_PASSWORD_CHARS} characters"
        )));
    }
    Ok(())
}

/// A username is not blank and holds no control character.
fn check_username(username: &str) -> Result<()> {
    if username.trim().is_empty() || username.chars().any(char::is_control) {
        return Err(CogniGraphError::ValidationError(
            "a username must not be blank or contain control characters".into(),
        ));
    }
    Ok(())
}

/// When a token issued at `created_at` with this lifetime expires: `None`
/// for no lifetime or 0, refused above [`MAX_TOKEN_TTL_SECS`].
fn token_expiry(created_at: u64, ttl_secs: Option<u64>) -> Result<Option<u64>> {
    match ttl_secs.filter(|ttl| *ttl > 0) {
        None => Ok(None),
        Some(ttl) if ttl > MAX_TOKEN_TTL_SECS => Err(CogniGraphError::ValidationError(format!(
            "a token lifetime must be at most {MAX_TOKEN_TTL_SECS} seconds (100 years), or 0 for no expiry; got {ttl}"
        ))),
        Some(ttl) => Ok(Some(created_at.saturating_add(ttl))),
    }
}

fn reserved_name(username: &str, role: Role, tenant: &str) -> Result<()> {
    let allowed = match username {
        BOOTSTRAP_HOST_ADMIN => role == Role::HostAdmin && tenant == DEFAULT_TENANT,
        BOOTSTRAP_ADMIN if tenant == DEFAULT_TENANT => role == Role::Admin,
        _ => true,
    };
    if allowed {
        Ok(())
    } else {
        Err(CogniGraphError::DocumentConflict(format!(
            "username `{username}` is reserved for the bootstrap account; choose another name"
        )))
    }
}

/// The wire name of a role, as the API spells it.
fn role_name(role: Role) -> String {
    serde_json::to_value(role)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("{role:?}"))
}

/// The account's stored password hash. A missing hash is an error, not a
/// mismatch; so is an unparsable one, when it is verified.
fn stored_hash(doc: &Value) -> Result<&str> {
    doc.get("password_hash")
        .and_then(Value::as_str)
        .ok_or_else(|| auth_err("user record is corrupt"))
}

/// An index that answers `field == value` without a scan.
fn lookup_index(field: &str, unique: bool) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec![field.to_owned()],
        unique,
        sparse: false,
        name: Some(field.to_owned()),
    }
}

fn equals(field: &str, value: &str) -> FieldPredicate {
    FieldPredicate {
        path: vec![field.to_owned()],
        op: PredicateOp::Eq,
        value: Value::String(value.to_owned()),
    }
}

/// The user's session epoch; records written before epochs existed are 0.
fn session_epoch(doc: &Value) -> u64 {
    doc.get("session_epoch")
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

fn document_key(doc: &Value) -> Result<String> {
    doc.get("_key")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| auth_err("user record is corrupt"))
}

/// A tenant record, or an error naming the record that cannot be read.
fn tenant_from_doc(doc: Value) -> Result<Tenant> {
    let key = record_key(&doc);
    serde_json::from_value(doc).map_err(|error| unreadable("tenant", &key, error))
}

/// A user record, or an error naming the record that cannot be read.
fn readable_user(doc: &Value) -> Result<User> {
    user_from_doc(doc).ok_or_else(|| {
        unreadable(
            "user",
            &record_key(doc),
            "it lacks a readable key, username or role",
        )
    })
}

fn record_key(doc: &Value) -> String {
    doc.get("_key")
        .and_then(Value::as_str)
        .unwrap_or("(no key)")
        .to_string()
}

fn unreadable(kind: &str, key: &str, why: impl std::fmt::Display) -> CogniGraphError {
    CogniGraphError::UnreadableRecord(format!("{kind} record `{key}` in the control store: {why}"))
}

fn user_from_doc(doc: &Value) -> Option<User> {
    Some(User {
        key: doc.get("_key")?.as_str()?.to_string(),
        username: doc.get("username")?.as_str()?.to_string(),
        role: serde_json::from_value(doc.get("role")?.clone()).ok()?,
        tenant: doc
            .get("tenant")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_TENANT)
            .to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tenant_gate_and_lifecycle() {
        let backend = std::sync::Arc::new(cognigraph_native::NativeBackend::new());
        let auth = AuthProvider::new(backend).await.unwrap();

        // Implicit default tenant: always allowed with no record.
        auth.tenant_allowed(DEFAULT_TENANT).await.unwrap();
        let default_record = auth.create_tenant(DEFAULT_TENANT, None).await.unwrap();
        assert_eq!(default_record.incarnation, DEFAULT_TENANT);
        // Unknown non-default tenant: refused.
        assert!(auth.tenant_allowed("ghost").await.is_err());

        // Create, gate passes; suspend, gate refuses; reactivate.
        let first = auth.create_tenant("acme", None).await.unwrap();
        assert!(!first.incarnation.is_empty());
        assert!(auth.create_tenant("acme", None).await.is_err()); // conflict
        assert!(auth.create_tenant("Bad Name", None).await.is_err()); // charset
        auth.tenant_allowed("acme").await.unwrap();
        auth.set_tenant_status("acme", TenantStatus::Suspended)
            .await
            .unwrap();
        assert!(auth.tenant_allowed("acme").await.is_err());
        auth.set_tenant_status("acme", TenantStatus::Active)
            .await
            .unwrap();
        auth.tenant_allowed("acme").await.unwrap();

        // Users carry their tenant; legacy docs default.
        let user = auth
            .create_user_in("vera", "pw12345678", Role::Viewer, "acme")
            .await
            .unwrap();
        assert_eq!(user.tenant, "acme");
        let legacy = user_from_doc(&json!({
            "_key": "u9", "username": "old", "role": "editor"
        }))
        .unwrap();
        assert_eq!(legacy.tenant, DEFAULT_TENANT);

        assert!(auth.delete_tenant("acme").await.unwrap());
        assert!(
            auth.create_user_in("late", "pw12345678", Role::Viewer, "acme")
                .await
                .is_err()
        );
        let recreated = auth.create_tenant("acme", None).await.unwrap();
        assert_ne!(first.incarnation, recreated.incarnation);
        assert!(auth.list_users().await.unwrap().iter().all(|user| {
            user.tenant != "acme" || (user.username != "vera" && user.username != "late")
        }));
    }

    #[tokio::test]
    async fn delete_tenant_purges_its_users_and_refuses_default() {
        let backend = std::sync::Arc::new(cognigraph_native::NativeBackend::new());
        let auth = AuthProvider::new(backend).await.unwrap();
        auth.create_tenant("acme", None).await.unwrap();
        let vera = auth
            .create_user_in("vera", "pw12345678", Role::Viewer, "acme")
            .await
            .unwrap();
        let grant = auth.create_token(&vera.key, "ci", None).await.unwrap();
        auth.create_user_in("root", "pw12345678", Role::Admin, DEFAULT_TENANT)
            .await
            .unwrap();

        assert!(auth.delete_tenant("acme").await.unwrap());

        // The tenant's users and their tokens die with it — otherwise
        // recreating the name would revive the old credentials.
        let users = auth.list_users().await.unwrap();
        assert!(users.iter().all(|u| u.tenant != "acme"));
        assert!(users.iter().any(|u| u.username == "root"));
        assert!(auth.validate_token(&grant.token).await.is_err());

        // The implicit default tenant is not deletable (its gate never
        // closes, so deletion would destroy data while requests keep
        // flowing) — suspend it instead.
        assert!(auth.delete_tenant(DEFAULT_TENANT).await.is_err());
    }

    #[tokio::test]
    async fn separate_host_bootstrap_can_provision_exactly_one_initial_tenant_admin() {
        let backend = std::sync::Arc::new(cognigraph_native::NativeBackend::new());
        let auth = AuthProvider::new(backend).await.unwrap();
        auth.bootstrap_admin("tenant-secret", "COGNIGRAPH_ADMIN_PASSWORD")
            .await
            .unwrap();
        auth.bootstrap_host_admin("host-secret", "COGNIGRAPH_HOST_ADMIN_PASSWORD")
            .await
            .unwrap();
        let users = auth.list_users().await.unwrap();
        assert!(
            users
                .iter()
                .any(|user| user.username == "admin" && user.role == Role::Admin)
        );
        assert!(
            users
                .iter()
                .any(|user| user.username == "host-admin" && user.role == Role::HostAdmin)
        );

        auth.create_tenant("acme", None).await.unwrap();
        let first = auth
            .bootstrap_tenant_admin("acme", "acme-admin", "acme-secret")
            .await
            .unwrap();
        assert_eq!(first.role, Role::Admin);
        assert_eq!(first.tenant, "acme");
        assert!(
            auth.bootstrap_tenant_admin("acme", "other-admin", "other-secret")
                .await
                .is_err()
        );
        assert!(
            auth.bootstrap_tenant_admin("unknown", "ghost-admin", "ghost-secret")
                .await
                .is_err()
        );
    }

    #[test]
    fn role_scope_matrix() {
        assert!(Role::Admin.grants(Scope::Admin));
        assert!(Role::Admin.grants(Scope::PromotionRead));
        assert!(Role::Admin.grants(Scope::GovernanceTrust));
        assert!(!Role::Admin.grants(Scope::PolicyAuthor));
        assert!(!Role::Admin.grants(Scope::PolicyApprove));
        assert!(!Role::Admin.grants(Scope::PromotionDecide));
        assert!(!Role::Admin.grants(Scope::ArtifactAttest));
        assert!(Role::Editor.grants(Scope::DocumentsWrite));
        assert!(!Role::Editor.grants(Scope::Admin));
        assert!(Role::Viewer.grants(Scope::Search));
        assert!(!Role::Viewer.grants(Scope::DocumentsWrite));
        assert!(Role::ScriptRunner.grants(Scope::LuaExecute));
        assert!(!Role::ScriptRunner.grants(Scope::GraphWrite));
        assert_eq!(
            Role::PolicyAuthor.scopes(),
            &[Scope::PromotionRead, Scope::PolicyAuthor]
        );
        assert_eq!(
            Role::PolicyApprover.scopes(),
            &[Scope::PromotionRead, Scope::PolicyApprove]
        );
        assert_eq!(
            Role::Promoter.scopes(),
            &[Scope::PromotionRead, Scope::PromotionDecide]
        );
        assert_eq!(
            Role::ArtifactAttestor.scopes(),
            &[Scope::PromotionRead, Scope::ArtifactAttest]
        );
        for role in [
            Role::PolicyAuthor,
            Role::PolicyApprover,
            Role::Promoter,
            Role::ArtifactAttestor,
        ] {
            assert!(!role.grants(Scope::Admin));
            assert!(!role.grants(Scope::TenantAdmin));
            assert!(!role.grants(Scope::DocumentsRead));
            assert!(!role.grants(Scope::GraphWrite));
        }
        assert!(!Role::ArtifactAttestor.grants(Scope::PolicyAuthor));
        assert!(!Role::ArtifactAttestor.grants(Scope::PolicyApprove));
        assert!(!Role::ArtifactAttestor.grants(Scope::PromotionDecide));
        // Host-admin: tenant lifecycle ONLY — no data scopes at all.
        assert!(Role::HostAdmin.grants(Scope::TenantAdmin));
        assert!(!Role::HostAdmin.grants(Scope::DocumentsRead));
        assert!(!Role::HostAdmin.grants(Scope::Admin));
        assert!(!Role::Admin.grants(Scope::TenantAdmin));
    }

    #[test]
    fn artifact_attestor_role_and_scope_use_stable_wire_names() {
        assert_eq!(
            serde_json::to_string(&Role::ArtifactAttestor).unwrap(),
            "\"artifact-attestor\""
        );
        assert_eq!(
            serde_json::from_str::<Role>("\"artifact-attestor\"").unwrap(),
            Role::ArtifactAttestor
        );
        assert_eq!(
            serde_json::to_string(&Scope::ArtifactAttest).unwrap(),
            "\"artifact-attest\""
        );
        assert_eq!(
            serde_json::from_str::<Scope>("\"artifact-attest\"").unwrap(),
            Scope::ArtifactAttest
        );
    }

    #[tokio::test]
    async fn user_and_token_owner_lookups_are_key_bound() {
        let backend = std::sync::Arc::new(cognigraph_native::NativeBackend::new());
        let auth = AuthProvider::new(backend).await.unwrap();
        let user = auth
            .create_user("approver", "pw12345678", Role::PolicyApprover)
            .await
            .unwrap();
        let token = auth
            .create_token(&user.key, "approval", None)
            .await
            .unwrap();

        assert_eq!(
            auth.get_user(&user.key).await.unwrap().unwrap().role,
            Role::PolicyApprover
        );
        assert_eq!(
            auth.token_owner(&token.key).await.unwrap().as_deref(),
            Some(user.key.as_str())
        );
        assert!(auth.get_user("missing").await.unwrap().is_none());
        assert!(auth.token_owner("missing").await.unwrap().is_none());
    }

    #[test]
    fn token_hashing_is_stable_and_blind() {
        let a = hash_token("cg_abc");
        assert_eq!(a, hash_token("cg_abc"));
        assert_ne!(a, hash_token("cg_abd"));
        assert_eq!(a.len(), 64);
    }
}
