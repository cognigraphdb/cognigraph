//! Collection-name rules: any name the store holds is imported unchanged,
//! since CGQL reads it between backticks, except one CGQL keeps for the
//! variables it generates and one the server owns. The prefixes mirror
//! `is_generated_var` in `cognigraph-query/src/ast.rs`; `names_tests.rs`
//! parses that source and fails when they drift.

use super::report::Problem;

/// CGQL refuses to read a variable or a collection with such a name, even
/// quoted, so documents imported under it could not be queried.
pub(crate) const GENERATED_PREFIXES: [&str; 3] = ["$sq", "$edge_", "$path_"];

/// Collections the server owns: managed and generated records. An
/// ArangoDB collection with one of these names would be taken for them.
fn server_owned(name: &str) -> bool {
    use cognigraph_core::snapshot::{GENERATED_COLLECTIONS, MANAGED_COLLECTIONS};
    MANAGED_COLLECTIONS.contains(&name) || GENERATED_COLLECTIONS.contains(&name)
}

/// `None` when the name can be imported unchanged.
pub(crate) fn check(name: &str) -> Option<Problem> {
    let generated = GENERATED_PREFIXES.iter().any(|p| name.starts_with(p));
    if generated || cognigraph_core::validate_collection_name(name).is_err() {
        return Some(Problem::new("incompatible_collection_name").collection(name));
    }
    if server_owned(name) {
        return Some(Problem::new("reserved_collection_name").collection(name));
    }
    None
}

#[cfg(test)]
#[path = "names_tests.rs"]
mod tests;
