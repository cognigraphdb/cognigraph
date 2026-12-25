//! Single documents, lists of them, and batches of writes.

use cognigraph_core::{BatchOp, check_batch_size};
use mlua::prelude::*;
use serde_json::{Value, json};

use super::{Graph, answer, object};
use crate::arguments::Arguments;
use crate::failure::Failed;
use crate::values;

/// `graph.get_document(collection, key)`: the document, or `nil`.
pub(super) fn get(graph: &Graph, call: &mut Arguments<'_>) -> Result<LuaValue, Failed> {
    let (collection, key) = (call.text("collection")?, call.text("key")?);
    call.end()?;
    let store = graph.reader();
    let read = store.get_document(&collection, &key);
    match graph.read(call.operation, read)? {
        Some(document) => answer(call, &document),
        None => Ok(LuaValue::Nil),
    }
}

/// `graph.find_documents(collection, { limit = 100, offset = 0 })`
pub(super) fn find(graph: &Graph, call: &mut Arguments<'_>) -> Result<LuaValue, Failed> {
    let collection = call.text("collection")?;
    let mut options = call.options(&["limit", "offset"])?;
    let offset = options.offset()?;
    let limit = options.rows(offset.unwrap_or(0), 100)?;
    let store = graph.reader();
    let read = store.list_documents(&collection, Some(limit), offset);
    let documents = graph.read(call.operation, read)?;
    answer(call, &Value::Array(documents))
}

/// `graph.create_document(collection, doc)`: `{ collection, key, _id }`.
pub(super) fn create(graph: &Graph, call: &mut Arguments<'_>) -> Result<LuaValue, Failed> {
    graph.writing(call.operation)?;
    let (collection, doc) = (call.text("collection")?, call.object("doc")?);
    call.end()?;
    let id = match graph.transaction() {
        Some(transaction) => {
            let write = graph.read(call.operation, transaction.create(&collection, doc))?;
            let id = write.id();
            graph.keep(call.operation, &transaction, write)?;
            id
        }
        None => {
            let write = graph.host.backend.create_document(&collection, object(doc));
            graph.write(call.operation, write)?
        }
    };
    let made = json!({ "_id": id.full_id(), "collection": id.collection, "key": id.key });
    answer(call, &made)
}

/// `graph.update_document(collection, key, merge)`: the updated document.
pub(super) fn update(graph: &Graph, call: &mut Arguments<'_>) -> Result<LuaValue, Failed> {
    graph.writing(call.operation)?;
    let (collection, key) = (call.text("collection")?, call.text("key")?);
    let merge = call.object("merge")?;
    call.end()?;
    let updated = match graph.transaction() {
        Some(transaction) => {
            let write = transaction.update(&collection, &key, merge);
            let write = graph.read(call.operation, write)?;
            graph.keep(call.operation, &transaction, write)?
        }
        None => {
            let backend = &graph.host.backend;
            let write = backend.update_document(&collection, &key, object(merge));
            graph.write(call.operation, write)?
        }
    };
    answer(call, &updated)
}

/// `graph.replace_document(collection, key, doc)`: the new document.
pub(super) fn replace(graph: &Graph, call: &mut Arguments<'_>) -> Result<LuaValue, Failed> {
    graph.writing(call.operation)?;
    let (collection, key) = (call.text("collection")?, call.text("key")?);
    let doc = call.object("doc")?;
    call.end()?;
    let replaced = match graph.transaction() {
        Some(transaction) => {
            let write = transaction.replace(&collection, &key, doc);
            let write = graph.read(call.operation, write)?;
            graph.keep(call.operation, &transaction, write)?
        }
        None => {
            let backend = &graph.host.backend;
            let write = backend.replace_document(&collection, &key, object(doc));
            graph.write(call.operation, write)?
        }
    };
    answer(call, &replaced)
}

/// `graph.delete_document(collection, key)`: whether there was one.
pub(super) fn delete(graph: &Graph, call: &mut Arguments<'_>) -> Result<LuaValue, Failed> {
    graph.writing(call.operation)?;
    let (collection, key) = (call.text("collection")?, call.text("key")?);
    call.end()?;
    let deleted = match graph.transaction() {
        Some(transaction) => {
            let write = graph.read(call.operation, transaction.delete(&collection, &key))?;
            let found = write.is_some();
            if let Some(write) = write {
                graph.keep(call.operation, &transaction, write)?;
            }
            found
        }
        None => {
            let write = graph.host.backend.delete_document(&collection, &key);
            graph.write(call.operation, write)?
        }
    };
    Ok(LuaValue::Boolean(deleted))
}

/// `graph.batch(ops)`: one result for each operation; all of them are made or
/// none. An operation has the form it has in `POST /api/batch`.
pub(super) fn batch(graph: &Graph, call: &mut Arguments<'_>) -> Result<LuaValue, Failed> {
    graph.writing(call.operation)?;
    let ops = call.list_table("ops")?;
    call.end()?;
    if graph.transaction().is_some() {
        return Err(Failed::misuse(format!(
            "{}: a transaction is one batch already: call graph.create_document and the other \
             writes in it",
            call.operation
        )));
    }
    let ops: Vec<BatchOp> = values::batch(call.lua, call.control, call.operation, &ops)?;
    check_batch_size(ops.len()).map_err(|error| Failed::binding(call.operation, error))?;
    let write = graph.host.backend.execute_batch(ops);
    let results = graph.write(call.operation, write)?;
    answer(call, &Value::Array(results))
}
