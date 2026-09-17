//! Pure domain types and logic: file-parameter normalization and composition,
//! duplicate detection, and (in later checkpoints) join/ordering/shape math.
//! Nothing in this module tree touches a filesystem, network, or HDF5
//! handle, so every rule here is unit-testable without I/O and without
//! constructing any real source files.

pub mod diagnostic;
pub mod file_parameter;
pub mod file_parameter_map;
pub mod shape;
