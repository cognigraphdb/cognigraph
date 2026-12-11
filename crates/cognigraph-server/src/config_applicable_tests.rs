//! A setting that cannot take effect in the configured mode stops the start,
//! as does a name no CogniGraph program reads.

use std::ffi::OsString;

use cognigraph_core::settings::InvalidSettings;

use super::Config;

fn load(pairs: &[(&str, &str)]) -> Result<Config, InvalidSettings> {
    let names: Vec<String> = pairs.iter().map(|(name, _)| (*name).to_owned()).collect();
    Config::load(&names, |name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| OsString::from(value))
    })
}

fn refused(pairs: &[(&str, &str)]) -> Vec<String> {
    let error = load(pairs)
        .err()
        .unwrap_or_else(|| panic!("{pairs:?} should have been refused"));
    let mut names: Vec<String> = error.0.into_iter().map(|e| e.name).collect();
    names.sort_unstable();
    names
}

fn problem(pairs: &[(&str, &str)], name: &str) -> String {
    load(pairs)
        .err()
        .expect("refused")
        .0
        .into_iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("{name} was not refused"))
        .problem
}

const STORE: (&str, &str) = ("COGNIGRAPH_NATIVE_PATH", "/data/cognigraph.redb");

#[test]
fn a_misspelt_name_stops_the_start_with_the_nearest_setting() {
    assert_eq!(
        refused(&[("COGNIGRAPH_AUTH_ENABLE", "true")]),
        ["COGNIGRAPH_AUTH_ENABLE"]
    );
    assert!(
        problem(
            &[("COGNIGRAPH_AUTH_ENABLE", "true")],
            "COGNIGRAPH_AUTH_ENABLE"
        )
        .contains("COGNIGRAPH_AUTH_ENABLED")
    );
}

#[test]
fn an_unknown_name_and_an_unreadable_value_are_reported_together() {
    assert_eq!(
        refused(&[
            ("COGNIGRAPH_RATELIMIT_PER_MINUTE", "600"),
            ("COGNIGRAPH_AUTH_ENABLED", "True"),
        ]),
        ["COGNIGRAPH_AUTH_ENABLED", "COGNIGRAPH_RATELIMIT_PER_MINUTE"]
    );
}

#[test]
fn storage_settings_without_a_persistent_store_are_refused() {
    for (name, value) in [
        ("COGNIGRAPH_STORAGE_MODE", "resident"),
        ("COGNIGRAPH_STORAGE_MODE", "paged"),
        ("COGNIGRAPH_VECTOR_MODE", "sidecar"),
        ("COGNIGRAPH_VECTOR_MODE", "embedded"),
        ("COGNIGRAPH_CACHE_BYTES", "1048576"),
        ("COGNIGRAPH_PAGE_CACHE_BYTES", "4096"),
    ] {
        assert_eq!(refused(&[(name, value)]), [name], "{name}={value}");
        assert!(problem(&[(name, value)], name).contains("in memory"));
    }
    // An empty path is unset, so the store is still in memory.
    assert_eq!(
        refused(&[
            ("COGNIGRAPH_NATIVE_PATH", ""),
            ("COGNIGRAPH_VECTOR_MODE", "sidecar"),
        ]),
        ["COGNIGRAPH_VECTOR_MODE"]
    );
}

#[test]
fn storage_settings_with_a_persistent_store_are_accepted() {
    let config = load(&[
        STORE,
        ("COGNIGRAPH_STORAGE_MODE", "paged"),
        ("COGNIGRAPH_VECTOR_MODE", "sidecar"),
        ("COGNIGRAPH_CACHE_BYTES", "1048576"),
        ("COGNIGRAPH_PAGE_CACHE_BYTES", "4096"),
    ])
    .unwrap();
    assert_eq!(config.cache_bytes, 1_048_576);
    load(&[
        STORE,
        ("COGNIGRAPH_STORAGE_MODE", "resident"),
        ("COGNIGRAPH_VECTOR_MODE", "embedded"),
    ])
    .unwrap();
}

#[test]
fn the_document_cache_is_refused_unless_storage_is_paged() {
    let pairs = [STORE, ("COGNIGRAPH_CACHE_BYTES", "1048576")];
    assert_eq!(refused(&pairs), ["COGNIGRAPH_CACHE_BYTES"]);
    assert!(problem(&pairs, "COGNIGRAPH_CACHE_BYTES").contains("COGNIGRAPH_STORAGE_MODE=paged"));
    assert_eq!(
        refused(&[
            STORE,
            ("COGNIGRAPH_STORAGE_MODE", "resident"),
            ("COGNIGRAPH_CACHE_BYTES", "0"),
        ]),
        ["COGNIGRAPH_CACHE_BYTES"]
    );
}

