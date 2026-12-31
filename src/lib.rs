#![warn(clippy::arbitrary_source_item_ordering)]
//! `dass` collects related scientific data files (CSV, delimited TXT, NPY,
//! HDF5) that are scattered across a source tree into a single, deterministic
//! collection. This is one directory: arrays are in an HDF5 file, tables are
//! in Parquet files, and both come with a record of where every value is
//! from. Files are matched to each other by typed tags
//! (e.g. subject + session), validated individually, and only then ordered
//! and written — never sorted or joined by filesystem enumeration order.
//! Writing is incremental and bounded: only a limited batch of source files
//! is held in memory at once, and the full output is never materialized in
//! memory, only on disk.

pub mod adapter;
mod caught;
pub mod config;
pub mod discovery;
pub mod document;
pub mod orchestration;
pub mod output;
pub mod parallel;
pub mod payload;

pub use caught::silence_caught_panics;
pub use dass_domain as domain;
