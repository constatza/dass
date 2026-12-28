//! Failure type for normalizing one raw tag text.

use super::TagKind;

/// Why a raw tag text could not be normalized.
///
/// The variant carries the data a caller needs (the offending text and the
/// scalar kind), so callers can match on it and add context such as the
/// stream and path without parsing a message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TagError {
    /// `raw` is not a valid number of the declared numeric type.
    #[error("{raw:?} is not a valid {kind} tag")]
    InvalidNumber {
        /// The captured text exactly as it appeared in the file name.
        raw: String,
        /// The scalar kind requested for this tag.
        kind: TagKind,
    },
    /// `raw` is empty or spans several parts of a path.
    #[error(
        "text {raw:?} must have at least one character and no '/'"
    )]
    InvalidText {
        /// The text exactly as it was given.
        raw: String,
    },
}

impl TagError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidNumber { .. } => "tag-invalid-value",
            Self::InvalidText { .. } => "tag-invalid-text",
        }
    }
}
