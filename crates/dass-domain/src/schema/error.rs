//! Failure type for extracting and selecting tags.

use std::num::NonZeroUsize;

use super::super::diagnostic::Comparison;
use super::super::tag::TagError;
use super::super::tags::TagName;

/// Why a set of raw captures or match tag names does not fit a schema.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SchemaError {
    /// A name was declared more than once while building the schema.
    #[error("tag \"{name}\" was declared more than once")]
    DuplicateDeclaration {
        /// The repeated declaration name.
        name: TagName,
    },
    /// A capture or match tag name names a tag the schema never declared.
    #[error("tag \"{name}\" is not declared in the schema")]
    UndeclaredTag {
        /// The undeclared tag name.
        name: TagName,
    },
    /// A declared tag has no captured value.
    #[error("declared tag \"{name}\" has no captured value")]
    MissingTag {
        /// The declared tag that received no capture.
        name: TagName,
    },
    /// The same tag was captured more than once.
    #[error("tag \"{name}\" was captured more than once")]
    DuplicateCapture {
        /// The tag captured repeatedly.
        name: TagName,
    },
    /// A captured value cannot be normalized as the declared type.
    ///
    /// The cause is part of this message, so it is deliberately not exposed
    /// as an error source as well: a report that walks the source chain
    /// would print it twice.
    #[error("tag \"{name}\": {cause}")]
    InvalidValue {
        /// The tag whose value failed to normalize.
        name: TagName,
        /// The underlying normalization failure.
        cause: TagError,
    },
    /// A numeric capture has the wrong number of digits.
    #[error(
        "tag \"{name}\": expected exactly {expected} digits, observed {observed} in {raw:?}"
    )]
    DigitCount {
        /// The tag whose spelling has the wrong length.
        name: TagName,
        /// The captured text exactly as it appeared in the file name.
        raw: String,
        /// The declared digit count.
        expected: NonZeroUsize,
        /// The number of digits found, ignoring sign and decimal point.
        observed: usize,
    },
    /// A match-tag-name list must select at least one tag.
    #[error("at least one match tag name is required")]
    NoMatchTagNames,
}

impl SchemaError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::DuplicateDeclaration { .. } => "tag-declared-twice",
            Self::UndeclaredTag { .. } => "tag-undeclared",
            Self::MissingTag { .. } => "tag-missing",
            Self::DuplicateCapture { .. } => "tag-captured-twice",
            Self::InvalidValue { cause, .. } => cause.code(),
            Self::DigitCount { .. } => "tag-digit-count",
            Self::NoMatchTagNames => "match-tags-empty",
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::DigitCount {
                expected, observed, ..
            } => Some(Comparison::new(
                format_args!("{expected} digits"),
                format_args!("{observed} digits"),
            )),
            Self::DuplicateDeclaration { .. }
            | Self::UndeclaredTag { .. }
            | Self::MissingTag { .. }
            | Self::DuplicateCapture { .. }
            | Self::InvalidValue { .. }
            | Self::NoMatchTagNames => None,
        }
    }
}
