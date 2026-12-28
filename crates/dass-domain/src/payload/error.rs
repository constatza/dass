//! Failure type for declaring a table schema.

/// A table declares the same column name twice.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("column {name:?} is declared more than once")]
pub struct DuplicateColumn {
    /// The repeated column name.
    pub name: String,
}
