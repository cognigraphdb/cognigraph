//! Lua scripting engine for CogniGraph.
//!
//! Provides a sandboxed Lua (LuaJIT) environment for graph queries.
//! Graph primitives are exposed as Lua functions via a `graph` global table.
//!
//! # Example Lua scripts
//!
//! ```lua
//! -- Find all documents in a collection
//! local docs = graph.query("FOR doc IN documents RETURN doc")
//!
//! -- Get a specific document
//! local doc = graph.get_document("documents", "123")
//!
//! -- Traverse relationships from a document
//! local paths = graph.traverse("documents/123", {
//!     edge_collection = "document_relations",
//!     max_depth = 3,
//!     direction = "outbound"
//! })
//!
//! -- Get neighbors of a vertex
//! local edges = graph.neighbors("documents/123", { direction = "outbound" })
//!
//! -- Custom processing with full Lua capabilities
//! local results = {}
//! for _, path in ipairs(paths) do
//!     if path.score > 0.5 then
//!         table.insert(results, path)
//!     end
//! end
//! return results
//! ```

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

mod arguments;
mod binding_limits;
mod bindings;
mod characters;
mod control;
mod failure;
mod host;
mod insert;
mod null;
mod numbers;
mod patterns;
mod place;
mod raised;
mod reader;
mod reentry;
mod runtime;
mod sandbox;
mod sort;
mod stack;
mod transaction;
mod values;
mod watch;

pub use bindings::ScriptHost;
pub use control::{DEFAULT_INSTRUCTION_LIMIT, LuaExecutionControl};
pub use failure::{ScriptError, ScriptFailure, ScriptStop};
pub use runtime::LuaEngine;

/// The vector of a text, made by the host's embedding provider.
pub type Embedding = Pin<Box<dyn Future<Output = cognigraph_core::Result<Vec<f64>>> + Send>>;

/// What `graph.embed` calls.
pub type Embedder = Arc<dyn Fn(String) -> Embedding + Send + Sync>;
