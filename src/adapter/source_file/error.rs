//! Failure type for reading a source file.

use std::io;

use dass_domain::count::ByteCount;
use dass_domain::diagnostic::Comparison;
use dass_domain::stability::Fingerprint;

use crate::adapter::AdapterErrorCategory;

/// Why the bytes of a source file cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum SourceFileError {
    /// The file or its metadata cannot be accessed.
    #[error("file is not available: {0}")]
    Unavailable(io::Error),
    /// The file was opened, but its content cannot be read completely.
    #[error("file cannot be read: {0}")]
    Unreadable(io::Error),
    /// The file is larger than the memory it may use.
    #[error("file has {observed}, but at most {limit} may be read")]
    TooLarge {
        /// The size of the file on disk.
        observed: ByteCount,
        /// The largest size that is allowed.
        limit: ByteCount,
    },
    /// The file was modified while it was read, so its bytes may be a
    /// mixture of two versions.
    #[error(
        "file changed while it was read: was {before}, is {after}"
    )]
    ChangedWhileReading {
        /// The state when the file was opened.
        before: Fingerprint,
        /// The state after the last byte was read.
        after: Fingerprint,
    },
    /// The file was written or replaced while a library read it, although
    /// it has the same content again. What the library read is unknown.
    #[error(
        "file was written or replaced while it was read, although its content is the same again"
    )]
    RewrittenWhileReading,
}

impl SourceFileError {
    /// Return which kind of failure this is.
    #[must_use]
    pub fn category(&self) -> AdapterErrorCategory {
        match self {
            Self::Unavailable(_)
            | Self::Unreadable(_)
            | Self::ChangedWhileReading { .. }
            | Self::RewrittenWhileReading => {
                AdapterErrorCategory::InputOutput
            }
            Self::TooLarge { .. } => {
                AdapterErrorCategory::MemoryPolicyViolation
            }
        }
    }

    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unavailable(_) => "source-unavailable",
            Self::Unreadable(_) => "source-unreadable",
            Self::TooLarge { .. } => "source-too-large",
            Self::ChangedWhileReading { .. } => {
                "source-changed-while-reading"
            }
            Self::RewrittenWhileReading => {
                "source-rewritten-while-reading"
            }
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::TooLarge { observed, limit } => {
                Some(Comparison::at_most(limit, observed))
            }
            Self::ChangedWhileReading { before, after } => {
                Some(Comparison::new(before, after))
            }
            Self::Unavailable(_)
            | Self::Unreadable(_)
            | Self::RewrittenWhileReading => None,
        }
    }
}
