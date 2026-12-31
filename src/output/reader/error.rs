//! Failure type for reading a collection.

use std::path::{Path, PathBuf};

use dass_domain::diagnostic::{
    Comparison, DiagnosticCause, Opening, Severity,
};
use nonempty::NonEmpty;

use crate::document::DocumentError;
use crate::output::error::{WriteError, lines};
use crate::output::inventory::Mismatch;
use crate::output::layout::Artifact;

/// Why a directory cannot be read as a finished collection.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// The directory or a file in it cannot be read.
    #[error(transparent)]
    Access(#[from] WriteError),
    /// The directory has no description, so it is no collection.
    #[error(
        "{} is no collection: it has no {}",
        path.display(),
        Artifact::Record
    )]
    NoRecord {
        /// The directory.
        path: PathBuf,
    },
    /// The directory belongs to a run that is not finished.
    #[error("the collection in {} is incomplete: {reason}", path.display())]
    Unfinished {
        /// The directory.
        path: PathBuf,
        /// How far the run came.
        reason: Unfinished,
    },
    /// The description of the collection cannot be used.
    #[error("{}: {cause}", path.display())]
    Record {
        /// The file with the description.
        path: PathBuf,
        /// What is wrong with it.
        cause: DocumentError,
    },
    /// The files are not what the collection says about them.
    #[error("the collection is damaged:{}", lines(.0))]
    Damaged(Box<NonEmpty<Mismatch>>),
}

/// How far the run came that built a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Unfinished {
    /// It stopped before it wrote the description.
    #[error(
        "the run that builds it has only just started, or stopped"
    )]
    NotDescribed,
    /// It stopped before everything was verified.
    #[error("the run that builds it is not finished, or stopped")]
    NotWritten,
    /// Everything was written, but the directory still has the name for
    /// building.
    #[error(
        "everything is written, but the directory did not get its final name"
    )]
    NotNamed,
}

impl DiagnosticCause for ReadError {
    fn code(&self) -> &'static str {
        match self {
            Self::Access(cause) => cause.code(),
            Self::NoRecord { .. } => "collection-absent",
            Self::Unfinished { .. } => "collection-incomplete",
            Self::Record { cause, .. } => cause.code(),
            Self::Damaged(_) => "collection-damaged",
        }
    }

    fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::Access(cause) => cause.comparison(),
            Self::Record { cause, .. } => cause.comparison(),
            Self::NoRecord { .. }
            | Self::Unfinished { .. }
            | Self::Damaged(_) => None,
        }
    }

    fn opening(&self) -> Opening {
        match self {
            Self::Access(cause) => cause.opening(),
            Self::NoRecord { .. } | Self::Record { .. } => {
                Opening::Name
            }
            Self::Unfinished { .. } | Self::Damaged(_) => {
                Opening::Word
            }
        }
    }

    fn severity(&self) -> Severity {
        Severity::Error
    }

    fn system_paths(&self) -> Vec<&Path> {
        match self {
            Self::Access(cause) => cause.system_paths(),
            Self::NoRecord { path }
            | Self::Unfinished { path, .. }
            | Self::Record { path, .. } => vec![path],
            Self::Damaged(_) => Vec::new(),
        }
    }
}
