use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::Path;

use cognigraph_cache::CacheConfig;
use cognigraph_core::settings::{InvalidSettings, Settings};
use cognigraph_native::{StorageMode, VectorMode};

const DEFAULT_ARTIFACT_MAX_EVALUATION_BYTES: u64 = 1_073_741_824;
pub(crate) const DEFAULT_ARTIFACT_MAX_CUSTODY_BYTES: u64 = 2_147_483_648;

/// Exit status of a start refused for its configuration (`EX_CONFIG`), so a
/// supervisor can tell it from a crash.
const EXIT_CONFIGURATION: i32 = 78;

/// `COGNIGRAPH_EMBEDDING_PROVIDER`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbeddingProvider {
    None,
    OpenAi,
    Ollama,
    Gemini,
}

/// `COGNIGRAPH_LOG_FORMAT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Text,
    Json,
}

/// Server configuration loaded from environment variables.
pub struct Config {
    /// Server listen address
    pub listen_addr: SocketAddr,
    pub embedding_provider: EmbeddingProvider,
    /// OpenAI API key (for openai provider)
    pub openai_api_key: Option<String>,
    /// OpenAI base URL override
    pub openai_base_url: Option<String>,
    /// A separate OpenAI-compatible embedding endpoint
    /// (`COGNIGRAPH_EMBEDDING_BASE_URL`) and its key.
    pub embedding_base_url: Option<String>,
    pub embedding_api_key: Option<String>,
    /// Where the `openai` embedding provider sends requests, resolved and
    /// checked at start; `None` for other providers.
    pub(crate) openai_embedding: Option<crate::embedding_endpoint::OpenAiEmbeddingEndpoint>,
    /// Other origins a browser may call the API from.
    pub cors_allowed_origins: crate::cors::CorsOrigins,
    /// Embedding model name override
    pub embedding_model: Option<String>,
    /// Ollama base URL override
    pub ollama_base_url: Option<String>,
    /// How long one embedding request may take, in seconds (1 to 3600).
    pub embedding_timeout_secs: u64,
    /// Whether the embedding provider marks queries and documents the way its
    /// model expects (`COGNIGRAPH_EMBEDDING_INPUT_HINTS`, off by default).
    pub embedding_input_hints: bool,
    /// The vector size requested from the embedding model
    /// (`COGNIGRAPH_EMBEDDING_DIMENSIONS`); unset, the model's own size.
    pub embedding_dimensions: Option<usize>,
    /// Failed sign-ins of one account from one address before the next is
    /// refused for a while; 0 switches the throttle off.
    pub login_failure_limit: usize,
    pub gemini_api_key: Option<String>,
    /// Gemini on Vertex AI (`COGNIGRAPH_GEMINI_VERTEX_PROJECT` and
    /// `_LOCATION`), authenticated with Application Default Credentials.
    pub gemini_vertex: Option<cognigraph_embeddings::vertex::VertexSettings>,
    /// The semantic query cache (`COGNIGRAPH_QUERY_CACHE_*`), checked
    /// whether or not it is enabled.
    pub query_cache: CacheConfig,
    /// Storage path for the native backend; in-memory when unset.
    pub native_path: Option<String>,
    /// Multi-tenant data directory: when
    /// set, each tenant gets its own store at `<dir>/<tenant>.redb` and
    /// the control store (auth + tenant records) lives at
    /// `<dir>/_control.redb`. Mutually exclusive with the single-store
    /// COGNIGRAPH_NATIVE_PATH.
    pub data_dir: Option<String>,
    /// Embedded (default) or sidecar — see docs/architecture/native-storage.md.
    pub vector_mode: VectorMode,
    /// Resident (default) or paged — see docs/architecture/native-storage.md.
    pub storage_mode: StorageMode,
    /// Paged-mode document cache bound in bytes. With COGNIGRAPH_DATA_DIR it
    /// is the budget for all open tenant stores together.
    pub cache_bytes: usize,
    /// redb page-cache bound in bytes; with COGNIGRAPH_DATA_DIR, the budget
    /// for all open tenant stores together.
    pub page_cache_bytes: usize,
    /// Most tenant stores open at once (COGNIGRAPH_DATA_DIR, Enterprise).
    #[cfg_attr(not(feature = "enterprise"), allow(dead_code))]
    pub max_open_tenant_stores: usize,
    /// Close a tenant store nothing has used for this long; 0 = never.
    #[cfg_attr(not(feature = "enterprise"), allow(dead_code))]
    pub tenant_store_idle_secs: u64,
    /// Enables the read-write CGQL endpoint (POST /api/query).
    pub cgql_mutations_enabled: bool,
    /// Bearer-token auth + RBAC; open access when false.
    pub auth_enabled: bool,
    /// Bootstrap password for the admin user (used once, at startup).
    pub admin_password: Option<String>,
    /// Separate bootstrap password for the control-plane HostAdmin user.
    pub host_admin_password: Option<String>,
    /// Enables JWT sessions (POST /api/auth/login) when set.
    pub jwt_secret: Option<String>,
    pub jwt_ttl_secs: u64,
    /// Default TTL for newly issued API tokens (0 = non-expiring).
    /// Per-request `expires_in_secs` overrides it either way.
    pub token_ttl_secs: u64,
    /// Base64url (without padding) Ed25519 public key for the host governance
    /// root. M19 signing-key certificates are accepted only when they chain to
    /// this out-of-store trust anchor. The corresponding private key must never
    /// be supplied to the server.
    pub governance_root_public_key: Option<String>,
    /// Let snapshot import introduce unsigned M18 promotion evidence and
    /// decisions that the store does not hold. For a disaster restore of
    /// pre-M19 history only; off by default.
    #[cfg(feature = "enterprise")]
    pub allow_legacy_promotion_import: bool,
    /// External artifact consumption source: "disabled" (default) or
    /// "local-cas". Artifact bytes are never fetched from signed locations.
    pub artifact_source: String,
    /// Absolute operator-managed, read-only local CAS root. Required only when
    /// `artifact_source` is `local-cas`.
    pub artifact_cas_root: Option<String>,
    /// Maximum total artifact bytes verified by one evaluation.
    pub artifact_max_evaluation_bytes: u64,
    /// Maximum unique artifact bytes admitted to one M24 recovery plan.
    pub artifact_max_custody_bytes: u64,
    /// Chunks committed per durable construction checkpoint.
    #[cfg(feature = "enterprise")]
    pub job_ingest_batch_size: usize,
    /// Documents per durable checkpoint of the model-bound job kinds
    /// (`construct.draft`, `sideviews.generate`).
    #[cfg(feature = "enterprise")]
    pub job_model_batch_size: usize,
    /// Seconds tenant suspension and deletion wait for a running job step.
    #[cfg(feature = "enterprise")]
    pub tenant_drain_timeout_secs: u64,
    /// Maximum number of nonterminal durable jobs across all tenants.
    #[cfg(feature = "enterprise")]
    pub job_max_active_total: usize,
    /// Host ceiling for nonterminal durable jobs in one tenant incarnation.
    #[cfg(feature = "enterprise")]
    pub job_max_active_per_tenant: usize,
    /// Age after which terminal durable jobs become eligible for archival.
    #[cfg(feature = "enterprise")]
    pub job_retention_secs: u64,
    /// Maximum terminal jobs processed by one archival request.
    #[cfg(feature = "enterprise")]
    pub job_archive_batch_size: usize,
    /// Per-query CGQL source-row cap (0 = unlimited).
    pub cgql_max_source_rows: u64,
    /// Per-query CGQL wall-clock budget in ms (0 = unlimited). Unset, it
    /// follows the whole-request timeout.
    pub cgql_time_budget_ms: u64,
    /// Per-query cap on rows produced by FOR and read by COLLECT and SORT
    /// (0 = unlimited).
    pub cgql_max_intermediate_rows: u64,
    /// Per-query cap on the memory a query builds and keeps, in bytes
    /// (0 = unlimited).
    pub cgql_max_memory_bytes: u64,
    /// CGQL queries and Lua scripts that may execute at once; unset, the
    /// number of CPUs.
    pub cgql_max_concurrent_queries: usize,
    /// Instructions one Lua script may run (0 = unlimited).
    pub lua_instruction_limit: u64,
    /// Per-IP requests per minute; 0 disables rate limiting.
    pub rate_limit_per_minute: u32,
    /// Whole-request timeout in seconds.
    pub request_timeout_secs: u64,
    /// Seconds a connection has to deliver a complete request head (its
    /// first, and on HTTP/1 each later one) before it is closed.
    pub header_read_timeout_secs: u64,
    /// Open client connections at most; further clients wait to be accepted.
    pub max_connections: usize,
    /// Seconds shutdown waits for in-flight requests and job checkpoints.
    pub shutdown_timeout_secs: u64,
    pub log_format: LogFormat,
    /// Directory with the built console UI (ui/dist). When set, the
    /// server serves it with an SPA fallback: real files win, any other
    /// non-API path answers index.html so the console's path URLs
    /// deep-link. Unset = API-only server.
    pub ui_dist: Option<String>,
}