#[cfg(feature = "enterprise")]
#[test]
fn a_single_store_path_and_a_data_directory_together_are_refused() {
    let pairs = [STORE, ("COGNIGRAPH_DATA_DIR", "/data")];
    assert_eq!(refused(&pairs), ["COGNIGRAPH_NATIVE_PATH"]);
    let text = problem(&pairs, "COGNIGRAPH_NATIVE_PATH");
    assert!(text.contains("COGNIGRAPH_DATA_DIR"), "{text}");
    // The container image sets a store path; an empty value clears it.
    assert!(text.contains("COGNIGRAPH_NATIVE_PATH="), "{text}");
}

#[cfg(feature = "enterprise")]
#[test]
fn a_data_directory_with_the_image_path_cleared_is_accepted() {
    let config = load(&[
        ("COGNIGRAPH_NATIVE_PATH", ""),
        ("COGNIGRAPH_DATA_DIR", "/data"),
        ("COGNIGRAPH_STORAGE_MODE", "resident"),
        ("COGNIGRAPH_VECTOR_MODE", "embedded"),
        ("COGNIGRAPH_MAX_OPEN_TENANT_STORES", "8"),
        ("COGNIGRAPH_TENANT_STORE_IDLE_SECS", "0"),
        ("COGNIGRAPH_QUERY_CACHE_BACKEND", "memory"),
    ])
    .unwrap();
    assert_eq!(config.data_dir.as_deref(), Some("/data"));
    assert_eq!(config.native_path, None);
}

#[cfg(feature = "enterprise")]
#[test]
fn a_persistent_query_cache_with_a_data_directory_is_refused() {
    let pairs = [
        ("COGNIGRAPH_DATA_DIR", "/data"),
        ("COGNIGRAPH_QUERY_CACHE_BACKEND", "persistent"),
        ("COGNIGRAPH_QUERY_CACHE_PATH", "/data/query-cache.redb"),
    ];
    assert_eq!(refused(&pairs), ["COGNIGRAPH_QUERY_CACHE_BACKEND"]);
    assert!(problem(&pairs, "COGNIGRAPH_QUERY_CACHE_BACKEND").contains("in memory"));
}

#[test]
fn a_query_cache_path_with_the_memory_backend_is_refused() {
    for pairs in [
        vec![("COGNIGRAPH_QUERY_CACHE_PATH", "/data/query-cache.redb")],
        vec![
            ("COGNIGRAPH_QUERY_CACHE_BACKEND", "memory"),
            ("COGNIGRAPH_QUERY_CACHE_PATH", "/data/query-cache.redb"),
        ],
    ] {
        assert_eq!(refused(&pairs), ["COGNIGRAPH_QUERY_CACHE_PATH"]);
    }
    load(&[
        STORE,
        ("COGNIGRAPH_QUERY_CACHE_BACKEND", "persistent"),
        ("COGNIGRAPH_QUERY_CACHE_PATH", "/data/query-cache.redb"),
    ])
    .unwrap();
    // An empty path is unset.
    load(&[("COGNIGRAPH_QUERY_CACHE_PATH", "")]).unwrap();
}

#[test]
fn a_session_lifetime_without_a_session_secret_is_refused() {
    let pairs = [("COGNIGRAPH_JWT_TTL_SECS", "600")];
    assert_eq!(refused(&pairs), ["COGNIGRAPH_JWT_TTL_SECS"]);
    assert!(problem(&pairs, "COGNIGRAPH_JWT_TTL_SECS").contains("COGNIGRAPH_JWT_SECRET"));
    assert_eq!(
        refused(&[
            ("COGNIGRAPH_JWT_SECRET", ""),
            ("COGNIGRAPH_JWT_TTL_SECS", "600"),
        ]),
        ["COGNIGRAPH_JWT_TTL_SECS"]
    );
    let config = load(&[
        ("COGNIGRAPH_JWT_SECRET", "synthetic-jwt-secret-32-bytes-min"),
        ("COGNIGRAPH_JWT_TTL_SECS", "600"),
    ])
    .unwrap();
    assert_eq!(config.jwt_ttl_secs, 600);
}

#[cfg(feature = "enterprise")]
#[test]
fn tenant_store_limits_without_a_data_directory_are_refused() {
    for (name, value) in [
        ("COGNIGRAPH_MAX_OPEN_TENANT_STORES", "8"),
        ("COGNIGRAPH_TENANT_STORE_IDLE_SECS", "0"),
    ] {
        assert_eq!(refused(&[STORE, (name, value)]), [name]);
        assert!(problem(&[STORE, (name, value)], name).contains("COGNIGRAPH_DATA_DIR"));
    }
}

