//! Native CogniGraph backend.

mod build_gate;
mod derivative;
mod dot;
mod memory;
mod metrics;
mod parts;
pub mod repair;
mod row_form;
mod sidecar;
mod storage;
mod storage_export;
mod storage_indexes;
mod storage_rows;
mod storage_snapshot;
mod storage_upgrade;
mod stored_vector;
mod text_index;
mod text_tokenizer;
mod topk;

pub use memory::{BulkInsertRefusal, NativeBackend, StorageMode, UniqueConflict, VectorMode};
pub use metrics::metrics_text;
pub use storage::{MAX_DOCUMENT_DEPTH, check_document_depth};
pub use storage_upgrade::{STORE_FORMAT, earlier_format, upgrade_store};
