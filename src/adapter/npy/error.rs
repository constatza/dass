//! Failure type for files that are no usable NPY array.

use dass_domain::count::ByteCount;
use dass_domain::diagnostic::Comparison;

use crate::adapter::{AdapterErrorCategory, Excerpt};

/// Why an NPY file cannot be loaded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NpyError {
    /// The file does not start with a complete and valid NPY header.
    #[error("NPY header is invalid: {reason}")]
    Header {
        /// The message of the parser.
        reason: String,
    },
    /// The header claims a length that no supported array needs.
    #[error(
        "NPY header has {observed}, but at most {limit} are supported"
    )]
    HeaderTooLong {
        /// The length that the file claims.
        observed: ByteCount,
        /// The largest supported length.
        limit: ByteCount,
    },
    /// The header has more brackets inside each other than any supported
    /// array needs. The time to parse them grows exponentially.
    #[error(
        "NPY header has more than {limit} brackets inside each other"
    )]
    HeaderTooNested {
        /// The largest supported depth.
        limit: usize,
    },
    /// The elements have a type that cannot be collected, such as text,
    /// complex numbers, half floats, dates or records.
    #[error("NPY element type {descriptor} is not supported")]
    UnsupportedType {
        /// The type as the header writes it.
        descriptor: Excerpt,
    },
    /// The file is shorter or longer than its header says. A copy that was
    /// interrupted looks like this.
    #[error(
        "file has {observed}, but its NPY header describes {expected}"
    )]
    Length {
        /// The size that follows from header, shape and element type.
        expected: ByteCount,
        /// The size of the file.
        observed: ByteCount,
    },
    /// An element has a bit pattern that its type does not allow.
    #[error("NPY data is invalid: {reason}")]
    InvalidElement {
        /// The message of the parser.
        reason: String,
    },
}

impl NpyError {
    /// Return which kind of failure this is.
    #[must_use]
    pub fn category(&self) -> AdapterErrorCategory {
        match self {
            Self::Header { .. }
            | Self::Length { .. }
            | Self::InvalidElement { .. } => {
                AdapterErrorCategory::MalformedFile
            }
            Self::HeaderTooLong { .. }
            | Self::HeaderTooNested { .. }
            | Self::UnsupportedType { .. } => {
                AdapterErrorCategory::UnsupportedFeature
            }
        }
    }

    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Header { .. } => "npy-header",
            Self::HeaderTooLong { .. } => "npy-header-too-long",
            Self::HeaderTooNested { .. } => "npy-header-too-nested",
            Self::UnsupportedType { .. } => "npy-type-unsupported",
            Self::Length { .. } => "npy-length",
            Self::InvalidElement { .. } => "npy-element-invalid",
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::HeaderTooLong { observed, limit } => {
                Some(Comparison::at_most(limit, observed))
            }
            Self::Length { expected, observed } => {
                Some(Comparison::new(expected, observed))
            }
            Self::Header { .. }
            | Self::HeaderTooNested { .. }
            | Self::UnsupportedType { .. }
            | Self::InvalidElement { .. } => None,
        }
    }
}