impl Config {
    /// Load configuration from environment variables with sensible defaults.
    ///
    /// Naming: every CogniGraph-owned knob is
    /// `COGNIGRAPH_*`; only ecosystem-standard third-party names stay bare
    /// (`OPENAI_API_KEY`, `GEMINI_API_KEY`, `OLLAMA_BASE_URL`,
    /// `RUST_LOG`). Legacy unprefixed names are NOT read — `warn_legacy_env`
    /// flags them at startup so a stale .env fails loudly, not silently.
    ///
    /// A value that is not recognised is an error naming its variable, never
    /// the default.
    pub fn from_env() -> Result<Self, InvalidSettings> {
        warn_legacy_env();
        let names: Vec<String> = std::env::vars_os()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        Self::load(&names, |name| std::env::var_os(name))
    }

    /// Read every setting through `lookup`, then refuse the names in
    /// `names` that no CogniGraph program reads and the settings that
    /// cannot take effect in the configured mode. One start reports all of
    /// them.
    pub(crate) fn load(
        names: &[String],
        lookup: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self, InvalidSettings> {
        let mut problems = names::unknown(names);
        match Self::from_settings(Settings::new(&lookup)) {
            Ok(config) => {
                let set = |name: &str| lookup(name).is_some_and(|value| !value.is_empty());
                problems.extend(config.inapplicable(&set));
                if problems.is_empty() {
                    Ok(config)
                } else {
                    Err(InvalidSettings(problems))
                }
            }
            Err(InvalidSettings(errors)) => {
                problems.extend(errors);
                Err(InvalidSettings(problems))
            }
        }
    }

    pub(crate) fn from_settings(mut s: Settings<'_>) -> Result<Self, InvalidSettings> {
        let host = s
            .text("COGNIGRAPH_HOST")
            .unwrap_or_else(|| "0.0.0.0".into());
        let port: u16 = s.whole("COGNIGRAPH_PORT", 3000, 0);
        let listen_addr = format!("{host}:{port}").parse().unwrap_or_else(|_| {
            s.reject(
                "COGNIGRAPH_HOST",
                "must be an IP address, an IPv6 one in square brackets",
            );
            SocketAddr::from(([0, 0, 0, 0], port))
        });
        // A timeout of zero would answer 408 to every request.
        let request_timeout_secs: u64 = s.whole("COGNIGRAPH_REQUEST_TIMEOUT_SECS", 30, 1);

        let mut config = Self {
            listen_addr,
            embedding_provider: s.choice(
                "COGNIGRAPH_EMBEDDING_PROVIDER",
                EmbeddingProvider::None,
                &[
                    ("none", EmbeddingProvider::None),
                    ("openai", EmbeddingProvider::OpenAi),
                    ("ollama", EmbeddingProvider::Ollama),
                    ("gemini", EmbeddingProvider::Gemini),
                ],
            ),
            openai_api_key: s.text("OPENAI_API_KEY"),
            openai_base_url: s.text("OPENAI_BASE_URL"),
            embedding_base_url: s.text("COGNIGRAPH_EMBEDDING_BASE_URL"),
            embedding_api_key: s.text("COGNIGRAPH_EMBEDDING_API_KEY"),
            openai_embedding: None,
            cors_allowed_origins: Default::default(),
            embedding_model: s.text("COGNIGRAPH_EMBEDDING_MODEL"),
            ollama_base_url: s.text("OLLAMA_BASE_URL"),
            embedding_timeout_secs: embedding_timeout_secs(&mut s),
            embedding_input_hints: s.flag("COGNIGRAPH_EMBEDDING_INPUT_HINTS", false),
            embedding_dimensions: s.optional_whole("COGNIGRAPH_EMBEDDING_DIMENSIONS", 1),
            login_failure_limit: s.whole(
                "COGNIGRAPH_LOGIN_FAILURE_LIMIT",
                crate::login_throttle::PER_ACCOUNT_AND_SOURCE,
                0,
            ),
            gemini_api_key: s.text("GEMINI_API_KEY"),
            gemini_vertex: None,
            query_cache: CacheConfig::from_settings(&mut s),
            native_path: s.text("COGNIGRAPH_NATIVE_PATH"),
            data_dir: s.text("COGNIGRAPH_DATA_DIR"),
            vector_mode: s.choice(
                "COGNIGRAPH_VECTOR_MODE",
                VectorMode::Embedded,
                &[
                    ("embedded", VectorMode::Embedded),
                    ("sidecar", VectorMode::Sidecar),
                ],
            ),
            storage_mode: s.choice(
                "COGNIGRAPH_STORAGE_MODE",
                StorageMode::Resident,
                &[
                    ("resident", StorageMode::Resident),
                    ("paged", StorageMode::Paged),
                ],
            ),
            cache_bytes: s.whole("COGNIGRAPH_CACHE_BYTES", 268_435_456, 0),
            page_cache_bytes: s.whole("COGNIGRAPH_PAGE_CACHE_BYTES", 1_073_741_824, 0),
            max_open_tenant_stores: s.whole("COGNIGRAPH_MAX_OPEN_TENANT_STORES", 64, 1),
            tenant_store_idle_secs: s.whole("COGNIGRAPH_TENANT_STORE_IDLE_SECS", 300, 0),
            cgql_mutations_enabled: s.flag("COGNIGRAPH_CGQL_MUTATIONS_ENABLED", false),
            auth_enabled: s.flag("COGNIGRAPH_AUTH_ENABLED", false),
            admin_password: secret(&mut s, "COGNIGRAPH_ADMIN_PASSWORD", 1),
            host_admin_password: secret(&mut s, "COGNIGRAPH_HOST_ADMIN_PASSWORD", 1),
            jwt_secret: secret(&mut s, "COGNIGRAPH_JWT_SECRET", MIN_JWT_SECRET_BYTES),
            // A session that lasts zero seconds is expired when it is issued.
            jwt_ttl_secs: lifetime(&mut s, "COGNIGRAPH_JWT_TTL_SECS", 3600, 1),
            token_ttl_secs: lifetime(&mut s, "COGNIGRAPH_TOKEN_TTL_SECS", 0, 0),
            governance_root_public_key: s.text("COGNIGRAPH_GOVERNANCE_ROOT_PUBLIC_KEY"),
            #[cfg(feature = "enterprise")]
            allow_legacy_promotion_import: s
                .flag("COGNIGRAPH_ALLOW_LEGACY_PROMOTION_IMPORT", false),
            artifact_source: s
                .choice(
                    "COGNIGRAPH_ARTIFACT_SOURCE",
                    "disabled",
                    &[("disabled", "disabled"), ("local-cas", "local-cas")],
                )
                .to_owned(),
            artifact_cas_root: s.text("COGNIGRAPH_ARTIFACT_CAS_ROOT"),
            artifact_max_evaluation_bytes: s.whole(
                "COGNIGRAPH_ARTIFACT_MAX_EVALUATION_BYTES",
                DEFAULT_ARTIFACT_MAX_EVALUATION_BYTES,
                1,
            ),
            artifact_max_custody_bytes: s.whole(
                "COGNIGRAPH_ARTIFACT_MAX_CUSTODY_BYTES",
                DEFAULT_ARTIFACT_MAX_CUSTODY_BYTES,
                1,
            ),
            // The job manager raises a zero to one; refuse it here so the
            // setting never means something other than what was written.
            #[cfg(feature = "enterprise")]
            job_ingest_batch_size: s.whole("COGNIGRAPH_JOB_INGEST_BATCH_SIZE", 25, 1),
            #[cfg(feature = "enterprise")]
            job_model_batch_size: s.whole("COGNIGRAPH_JOB_MODEL_BATCH_SIZE", 1, 1),
            #[cfg(feature = "enterprise")]
            tenant_drain_timeout_secs: s.whole("COGNIGRAPH_TENANT_DRAIN_TIMEOUT_SECS", 30, 1),
            #[cfg(feature = "enterprise")]
            job_max_active_total: s.whole("COGNIGRAPH_JOB_MAX_ACTIVE_TOTAL", 1_000, 1),
            #[cfg(feature = "enterprise")]
            job_max_active_per_tenant: s.whole("COGNIGRAPH_JOB_MAX_ACTIVE_PER_TENANT", 100, 1),
            #[cfg(feature = "enterprise")]
            job_retention_secs: s.whole("COGNIGRAPH_JOB_RETENTION_SECS", 2_592_000, 0),
            #[cfg(feature = "enterprise")]
            job_archive_batch_size: s.whole("COGNIGRAPH_JOB_ARCHIVE_BATCH_SIZE", 100, 1),
            cgql_max_source_rows: s.whole("COGNIGRAPH_CGQL_MAX_SOURCE_ROWS", 0, 0),
            cgql_time_budget_ms: s
                .optional_whole("COGNIGRAPH_CGQL_TIME_BUDGET_MS", 0)
                .unwrap_or_else(|| default_cgql_time_budget_ms(request_timeout_secs)),
            cgql_max_intermediate_rows: s.whole(
                "COGNIGRAPH_CGQL_MAX_INTERMEDIATE_ROWS",
                cognigraph_query::DEFAULT_MAX_INTERMEDIATE_ROWS,
                0,
            ),
            cgql_max_memory_bytes: s.whole(
                "COGNIGRAPH_CGQL_MAX_MEMORY_BYTES",
                cognigraph_query::DEFAULT_MAX_MEMORY_BYTES,
                0,
            ),
            // There is no unlimited, so zero is refused, not read as one.
            cgql_max_concurrent_queries: s
                .optional_whole("COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES", 1)
                .unwrap_or_else(crate::cgql_runner::default_concurrency),
            lua_instruction_limit: s.whole(
                "COGNIGRAPH_LUA_INSTRUCTION_LIMIT",
                cognigraph_lua::DEFAULT_INSTRUCTION_LIMIT,
                0,
            ),
            rate_limit_per_minute: s.whole("COGNIGRAPH_RATE_LIMIT_PER_MINUTE", 0, 0),
            request_timeout_secs,
            header_read_timeout_secs: s.whole("COGNIGRAPH_HEADER_READ_TIMEOUT_SECS", 30, 1),
            max_connections: s.whole("COGNIGRAPH_MAX_CONNECTIONS", 4096, 1),
            shutdown_timeout_secs: s.whole("COGNIGRAPH_SHUTDOWN_TIMEOUT_SECS", 25, 1),
            log_format: s.choice(
                "COGNIGRAPH_LOG_FORMAT",
                LogFormat::Text,
                &[("text", LogFormat::Text), ("json", LogFormat::Json)],
            ),
            ui_dist: s.text("COGNIGRAPH_UI_DIST"),
        };
        if let Some(base) = config.openai_base_url.take() {
            match crate::embedding_endpoint::openai_base_url(&base) {
                Ok(base) => config.openai_base_url = Some(base),
                Err(error) => s.reject(&error.name, error.problem),
            }
        }
        match crate::embedding_endpoint::openai_embedding_endpoint(
            &crate::embedding_endpoint::EndpointSettings {
                provider: config.embedding_provider,
                embedding_base_url: config.embedding_base_url.as_deref(),
                embedding_api_key: config.embedding_api_key.as_deref(),
                openai_base_url: config.openai_base_url.as_deref(),
                openai_api_key: config.openai_api_key.as_deref(),
            },
        ) {
            Ok(endpoint) => config.openai_embedding = endpoint,
            Err(error) => s.reject(&error.name, error.problem),
        }
        gemini_vertex(&mut s, &mut config);
        // Ollama's embedding API takes no output size; the other providers
        // send it, and an unconfigured provider checks it like its other settings.
        if config.embedding_dimensions.is_some()
            && config.embedding_provider == EmbeddingProvider::Ollama
        {
            s.reject(
                "COGNIGRAPH_EMBEDDING_DIMENSIONS",
                "cannot be honoured by the ollama embedding provider; use openai \
                 (including an OpenAI-compatible endpoint) or gemini",
            );
        }
        match crate::cors::parse(s.text(crate::cors::SETTING).as_deref()) {
            Ok(origins) => config.cors_allowed_origins = origins,
            Err(problem) => s.reject(crate::cors::SETTING, problem),
        }
        s.finish()?;
        Ok(config)
    }

    /// Reject bootstrap settings that would create credentials with no
    /// reachable authentication path. Bootstrap passwords are consumed only
    /// by the password-to-JWT login flow; without a JWT secret, those users
    /// cannot obtain a bearer credential.
    pub fn validate(&self) -> Result<(), String> {
        #[cfg(not(feature = "enterprise"))]
        if self.data_dir.is_some()
            || self.governance_root_public_key.is_some()
            || self.artifact_source != "disabled"
            || self.artifact_cas_root.is_some()
        {
            return Err("enterprise_feature_required: multi-tenancy, governance and artifact consumption require an Enterprise build".into());
        }
        validate_bootstrap_access(
            self.auth_enabled,
            self.admin_password.is_some() || self.host_admin_password.is_some(),
            self.jwt_secret.is_some(),
        )?;
        validate_artifact_config(
            &self.artifact_source,
            self.artifact_cas_root.as_deref(),
            self.artifact_max_evaluation_bytes,
            self.artifact_max_custody_bytes,
        )
    }
}

/// One open tenant store's share of the process-wide cache budgets.
#[cfg_attr(not(feature = "enterprise"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TenantStoreShare {
    pub document_cache_bytes: usize,
    pub page_cache_bytes: usize,
    pub query_cache_entries: usize,
    pub query_cache_bytes: usize,
}

