//! Pure domain types and logic: tag normalization and composition,
//! schema-checked tag sets, and (in later checkpoints) join/ordering/shape
//! math.
//! Nothing in this module tree touches a filesystem, network, or HDF5
//! handle, so every rule here is unit-testable without I/O and without
//! constructing any real source files.

pub mod match_tags;
pub mod operation;
pub mod schema;
pub mod shape;
pub mod sources;
pub mod tag;
pub mod tags;
