//! Reasons for not accepting a candidate, an inspection or a whole list.

use nonempty::NonEmpty;

use super::super::count::ByteCount;
use super::super::datatype::DataType;
use super::super::diagnostic::Comparison;
use super::super::schema::SchemaError;
use super::super::shape::Shape;
use super::super::source_path::SourcePath;

/// Why a path that matched a stream's broad file rule is not a source.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RejectionReason {
    /// The path does not have the declared form.
    #[error("path does not match pattern {pattern:?}")]
    PatternMismatch {
        /// The stream's declared pattern.
        pattern: String,
    },
    /// The path is not text, so it can provide neither tags nor provenance.
    #[error("path is not valid UTF-8")]
    NotUtf8,
    /// The path has the right form, but its tags are invalid.
    #[error(transparent)]
    InvalidTags(#[from] SchemaError),
}

/// Why the files found do not make up a consistent list of sources.
///
/// The variants carry only what the surrounding diagnostic does not: it
/// already names the stream, the tags and the file.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    /// A file was found for a stream that is not defined.
    #[error("sources without a stream definition")]
    UnknownStream,
    /// Several files of one stream have the same normalized tags.
    #[error("duplicate tags")]
    DuplicateTags {
        /// Every colliding file, two or more.
        paths: NonEmpty<SourcePath>,
    },
    /// An accepted source has no inspection result.
    #[error("source was not inspected")]
    NotInspected,
    /// An inspection result belongs to no accepted source, or to one that
    /// already has a result.
    #[error("inspection result without an accepted source")]
    UnexpectedInspection,
}

/// Why metadata read from a file cannot be true.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InspectionError {
    /// The decoded size is less than the values of the array need.
    #[error(
        "decoded size of {observed} is less than the {required} of shape {shape} with datatype {datatype}"
    )]
    DecodedSizeTooSmall {
        /// The shape of the array.
        shape: Shape,
        /// The type of its elements.
        datatype: DataType,
        /// The size of all elements together.
        required: ByteCount,
        /// The size that was claimed.
        observed: ByteCount,
    },
    /// No size in bytes can describe the array.
    #[error(
        "size of shape {shape} with datatype {datatype} overflows u64"
    )]
    SizeOverflow {
        /// The shape of the array.
        shape: Shape,
        /// The type of its elements.
        datatype: DataType,
    },
}

impl RejectionReason {
    /// Return the stable identifier of this reason for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::PatternMismatch { .. } => {
                "candidate-pattern-mismatch"
            }
            Self::NotUtf8 => "candidate-not-utf8",
            Self::InvalidTags(cause) => cause.code(),
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::InvalidTags(cause) => cause.comparison(),
            Self::PatternMismatch { .. } | Self::NotUtf8 => None,
        }
    }
}

impl ManifestError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownStream => "stream-unknown",
            Self::DuplicateTags { .. } => "tags-duplicate",
            Self::NotInspected => "inspection-missing",
            Self::UnexpectedInspection => "inspection-unexpected",
        }
    }
}

impl InspectionError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::DecodedSizeTooSmall { .. } => {
                "inspection-size-too-small"
            }
            Self::SizeOverflow { .. } => "inspection-size-overflow",
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::DecodedSizeTooSmall {
                required, observed, ..
            } => Some(Comparison::new(
                format_args!("at least {required}"),
                observed,
            )),
            Self::SizeOverflow { .. } => None,
        }
    }
}
