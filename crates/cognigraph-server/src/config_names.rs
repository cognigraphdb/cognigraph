//! Every `COGNIGRAPH_*` name a CogniGraph program reads.
//!
//! Other programs share the prefix (the CLI, the container image, the build
//! and release tooling, the test harnesses), so the server checks names
//! against this registry rather than refusing whatever it does not read
//! itself. A name in none of the lists stops the start: it is a misspelling,
//! and the setting the operator meant is not in effect.

use cognigraph_core::settings::SettingError;

const PREFIX: &str = "COGNIGRAPH_";

/// Read by the server in both editions. A Community build reads the
/// multi-tenant, governance and artifact names only to refuse them.
pub(crate) const SERVER: &[&str] = &[
    "COGNIGRAPH_ADMIN_PASSWORD",
    "COGNIGRAPH_ARTIFACT_CAS_ROOT",
    "COGNIGRAPH_ARTIFACT_SOURCE",
    "COGNIGRAPH_AUTH_ENABLED",
    "COGNIGRAPH_CACHE_BYTES",
    "COGNIGRAPH_CORS_ALLOWED_ORIGINS",
    "COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES",
    "COGNIGRAPH_CGQL_MAX_INTERMEDIATE_ROWS",
    "COGNIGRAPH_CGQL_MAX_MEMORY_BYTES",
    "COGNIGRAPH_CGQL_MAX_SOURCE_ROWS",
    "COGNIGRAPH_CGQL_MUTATIONS_ENABLED",
    "COGNIGRAPH_CGQL_TIME_BUDGET_MS",
    "COGNIGRAPH_DATA_DIR",
    "COGNIGRAPH_EMBEDDING_API_KEY",
    "COGNIGRAPH_EMBEDDING_BASE_URL",
    "COGNIGRAPH_EMBEDDING_DIMENSIONS",
    "COGNIGRAPH_EMBEDDING_INPUT_HINTS",
    "COGNIGRAPH_EMBEDDING_MODEL",
    "COGNIGRAPH_EMBEDDING_PROVIDER",
    "COGNIGRAPH_EMBEDDING_TIMEOUT_SECS",
    "COGNIGRAPH_GEMINI_VERTEX_LOCATION",
    "COGNIGRAPH_GEMINI_VERTEX_PROJECT",
    "COGNIGRAPH_GOVERNANCE_ROOT_PUBLIC_KEY",
    "COGNIGRAPH_HEADER_READ_TIMEOUT_SECS",
    "COGNIGRAPH_HOST",
    "COGNIGRAPH_HOST_ADMIN_PASSWORD",
    "COGNIGRAPH_JWT_SECRET",
    "COGNIGRAPH_JWT_TTL_SECS",
    "COGNIGRAPH_LOGIN_FAILURE_LIMIT",
    "COGNIGRAPH_LOG_FORMAT",
    "COGNIGRAPH_LUA_INSTRUCTION_LIMIT",
    "COGNIGRAPH_MAX_CONNECTIONS",
    "COGNIGRAPH_NATIVE_PATH",
    "COGNIGRAPH_PAGE_CACHE_BYTES",
    "COGNIGRAPH_PORT",
    "COGNIGRAPH_QUERY_CACHE_BACKEND",
    "COGNIGRAPH_QUERY_CACHE_ENABLED",
    "COGNIGRAPH_QUERY_CACHE_MAX_BYTES",
    "COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES",
    "COGNIGRAPH_QUERY_CACHE_PATH",
    "COGNIGRAPH_QUERY_CACHE_SIMILARITY_FLOOR",
    "COGNIGRAPH_QUERY_CACHE_STRONG_THRESHOLD",
    "COGNIGRAPH_QUERY_CACHE_TTL_SECS",
    "COGNIGRAPH_RATE_LIMIT_PER_MINUTE",
    "COGNIGRAPH_REQUEST_TIMEOUT_SECS",
    "COGNIGRAPH_SHUTDOWN_TIMEOUT_SECS",
    "COGNIGRAPH_STORAGE_MODE",
    "COGNIGRAPH_TOKEN_TTL_SECS",
    "COGNIGRAPH_UI_DIST",
    "COGNIGRAPH_VECTOR_MODE",
];

