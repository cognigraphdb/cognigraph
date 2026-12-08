//! Coverage of the drift check itself: every router fragment is scanned,
//! every path's methods are compared in both editions, method names match
//! whole words, and the Community tenant stubs mirror the Enterprise routes.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::{
    MAIN, MERGED_MODULES, ROOT_MODULES, mounted_routes, route_calls, route_methods,
    spec_method_map, unlisted_merges,
};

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