#[cfg_attr(not(feature = "enterprise"), allow(dead_code))]
impl Config {
    /// Each of at most `max_open_tenant_stores` stores gets an equal share,
    /// so the open stores together stay within each budget (a query cache
    /// keeps at least one entry and a budget of at least one byte).
    pub fn tenant_store_share(&self) -> TenantStoreShare {
        let stores = self.max_open_tenant_stores.max(1);
        TenantStoreShare {
            document_cache_bytes: self.cache_bytes / stores,
            page_cache_bytes: self.page_cache_bytes / stores,
            query_cache_entries: (self.query_cache.max_entries / stores).max(1),
            query_cache_bytes: (self.query_cache.max_bytes / stores).max(1),
        }
    }
}

fn validate_artifact_config(
    source: &str,
    cas_root: Option<&str>,
    max_evaluation_bytes: u64,
    max_custody_bytes: u64,
) -> Result<(), String> {
    if max_evaluation_bytes == 0 {
        return Err("COGNIGRAPH_ARTIFACT_MAX_EVALUATION_BYTES must be positive".into());
    }
    if max_custody_bytes == 0 {
        return Err("COGNIGRAPH_ARTIFACT_MAX_CUSTODY_BYTES must be positive".into());
    }
    match source {
        "disabled" => Ok(()),
        "local-cas" => {
            let root = cas_root.ok_or_else(|| {
                "COGNIGRAPH_ARTIFACT_CAS_ROOT is required when COGNIGRAPH_ARTIFACT_SOURCE=local-cas"
                    .to_string()
            })?;
            if !Path::new(root).is_absolute() {
                return Err(
                    "COGNIGRAPH_ARTIFACT_CAS_ROOT must be absolute when COGNIGRAPH_ARTIFACT_SOURCE=local-cas"
                        .into(),
                );
            }
            Ok(())
        }
        other => Err(format!(
            "COGNIGRAPH_ARTIFACT_SOURCE must be `disabled` or `local-cas`, got `{other}`"
        )),
    }
}

