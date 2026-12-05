use super::*;

#[test]
fn control_governed_and_generated_collections_are_imported_together() {
    for name in [
        "_users",
        "_cognigraph_jobs",
        "_",
        "facts",
        "chunks",
        "side_views",
        "construction_refusals",
        "fact_semantics",
        "space_types",
    ] {
        assert!(imported_together(name), "{name}");
    }
}

#[test]
fn application_collections_may_be_split() {
    for name in [
        "notes",
        "users",
        "facts_archive",
        "my_chunks",
        "Facts",
        "",
        "side-views",
    ] {
        assert!(!imported_together(name), "{name}");
    }
}
