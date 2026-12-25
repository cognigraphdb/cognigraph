//! The server refuses a setting it cannot read and names it.

use std::net::SocketAddr;

use cognigraph_core::settings::Settings;
use cognigraph_native::{StorageMode, VectorMode};

use super::{Config, EmbeddingProvider, LogFormat};

fn load(pairs: &[(&str, &str)]) -> Config {
    Config::from_settings(Settings::from_pairs(pairs)).unwrap()
}

fn refused(pairs: &[(&str, &str)]) -> Vec<String> {
    let error = Config::from_settings(Settings::from_pairs(pairs))
        .err()
        .expect("the configuration should have been refused");
    error.0.into_iter().map(|e| e.name).collect()
}

#[test]
fn nothing_set_gives_the_documented_defaults() {
    let config = load(&[]);
    assert_eq!(config.listen_addr, "0.0.0.0:3000".parse().unwrap());
    assert!(!config.auth_enabled);
    assert!(!config.cgql_mutations_enabled);
    assert!(!config.query_cache.enabled);
    assert_eq!(config.embedding_provider, EmbeddingProvider::None);
    assert_eq!(config.vector_mode, VectorMode::Embedded);
    assert_eq!(config.storage_mode, StorageMode::Resident);
    assert_eq!(config.log_format, LogFormat::Text);
    assert_eq!(config.cache_bytes, 268_435_456);
    assert_eq!(config.jwt_ttl_secs, 3600);
    assert_eq!(config.token_ttl_secs, 0);
    assert_eq!(config.request_timeout_secs, 30);
    assert_eq!(config.header_read_timeout_secs, 30);
    assert_eq!(config.max_connections, 4096);
    assert_eq!(config.shutdown_timeout_secs, 25);
    assert_eq!(config.rate_limit_per_minute, 0);
    assert_eq!(config.lua_instruction_limit, 1_000_000_000);
    assert_eq!(config.artifact_source, "disabled");
    assert_eq!(
        config.cgql_max_concurrent_queries,
        std::thread::available_parallelism().unwrap().get()
    );
    assert!(config.validate().is_ok());
}

/// Each line is a value the server used to accept and read as the default,
/// which for these settings is the unsafe side: auth off, no expiry, no cap.
#[test]
fn the_values_that_used_to_switch_a_control_off_are_refused() {
    for (name, value) in [
        ("COGNIGRAPH_AUTH_ENABLED", "True"),
        ("COGNIGRAPH_AUTH_ENABLED", "TRUE"),
        ("COGNIGRAPH_AUTH_ENABLED", "1"),
        ("COGNIGRAPH_AUTH_ENABLED", "yes"),
        ("COGNIGRAPH_AUTH_ENABLED", "\"true\""),
        ("COGNIGRAPH_AUTH_ENABLED", ""),
        ("COGNIGRAPH_TOKEN_TTL_SECS", "90d"),
        ("COGNIGRAPH_JWT_TTL_SECS", "1h"),
        ("COGNIGRAPH_RATE_LIMIT_PER_MINUTE", "100/min"),
        ("COGNIGRAPH_RATE_LIMIT_PER_MINUTE", "4294967296"),
        ("COGNIGRAPH_CGQL_MAX_SOURCE_ROWS", "10k"),
        ("COGNIGRAPH_CGQL_TIME_BUDGET_MS", "5s"),
        ("COGNIGRAPH_LUA_INSTRUCTION_LIMIT", "1e6"),
        ("COGNIGRAPH_LUA_INSTRUCTION_LIMIT", "18446744073709551616"),
        ("COGNIGRAPH_STORAGE_MODE", "Paged"),
        ("COGNIGRAPH_VECTOR_MODE", "side-car"),
        ("COGNIGRAPH_LOG_FORMAT", "JSON"),
        ("COGNIGRAPH_EMBEDDING_PROVIDER", "OpenAI"),
        ("COGNIGRAPH_EMBEDDING_PROVIDER", ""),
        ("COGNIGRAPH_CACHE_BYTES", "256MiB"),
        ("COGNIGRAPH_CACHE_BYTES", "2.68435456e+08"),
        ("COGNIGRAPH_ARTIFACT_SOURCE", "local_cas"),
        ("COGNIGRAPH_ARTIFACT_MAX_EVALUATION_BYTES", "0"),
        ("COGNIGRAPH_ARTIFACT_MAX_CUSTODY_BYTES", "2GiB"),
        ("COGNIGRAPH_QUERY_CACHE_ENABLED", "on"),
        ("COGNIGRAPH_QUERY_CACHE_SIMILARITY_FLOOR", "nan"),
        ("COGNIGRAPH_CGQL_MUTATIONS_ENABLED", "False"),
    ] {
        assert_eq!(refused(&[(name, value)]), [name], "{name}={value:?}");
    }
}

