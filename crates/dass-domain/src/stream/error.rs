//! Failure type for combining streams.

use super::super::diagnostic::Comparison;
use super::super::output_target::StreamOutput;
use super::super::schema::SchemaError;
use super::super::tag::TagKind;
use super::super::tags::TagName;
use super::StreamName;

/// Why a set of stream definitions cannot be used together.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StreamSetError {
    /// Two streams have the same name.
    #[error("stream \"{name}\" is defined more than once")]
    DuplicateStream {
        /// The repeated name.
        name: StreamName,
    },
    /// Two stream names are equal on systems that ignore case.
    #[error(
        "stream names \"{first}\" and \"{second}\" differ only in case"
    )]
    NamesDifferInCase {
        /// The first name.
        first: StreamName,
        /// The second name.
        second: StreamName,
    },
    /// Every stream is optional, so nothing defines the record set.
    #[error("at least one stream must be required")]
    NoRequiredStream,
    /// No tag was selected to match files across streams.
    #[error("at least one match tag is required")]
    NoMatchTags,
    /// A stream cannot provide one of the match tags.
    #[error("stream \"{stream}\": {cause}")]
    MatchTag {
        /// The stream that lacks the tag.
        stream: StreamName,
        /// The failed selection.
        cause: SchemaError,
    },
    /// Two streams read one match tag as different kinds, so their values
    /// could never be equal.
    #[error(
        "match tag \"{tag}\" is {observed} in stream \"{stream}\" but {expected} in stream \"{reference}\""
    )]
    MatchTagKind {
        /// The tag with conflicting declarations.
        tag: TagName,
        /// The stream that differs.
        stream: StreamName,
        /// The kind that stream declares.
        observed: TagKind,
        /// The first stream, which sets the expectation.
        reference: StreamName,
        /// The kind the first stream declares.
        expected: TagKind,
    },
    /// Two streams would write to the same place.
    #[error(
        "streams \"{first}\" and \"{second}\" write to conflicting outputs: {first_output} and {second_output}"
    )]
    DestinationClash {
        /// The first stream by name.
        first: StreamName,
        /// The first stream's output.
        first_output: Box<StreamOutput>,
        /// The second stream by name.
        second: StreamName,
        /// The second stream's output.
        second_output: Box<StreamOutput>,
    },
}

impl StreamSetError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::DuplicateStream { .. } => "stream-repeated",
            Self::NamesDifferInCase { .. } => {
                "stream-names-differ-in-case"
            }
            Self::NoRequiredStream => "streams-none-required",
            Self::NoMatchTags => "match-tags-missing",
            Self::MatchTag { cause, .. } => cause.code(),
            Self::MatchTagKind { .. } => "match-tag-kind",
            Self::DestinationClash { .. } => {
                "stream-outputs-conflict"
            }
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::MatchTag { cause, .. } => cause.comparison(),
            Self::MatchTagKind {
                expected, observed, ..
            } => Some(Comparison::new(expected, observed)),
            Self::DuplicateStream { .. }
            | Self::NamesDifferInCase { .. }
            | Self::NoRequiredStream
            | Self::NoMatchTags
            | Self::DestinationClash { .. } => None,
        }
    }
}