/// The HS256 key signs every session, so it is at least as long as the
/// hash it keys.
pub(crate) const MIN_JWT_SECRET_BYTES: usize = 32;

/// Values `.env.example` once shipped for the secrets. A server that finds
/// one was configured by copying the example, and its key is public.
const PUBLISHED_PLACEHOLDERS: [&str; 3] = [
    "change-me",
    "use-a-different-secret",
    "replace-with-at-least-32-random-bytes",
];

/// A secret setting: refused when it is a published placeholder or shorter
/// than `min_bytes`. The refusal never shows the value.
fn secret(s: &mut Settings, name: &str, min_bytes: usize) -> Option<String> {
    let value = s.text(name)?;
    if PUBLISHED_PLACEHOLDERS.contains(&value.as_str()) {
        s.reject(
            name,
            "is a placeholder published in .env.example; set a secret of your own",
        );
        return None;
    }
    if value.len() < min_bytes {
        s.reject(
            name,
            format!("must be at least {min_bytes} bytes, got {}", value.len()),
        );
        return None;
    }
    Some(value)
}

/// A session or token lifetime: a whole number of at least `min` and at
/// most `MAX_TOKEN_TTL_SECS`, so an expiry cannot overflow.
fn lifetime(s: &mut Settings, name: &str, default: u64, min: u64) -> u64 {
    let value = s.whole(name, default, min);
    if value > cognigraph_auth::MAX_TOKEN_TTL_SECS {
        s.reject(
            name,
            format!(
                "must be at most {} (100 years), got {value}",
                cognigraph_auth::MAX_TOKEN_TTL_SECS
            ),
        );
        return default;
    }
    value
}