#[test]
fn values_that_would_make_a_control_meaningless_are_refused() {
    for (name, value) in [
        // Every request would time out; every session would be expired.
        ("COGNIGRAPH_REQUEST_TIMEOUT_SECS", "0"),
        ("COGNIGRAPH_JWT_TTL_SECS", "0"),
        // No request head could arrive; no connection could be accepted;
        // shutdown would abandon every request at once.
        ("COGNIGRAPH_HEADER_READ_TIMEOUT_SECS", "0"),
        ("COGNIGRAPH_MAX_CONNECTIONS", "0"),
        ("COGNIGRAPH_SHUTDOWN_TIMEOUT_SECS", "0"),
        // There is no unlimited concurrency, so zero is not a way to ask.
        ("COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES", "0"),
        ("COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES", "many"),
        ("COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES", "1.5"),
        ("COGNIGRAPH_PORT", "65536"),
        ("COGNIGRAPH_PORT", "http"),
        ("COGNIGRAPH_HOST", "localhost"),
        ("COGNIGRAPH_HOST", "::1"),
        ("COGNIGRAPH_HOST", "0.0.0.0:3000"),
        ("COGNIGRAPH_HOST", " 127.0.0.1"),
    ] {
        assert_eq!(refused(&[(name, value)]), [name], "{name}={value:?}");
    }
    // Zero keeps its documented meaning where it has one.
    let config = load(&[
        ("COGNIGRAPH_TOKEN_TTL_SECS", "0"),
        ("COGNIGRAPH_RATE_LIMIT_PER_MINUTE", "0"),
        ("COGNIGRAPH_CGQL_MAX_SOURCE_ROWS", "0"),
        ("COGNIGRAPH_LUA_INSTRUCTION_LIMIT", "0"),
        ("COGNIGRAPH_CACHE_BYTES", "0"),
        ("COGNIGRAPH_PORT", "0"),
    ]);
    assert_eq!(config.token_ttl_secs, 0);
    assert_eq!(config.listen_addr.port(), 0);
}

#[test]
fn accepted_spellings_are_read_as_written() {
    let config = load(&[
        ("COGNIGRAPH_HOST", "[::1]"),
        ("COGNIGRAPH_PORT", "8080"),
        ("COGNIGRAPH_AUTH_ENABLED", "true"),
        ("COGNIGRAPH_CGQL_MUTATIONS_ENABLED", " true "),
        ("COGNIGRAPH_QUERY_CACHE_ENABLED", "true"),
        ("COGNIGRAPH_QUERY_CACHE_TTL_SECS", "60"),
        ("COGNIGRAPH_VECTOR_MODE", "sidecar"),
        ("COGNIGRAPH_STORAGE_MODE", "paged"),
        ("COGNIGRAPH_LOG_FORMAT", "json"),
        ("COGNIGRAPH_EMBEDDING_PROVIDER", "gemini"),
        ("GEMINI_API_KEY", "synthetic-key"),
        ("COGNIGRAPH_TOKEN_TTL_SECS", "7776000"),
        ("COGNIGRAPH_JWT_TTL_SECS", "1"),
        ("COGNIGRAPH_REQUEST_TIMEOUT_SECS", "1"),
        ("COGNIGRAPH_HEADER_READ_TIMEOUT_SECS", "5"),
        ("COGNIGRAPH_MAX_CONNECTIONS", "1"),
        ("COGNIGRAPH_SHUTDOWN_TIMEOUT_SECS", "120"),
        ("COGNIGRAPH_RATE_LIMIT_PER_MINUTE", "4294967295"),
        ("COGNIGRAPH_LUA_INSTRUCTION_LIMIT", "5000000"),
        ("COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES", "3"),
        ("COGNIGRAPH_CACHE_BYTES", "1048576"),
    ]);
    assert_eq!(
        config.listen_addr,
        "[::1]:8080".parse::<SocketAddr>().unwrap()
    );
    assert!(config.auth_enabled && config.cgql_mutations_enabled);
    assert!(config.query_cache.enabled);
    assert_eq!(config.query_cache.ttl_secs, 60);
    assert_eq!(config.vector_mode, VectorMode::Sidecar);
    assert_eq!(config.storage_mode, StorageMode::Paged);
    assert_eq!(config.log_format, LogFormat::Json);
    assert_eq!(config.embedding_provider, EmbeddingProvider::Gemini);
    assert_eq!(config.token_ttl_secs, 7_776_000);
    assert_eq!(config.jwt_ttl_secs, 1);
    assert_eq!(config.request_timeout_secs, 1);
    assert_eq!(config.header_read_timeout_secs, 5);
    assert_eq!(config.max_connections, 1);
    assert_eq!(config.shutdown_timeout_secs, 120);
    assert_eq!(config.rate_limit_per_minute, u32::MAX);
    assert_eq!(config.lua_instruction_limit, 5_000_000);
    assert_eq!(config.cgql_max_concurrent_queries, 3);
    assert_eq!(config.cache_bytes, 1_048_576);
}

