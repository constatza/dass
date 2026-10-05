//! Failure type for extracting and selecting tags.

use super::super::tag::TagError;
use super::super::tags::TagName;

/// Why a set of raw captures or match tag names does not fit a schema.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SchemaError {
    /// A name was declared more than once while building the schema.
    #[error("tag {name:?} was declared more than once")]
    DuplicateDeclaration {
        /// The repeated declaration name.
        name: TagName,
    },
    /// A capture or match tag name names a tag the schema never declared.
    #[error("tag {name:?} is not declared in the schema")]
    UndeclaredTag {
        /// The undeclared tag name.
        name: TagName,
    },
    /// A declared tag has no captured value.
    #[error("declared tag {name:?} has no captured value")]
    MissingTag {
        /// The declared tag that received no capture.
        name: TagName,
    },
    /// The same tag was captured more than once.
    #[error("tag {name:?} was captured more than once")]
    DuplicateCapture {
        /// The tag captured repeatedly.
        name: TagName,
    },
    /// A captured value cannot be normalized as the declared type.
    #[error("tag {name:?}: {source}")]
    InvalidValue {
        /// The tag whose value failed to normalize.
        name: TagName,
        /// The underlying normalization failure.
        source: TagError,
    },
    /// A match-tag-name list must select at least one tag.
    #[error("at least one match tag name is required")]
    NoMatchTagNames,
}