#[cfg(feature = "enterprise")]
#[test]
fn enterprise_settings_are_read_by_an_enterprise_build() {
    load(&[
        ("COGNIGRAPH_JOB_INGEST_BATCH_SIZE", "10"),
        ("COGNIGRAPH_JOB_MAX_ACTIVE_TOTAL", "10"),
        ("COGNIGRAPH_JOB_MAX_ACTIVE_PER_TENANT", "10"),
        ("COGNIGRAPH_JOB_RETENTION_SECS", "10"),
        ("COGNIGRAPH_JOB_ARCHIVE_BATCH_SIZE", "10"),
        ("COGNIGRAPH_ALLOW_LEGACY_PROMOTION_IMPORT", "false"),
        ("COGNIGRAPH_ARTIFACT_MAX_EVALUATION_BYTES", "10"),
        ("COGNIGRAPH_ARTIFACT_MAX_CUSTODY_BYTES", "10"),
        ("COGNIGRAPH_COMPLETION_PROVIDER", "openai"),
        ("COGNIGRAPH_COMPLETION_MODEL", "synthetic-model"),
        ("COGNIGRAPH_SIDEVIEWS_PROVIDER", "openai"),
        ("COGNIGRAPH_SIDEVIEWS_MODEL", "synthetic-model"),
        ("COGNIGRAPH_JUDGE_MODEL", "synthetic-model"),
        ("COGNIGRAPH_JUDGE_PARTNER_MODEL", "synthetic-model"),
    ])
    .unwrap();
}

#[cfg(not(feature = "enterprise"))]
#[test]
fn a_community_build_refuses_a_data_directory_once_beside_the_image_path() {
    // Only the edition refusal applies; it comes from `validate`.
    let config = load(&[STORE, ("COGNIGRAPH_DATA_DIR", "/data")]).unwrap();
    assert!(
        config
            .validate()
            .unwrap_err()
            .contains("enterprise_feature_required")
    );
}

#[cfg(not(feature = "enterprise"))]
#[test]
fn enterprise_settings_are_refused_by_a_community_build() {
    for (name, value) in [
        ("COGNIGRAPH_JOB_INGEST_BATCH_SIZE", "10"),
        ("COGNIGRAPH_JOB_MAX_ACTIVE_TOTAL", "10"),
        ("COGNIGRAPH_JOB_MAX_ACTIVE_PER_TENANT", "10"),
        ("COGNIGRAPH_JOB_RETENTION_SECS", "10"),
        ("COGNIGRAPH_JOB_ARCHIVE_BATCH_SIZE", "10"),
        ("COGNIGRAPH_ALLOW_LEGACY_PROMOTION_IMPORT", "true"),
        ("COGNIGRAPH_MAX_OPEN_TENANT_STORES", "8"),
        ("COGNIGRAPH_TENANT_STORE_IDLE_SECS", "0"),
        ("COGNIGRAPH_ARTIFACT_MAX_EVALUATION_BYTES", "10"),
        ("COGNIGRAPH_ARTIFACT_MAX_CUSTODY_BYTES", "10"),
        ("COGNIGRAPH_COMPLETION_PROVIDER", "openai"),
        ("COGNIGRAPH_COMPLETION_MODEL", "synthetic-model"),
        ("COGNIGRAPH_SIDEVIEWS_PROVIDER", "openai"),
        ("COGNIGRAPH_SIDEVIEWS_MODEL", "synthetic-model"),
        ("COGNIGRAPH_JUDGE_MODEL", "synthetic-model"),
        ("COGNIGRAPH_JUDGE_PARTNER_MODEL", "synthetic-model"),
    ] {
        assert_eq!(refused(&[(name, value)]), [name], "{name}");
        assert!(problem(&[(name, value)], name).contains("enterprise_feature_required"));
    }
    // Empty is unset, as compose files write an optional variable.
    load(&[("COGNIGRAPH_COMPLETION_PROVIDER", "")]).unwrap();
}