fn validate_bootstrap_access(
    auth_enabled: bool,
    bootstrap_password_configured: bool,
    jwt_secret_configured: bool,
) -> Result<(), String> {
    if bootstrap_password_configured && !auth_enabled {
        return Err(
            "COGNIGRAPH_AUTH_ENABLED=true is required when a bootstrap password is configured"
                .into(),
        );
    }
    if bootstrap_password_configured && !jwt_secret_configured {
        return Err(
            "COGNIGRAPH_JWT_SECRET is required when COGNIGRAPH_ADMIN_PASSWORD or COGNIGRAPH_HOST_ADMIN_PASSWORD is configured"
                .into(),
        );
    }
    Ok(())
}

/// Pre-2.0 unprefixed names and their replacements. Set-but-ignored config
/// is the worst failure mode (auth silently off, budgets silently absent),
/// so each one found gets a loud stderr warning. eprintln! because this
/// runs before the tracing subscriber exists.
fn warn_legacy_env() {
    const RENAMED: &[(&str, &str)] = &[
        ("AUTH_ENABLED", "COGNIGRAPH_AUTH_ENABLED"),
        ("JWT_SECRET", "COGNIGRAPH_JWT_SECRET"),
        ("JWT_TTL_SECS", "COGNIGRAPH_JWT_TTL_SECS"),
        ("CACHE_ENABLED", "COGNIGRAPH_QUERY_CACHE_ENABLED"),
        ("CACHE_TTL_SECS", "COGNIGRAPH_QUERY_CACHE_TTL_SECS"),
        ("CACHE_MAX_ENTRIES", "COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES"),
        (
            "CACHE_SIMILARITY_FLOOR",
            "COGNIGRAPH_QUERY_CACHE_SIMILARITY_FLOOR",
        ),
        (
            "CACHE_STRONG_THRESHOLD",
            "COGNIGRAPH_QUERY_CACHE_STRONG_THRESHOLD",
        ),
        ("CACHE_BACKEND", "COGNIGRAPH_QUERY_CACHE_BACKEND"),
        (
            "CGQL_MUTATIONS_ENABLED",
            "COGNIGRAPH_CGQL_MUTATIONS_ENABLED",
        ),
        ("CGQL_MAX_SOURCE_ROWS", "COGNIGRAPH_CGQL_MAX_SOURCE_ROWS"),
        ("CGQL_TIME_BUDGET_MS", "COGNIGRAPH_CGQL_TIME_BUDGET_MS"),
        ("LUA_INSTRUCTION_LIMIT", "COGNIGRAPH_LUA_INSTRUCTION_LIMIT"),
        ("RATE_LIMIT_PER_MINUTE", "COGNIGRAPH_RATE_LIMIT_PER_MINUTE"),
        ("REQUEST_TIMEOUT_SECS", "COGNIGRAPH_REQUEST_TIMEOUT_SECS"),
        ("LOG_FORMAT", "COGNIGRAPH_LOG_FORMAT"),
        ("EMBEDDING_PROVIDER", "COGNIGRAPH_EMBEDDING_PROVIDER"),
        ("EMBEDDING_MODEL", "COGNIGRAPH_EMBEDDING_MODEL"),
    ];
    for (old, new) in RENAMED {
        if std::env::var(old).is_ok() {
            eprintln!("WARNING: {old} is set but IGNORED since 2.0 — use {new}");
        }
    }
}