/// Read only by an Enterprise server; a Community build refuses them
/// because nothing in it would act on them.
pub(crate) const SERVER_ENTERPRISE: &[&str] = &[
    "COGNIGRAPH_ALLOW_LEGACY_PROMOTION_IMPORT",
    "COGNIGRAPH_ARTIFACT_MAX_CUSTODY_BYTES",
    "COGNIGRAPH_ARTIFACT_MAX_EVALUATION_BYTES",
    "COGNIGRAPH_COMPLETION_MODEL",
    "COGNIGRAPH_COMPLETION_PROVIDER",
    "COGNIGRAPH_JOB_ARCHIVE_BATCH_SIZE",
    "COGNIGRAPH_JOB_INGEST_BATCH_SIZE",
    "COGNIGRAPH_JOB_MAX_ACTIVE_PER_TENANT",
    "COGNIGRAPH_JOB_MAX_ACTIVE_TOTAL",
    "COGNIGRAPH_JOB_MODEL_BATCH_SIZE",
    "COGNIGRAPH_JOB_RETENTION_SECS",
    "COGNIGRAPH_JUDGE_MODEL",
    "COGNIGRAPH_JUDGE_PARTNER_MODEL",
    "COGNIGRAPH_MAX_OPEN_TENANT_STORES",
    "COGNIGRAPH_SIDEVIEWS_MODEL",
    "COGNIGRAPH_SIDEVIEWS_PROVIDER",
    "COGNIGRAPH_TENANT_DRAIN_TIMEOUT_SECS",
    "COGNIGRAPH_TENANT_STORE_IDLE_SECS",
];

/// Read by the CLI, which may share the server's environment.
pub(crate) const CLI: &[&str] = &[
    "COGNIGRAPH_CLI_TIMEOUT_SECS",
    "COGNIGRAPH_PASSWORD",
    "COGNIGRAPH_TOKEN",
    "COGNIGRAPH_URL",
];

/// Read by the container image's start-up step.
pub(crate) const CONTAINER: &[&str] = &["COGNIGRAPH_CONTAINER_INIT"];

/// Read by development tooling, never by a deployed program.
pub(crate) const TOOLING: &[&str] = &[
    // Build, release and publication tooling.
    "COGNIGRAPH_EDITION",
    "COGNIGRAPH_HISTORY_REMOVAL_MANIFEST",
    "COGNIGRAPH_INITIAL_PUBLICATION_MANIFEST",
    "COGNIGRAPH_RELEASE_TAG",
    "COGNIGRAPH_REVISION",
    "COGNIGRAPH_ROOT",
    "COGNIGRAPH_VERSION",
    // Test harnesses.
    "COGNIGRAPH_LIVE_LLM",
    "COGNIGRAPH_M26_LIVE_FIXTURE_DIR",
    "COGNIGRAPH_PROMOTION_LIVE_FIXTURE_DIR",
];

/// Families of names another program owns: the console's development
/// server reads every `COGNIGRAPH_UI_DEV_*` variable.
pub(crate) const KNOWN_PREFIXES: &[&str] = &["COGNIGRAPH_UI_DEV_"];

/// A refusal for each `COGNIGRAPH_*` name, in any letter case, that no
/// CogniGraph program reads.
pub(crate) fn unknown(names: &[String]) -> Vec<SettingError> {
    names
        .iter()
        .filter(|name| name.to_ascii_uppercase().starts_with(PREFIX) && !is_known(name))
        .map(|name| SettingError {
            name: name.clone(),
            problem: format!(
                "is not read by any CogniGraph program, so it has no effect; did you mean {}?",
                nearest(name)
            ),
        })
        .collect()
}

fn is_known(name: &str) -> bool {
    registered().any(|known| known == name)
        || KNOWN_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix) && name.len() > prefix.len())
}

fn registered() -> impl Iterator<Item = &'static str> {
    SERVER
        .iter()
        .chain(SERVER_ENTERPRISE)
        .chain(CLI)
        .chain(CONTAINER)
        .chain(TOOLING)
        .copied()
}

/// The registered name closest to `name`, compared in upper case; the
/// first listed wins a tie.
pub(crate) fn nearest(name: &str) -> &'static str {
    let wanted = name.to_ascii_uppercase();
    let mut best = ("", usize::MAX);
    for known in registered() {
        let distance = edit_distance(wanted.as_bytes(), known.as_bytes());
        if distance < best.1 {
            best = (known, distance);
        }
    }
    best.0
}

/// Edits (insert, delete, replace, or swap two neighbours) that turn one
/// name into the other.
fn edit_distance(a: &[u8], b: &[u8]) -> usize {
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1)
                .min(rows[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    rows[a.len()][b.len()]
}

#[cfg(test)]
#[path = "config_names_tests.rs"]
mod tests;
