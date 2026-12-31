//! Reasons for refusing the file rules of a stream.

use dass_domain::diagnostic::{DiagnosticCause, Severity};
use globset::ErrorKind;

use super::super::pattern::PatternError;
use super::glob::UnmatchableGlob;

/// Why no files can be selected for a stream.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum StreamDiscoveryError {
    /// Without an include glob no file could belong to the stream.
    #[error("at least one include glob is required")]
    NoInclude,
    /// A backslash could be meant as a separator or as an escape, depending
    /// on the platform the configuration was written on.
    #[error(
        "glob {glob:?} contains a backslash; write \"/\" between directories and \"[*]\" for a literal \"*\""
    )]
    GlobBackslash {
        /// The glob as it was configured.
        glob: String,
    },
    /// Some alternative of a glob, or all of it, has no effect.
    #[error("glob {glob:?} has a part that matches no file: {cause}")]
    UnmatchableGlob {
        /// The glob as it was configured.
        glob: String,
        /// What prevents a match.
        cause: UnmatchableGlob,
    },
    /// A glob is malformed or too large.
    #[error("glob {glob:?} is invalid: {cause}")]
    InvalidGlob {
        /// The glob as it was configured.
        glob: String,
        /// What is wrong with it.
        cause: ErrorKind,
    },
    /// The tag pattern does not suit the declared tags.
    #[error("pattern {pattern:?}: {cause}")]
    Pattern {
        /// The pattern as it was configured.
        pattern: String,
        /// What is wrong with it.
        cause: PatternError,
    },
}

impl DiagnosticCause for StreamDiscoveryError {
    fn code(&self) -> &'static str {
        match self {
            Self::NoInclude => "include-empty",
            Self::GlobBackslash { .. } => "glob-backslash",
            Self::UnmatchableGlob { .. } => "glob-unmatchable",
            Self::InvalidGlob { .. } => "glob-invalid",
            Self::Pattern { cause, .. } => cause.code(),
        }
    }

    fn severity(&self) -> Severity {
        Severity::Error
    }
}