impl Config {
    /// The execution budget every HTTP and Lua CGQL query runs under.
    pub fn cgql_budget(&self) -> cognigraph_query::ExecutionBudget {
        let limit = |value: u64| (value > 0).then_some(value);
        cognigraph_query::ExecutionBudget {
            max_source_rows: limit(self.cgql_max_source_rows),
            time_budget_ms: limit(self.cgql_time_budget_ms),
            max_intermediate_rows: limit(self.cgql_max_intermediate_rows),
            max_memory_bytes: limit(self.cgql_max_memory_bytes),
        }
    }
}

/// The CGQL time budget when none is set: nine tenths of the whole-request
/// timeout. The request timeout cancels a query that is still running,
/// but answers 408 with no body; the margin lets the query's own
/// typed refusal arrive first.
fn default_cgql_time_budget_ms(request_timeout_secs: u64) -> u64 {
    request_timeout_secs.saturating_mul(900)
}

/// Report a refused configuration on stderr and stop. `eprintln!` because
/// the log format is itself a setting, so no subscriber exists yet.
pub(crate) fn refuse(problems: &str) -> ! {
    eprintln!("Invalid CogniGraph configuration; the server did not start:");
    for line in problems.lines() {
        eprintln!("  {line}");
    }
    std::process::exit(EXIT_CONFIGURATION)
}

