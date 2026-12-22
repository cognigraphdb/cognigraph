//! Coverage of the drift check itself: every router fragment is scanned,
//! every path's methods are compared in both editions, method names match
//! whole words, and the Community tenant stubs mirror the Enterprise routes.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::{
    MAIN, MERGED_MODULES, ROOT_MODULES, mounted_routes, route_calls, route_methods,
    spec_method_map, unlisted_merges,
};

#[cfg(feature = "enterprise")]
#[test]
fn job_admission_describes_deferred_startup() {
    let spec: serde_json::Value = serde_json::from_str(super::SPEC).unwrap();
    for path in [
        "/api/jobs",
        "/api/jobs/{id}/retry",
        "/api/construct/draft",
        "/api/sideviews/generate",
    ] {
        let message = spec["paths"][path]["post"]["responses"]["429"]["description"]
            .as_str()
            .unwrap();
        for term in [
            "capacity",
            "startup",
            "Retry-After",
            "replay",
            "tenant store",
            "before",
        ] {
            assert!(message.contains(term), "{path}: {message}");
        }
    }
}

#[test]
fn import_and_job_responses_distinguish_incoming_and_stored_records() {
    let spec: serde_json::Value = serde_json::from_str(super::SPEC).unwrap();
    let paths = &spec["paths"];
    let import = &paths["/api/admin/import"]["post"]["responses"];
    let bad_input = import["400"]["description"].as_str().unwrap();
    assert!(bad_input.contains("_key") && bad_input.contains("_id"));
    let enterprise = cfg!(feature = "enterprise");
    assert_eq!(bad_input.contains("job"), enterprise);
    let conflict = import["409"]["description"].as_str().unwrap();
    assert!(conflict.contains("unique_violation"));
    assert!(conflict.to_lowercase().contains("this request"));
    for phrase in [
        "frozen",
        "digest",
        "nonterminal",
        "queued",
        "worker cleanup",
    ] {
        assert_eq!(conflict.contains(phrase), enterprise, "{conflict}");
    }
    assert_eq!(import.get("503").is_some(), enterprise);
    for path in ["/api/admin/jobs/recover", "/api/admin/promotions/recover"] {
        if enterprise {
            let conflict = paths[path]["post"]["responses"]["409"]["description"]
                .as_str()
                .unwrap();
            assert!(
                conflict.contains("worker") && conflict.contains("retry"),
                "{path}"
            );
        } else {
            assert!(paths.get(path).is_none());
        }
    }
    for (path, method) in [
        ("/api/jobs/{id}", "get"),
        ("/api/admin/jobs/recover", "post"),
        ("/api/admin/import", "post"),
    ] {
        let responses = &paths[path][method]["responses"];
        if enterprise {
            let reason = responses["503"]["description"].as_str().unwrap_or_default();
            assert!(
                reason.contains("stored") && reason.contains("key"),
                "{path}: {reason}"
            );
        } else {
            assert!(responses.get("503").is_none(), "{path}");
        }
    }
}