#[test]
fn text_settings_that_are_empty_count_as_unset() {
    let config = load(&[
        ("COGNIGRAPH_NATIVE_PATH", ""),
        ("COGNIGRAPH_JWT_SECRET", ""),
        ("COGNIGRAPH_ADMIN_PASSWORD", ""),
        ("COGNIGRAPH_GOVERNANCE_ROOT_PUBLIC_KEY", ""),
        ("COGNIGRAPH_UI_DIST", ""),
        ("COGNIGRAPH_HOST", ""),
    ]);
    assert_eq!(config.native_path, None);
    assert_eq!(config.jwt_secret, None);
    assert_eq!(config.admin_password, None);
    assert_eq!(config.governance_root_public_key, None);
    assert_eq!(config.ui_dist, None);
    assert_eq!(config.listen_addr, "0.0.0.0:3000".parse().unwrap());
}

#[test]
fn one_start_reports_every_refused_setting() {
    let pairs = [
        ("COGNIGRAPH_AUTH_ENABLED", "True"),
        ("COGNIGRAPH_STORAGE_MODE", "Paged"),
        ("COGNIGRAPH_RATE_LIMIT_PER_MINUTE", "100/min"),
        ("COGNIGRAPH_QUERY_CACHE_BACKEND", "persistent"),
        ("COGNIGRAPH_TOKEN_TTL_SECS", "90d"),
    ];
    let error = Config::from_settings(Settings::from_pairs(&pairs))
        .err()
        .unwrap();
    let mut names = error.names();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "COGNIGRAPH_AUTH_ENABLED",
            "COGNIGRAPH_QUERY_CACHE_PATH",
            "COGNIGRAPH_RATE_LIMIT_PER_MINUTE",
            "COGNIGRAPH_STORAGE_MODE",
            "COGNIGRAPH_TOKEN_TTL_SECS",
        ]
    );
    let text = error.to_string();
    assert_eq!(text.lines().count(), 5);
    assert!(text.contains("COGNIGRAPH_AUTH_ENABLED must be true or false, got \"True\""));
    assert!(text.contains("COGNIGRAPH_STORAGE_MODE must be one of resident, paged; got \"Paged\""));
}

/// A password in the wrong variable must not be printed by the refusal.
#[test]
fn a_secret_in_a_typed_setting_is_not_echoed() {
    let secret = "synthetic-secret-".to_owned() + &"x".repeat(40);
    let pairs = [("COGNIGRAPH_JWT_TTL_SECS", secret.as_str())];
    let error = Config::from_settings(Settings::from_pairs(&pairs))
        .err()
        .unwrap();
    assert!(!error.to_string().contains("synthetic-secret"));
    // Text settings are never part of a refusal at all.
    let pairs = [
        ("COGNIGRAPH_JWT_SECRET", secret.as_str()),
        ("COGNIGRAPH_AUTH_ENABLED", "True"),
    ];
    let error = Config::from_settings(Settings::from_pairs(&pairs))
        .err()
        .unwrap();
    assert!(!error.to_string().contains("synthetic-secret"));
}

#[cfg(feature = "enterprise")]
#[test]
fn job_and_restore_settings_are_refused_when_unreadable_or_zero() {
    for (name, value) in [
        ("COGNIGRAPH_JOB_INGEST_BATCH_SIZE", "0"),
        ("COGNIGRAPH_JOB_MAX_ACTIVE_TOTAL", "0"),
        ("COGNIGRAPH_JOB_MAX_ACTIVE_PER_TENANT", "0"),
        ("COGNIGRAPH_JOB_ARCHIVE_BATCH_SIZE", "0"),
        ("COGNIGRAPH_JOB_INGEST_BATCH_SIZE", "25 chunks"),
        ("COGNIGRAPH_JOB_RETENTION_SECS", "30d"),
        ("COGNIGRAPH_ALLOW_LEGACY_PROMOTION_IMPORT", "TRUE"),
        ("COGNIGRAPH_ALLOW_LEGACY_PROMOTION_IMPORT", "once"),
    ] {
        assert_eq!(refused(&[(name, value)]), [name], "{name}={value:?}");
    }
    let config = load(&[
        ("COGNIGRAPH_JOB_RETENTION_SECS", "0"),
        ("COGNIGRAPH_JOB_INGEST_BATCH_SIZE", "1"),
        ("COGNIGRAPH_ALLOW_LEGACY_PROMOTION_IMPORT", "true"),
    ]);
    assert_eq!(config.job_retention_secs, 0);
    assert_eq!(config.job_ingest_batch_size, 1);
    assert!(config.allow_legacy_promotion_import);
}
