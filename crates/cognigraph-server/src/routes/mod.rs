pub mod admin;
pub mod auth;
pub mod batch;
pub mod cache;
#[cfg(test)]
mod collection_name_tests;
pub mod collections;
#[cfg(feature = "enterprise")]
pub mod construct;
#[cfg(test)]
mod document_lookup_tests;
pub mod documents;
#[cfg(test)]
mod float_roundtrip_tests;
#[cfg(feature = "enterprise")]
pub mod governance;
pub mod graph;
pub mod health;
#[cfg(feature = "enterprise")]
pub mod jobs;
#[cfg(test)]
mod key_portability_tests;
pub mod lua;
mod lua_errors;
#[cfg(feature = "enterprise")]
pub mod materialized_repairs;
pub mod metrics;
#[cfg(all(test, feature = "enterprise"))]
mod neuron_lifecycle_tests;
#[cfg(all(test, feature = "enterprise"))]
mod neuron_read_failure_tests;
#[cfg(feature = "enterprise")]
pub(crate) mod neuron_transitions;
#[cfg(feature = "enterprise")]
pub mod neurons;
#[cfg(test)]
mod parallel_mutation_tests;
#[cfg(feature = "enterprise")]
pub mod promotions;
pub mod query;
pub mod search;
#[cfg(feature = "enterprise")]
pub mod semantic_repairs;
#[cfg(feature = "enterprise")]
pub mod sideviews;
#[cfg(test)]
mod snapshot_container_tests;
#[cfg(feature = "enterprise")]
pub(crate) mod stored_reads;
#[cfg(feature = "enterprise")]
pub mod tenants;
#[cfg(not(feature = "enterprise"))]
#[path = "tenants_community.rs"]
pub mod tenants;
pub mod users;
