//! `graph.transaction`: what a function reads and writes counts as one step.

#[path = "../support/mod.rs"]
mod support;

mod catalog;
mod conflicts;
mod edges;
mod hooked;
mod late;
mod limits;
mod meddler;
mod parallel;
mod paths;
mod refused;
mod writes;
