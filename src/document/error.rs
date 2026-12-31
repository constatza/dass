//! Failure types for writing and reading documents.

use std::path::PathBuf;

use dass_domain::diagnostic::{
    Comparison, DiagnosticCause, Severity,
};

/// A path below a source root that JSON cannot hold exactly.
///
/// Discovery accepts no such path. A plan that was made in another way can
/// contain one, and a similar text would name another file.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("path {path:?} is not valid UTF-8")]
pub struct PathNotUtf8 {
    /// The path below its source root.
    pub path: PathBuf,
}

/// Why a document cannot be written or read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DocumentError {
    /// A source has a path that cannot be written.
    #[error(transparent)]
    Path(#[from] PathNotUtf8),
    /// The document cannot be rendered.
    #[error("the document cannot be written: {reason}")]
    Unwritable {
        /// The message of the JSON library.
        reason: String,
    },
    /// The document has a version that this program does not know.
    #[error(
        "schema version {observed} is not supported; this program reads version {expected}"
    )]
    SchemaVersion {
        /// The supported version.
        expected: u64,
        /// The version in the document.
        observed: u64,
    },
    /// The text is no JSON, or an entry is missing, unknown or wrong.
    #[error("the document is malformed: {reason}")]
    Malformed {
        /// The message of the JSON library, with the line.
        reason: String,
    },
}

impl DiagnosticCause for DocumentError {
    fn code(&self) -> &'static str {
        match self {
            Self::Path(_) => "document-path-not-utf8",
            Self::Unwritable { .. } => "document-unwritable",
            Self::SchemaVersion { .. } => "document-schema-version",
            Self::Malformed { .. } => "document-malformed",
        }
    }

    fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::SchemaVersion { expected, observed } => {
                Some(Comparison::new(expected, observed))
            }
            Self::Path(_)
            | Self::Unwritable { .. }
            | Self::Malformed { .. } => None,
        }
    }

    fn severity(&self) -> Severity {
        Severity::Error
    }
}
