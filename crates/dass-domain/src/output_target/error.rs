//! Failure types for declaring and using an output destination.

use super::super::datatype::DataType;
use super::super::diagnostic::Comparison;
use super::super::name::NameError;
use super::super::operation::CollectionOperation;
use super::super::payload::{PayloadKind, TableSchema};
use super::TableName;

/// Why a text is not a usable dataset path.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DatasetPathError {
    /// The path does not start at the file's root group.
    #[error("dataset path {path:?} must start with '/'")]
    NotAbsolute {
        /// The rejected path.
        path: String,
    },
    /// One segment is not a valid name.
    #[error("dataset path {path:?}: {cause}")]
    Segment {
        /// The rejected path.
        path: String,
        /// The rule the segment breaks.
        cause: NameError,
    },
    /// The path lies in a group that holds the index or provenance.
    #[error(
        "dataset path {path:?} lies in the reserved group \"/{group}\""
    )]
    ReservedGroup {
        /// The rejected path.
        path: String,
        /// The reserved top-level group.
        group: &'static str,
    },
}

/// Why a stream's sources or settings do not fit its output.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OutputError {
    /// Tables can only be appended row by row.
    #[error(
        "table \"{table}\" cannot {observed}; tables only concatenate along axis 0"
    )]
    TableOperation {
        /// The table whose declaration is wrong.
        table: TableName,
        /// The declared operation.
        observed: CollectionOperation,
    },
    /// Table columns keep their own types.
    #[error(
        "table \"{table}\" cannot convert all columns to {target}; table columns keep their own datatypes"
    )]
    TableDatatypeTarget {
        /// The table whose declaration is wrong.
        table: TableName,
        /// The declared single target type.
        target: DataType,
    },
    /// The source holds the wrong kind of data for the destination.
    #[error(
        "expected {expected} data for this output, observed {observed} data"
    )]
    PayloadKind {
        /// The kind the destination stores.
        expected: PayloadKind,
        /// The kind the source holds.
        observed: PayloadKind,
    },
    /// A table's columns differ from those of the stream's first source.
    #[error("expected columns {expected}, observed {observed}")]
    TableSchema {
        /// The first source's columns.
        expected: TableSchema,
        /// The offending source's columns.
        observed: TableSchema,
    },
}

impl DatasetPathError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotAbsolute { .. } => "dataset-not-absolute",
            Self::Segment { cause, .. } => cause.code(),
            Self::ReservedGroup { .. } => "dataset-group-reserved",
        }
    }
}

impl OutputError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::TableOperation { .. } => "output-table-operation",
            Self::TableDatatypeTarget { .. } => {
                "output-table-datatype-target"
            }
            Self::PayloadKind { .. } => "output-payload-kind",
            Self::TableSchema { .. } => "output-table-schema",
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::PayloadKind { expected, observed } => {
                Some(Comparison::new(expected, observed))
            }
            Self::TableSchema { expected, observed } => {
                Some(Comparison::new(expected, observed))
            }
            Self::TableOperation { .. }
            | Self::TableDatatypeTarget { .. } => None,
        }
    }
}