/// Vertex AI mode for Gemini, refused with an API key or a base URL, and the
/// credentials the `gemini` embedding provider needs either way.
fn gemini_vertex(s: &mut Settings<'_>, config: &mut Config) {
    use cognigraph_embeddings::vertex::{LOCATION, PROJECT, VertexSettings};
    let values: Vec<(&str, Option<String>)> = vec![
        (PROJECT, s.text(PROJECT)),
        (LOCATION, s.text(LOCATION)),
        ("GEMINI_BASE_URL", s.text("GEMINI_BASE_URL")),
        ("GEMINI_API_KEY", config.gemini_api_key.clone()),
    ];
    let lookup = |name: &str| {
        values
            .iter()
            .find(|(key, _)| *key == name)
            .and_then(|(_, value)| value.clone())
    };
    match VertexSettings::read(lookup) {
        Ok(settings) => config.gemini_vertex = settings,
        Err(problems) => {
            for problem in problems {
                s.reject(problem.name, problem.problem);
            }
            return;
        }
    }
    if config.embedding_provider == EmbeddingProvider::Gemini
        && config.gemini_api_key.is_none()
        && config.gemini_vertex.is_none()
    {
        s.reject(
            "GEMINI_API_KEY",
            format!(
                "is required by COGNIGRAPH_EMBEDDING_PROVIDER=gemini, unless {PROJECT} \
                 selects Vertex AI with Application Default Credentials"
            ),
        );
    }
}

