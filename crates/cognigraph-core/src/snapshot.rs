//! Facts about the snapshot format that the server and its clients share:
//! how large one import request may be, and which collections must arrive
//! in the same request.

/// The largest snapshot body one import request may carry. A snapshot of
/// any size is restored by sending it in parts below this limit; import is
/// additive, so parts apply one after another.
pub const IMPORT_BODY_LIMIT: usize = 1024 * 1024 * 1024;

/// Semantic authority and deterministically derived graph collections. They
/// keep ordinary names so generic reads work; only typed internal workflows
/// write them.
pub const MANAGED_COLLECTIONS: [&str; 8] = [
    "space_types",
    "neurons",
    "review_policies",
    "eval_specs",
    "entities",
    "chunks",
    "mentions",
    "facts",
];

/// Machine-generated retrieval side views.
pub const SIDE_VIEWS_COLLECTION: &str = "side_views";

/// Ledger of what the construction gates refused.
pub const REFUSALS_COLLECTION: &str = "construction_refusals";

/// Machine-generated, non-authoritative collections with ordinary names.
pub const GENERATED_COLLECTIONS: [&str; 3] =
    [SIDE_VIEWS_COLLECTION, "fact_semantics", REFUSALS_COLLECTION];

/// Whether `name` holds control, governed or generated records rather than
/// application data. An import validates these records against each other
/// and against the store, so a snapshot's records of this kind are sent
/// together, in one request, after its application data.
pub fn imported_together(name: &str) -> bool {
    name.starts_with('_')
        || MANAGED_COLLECTIONS.contains(&name)
        || GENERATED_COLLECTIONS.contains(&name)
}

#[cfg(test)]
#[path = "snapshot_tests.rs"]
mod tests;
