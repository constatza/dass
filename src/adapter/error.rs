//! Failure type shared by all input formats.

use std::fmt;

use dass_domain::count::ByteCount;
use dass_domain::diagnostic::{
    Cause, Comparison, DiagnosticCause, Severity,
};
use dass_domain::manifest::InspectionError;
use dass_domain::payload::Payload;

use super::delimited::DelimitedError;
use super::excerpt::Excerpt;
use super::hdf5_input::Hdf5Error;
use super::npy::NpyError;
use super::source_file::SourceFileError;
use crate::caught::{Panic, Place};

/// Why a source file cannot be inspected or loaded.
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    /// The bytes of the file cannot be read, or not reliably.
    #[error(transparent)]
    File(#[from] SourceFileError),
    /// The content is not the declared delimited text.
    #[error(transparent)]
    Delimited(#[from] DelimitedError),
    /// The content is no NPY file with a supported array.
    #[error(transparent)]
    Npy(#[from] NpyError),
    /// The dataset cannot be read from the HDF5 file exactly as it is.
    #[error(transparent)]
    Hdf5(#[from] Hdf5Error),
    /// The metadata contradicts itself.
    #[error(transparent)]
    Inspection(#[from] InspectionError),
    /// No `u64` can hold the memory that the values need.
    #[error("decoded size overflows u64")]
    SizeOverflow,
    /// No array in memory can have these dimensions. This also concerns an
    /// empty array, whose other dimensions must still be countable.
    #[error(
        "dimensions {shape} are too large for an array in memory"
    )]
    Dimensions {
        /// The declared dimensions, of which there can be thousands.
        shape: Excerpt,
    },
    /// The file is not the one that was planned. The domain compares the
    /// two, so this is its own finding.
    #[error(transparent)]
    Changed(Box<Cause>),
    /// The file has another shape or other types than planned, although its
    /// state gave no sign of a change.
    #[error(
        "file contains {}, but {} is planned",
        Content(observed),
        Content(expected)
    )]
    NotAsPlanned {
        /// The planned content.
        expected: Box<Payload>,
        /// The content that was loaded.
        observed: Box<Payload>,
    },
    /// Loading the file takes more memory than allowed. The allowance is the
    /// size that was planned, once there is a plan: the other files of the
    /// batch may not leave room for more.
    #[error(
        "loading the file takes {observed}, but at most {limit} may be used"
    )]
    TooMuchMemory {
        /// An upper bound for the memory in use while the file is loaded.
        observed: ByteCount,
        /// The largest allowed size.
        limit: ByteCount,
    },
    /// A library panicked instead of returning an error. Nothing is known
    /// about the file, except that it cannot be read this way.
    #[error(
        "the library that reads the file failed: {reason}{}",
        Place(place.as_deref())
    )]
    Panicked {
        /// The message of the library, which can quote the file.
        reason: Excerpt,
        /// The file and line in the source of the library, for a report to
        /// its authors. Only known after
        /// [`silence_caught_panics`](crate::silence_caught_panics).
        place: Option<String>,
    },
}

/// The kinds of failure that all formats have in common.
///
/// A caller can react to a kind without knowing the format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterErrorCategory {
    /// The declared format cannot apply to the file.
    InvalidConfiguration,
    /// The file is valid but uses a feature that is not supported.
    UnsupportedFeature,
    /// The file does not follow the rules of its format.
    MalformedFile,
    /// Something that was declared is absent.
    MissingData,
    /// Values have another type than declared or planned.
    DatatypeMismatch,
    /// Columns or dimensions are not those declared or planned.
    ShapeMismatch,
    /// The file needs more memory than it may use.
    MemoryPolicyViolation,
    /// The file could not be read as one consistent version.
    InputOutput,
}

/// Displays a payload as part of a sentence.
struct Content<'a>(&'a Payload);

impl AdapterError {
    /// Return the error for a `panic` of the library that reads a file.
    pub(crate) fn panicked(panic: Panic) -> Self {
        Self::Panicked {
            reason: Excerpt::new(&panic.text),
            place: panic.place,
        }
    }

    /// Return which kind of failure this is.
    #[must_use]
    pub fn category(&self) -> AdapterErrorCategory {
        match self {
            Self::File(cause) => cause.category(),
            Self::Delimited(cause) => cause.category(),
            Self::Npy(cause) => cause.category(),
            Self::Hdf5(cause) => cause.category(),
            Self::Inspection(
                InspectionError::DecodedSizeTooSmall { .. },
            ) => AdapterErrorCategory::MalformedFile,
            Self::Inspection(InspectionError::SizeOverflow {
                ..
            })
            | Self::SizeOverflow
            | Self::Dimensions { .. }
            | Self::TooMuchMemory { .. } => {
                AdapterErrorCategory::MemoryPolicyViolation
            }
            Self::Changed(_) | Self::Panicked { .. } => {
                AdapterErrorCategory::InputOutput
            }
            Self::NotAsPlanned { .. } => {
                AdapterErrorCategory::ShapeMismatch
            }
        }
    }
}

impl DiagnosticCause for AdapterError {
    fn code(&self) -> &'static str {
        match self {
            Self::File(cause) => cause.code(),
            Self::Delimited(cause) => cause.code(),
            Self::Npy(cause) => cause.code(),
            Self::Hdf5(cause) => cause.code(),
            Self::Inspection(cause) => cause.code(),
            Self::SizeOverflow => "source-size-overflow",
            Self::Dimensions { .. } => "source-dimensions",
            Self::Changed(cause) => cause.code(),
            Self::NotAsPlanned { .. } => "source-not-as-planned",
            Self::TooMuchMemory { .. } => "source-too-much-memory",
            Self::Panicked { .. } => "source-library-panic",
        }
    }

    fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::File(cause) => cause.comparison(),
            Self::Delimited(cause) => cause.comparison(),
            Self::Npy(cause) => cause.comparison(),
            Self::Hdf5(cause) => cause.comparison(),
            Self::Inspection(cause) => cause.comparison(),
            Self::Changed(cause) => cause.comparison(),
            Self::NotAsPlanned { expected, observed } => Some(
                Comparison::new(Content(expected), Content(observed)),
            ),
            Self::TooMuchMemory { observed, limit } => {
                Some(Comparison::at_most(limit, observed))
            }
            Self::SizeOverflow
            | Self::Dimensions { .. }
            | Self::Panicked { .. } => None,
        }
    }

    fn severity(&self) -> Severity {
        Severity::Error
    }
}

impl fmt::Display for Content<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Payload::Array { shape, datatype } => {
                write!(formatter, "an array of {datatype} {shape}")
            }
            Payload::Table { schema, rows } => {
                write!(formatter, "a table {schema} (rows: {rows})")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A long message is shortened, but the place is still there.
    #[test]
    fn a_panic_is_reported_with_its_place() {
        let error = |place: Option<&str>| {
            AdapterError::panicked(Panic {
                text: "x".repeat(41),
                place: place.map(str::to_owned),
            })
            .to_string()
        };
        let text = format!(
            "the library that reads the file failed: \"{}\"...",
            "x".repeat(40)
        );

        assert_eq!(error(None), text);
        assert_eq!(error(Some("a.rs:3")), text + " (a.rs:3)");
    }
}