/// `COGNIGRAPH_EMBEDDING_TIMEOUT_SECS`, from 1 second to 1 hour.
fn embedding_timeout_secs(s: &mut Settings<'_>) -> u64 {
    const NAME: &str = "COGNIGRAPH_EMBEDDING_TIMEOUT_SECS";
    let default = cognigraph_embeddings::DEFAULT_REQUEST_TIMEOUT.as_secs();
    let secs = s.whole(NAME, default, 1);
    if secs > 3600 {
        s.reject(NAME, format!("must be at most 3600, got {secs}"));
        return default;
    }
    secs
}

#[path = "config_applicable.rs"]
mod applicable;

#[path = "config_names.rs"]
mod names;

#[cfg(test)]
#[path = "config_applicable_tests.rs"]
mod applicable_tests;

#[cfg(test)]
#[path = "config_cgql_budget_tests.rs"]
mod cgql_budget_tests;

#[cfg(test)]
#[path = "config_settings_tests.rs"]
mod settings_tests;

#[cfg(test)]
#[path = "config_tenant_store_tests.rs"]
mod tenant_store_tests;

#[cfg(test)]
#[path = "config_validation_tests.rs"]
mod validation_tests;

#[cfg(test)]
#[path = "config_embedding_timeout_tests.rs"]
mod embedding_timeout_tests;

#[cfg(test)]
#[path = "config_input_hints_tests.rs"]
mod input_hints_tests;

#[cfg(test)]
#[path = "config_embedding_endpoint_tests.rs"]
mod embedding_endpoint_tests;

#[cfg(test)]
#[path = "config_embedding_dimensions_tests.rs"]
mod embedding_dimensions_tests;

#[cfg(test)]
#[path = "config_cors_tests.rs"]
mod cors_tests;

#[cfg(test)]
#[path = "config_login_failure_limit_tests.rs"]
mod login_failure_limit_tests;

#[cfg(test)]
#[path = "config_token_ttl_tests.rs"]
mod token_ttl_tests;

#[cfg(test)]
#[path = "config_vertex_tests.rs"]
mod config_vertex_tests;

#[cfg(test)]
#[path = "config_secrets_tests.rs"]
mod secrets_tests;
