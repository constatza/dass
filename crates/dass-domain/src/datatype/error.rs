//! Failure type for choosing an output datatype.

use super::DataType;

/// Why a source's values cannot be stored in the output type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DatatypeError {
    /// Sources have different types and no target was declared.
    #[error("expected datatype {expected}, observed {observed}")]
    Mixed {
        /// The type of the stream's first source.
        expected: DataType,
        /// The type of the offending source.
        observed: DataType,
    },
    /// The declared target cannot hold every value of the source type.
    #[error("converting {from} to {to} could change values")]
    Lossy {
        /// The type the source stores.
        from: DataType,
        /// The declared target type.
        to: DataType,
    },
}

impl DatatypeError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::Mixed { .. } => "datatype-mixed",
            Self::Lossy { .. } => "datatype-lossy",
        }
    }
}
