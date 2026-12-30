#[cfg(test)]
mod alloc_probe;
mod answer;
#[cfg(feature = "enterprise")]
mod artifact_attestations;
#[cfg(feature = "enterprise")]
mod artifact_cas;
#[cfg(feature = "enterprise")]
mod artifact_consumption;
#[cfg(feature = "enterprise")]
mod artifact_custody;
mod auth_middleware;
mod cgql_errors;
mod cgql_runner;
#[cfg(all(test, not(feature = "enterprise")))]
mod community_tests;
mod config;
mod container_init;
mod cors;
mod dotenv_file;
mod edge;
mod edition;
mod embedding_endpoint;
mod error;
#[cfg(feature = "enterprise")]
mod governance;
#[cfg(all(test, feature = "enterprise"))]
mod governance_tests;
mod hardening;
mod held_streams;
#[cfg(feature = "enterprise")]
mod jobs;
mod login_throttle;
#[cfg(feature = "enterprise")]
mod materialized_repairs;
#[cfg(feature = "enterprise")]
mod neuron_lifecycle;
mod offload;
#[cfg(test)]
mod openapi_drift;
mod panic_boundary;
#[cfg(feature = "enterprise")]
mod promotions;
mod provider_failure;
mod recent_errors;
#[cfg(feature = "enterprise")]
mod refusals;
mod request_time;
mod routes;
#[cfg(feature = "enterprise")]
mod semantic_repairs;
mod send_timeout;
mod sending;
mod serve;
#[cfg(feature = "enterprise")]
mod side_views;
mod snapshot_host_rows;
mod spa;
mod state;
#[cfg(feature = "enterprise")]
mod stored_record;
mod system_collections;
#[cfg(feature = "enterprise")]
mod tenancy;
#[cfg(not(feature = "enterprise"))]
#[path = "tenancy/community.rs"]
mod tenancy;
#[cfg(all(test, feature = "enterprise"))]
mod test_counting;
#[cfg(test)]
mod test_faults;
mod upgrading;

use axum::Router;
use tracing_subscriber::EnvFilter;

use cognigraph_cache::InMemoryCache;
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;

use crate::config::Config;
use crate::state::AppState;

// Static (musl) builds only: see the allocator note in Cargo.toml.
#[cfg(all(target_env = "musl", not(test)))]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

// Tests count heap bytes, so a profiling test can read them per stage.
#[cfg(test)]
#[global_allocator]
static ALLOCATOR: alloc_probe::Counting = alloc_probe::Counting;

/// Report what a bootstrap did with its configured password. A changed
/// variable is never applied silently.
/// Log what a bootstrap did. A bootstrap name held by an account of
/// another role stops the start as a configuration error naming it.
fn log_bootstrap(
    username: &str,
    variable: &str,
    outcome: cognigraph_core::Result<cognigraph_auth::BootstrapOutcome>,
) {
    use cognigraph_auth::BootstrapOutcome;
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(cognigraph_core::CogniGraphError::DocumentConflict(conflict)) => {
            config::refuse(&conflict)
        }
        Err(error) => panic!("Failed to bootstrap the `{username}` user: {error}"),
    };
    match outcome {
        BootstrapOutcome::Created => {
            tracing::info!("bootstrap: created `{username}` with the password from {variable}")
        }
        BootstrapOutcome::Unchanged => {}
        BootstrapOutcome::Applied => tracing::warn!(
            "bootstrap: {variable} differs from the stored password of `{username}`; \
             applied it and revoked the account's sessions"
        ),
    }
}

fn main() {
    // Root start-up in the container must finish while the process is still
    // single-threaded, so it runs before the Tokio runtime exists.
    container_init::apply_or_exit();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("Tokio runtime")
        .block_on(serve());
}