fn rust_files(directory: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(directory).expect("routes directory is readable") {
        let path = entry.expect("routes entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
}

fn set(methods: &[&str]) -> BTreeSet<String> {
    methods.iter().map(|method| (*method).to_string()).collect()
}

#[test]
fn every_merged_router_fragment_is_scanned() {
    let source_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&source_root.join("routes"), &mut files);
    let mut unlisted = unlisted_merges("main.rs", MAIN);
    for file in files {
        let source = std::fs::read_to_string(&file).expect("route source is readable");
        let name = file
            .strip_prefix(&source_root)
            .unwrap()
            .display()
            .to_string();
        unlisted.extend(unlisted_merges(&name, &source));
    }
    assert!(
        unlisted.is_empty(),
        "router fragments merged but not scanned by openapi_drift: {unlisted:?}"
    );
}

#[test]
fn an_unlisted_merged_fragment_is_reported() {
    let source = "Router::new()\n    .merge(crate::routes::unlisted_feature::router())\n    .merge(local_router())\n";
    assert_eq!(
        unlisted_merges("routes/example.rs", source),
        vec![
            "routes/example.rs merges unlisted_feature::router".to_string(),
            "routes/example.rs merges local_router, which it does not define".to_string(),
        ]
    );
    let defined = format!("{source}\nfn local_router() -> Router {{ Router::new() }}\n");
    assert_eq!(
        unlisted_merges("routes/example.rs", &defined),
        vec!["routes/example.rs merges unlisted_feature::router".to_string()]
    );
    assert!(
        MERGED_MODULES
            .iter()
            .any(|(_, file, _)| *file == "materialized_repairs")
    );
    assert!(ROOT_MODULES.iter().any(|(file, _)| *file == "metrics"));
}

#[test]
fn route_methods_match_whole_words_only() {
    assert_eq!(route_methods("get(forget(target(x)))"), set(&["get"]));
    assert_eq!(route_methods("budget(x).widget(y)"), set(&[]));
    assert_eq!(route_methods("post(a).delete(b)"), set(&["delete", "post"]));
    assert_eq!(route_methods("axum::routing::put(a)"), set(&["put"]));
    assert_eq!(
        route_methods("get(handler).route_layer(layer(post_guard(x)))"),
        set(&["get"])
    );
}

#[test]
fn every_mounted_route_has_the_spec_methods() {
    let documented = spec_method_map();
    let mounted = mounted_routes();
    let mut drift = Vec::new();
    for (path, methods) in &mounted {
        match documented.get(path) {
            Some(spec) if spec == methods => {}
            Some(spec) => drift.push(format!("{path}: router {methods:?}, spec {spec:?}")),
            None => drift.push(format!("{path}: router {methods:?}, spec none")),
        }
    }
    assert!(
        drift.is_empty(),
        "route methods drifted from openapi.yaml: {drift:#?}"
    );
    assert!(
        mounted.values().all(|methods| !methods.is_empty()),
        "a mounted route has no recognised method: {mounted:?}"
    );
}

#[test]
fn community_tenant_stubs_mirror_the_enterprise_tenant_routes() {
    // Community mounts these stubs to answer every tenant call with a stable
    // "requires Enterprise" error; they are left out of the Community
    // specification on purpose. They must offer exactly the paths and
    // methods the Enterprise router documents, no more and no fewer.
    fn table(source: &str) -> BTreeMap<String, BTreeSet<String>> {
        let mut table: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (path, expression) in route_calls(source) {
            table
                .entry(path)
                .or_default()
                .extend(route_methods(&expression));
        }
        table
    }
    let stubs = table(include_str!("../routes/tenants_community.rs"));
    let enterprise = table(include_str!("../routes/tenants.rs"));
    assert_eq!(stubs, enterprise);
    assert_eq!(stubs.len(), 4, "tenant route extraction broke");
}

#[test]
fn generation_schema_covers_historical_and_current_plans() {
    let spec: serde_json::Value = serde_json::from_str(super::SPEC).unwrap();
    let plan = &spec["components"]["schemas"]["SemanticRepairMaterializationPlan"];
    if cfg!(feature = "enterprise") {
        assert_eq!(
            plan["properties"]["materializer_version"]["enum"],
            serde_json::json!(["1", "2"])
        );
    } else {
        assert!(plan.is_null());
    }
}

#[test]
fn search_range_and_continuation_contracts() {
    let spec: serde_json::Value = serde_json::from_str(super::SPEC).unwrap();
    let paths = &spec["paths"];
    for name in ["vector", "semantic", "hybrid", "graph-augmented"] {
        let description =
            paths[format!("/api/search/{name}")]["post"]["responses"]["400"]["description"]
                .as_str()
                .unwrap();
        for term in [
            "indexed dimensions",
            "empty index",
            "sidecar",
            "127",
            "norm",
        ] {
            assert!(description.contains(term), "{name}: {term}");
        }
    }
    let hybrid = paths["/api/search/hybrid"]["post"]["responses"]["400"]["description"]
        .as_str()
        .unwrap();
    assert!(hybrid.contains("empty index contributes no hits from the primary vector leg"));
    assert!(hybrid.contains("Text and eligible side-view matches"));
    let tenant = &paths["/api/tenants/{name}"]["delete"];
    let archive = &paths["/api/admin/jobs/archive"]["post"];
    if cfg!(feature = "enterprise") {
        let responses = &tenant["responses"];
        let timeout = responses["408"]["description"].as_str().unwrap();
        for term in [
            "COGNIGRAPH_REQUEST_TIMEOUT_SECS",
            "incarnation",
            "deleting_since",
        ] {
            assert!(timeout.contains(term));
        }
        assert!(
            responses["409"]["description"]
                .as_str()
                .unwrap()
                .contains("COGNIGRAPH_TENANT_DRAIN_TIMEOUT_SECS")
        );
        for term in ["before_ms", "dry_run true", "fresh first page"] {
            assert!(archive["description"].as_str().unwrap().contains(term));
        }
    } else {
        assert!(tenant.is_null() && archive.is_null());
    }
}

#[test]
fn deployment_identifiers_are_required_nullable_hex_strings() {
    let spec: serde_json::Value = serde_json::from_str(super::SPEC).unwrap();
    let schemas = &spec["components"]["schemas"];
    for (name, field, target) in [
        (
            "IntentPayload",
            "expected_deployment_head_decision_id",
            "DeploymentDecisionId",
        ),
        (
            "IntentPayload",
            "rollback_target_generation_id",
            "GenerationId",
        ),
        (
            "Selection",
            "prior_semantic_repair_generation_id",
            "GenerationId",
        ),
        (
            "Decision",
            "expected_deployment_head_decision_id",
            "DeploymentDecisionId",
        ),
        (
            "Decision",
            "predecessor_deployment_decision_id",
            "DeploymentDecisionId",
        ),
    ] {
        let component = &schemas[format!("SemanticRepairDeployment{name}")];
        if !cfg!(feature = "enterprise") {
            assert!(component.is_null());
            continue;
        }
        let property = &component["properties"][field];
        assert!(
            component["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|key| key == field)
        );
        assert_eq!(property["type"], "string");
        assert_eq!(property["nullable"], true);
        assert_eq!(property["pattern"], "^[0-9a-f]{64}$");
        assert_eq!(
            property["pattern"],
            schemas[format!("SemanticRepair{target}")]["pattern"]
        );
        assert!(property.get("allOf").is_none());
        if field == "rollback_target_generation_id" {
            let description = property["description"].as_str().unwrap();
            assert!(description.contains("preceding distinct promotion"));
            assert!(
                description.contains("replay") && description.contains("immediate predecessor")
            );
        }
    }
}

#[cfg(feature = "enterprise")]
#[test]
fn evidence_conflicts_distinguish_refusal_from_a_write_block() {
    let spec: serde_json::Value = serde_json::from_str(super::SPEC).unwrap();
    let reason =
        spec["paths"]["/api/promotions/evidence"]["post"]["responses"]["409"]["description"]
            .as_str()
            .unwrap();
    // The promotion registration test compares the result examples with
    // observed health and subsequent writes. Keep the other cases explicit.
    for term in [
        "No evidence is stored",
        "invalid frozen evaluation or archive copy",
        "input digest mismatch",
        "answers 503 and also blocks writes",
        "GET /api/admin/promotions/status",
        "POST /api/admin/promotions/recover",
        "missing result",
        "result space",
        "not a succeeded evaluation",
        "without a frozen promotion context",
        "receipt that cannot be parsed or names another tenant or incarnation",
        "invalid receipt timestamps",
        "explicit recall_ok or restraint_ok flags that are non-boolean or disagree with the counts",
        "receipt whose digest contradicts the stored score",
        "status check can itself block writes",
    ] {
        assert!(reason.contains(term), "{reason}");
    }
}
