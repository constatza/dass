//! Failure type for tables that contradict their declaration.

use dass_domain::datatype::DataType;
use dass_domain::diagnostic::Comparison;

/// How a table differs from the schema it was loaded for.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TableError {
    /// Columns are missing or surplus.
    #[error("table has {observed} columns, expected {expected}")]
    ColumnCount {
        /// The number of declared columns.
        expected: usize,
        /// The number of columns in the table.
        observed: usize,
    },
    /// Another column is at this position.
    #[error(
        "table has column {observed:?} where {expected:?} is expected"
    )]
    ColumnName {
        /// The declared name.
        expected: String,
        /// The name in the table.
        observed: String,
    },
    /// A column has values of another type.
    #[error(
        "column {column:?} has type {observed}, expected {expected}"
    )]
    ColumnType {
        /// The column name.
        column: String,
        /// The declared type.
        expected: DataType,
        /// The type in the table, which may be none of the domain's.
        observed: String,
    },
    /// A column that must be complete is not.
    #[error("required column {column:?} lacks {count} values")]
    MissingValues {
        /// The column name.
        column: String,
        /// The number of rows without a value.
        count: usize,
    },
    /// Polars does not accept the columns as one table, for example because
    /// their lengths differ. The text is its message.
    #[error("columns do not make up a table: {0}")]
    Frame(String),
}

impl TableError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::ColumnCount { .. } => "table-column-count",
            Self::ColumnName { .. } => "table-column-name",
            Self::ColumnType { .. } => "table-column-type",
            Self::MissingValues { .. } => "table-values-missing",
            Self::Frame(_) => "table-frame",
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::ColumnCount { expected, observed } => {
                Some(Comparison::new(expected, observed))
            }
            Self::ColumnName { expected, observed } => {
                Some(Comparison::new(expected, observed))
            }
            Self::ColumnType {
                expected, observed, ..
            } => Some(Comparison::new(expected, observed)),
            Self::MissingValues { .. } | Self::Frame(_) => None,
        }
    }
}