/// The settings the image, the compose file and the Helm chart write
/// together must still start the server.
#[test]
fn the_shipped_deployment_settings_are_accepted() {
    // Dockerfile ENV plus docker-compose.yml.
    let config = load(&[
        ("COGNIGRAPH_HOST", "0.0.0.0"),
        ("COGNIGRAPH_PORT", "3000"),
        STORE,
        ("COGNIGRAPH_UI_DIST", "/ui"),
        ("COGNIGRAPH_LOG_FORMAT", "json"),
        ("COGNIGRAPH_CONTAINER_INIT", "1"),
        ("COGNIGRAPH_AUTH_ENABLED", "true"),
        ("COGNIGRAPH_ADMIN_PASSWORD", "synthetic-admin"),
        ("COGNIGRAPH_HOST_ADMIN_PASSWORD", "synthetic-host-admin"),
        ("COGNIGRAPH_JWT_SECRET", "synthetic-jwt-secret-32-bytes-min"),
        ("COGNIGRAPH_GOVERNANCE_ROOT_PUBLIC_KEY", ""),
        ("COGNIGRAPH_QUERY_CACHE_ENABLED", "true"),
        ("COGNIGRAPH_RATE_LIMIT_PER_MINUTE", "600"),
        ("COGNIGRAPH_REQUEST_TIMEOUT_SECS", "30"),
        ("COGNIGRAPH_CGQL_MAX_SOURCE_ROWS", "1000000"),
        ("COGNIGRAPH_CGQL_TIME_BUDGET_MS", "10000"),
    ])
    .unwrap();
    assert!(config.validate().is_ok());
    // The Helm chart's single-store defaults.
    load(&[
        ("COGNIGRAPH_HOST", "0.0.0.0"),
        ("COGNIGRAPH_PORT", "3000"),
        STORE,
        ("COGNIGRAPH_STORAGE_MODE", "resident"),
        ("COGNIGRAPH_VECTOR_MODE", "embedded"),
        ("COGNIGRAPH_LOG_FORMAT", "json"),
        ("COGNIGRAPH_REQUEST_TIMEOUT_SECS", "30"),
        ("COGNIGRAPH_RATE_LIMIT_PER_MINUTE", "600"),
        ("COGNIGRAPH_CGQL_MUTATIONS_ENABLED", "false"),
        ("COGNIGRAPH_CGQL_MAX_SOURCE_ROWS", "1000000"),
        ("COGNIGRAPH_CGQL_TIME_BUDGET_MS", "10000"),
        ("COGNIGRAPH_LUA_INSTRUCTION_LIMIT", "0"),
        ("COGNIGRAPH_QUERY_CACHE_ENABLED", "false"),
        ("COGNIGRAPH_QUERY_CACHE_BACKEND", "memory"),
        ("COGNIGRAPH_UI_DIST", "/ui"),
        ("COGNIGRAPH_AUTH_ENABLED", "true"),
        ("COGNIGRAPH_JWT_TTL_SECS", "3600"),
        ("COGNIGRAPH_ADMIN_PASSWORD", "synthetic-admin"),
        ("COGNIGRAPH_HOST_ADMIN_PASSWORD", "synthetic-host-admin"),
        ("COGNIGRAPH_JWT_SECRET", "synthetic-jwt-secret-32-bytes-min"),
        ("COGNIGRAPH_EMBEDDING_PROVIDER", "none"),
    ])
    .unwrap();
}

#[test]
fn every_inapplicable_setting_is_reported_in_one_start() {
    assert_eq!(
        refused(&[
            ("COGNIGRAPH_VECTOR_MODE", "sidecar"),
            ("COGNIGRAPH_QUERY_CACHE_PATH", "/tmp/cache.redb"),
            ("COGNIGRAPH_JWT_TTL_SECS", "60"),
            ("COGNIGRAPH_AUTH_ENABLE", "true"),
        ]),
        [
            "COGNIGRAPH_AUTH_ENABLE",
            "COGNIGRAPH_JWT_TTL_SECS",
            "COGNIGRAPH_QUERY_CACHE_PATH",
            "COGNIGRAPH_VECTOR_MODE",
        ]
    );
}

#[test]
fn paged_storage_without_sidecar_vectors_is_refused_before_the_store_opens() {
    // The vector mode defaults to embedded, which paged storage cannot hold.
    for vectors in [None, Some("embedded")] {
        let mut pairs = vec![STORE, ("COGNIGRAPH_STORAGE_MODE", "paged")];
        if let Some(mode) = vectors {
            pairs.push(("COGNIGRAPH_VECTOR_MODE", mode));
        }
        assert_eq!(refused(&pairs), ["COGNIGRAPH_STORAGE_MODE"], "{vectors:?}");
        let text = problem(&pairs, "COGNIGRAPH_STORAGE_MODE");
        assert!(text.contains("COGNIGRAPH_VECTOR_MODE=sidecar"), "{text}");
        assert!(!text.contains('\n'), "one line: {text}");
    }
    // Resident storage keeps vectors either way.
    load(&[STORE, ("COGNIGRAPH_VECTOR_MODE", "embedded")]).unwrap();
}

#[cfg(feature = "enterprise")]
#[test]
fn tenant_stores_refuse_paged_storage_without_sidecar_vectors_at_start() {
    let pairs = [
        ("COGNIGRAPH_DATA_DIR", "/data/tenants"),
        ("COGNIGRAPH_STORAGE_MODE", "paged"),
        ("COGNIGRAPH_VECTOR_MODE", "embedded"),
    ];
    assert_eq!(refused(&pairs), ["COGNIGRAPH_STORAGE_MODE"]);
    load(&[
        ("COGNIGRAPH_DATA_DIR", "/data/tenants"),
        ("COGNIGRAPH_STORAGE_MODE", "paged"),
        ("COGNIGRAPH_VECTOR_MODE", "sidecar"),
    ])
    .unwrap();
}
