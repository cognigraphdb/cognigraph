//! `graph.transaction`, and what the bindings that write do inside one.

use std::cell::RefCell;
use std::rc::Rc;

use cognigraph_core::{CogniGraphError, MAX_BATCH_OPS};
use mlua::prelude::*;
use serde_json::Value;

use super::Graph;
use crate::ScriptStop;
use crate::arguments::Arguments;
use crate::failure::Failed;
use crate::transaction::{NoRoom, Transaction, Write};

/// How often the function runs before the transaction gives up on clients
/// that keep changing what it reads.
const MOST_ATTEMPTS: u32 = 1_000;

/// `graph.transaction(work)`: what `work` returns. Its writes are made
/// together when it has ended, and only if nothing it has read was changed
/// since; if something was, it runs again.
pub(super) fn transaction(graph: &Graph, call: &mut Arguments<'_>) -> Result<LuaValue, Failed> {
    let work = call.function("work")?;
    call.end()?;
    if graph.transaction().is_some() {
        return Err(Failed::misuse(format!(
            "{}: a transaction runs already; everything inside it is written together",
            call.operation
        )));
    }
    for _ in 0..MOST_ATTEMPTS {
        let running = Running::begin(graph);
        // Called from here and not from Lua, so that it cannot yield and leave
        // the transaction open.
        let ended = graph.protected.call(&work);
        let transaction = running.end();
        let result = match ended {
            Ok(values) => one_value(call.operation, values),
            Err(failed) => Err(failed),
        };
        if result.is_ok() && transaction.has_writes() {
            let host = &graph.host;
            let commit = transaction.commit();
            match host.control.block_on_write(&host.handle, commit)? {
                Ok(()) => return result,
                Err(_) if transaction.changed() => {}
                Err(error) => return Err(Failed::binding(call.operation, error)),
            }
        } else if !transaction.changed() {
            // Everything that was read held at one moment, so a failure is
            // not the effect of reads that do not belong together.
            return result;
        }
        call.control.check()?;
    }
    Err(Failed::binding(
        call.operation,
        CogniGraphError::DocumentConflict(format!(
            "others changed what the transaction reads during each of {MOST_ATTEMPTS} attempts; \
             nothing is written"
        )),
    ))
}

fn one_value(operation: &str, mut values: LuaMultiValue) -> Result<LuaValue, Failed> {
    match values.len() {
        0 | 1 => Ok(values.pop_front().unwrap_or(LuaValue::Nil)),
        count => Err(Failed::misuse(format!(
            "{operation}: the function returned {count} values; return one, such as a table that \
             holds them"
        ))),
    }
}

/// The transaction that the bindings of a [`Graph`] work in, until this is
/// dropped: a stop leaves the function as an unwind.
struct Running<'a>(&'a RefCell<Option<Rc<Transaction>>>);

impl<'a> Running<'a> {
    fn begin(graph: &'a Graph) -> Self {
        let store = graph.host.backend.clone();
        let transaction = Transaction::new(store, graph.host.control.memory_limit());
        graph.running.replace(Some(Rc::new(transaction)));
        Self(&graph.running)
    }

    fn end(self) -> Rc<Transaction> {
        self.0.take().expect("a transaction ends once")
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.take();
    }
}

impl Graph {
    pub(super) fn transaction(&self) -> Option<Rc<Transaction>> {
        self.running.borrow().clone()
    }

    /// Fails when the running transaction holds more than the script may. Ask
    /// after every read: what it notes stays until the transaction ends.
    pub(super) fn has_room(&self) -> Result<(), Failed> {
        match self.transaction() {
            Some(transaction) if transaction.is_full() => Err(ScriptStop::MemoryLimit.into()),
            _ => Ok(()),
        }
    }

    /// Keeps a write for the commit and gives the document as it will be, or
    /// null for a deleted one.
    pub(super) fn keep(
        &self,
        operation: &'static str,
        transaction: &Transaction,
        write: Write,
    ) -> Result<Value, Failed> {
        let kept = transaction.keep(write);
        kept.map(Option::unwrap_or_default)
            .map_err(|no_room| match no_room {
                NoRoom::Memory => ScriptStop::MemoryLimit.into(),
                NoRoom::Operations => Failed::binding(
                    operation,
                    CogniGraphError::ValidationError(format!(
                        "a transaction may hold at most {MAX_BATCH_OPS} writes"
                    )),
                ),
            })
    }
}
