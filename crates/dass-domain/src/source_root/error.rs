//! Failure type for the list of source roots.

use std::path::PathBuf;

use super::RootId;

/// Why a list of source roots, or a reference into it, is invalid.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SourceRootError {
    /// Without a root there is nowhere to look for sources.
    #[error("at least one source root is required")]
    NoRoots,
    /// The same path was configured twice.
    #[error("source root {path:?} is configured more than once")]
    RepeatedRoot {
        /// The second occurrence.
        path: PathBuf,
    },
    /// A source was located below a root of a different list.
    #[error(
        "source root {path:?} is not number {id} in the list of source roots"
    )]
    UnknownRoot {
        /// The position the source claims for its root.
        id: RootId,
        /// The path of that root.
        path: PathBuf,
    },
}

impl SourceRootError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoRoots => "roots-empty",
            Self::RepeatedRoot { .. } => "root-repeated",
            Self::UnknownRoot { .. } => "root-unknown",
        }
    }
}
