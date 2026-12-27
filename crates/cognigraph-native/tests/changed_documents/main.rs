//! A mutation reads documents, computes its rows and writes them. Another
//! writer that changes one of those documents in between must not lose its
//! change, and the statement must not act on what is no longer true.

mod inserted;
mod meddler;
mod one_row;
mod parallel;
mod several_rows;
mod shortest_path;
mod sources;
mod upsert;
