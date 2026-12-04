//! CG-111: the CGQL budgets the server applies have finite defaults.
//! CG-115: a budget that cannot be read is refused, not switched off.

use cognigraph_core::settings::Settings;

use super::{Config, default_cgql_time_budget_ms};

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
fn the_time_budget_follows_the_request_timeout_unless_set() {
    // Nine tenths, so the query's refusal is answered before the timeout.
    assert_eq!(default_cgql_time_budget_ms(30), 27_000);
    assert_eq!(default_cgql_time_budget_ms(1), 900);
    assert_eq!(default_cgql_time_budget_ms(u64::MAX), u64::MAX);
    assert_eq!(load(&[]).cgql_time_budget_ms, 27_000);
    let timeout = ("COGNIGRAPH_REQUEST_TIMEOUT_SECS", "10");
    assert_eq!(load(&[timeout]).cgql_time_budget_ms, 9_000);
    let budget = |text| ("COGNIGRAPH_CGQL_TIME_BUDGET_MS", text);
    assert_eq!(load(&[timeout, budget("250")]).cgql_time_budget_ms, 250);
    assert_eq!(load(&[budget(" 250 ")]).cgql_time_budget_ms, 250);
    // An explicit zero is the only way to switch the budget off.
    assert_eq!(load(&[budget("0")]).cgql_time_budget_ms, 0);
    // What cannot be read is refused: it used to become the default, and a
    // row cap written the same way used to become "unlimited".
    for text in ["soon", "-1", "5s", "27000ms", "2.7e4", ""] {
        assert_eq!(
            refused(&[budget(text)]),
            ["COGNIGRAPH_CGQL_TIME_BUDGET_MS"],
            "{text:?}"
        );
    }
    // A refused request timeout does not also blame the budget derived
    // from it.
    assert_eq!(
        refused(&[("COGNIGRAPH_REQUEST_TIMEOUT_SECS", "30s")]),
        ["COGNIGRAPH_REQUEST_TIMEOUT_SECS"]
    );
}

#[test]
fn row_and_memory_limits_default_to_finite_values() {
    let rows = cognigraph_query::DEFAULT_MAX_INTERMEDIATE_ROWS;
    let bytes = cognigraph_query::DEFAULT_MAX_MEMORY_BYTES;
    assert!(rows > 0 && bytes > 0);
    let defaults = load(&[]);
    assert_eq!(defaults.cgql_max_intermediate_rows, rows);
    assert_eq!(defaults.cgql_max_memory_bytes, bytes);
    assert_eq!(defaults.cgql_max_source_rows, 0);
    let set = load(&[
        ("COGNIGRAPH_CGQL_MAX_INTERMEDIATE_ROWS", "5000"),
        ("COGNIGRAPH_CGQL_MAX_MEMORY_BYTES", "0"),
        ("COGNIGRAPH_CGQL_MAX_SOURCE_ROWS", "1000000"),
    ]);
    assert_eq!(set.cgql_max_intermediate_rows, 5_000);
    assert_eq!(set.cgql_max_memory_bytes, 0);
    assert_eq!(set.cgql_max_source_rows, 1_000_000);
    for name in [
        "COGNIGRAPH_CGQL_MAX_INTERMEDIATE_ROWS",
        "COGNIGRAPH_CGQL_MAX_MEMORY_BYTES",
        "COGNIGRAPH_CGQL_MAX_SOURCE_ROWS",
    ] {
        // `1e+06` is how a Helm chart renders 1000000 from a values file.
        for text in ["lots", "10k", "1e+06", "1GiB", "18446744073709551616"] {
            assert_eq!(refused(&[(name, text)]), [name], "{name}={text:?}");
        }
    }
}

#[test]
fn zero_means_unlimited_in_the_budget_handed_to_the_executor() {
    let mut config = load(&[]);
    config.cgql_max_source_rows = 0;
    config.cgql_time_budget_ms = 0;
    config.cgql_max_intermediate_rows = 0;
    config.cgql_max_memory_bytes = 0;
    assert_eq!(
        config.cgql_budget(),
        cognigraph_query::ExecutionBudget::unlimited()
    );
    config.cgql_max_source_rows = 7;
    config.cgql_time_budget_ms = 8;
    config.cgql_max_intermediate_rows = 9;
    config.cgql_max_memory_bytes = 10;
    assert_eq!(
        config.cgql_budget(),
        cognigraph_query::ExecutionBudget {
            max_source_rows: Some(7),
            time_budget_ms: Some(8),
            max_intermediate_rows: Some(9),
            max_memory_bytes: Some(10),
        }
    );
}