async fn serve() {
    // Load .env if present, before reading config. A file that exists but
    // cannot be read or parsed, or that another user could have written,
    // is refused (see `dotenv_file`). Its path is logged once logging runs.
    let dotenv = dotenv_file::load().unwrap_or_else(|problem| config::refuse(&problem));

    let config = Config::from_env().unwrap_or_else(|error| config::refuse(&error.to_string()));
    // Read before `config` is taken apart below.
    let cgql_budget = config.cgql_budget();
    let cgql_slots = cgql_runner::CgqlSlots::new(
        config.cgql_max_concurrent_queries,
        cgql_budget.max_memory_bytes,
    );
    config
        .validate()
        .unwrap_or_else(|error| config::refuse(&error));

    // Gemini on Vertex AI: find the Application Default Credentials now, and
    // obtain one token below, so credentials that cannot work stop the start
    // rather than the first request. One set serves every Gemini lane.
    let google = config.gemini_vertex.as_ref().map(|_| {
        std::sync::Arc::new(
            cognigraph_embeddings::google_auth::GoogleCredentials::from_env().unwrap_or_else(
                |error| {
                    config::refuse(&format!(
                        "{}: {error:#}",
                        cognigraph_embeddings::vertex::PROJECT
                    ))
                },
            ),
        )
    });

    // Validate completion, side-view and judge lanes before opening stores or
    // binding HTTP. An unconfigured lane is optional; an explicit setting that
    // cannot be used is refused like any other (exit 78, naming the variable).
    #[cfg(feature = "enterprise")]
    let completion_config = {
        let settings = cognigraph_embeddings::completion::CompletionConfig::from_env();
        match &google {
            Some(google) => settings.with_google_credentials(google.clone()),
            None => settings,
        }
    };
    #[cfg(feature = "enterprise")]
    let completion = completion_config
        .completion_provider()
        .unwrap_or_else(|error| config::refuse(&format!("{error:#}")));
    #[cfg(feature = "enterprise")]
    let sideviews_completion = completion_config
        .sideviews_provider()
        .unwrap_or_else(|error| config::refuse(&format!("{error:#}")));
    #[cfg(feature = "enterprise")]
    let judge = completion_config
        .judge_provider()
        .unwrap_or_else(|error| config::refuse(&format!("{error:#}")));
    #[cfg(feature = "enterprise")]
    let judge_partner = completion_config
        .judge_partner_provider()
        .unwrap_or_else(|error| config::refuse(&format!("{error:#}")));

    if let Some(google) = &google
        && let Err(error) = google.token().await
    {
        config::refuse(&format!(
            "{}: {error:#}",
            cognigraph_embeddings::vertex::PROJECT
        ));
    }

    let subscriber = tracing_subscriber::fmt().with_env_filter(
        EnvFilter::from_default_env().add_directive("cognigraph=info".parse().unwrap()),
    );
    if config.log_format == config::LogFormat::Json {
        subscriber.json().init();
    } else {
        subscriber.init();
    }
    if let Some(path) = &dotenv {
        tracing::info!(path = %path.display(), "loaded settings from .env");
    }
    if let (Some(google), Some(vertex)) = (&google, &config.gemini_vertex) {
        tracing::info!(
            project = %vertex.project,
            location = %vertex.location,
            credentials = google.kind(),
            "Gemini on Vertex AI: Application Default Credentials gave an access token"
        );
    }

    // Multi-tenant mode: one store per
    // tenant under COGNIGRAPH_DATA_DIR, control store separate, and the
    // RoutedBackend facade as the single structural choke point. Auth
    // over the control store is wired further below (it replaces the
    // data-store AuthProvider in this mode).
    #[cfg(feature = "enterprise")]
    let tenant_registry: Option<std::sync::Arc<tenancy::TenantRegistry>> =
        config.data_dir.as_ref().map(|dir| {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).expect("Failed to create COGNIGRAPH_DATA_DIR");
            let mode = config.vector_mode;
            let storage = config.storage_mode;
            let share = config.tenant_store_share();
            let factory_dir = dir.clone();
            let cache_config = config
                .query_cache
                .enabled
                .then(|| cognigraph_cache::CacheConfig {
                    max_entries: share.query_cache_entries,
                    max_bytes: share.query_cache_bytes,
                    ..config.query_cache.clone()
                });
            let limits = tenancy::PoolLimits {
                max_open: config.max_open_tenant_stores,
                idle: (config.tenant_store_idle_secs > 0)
                    .then(|| std::time::Duration::from_secs(config.tenant_store_idle_secs)),
            };
            tracing::info!(
                dir = %dir.display(),
                max_open = limits.max_open,
                idle_secs = config.tenant_store_idle_secs,
                document_cache_bytes = share.document_cache_bytes,
                page_cache_bytes = share.page_cache_bytes,
                "Multi-tenant mode: per-tenant stores, each with its share of the cache budgets"
            );
            std::sync::Arc::new(
                tenancy::TenantRegistry::new(
                    Box::new(move |tenant| {
                        let file = tenancy::safe_tenant_file(tenant)?;
                        let path = factory_dir.join(file);
                        upgrading::refuse_earlier(&path)?;
                        let backend = cognigraph_native::NativeBackend::open_with_budget(
                            path.to_string_lossy().as_ref(),
                            mode,
                            storage,
                            share.document_cache_bytes,
                            share.page_cache_bytes,
                        )?;
                        Ok(std::sync::Arc::new(backend) as std::sync::Arc<dyn GraphBackend>)
                    }),
                    cache_config,
                )
                .with_limits(limits)
                .with_data_dir(dir),
            )
        });

    let limits = serve::ServeLimits {
        header_read_timeout: std::time::Duration::from_secs(config.header_read_timeout_secs),
        send_timeout: std::time::Duration::from_secs(config.request_timeout_secs),
        max_connections: config.max_connections,
        shutdown_timeout: std::time::Duration::from_secs(config.shutdown_timeout_secs),
    };
    let upgrading = upgrading::upgrade(upgrading::Stores::of(&config), config.listen_addr, limits)
        .await
        .unwrap_or_else(|error| panic!("Failed to upgrade the storage: {error}"));

    // The raw single-store backend handle. AppState wraps its backend in
    // the system-collection guard (state.rs), so the AuthProvider — which
    // legitimately owns `_users`/`_tokens`/`_tenants` — must be built on
    // this unguarded handle, never on `state.backend`.
    let mut single_store_backend: Option<std::sync::Arc<dyn GraphBackend>> = None;
    #[cfg(feature = "enterprise")]
    let registry_state = tenant_registry.as_ref().map(|registry| {
        let mut state = AppState::new_shared(std::sync::Arc::new(tenancy::RoutedBackend::new(
            registry.clone(),
        )));
        state.tenant_registry = Some(registry.clone());
        state
    });
    #[cfg(not(feature = "enterprise"))]
    let registry_state: Option<AppState> = None;
    let mut state = if let Some(state) = registry_state {
        state
    } else {
        let backend = match &config.native_path {
            Some(path) => {
                let mode = config.vector_mode;
                let storage = config.storage_mode;
                tracing::info!(path, vector_mode = ?mode, storage_mode = ?storage, "Opening native backend with persistent storage");
                NativeBackend::open_with_budget(
                    path,
                    mode,
                    storage,
                    config.cache_bytes,
                    config.page_cache_bytes,
                )
                .unwrap_or_else(|e| panic!("Failed to open native storage at {path}: {e}"))
            }
            None => {
                tracing::info!("Opening native in-memory backend");
                NativeBackend::new()
            }
        };
        let backend: std::sync::Arc<dyn GraphBackend> = std::sync::Arc::new(backend);
        #[cfg(not(feature = "enterprise"))]
        edition::validate_store(backend.as_ref())
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        single_store_backend = Some(backend.clone());
        AppState::new_shared(backend)
    };

    #[cfg(feature = "enterprise")]
    {
        let (artifact_cas, artifact_executable_digest) = match config.artifact_source.as_str() {
            "disabled" => {
                tracing::info!("Verified artifact consumption disabled");
                (None, None)
            }
            "local-cas" => {
                let root = config
                    .artifact_cas_root
                    .as_deref()
                    .expect("validated local artifact CAS root");
                let cas = artifact_cas::LocalArtifactCas::open(
                    root,
                    config.artifact_max_evaluation_bytes,
                )
                .unwrap_or_else(|error| {
                    panic!("Failed to open local artifact CAS at {root}: {error}")
                });
                tracing::info!(
                    root,
                    max_evaluation_bytes = config.artifact_max_evaluation_bytes,
                    "Verified artifact consumption uses the local read-only CAS"
                );
                let executable_digest = artifact_consumption::current_executable_digest()
                    .await
                    .unwrap_or_else(|error| {
                        panic!("Failed to pin the running executable identity: {error}")
                    });
                (Some(std::sync::Arc::new(cas)), Some(executable_digest))
            }
            _ => unreachable!("artifact source was validated before server initialization"),
        };
        state.artifact_cas = artifact_cas;
        state.artifact_max_custody_bytes = config.artifact_max_custody_bytes;
        state.artifact_executable_digest = artifact_executable_digest;
    }

    // Configure embedding provider
    let embedding_timeout = std::time::Duration::from_secs(config.embedding_timeout_secs);
    if config.embedding_input_hints {
        tracing::info!(
            "Embedding input hints on: queries and documents are marked for models trained to tell them apart"
        );
    }
    if let Some(dimensions) = config.embedding_dimensions {
        tracing::info!(dimensions, "Embedding dimensions requested from the model");
    }
    match config.embedding_provider {
        config::EmbeddingProvider::OpenAi => {
            // Resolved and checked with the rest of the configuration.
            let endpoint = config
                .openai_embedding
                .clone()
                .expect("the openai provider always has an endpoint");
            let provider = cognigraph_embeddings::openai::OpenAiProvider::new(
                endpoint.api_key,
                endpoint.base_url,
                config.embedding_model,
            )
            .and_then(|provider| provider.with_timeout(embedding_timeout))
            .expect("Failed to create OpenAI embedding provider")
            .with_input_hints(config.embedding_input_hints)
            .with_dimensions(config.embedding_dimensions);
            if endpoint.separate {
                tracing::info!(
                    "Embedding provider: OpenAI-compatible endpoint from COGNIGRAPH_EMBEDDING_BASE_URL"
                );
            } else {
                tracing::info!("Embedding provider: OpenAI");
            }
            state = state.with_embedder(provider);
        }
        config::EmbeddingProvider::Ollama => {
            let provider = cognigraph_embeddings::ollama::OllamaProvider::new(
                config.ollama_base_url,
                config.embedding_model,
            )
            .and_then(|provider| provider.with_timeout(embedding_timeout))
            .expect("Failed to create Ollama embedding provider")
            .with_input_hints(config.embedding_input_hints);
            tracing::info!("Embedding provider: Ollama");
            state = state.with_embedder(provider);
        }
        config::EmbeddingProvider::Gemini => {
            use cognigraph_embeddings::gemini::GeminiProvider;
            // A key or a Vertex project, never both, was checked with the
            // configuration; Vertex mode always has credentials.
            let vertex = config.gemini_vertex.clone().zip(google.clone());
            let on_vertex = vertex.is_some();
            let provider = match vertex {
                Some((settings, google)) => GeminiProvider::vertex(
                    cognigraph_embeddings::vertex::Vertex::new(settings, google),
                    config.embedding_model,
                    config.embedding_dimensions,
                ),
                None => GeminiProvider::new(
                    config
                        .gemini_api_key
                        .expect("GEMINI_API_KEY is checked with the configuration"),
                    None,
                    config.embedding_model,
                    config.embedding_dimensions,
                ),
            }
            .and_then(|provider| provider.with_timeout(embedding_timeout))
            .expect("Failed to create Gemini embedding provider")
            .with_input_hints(config.embedding_input_hints);
            if on_vertex {
                tracing::info!("Embedding provider: Gemini on Vertex AI");
            } else {
                tracing::info!("Embedding provider: Gemini");
            }
            state = state.with_embedder(provider);
        }
        config::EmbeddingProvider::None => {
            tracing::info!("No embedding provider configured (semantic search disabled)");
        }
    }

    #[cfg(feature = "enterprise")]
    if let Some(provider) = completion {
        tracing::info!(
            model = provider.model_name(),
            "Completion provider configured"
        );
        state.completion = Some(std::sync::Arc::from(provider));
    }
    #[cfg(feature = "enterprise")]
    if let Some(provider) = sideviews_completion {
        tracing::info!(
            model = provider.model_name(),
            "Side-view generation provider configured"
        );
        state = state.with_sideviews_completion(std::sync::Arc::from(provider));
    }

    // Review judge (POST /api/construct/review): a dedicated model via
    // COGNIGRAPH_JUDGE_MODEL for separation of duties; otherwise the
    // review route falls back to the completion provider.
    #[cfg(feature = "enterprise")]
    if let Some(provider) = judge {
        tracing::info!("Review judge: dedicated model (COGNIGRAPH_JUDGE_MODEL)");
        state.judge = Some(std::sync::Arc::from(provider));
    }

    // Agreement-lane partner judge (Lane A+): a second model whose
    // measured blind spots are disjoint from the primary's.
    // Absent = Lane A+ degrades to queue.
    #[cfg(feature = "enterprise")]
    if let Some(provider) = judge_partner {
        tracing::info!("Agreement-lane partner judge: COGNIGRAPH_JUDGE_PARTNER_MODEL");
        state.judge_partner = Some(std::sync::Arc::from(provider));
    }

    // Per-query CGQL budgets (0 = unlimited).
    state.cgql_budget = cgql_budget;
    state.cgql_slots = cgql_slots;
    tracing::info!(
        max_concurrent_queries_and_scripts = state.cgql_slots.limit(),
        max_source_rows = ?state.cgql_budget.max_source_rows,
        time_budget_ms = ?state.cgql_budget.time_budget_ms,
        max_intermediate_rows = ?state.cgql_budget.max_intermediate_rows,
        max_memory_bytes = ?state.cgql_budget.max_memory_bytes,
        "CGQL execution budgets"
    );

    state.lua_instruction_limit =
        (config.lua_instruction_limit > 0).then_some(config.lua_instruction_limit);
    state.token_ttl_secs = config.token_ttl_secs;
    state.login_throttle = std::sync::Arc::new(crate::login_throttle::LoginThrottle::new(
        config.login_failure_limit,
    ));
    #[cfg(feature = "enterprise")]
    {
        state.governance_root_public_key = config.governance_root_public_key.clone();
        state
            .promotions
            .configure_governance_root(config.governance_root_public_key.as_deref())
            .expect("invalid COGNIGRAPH_GOVERNANCE_ROOT_PUBLIC_KEY");
        state
            .promotions
            .configure_legacy_promotion_import(config.allow_legacy_promotion_import);
        if config.allow_legacy_promotion_import {
            tracing::warn!(
                "COGNIGRAPH_ALLOW_LEGACY_PROMOTION_IMPORT is on: snapshot import accepts \
                 unsigned M18 promotion records; switch it off after the restore"
            );
        }
        state.jobs.set_batch_size(config.job_ingest_batch_size);
        state.jobs.set_model_batch_size(config.job_model_batch_size);
        state
            .jobs
            .set_tenant_drain_timeout(std::time::Duration::from_secs(
                config.tenant_drain_timeout_secs,
            ));
        state.jobs.configure_governance(
            config.job_max_active_total,
            config.job_max_active_per_tenant,
            config.job_retention_secs,
            config.job_archive_batch_size,
        );
    }

    // Configure auth. In multi-tenant mode the control store holds
    // _users/_tokens/_tenants SEPARATE from any tenant's data (D2):
    // restoring or deleting a tenant store never touches credentials.
    if config.auth_enabled {
        let auth_backend: std::sync::Arc<dyn GraphBackend> = match &config.data_dir {
            #[cfg(feature = "enterprise")]
            Some(dir) => {
                let path = std::path::Path::new(dir).join(tenancy::CONTROL_STORE);
                std::sync::Arc::new(
                    NativeBackend::open(path.to_string_lossy().as_ref())
                        .expect("Failed to open the tenancy control store"),
                )
            }
            _ => single_store_backend
                .clone()
                .expect("single-store mode keeps a raw backend handle for auth"),
        };
        let auth = cognigraph_auth::AuthProvider::new(auth_backend)
            .await
            .expect("Failed to initialize auth collections");
        if let Some(password) = &config.admin_password {
            let outcome = auth
                .bootstrap_admin(password, "COGNIGRAPH_ADMIN_PASSWORD")
                .await;
            log_bootstrap("admin", "COGNIGRAPH_ADMIN_PASSWORD", outcome);
        }
        if let Some(password) = &config.host_admin_password {
            let outcome = auth
                .bootstrap_host_admin(password, "COGNIGRAPH_HOST_ADMIN_PASSWORD")
                .await;
            log_bootstrap("host-admin", "COGNIGRAPH_HOST_ADMIN_PASSWORD", outcome);
        }
        tracing::info!("Auth enabled (bearer tokens + RBAC)");
        state = state.with_auth(auth);
        if let Some(secret) = &config.jwt_secret {
            tracing::info!(ttl_secs = config.jwt_ttl_secs, "JWT sessions enabled");
            state = state.with_jwt(secret.clone(), config.jwt_ttl_secs);
        }
    }

    // Configure query cache. Multi-tenant mode: per-tenant caches via
    // the RoutedCache facade (D3 — a shared cache is a cross-tenant
    // side channel), always in-memory per tenant.
    #[cfg(feature = "enterprise")]
    if config.query_cache.enabled && tenant_registry.is_some() {
        let cache_config = config.query_cache.clone();
        tracing::info!("Query cache enabled (per-tenant, in-memory)");
        state = state.with_cache(tenancy::RoutedCache::new(
            tenant_registry.clone().expect("registry present"),
            cache_config,
        ));
    }
    if config.query_cache.enabled && state.cache.is_none() {
        let cache_config = config.query_cache.clone();
        tracing::info!(
            backend = %cache_config.backend,
            ttl_secs = cache_config.ttl_secs,
            max_entries = cache_config.max_entries,
            max_bytes = cache_config.max_bytes,
            similarity_floor = cache_config.similarity_floor,
            strong_threshold = cache_config.strong_threshold,
            "Query cache enabled"
        );
        match cache_config.backend {
            cognigraph_cache::CacheStore::Persistent => {
                let path = cache_config
                    .path
                    .clone()
                    .expect("configuration refuses a persistent query cache without a path");
                let cache = cognigraph_cache::PersistentCache::open(cache_config, &path)
                    .unwrap_or_else(|e| panic!("{e}"));
                state = state.with_cache(cache);
            }
            cognigraph_cache::CacheStore::Memory => {
                state = state.with_cache(InMemoryCache::new(cache_config));
            }
        }
    }

    // Reconcile the durable queue only after auth, tenant routing, and cache
    // wiring are complete. Running records mean the prior process stopped
    // before its terminal checkpoint and are returned to queued here.
    #[cfg(feature = "enterprise")]
    {
        // A tenant deletion that a previous process began but did not finish
        // is completed before recovery, so its store is never reopened as a
        // live tenant. One that still fails stays suspended and marked.
        if state.tenant_registry.is_some() {
            match tenancy::complete_interrupted_deletions(&state).await {
                Ok(outcomes) => {
                    for (tenant, outcome) in outcomes {
                        match outcome {
                            Ok(quarantined) => tracing::info!(
                                tenant = %tenant,
                                quarantined = ?quarantined,
                                "finished an interrupted tenant deletion"
                            ),
                            Err(error) => tracing::error!(
                                tenant = %tenant,
                                error = %error,
                                "could not finish an interrupted tenant deletion; the tenant stays suspended until DELETE /api/tenants/{{name}} succeeds"
                            ),
                        }
                    }
                }
                Err(error) => {
                    panic!("failed to enumerate tenants for interrupted deletions: {error}")
                }
            }
        }
        // Only tenants marked as holding recoverable work are opened here;
        // the rest are recovered on their first admitted request.
        match tenancy::recover_at_startup(&state).await {
            Ok(recovered) => tracing::info!(
                recovered = recovered.len(),
                deferred = state.tenant_recovery.deferred().len(),
                fenced = ?state.tenant_recovery.failed(),
                "tenant recovery at startup"
            ),
            Err(error) => panic!("{error}"),
        }
        if let Some(registry) = state.tenant_registry.clone()
            && let Some(every) = registry.sweep_interval()
        {
            tokio::spawn(async move {
                let mut ticks = tokio::time::interval(every);
                loop {
                    ticks.tick().await;
                    let closed = registry.evict_idle();
                    if !closed.is_empty() {
                        tracing::debug!(?closed, "closed idle tenant stores");
                    }
                }
            });
        }
    }

    use auth_middleware::ScopePolicy;
    use cognigraph_auth::Scope;
    let guard = |read: Scope, write: Scope| {
        axum::middleware::from_fn_with_state(
            (state.clone(), ScopePolicy { read, write }),
            auth_middleware::check,
        )
    };
    // The application API lives under `/api` so the UI can own `/` and serve
    // its built assets without shadowing an endpoint. Operational routes
    // (`/health`, `/metrics`) and the spec (`/openapi.yaml`) stay at the root by
    // convention — Prometheus scrapers and load balancers expect fixed paths,
    // and they are exact routes matched before any future SPA fallback.
    let mut api = Router::new()
        .nest("/auth", routes::auth::router(state.clone()))
        .nest(
            "/cache",
            routes::cache::router().route_layer(guard(Scope::Admin, Scope::Admin)),
        )
        .nest(
            "/users",
            routes::users::router().route_layer(guard(Scope::Admin, Scope::Admin)),
        )
        .nest(
            "/admin",
            routes::admin::router().route_layer(guard(Scope::Admin, Scope::Admin)),
        )
        .nest(
            "/tenants",
            routes::tenants::router().route_layer(guard(Scope::TenantAdmin, Scope::TenantAdmin)),
        )
        .nest(
            "/documents",
            routes::documents::router()
                .route_layer(guard(Scope::DocumentsRead, Scope::DocumentsWrite)),
        )
        .nest(
            "/collections",
            routes::collections::router()
                .route_layer(guard(Scope::DocumentsRead, Scope::DocumentsWrite)),
        )
        .nest(
            "/graph",
            routes::graph::router().route_layer(guard(Scope::GraphRead, Scope::GraphWrite)),
        )
        .nest(
            "/search",
            routes::search::router().route_layer(guard(Scope::Search, Scope::Search)),
        )
        .nest(
            "/batch",
            routes::batch::router()
                .route_layer(guard(Scope::DocumentsWrite, Scope::DocumentsWrite)),
        )
        .nest(
            "/lua",
            routes::lua::router().route_layer(guard(Scope::LuaExecute, Scope::LuaExecute)),
        );
    #[cfg(feature = "enterprise")]
    {
        api = api
            .nest(
                "/jobs",
                routes::jobs::router().route_layer(guard(Scope::GraphRead, Scope::GraphWrite)),
            )
            .nest(
                "/promotions",
                routes::promotions::router()
                    .route_layer(guard(Scope::PromotionRead, Scope::PromotionDecide)),
            )
            .nest(
                "/governance",
                routes::governance::router()
                    .route_layer(guard(Scope::PromotionRead, Scope::PromotionRead)),
            )
            .nest(
                "/semantic-repairs",
                routes::semantic_repairs::router()
                    .route_layer(guard(Scope::PromotionRead, Scope::PromotionRead)),
            )
            .nest(
                "/neurons",
                routes::neurons::router().route_layer(guard(Scope::GraphRead, Scope::GraphWrite)),
            )
            .nest("/construct", routes::construct::guarded_router(&state))
            .nest(
                "/sideviews",
                routes::sideviews::router().route_layer(guard(Scope::GraphRead, Scope::GraphWrite)),
            );
    }
    if config.cgql_mutations_enabled {
        tracing::info!("CGQL mutations enabled (POST /api/query, read-write)");
        api = api.nest(
            "/query",
            routes::query::router()
                .route_layer(guard(Scope::DocumentsWrite, Scope::DocumentsWrite)),
        );
    }
    // Unknown /api paths answer JSON 404 — they must never fall through
    // to the SPA fallback and come back as 200 text/html.
    let api = api.fallback(spa::api_not_found);
    let mut app = Router::new()
        .nest("/health", routes::health::router())
        .nest("/api", api);
    app = app.route(
        "/openapi.yaml",
        axum::routing::get(|| async {
            (
                [(axum::http::header::CONTENT_TYPE, "application/yaml")],
                edition::OPENAPI,
            )
        }),
    );
    let metrics = std::sync::Arc::new(hardening::Metrics::new());
    app = app.merge(routes::metrics::router(&state, metrics.clone()));
    // The metrics layer and the /api/admin/logs handler share one
    // recent-errors ring: the layer writes it, the handler reads it.
    let observability = hardening::Observability {
        metrics,
        errors: state.recent_errors.clone(),
    };

    // Serve the built console when configured (COGNIGRAPH_UI_DIST):
    // exact routes above always win; everything else is the SPA. The Bun
    // dev server mirrors this fallback during development.
    if let Some(dist) = &config.ui_dist {
        if std::path::Path::new(dist).join("index.html").is_file() {
            tracing::info!(dist = %dist, "Console UI enabled (static files + SPA fallback)");
            app = app.fallback_service(spa::ui_service(dist));
        } else {
            tracing::warn!(
                dist = %dist,
                "COGNIGRAPH_UI_DIST has no index.html — console serving disabled"
            );
        }
    }

    let limiter = (config.rate_limit_per_minute > 0).then(|| {
        tracing::info!(
            per_minute = config.rate_limit_per_minute,
            "Rate limiting enabled"
        );
        std::sync::Arc::new(hardening::RateLimiter::new(
            config.rate_limit_per_minute,
            60,
        ))
    });
    tracing::info!(
        origins = %cors::describe(&config.cors_allowed_origins),
        "Cross-origin browser access"
    );
    let app = edge::edge(
        app,
        observability,
        std::time::Duration::from_secs(config.request_timeout_secs),
        limiter,
        cors::layer(&config.cors_allowed_origins),
    );
    #[cfg(feature = "enterprise")]
    let jobs = state.jobs.clone();
    let app = app.with_state(state);

    let stopped = serve::stop_signal();
    let listener = match upgrading {
        Some(upgrading) => upgrading.finish().await,
        None => tokio::net::TcpListener::bind(config.listen_addr)
            .await
            .expect("Failed to bind"),
    };

    tracing::info!(
        addr = %config.listen_addr,
        backend = "native",
        "CogniGraph server listening"
    );

    #[cfg(feature = "enterprise")]
    let shutdown_jobs = jobs.clone();
    let signal = async move {
        stopped.await;
        tracing::info!("shutdown signal received, draining connections and checkpointing jobs");
        // Jobs stop taking steps at the signal; their checkpoints are
        // awaited alongside the connection drain.
        #[cfg(feature = "enterprise")]
        shutdown_jobs.begin_shutdown();
    };
    let shutdown = serve::serve(listener, app, limits, signal, move || async move {
        #[cfg(feature = "enterprise")]
        jobs.shutdown().await;
    })
    .await;
    tracing::info!(?shutdown, "server stopped");
}
