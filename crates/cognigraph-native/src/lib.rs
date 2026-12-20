//! Native CogniGraph backend.

mod build_gate;
mod derivative;
mod dot;
mod memory;
pub mod repair;
mod sidecar;
mod storage;
mod storage_export;
mod storage_indexes;
mod storage_snapshot;
mod text_index;
mod topk;

pub use memory::{BulkInsertRefusal, NativeBackend, StorageMode, UniqueConflict, VectorMode};
pub use storage::{MAX_DOCUMENT_DEPTH, check_document_depth};
pub use text_index::validate_text_search_fields;
