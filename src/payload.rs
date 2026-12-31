//! The values of one completely loaded source.
//!
//! Adapters produce a [`LoadedPayload`] and writers consume it. It is a
//! module of its own so that those two never import each other. Like the
//! domain's description of a payload, it is either an array or a table, and
//! neither is ever turned into the other.

mod array;
mod table;

use dass_domain::payload::Payload;

pub use array::{DenseArray, LoadedArray};
pub use table::{LoadedTable, TableError};
pub(crate) use table::{frame_schema, shown_columns};

/// Everything one source file contains.
#[derive(Debug, Clone)]
pub enum LoadedPayload {
    /// A dense array with one element type.
    Array(LoadedArray),
    /// A table with typed columns.
    Table(LoadedTable),
}

impl LoadedPayload {
    /// Describe the content without its values.
    #[must_use]
    pub fn describe(&self) -> Payload {
        match self {
            Self::Array(array) => Payload::Array {
                shape: array.shape(),
                datatype: array.datatype(),
            },
            Self::Table(table) => Payload::Table {
                schema: table.schema().clone(),
                rows: table.rows(),
            },
        }
    }
}

/// Convert a length in memory, which is at most 64 bits wide on every
/// supported platform, so the fallback value is never used.
pub(crate) fn widen(length: usize) -> u64 {
    u64::try_from(length).unwrap_or(u64::MAX)
}
