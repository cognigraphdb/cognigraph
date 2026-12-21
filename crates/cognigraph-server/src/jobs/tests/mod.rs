use super::*;
use crate::system_collections::SIDE_VIEWS_COLLECTION;
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;

mod fixtures;
use fixtures::*;

mod sideviews;

mod cursor_versions;
mod sideview_execution;
mod sideview_keys;
use sideviews::*;

mod draft_payload;
use draft_payload::*;

mod draft_execution;

mod draft_concurrency;
mod draft_resume;
mod draft_stored_checks;
mod model_batch;
mod record_storage;

mod evaluation;

mod transitions;

mod recovery;

mod cleanup;
mod dispatch_handoff;
mod retry_and_scope;

mod catalog;

mod capacity;

mod fairness;

mod archival;
mod snapshot_frozen;
mod snapshot_original_schema;

mod archive_paging;

mod panic_cleanup;

mod stranded;

mod space_identity;

mod provider_failure;

mod final_batch_cancel;

mod busy_store;

mod poisoned_locks;

mod unreadable_records;

mod refused_claims;
