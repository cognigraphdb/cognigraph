//! The `graph` table of a script.
//!
//! Every binding is a function of the [`Graph`] and of its [`Arguments`]: it
//! reads what it was given, calls the store and gives a Lua value, or fails
//! with an error the script can catch ([`crate::raised`]).

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;

use cognigraph_core::GraphBackend;
use mlua::prelude::*;
use serde_json::{Map, Value};
use tokio::runtime::Handle;

use crate::arguments::Arguments;
use crate::failure::{Cause, Failed};
use crate::raised::{Protected, Raiser};
use crate::transaction::Transaction;
use crate::{Embedder, LuaExecutionControl, null, values};

mod documents;
mod edges;
mod search;
mod transaction;

/// The edge collection of a call that names none.
const DEFAULT_EDGES: &str = cognigraph_core::DEFAULT_EDGE_COLLECTION;

/// What the scripts of an engine work on.
pub struct ScriptHost {
    pub backend: Arc<dyn GraphBackend>,
    /// The runtime that the store's futures run on.
    pub handle: Handle,
    /// Whether scripts may write. The caller derives it from an authenticated
    /// write scope.
    pub allow_writes: bool,
    pub control: LuaExecutionControl,
    /// Turns text into a vector for `graph.embed`.
    pub embedder: Option<Embedder>,
}

type Binding = fn(&Graph, &mut Arguments<'_>) -> Result<LuaValue, Failed>;

/// Every function that reads or writes the store.
const BINDINGS: &[(&str, Binding)] = &[
    ("graph.query", search::query),
    ("graph.get_document", documents::get),
    ("graph.find_documents", documents::find),
    ("graph.create_document", documents::create),
    ("graph.update_document", documents::update),
    ("graph.replace_document", documents::replace),
    ("graph.delete_document", documents::delete),
    ("graph.batch", documents::batch),
    ("graph.neighbors", edges::neighbors),
    ("graph.traverse", edges::traverse),
    ("graph.upsert_edge", edges::upsert),
    ("graph.similarity", search::similarity),
    ("graph.text_search", search::text_search),
    ("graph.embed", search::embed),
    ("graph.transaction", transaction::transaction),
];

/// Puts the `graph` table into the globals.
pub(crate) fn install(
    lua: &Lua,
    raiser: &Raiser,
    protected: Protected,
    host: ScriptHost,
) -> LuaResult<()> {
    let table = lua.create_table()?;
    table.set("backend", host.backend.backend_name())?;
    table.set("query_language", host.backend.query_language().as_str())?;
    table.set("null", null::install(lua)?)?;
    let object = raiser.function(lua, |lua, mut given| {
        let value = given.pop_front().unwrap_or(LuaValue::Nil);
        values::mark_object(lua, value).map(LuaValue::Table)
    })?;
    table.set("object", object)?;

    let graph = Rc::new(Graph {
        host,
        protected,
        running: RefCell::default(),
    });
    for (operation, binding) in BINDINGS {
        let graph = graph.clone();
        let function = raiser.function(lua, move |lua, given| {
            let mut arguments = Arguments::new(lua, &graph.host.control, operation, given);
            binding(&graph, &mut arguments)
        })?;
        let name = operation.strip_prefix("graph.").unwrap_or(operation);
        table.set(name, function)?;
    }
    lua.globals().set("graph", table)
}

/// The store as the bindings reach it.
pub(crate) struct Graph {
    host: ScriptHost,
    protected: Protected,
    running: RefCell<Option<Rc<Transaction>>>,
}

impl Graph {
    /// The store to read from: as it is, or as the running transaction sees
    /// it.
    fn reader(&self) -> Store {
        match self.transaction() {
            Some(transaction) => Store::Seen(transaction),
            None => Store::Whole(self.host.backend.clone()),
        }
    }

    /// Waits for a read, within the script's limits.
    fn read<T>(
        &self,
        operation: &'static str,
        read: impl Future<Output = cognigraph_core::Result<T>>,
    ) -> Result<T, Failed> {
        let done = self.host.control.block_on(&self.host.handle, read)?;
        self.has_room()?;
        done.map_err(|error| Failed::binding(operation, error))
    }

    /// Waits for a write, within the script's limits.
    fn write<T>(
        &self,
        operation: &'static str,
        write: impl Future<Output = cognigraph_core::Result<T>>,
    ) -> Result<T, Failed> {
        let done = self.host.control.block_on_write(&self.host.handle, write)?;
        done.map_err(|error| Failed::binding(operation, error))
    }

    /// Refuses the call unless scripts may write.
    fn writing(&self, operation: &'static str) -> Result<(), Failed> {
        if self.host.allow_writes {
            Ok(())
        } else {
            Err(write_denied(operation))
        }
    }
}

/// See [`Graph::reader`].
enum Store {
    Whole(Arc<dyn GraphBackend>),
    Seen(Rc<Transaction>),
}

impl std::ops::Deref for Store {
    type Target = dyn GraphBackend;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Whole(store) => store.as_ref(),
            Self::Seen(transaction) => transaction.as_ref(),
        }
    }
}

fn write_denied(operation: &'static str) -> Failed {
    Failed::Raised(Cause::Denied {
        operation,
        required_scope: "documents:write",
    })
}

/// What the binding answers with.
fn answer(call: &Arguments<'_>, json: &Value) -> Result<LuaValue, Failed> {
    values::to_lua(call.lua, call.control, json)
}

fn object(fields: Map<String, Value>) -> Value {
    Value::Object(fields)
}
