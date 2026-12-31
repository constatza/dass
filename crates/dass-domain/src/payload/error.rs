//! Failure type for declaring a table schema.

/// A table declares the same column name twice.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("column {name:?} is declared more than once")]
pub struct DuplicateColumn {
    /// The repeated column name.
    pub name: String,
}

impl DuplicateColumn {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        "column-repeated"
    }
}
