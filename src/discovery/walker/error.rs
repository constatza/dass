//! Reasons for not trusting a walk through the source roots.

use std::io;
use std::path::{Path, PathBuf};

use dass_domain::diagnostic::{DiagnosticCause, Severity};
use dass_domain::source_path::SourcePathError;
use dass_domain::source_root::SourceRootError;

/// Why the files below the source roots are not completely known.
///
/// Every variant is fatal. A walk that leaves something out looks exactly
/// like a dataset with missing records.
#[derive(Debug, thiserror::Error)]
pub enum WalkError {
    /// The list of roots is empty or repeats a path.
    #[error(transparent)]
    Roots(#[from] SourceRootError),
    /// A root does not exist or cannot be accessed.
    #[error("source root {path:?} is not available: {cause}")]
    RootUnavailable {
        /// The configured path.
        path: PathBuf,
        /// The answer of the operating system.
        cause: io::Error,
    },
    /// A root is a file.
    #[error(
        "source root {path:?} is not a directory; use the directory that contains it and select the file with an include glob"
    )]
    RootNotDirectory {
        /// The configured path.
        path: PathBuf,
    },
    /// Two roots are the same directory, or one contains the other, so files
    /// would be found twice.
    #[error(
        "source roots {first:?} and {second:?} are the same directory or contain each other"
    )]
    OverlappingRoots {
        /// The root that is configured first.
        first: PathBuf,
        /// The root that is configured later.
        second: PathBuf,
    },
    /// A root lies in the output, which is never read as a source.
    #[error("source root {root:?} is inside the output {output:?}")]
    RootInsideOutput {
        /// The configured path of the root.
        root: PathBuf,
        /// The resolved path of the output.
        output: PathBuf,
    },
    /// It cannot be decided whether an output lies below a root.
    #[error("output {path:?} is not accessible: {cause}")]
    OutputUnavailable {
        /// The configured path.
        path: PathBuf,
        /// The answer of the operating system.
        cause: io::Error,
    },
    /// A directory or an entry of it cannot be read.
    #[error("{path:?} cannot be read: {cause}")]
    Unreadable {
        /// The entry, or its root when the entry is not known.
        path: PathBuf,
        /// The answer of the operating system.
        cause: io::Error,
    },
    /// A followed link leads back to a directory that contains it.
    #[error("symbolic link {link:?} leads back to {ancestor:?}")]
    LinkLoop {
        /// The directory that contains the link.
        ancestor: PathBuf,
        /// The link.
        link: PathBuf,
    },
    /// A followed link leads to a file of another root, so the file would be
    /// found twice.
    #[error(
        "{path:?} is reached by a symbolic link and is the file {target:?} of the source root {root:?}"
    )]
    LinkIntoRoot {
        /// The path below the root that contains the link.
        path: PathBuf,
        /// The path without links.
        target: PathBuf,
        /// The configured path of the root that contains the file itself.
        root: PathBuf,
    },
    /// An entry has a name that cannot be located below its root.
    #[error(transparent)]
    Location(#[from] SourcePathError),
}

impl WalkError {
    /// Describe a failure of the traversal library.
    ///
    /// `path` is the entry it concerns, as far as it is known yet. The
    /// library wraps the original failure in context, which is unpacked here.
    pub(super) fn from_traversal(
        path: &Path,
        error: ignore::Error,
    ) -> Self {
        match error {
            ignore::Error::WithPath { path, err } => {
                Self::from_traversal(&path, *err)
            }
            ignore::Error::WithDepth { err, .. }
            | ignore::Error::WithLineNumber { err, .. } => {
                Self::from_traversal(path, *err)
            }
            ignore::Error::Loop { ancestor, child } => {
                Self::LinkLoop {
                    ancestor,
                    link: child,
                }
            }
            ignore::Error::Io(cause) => Self::Unreadable {
                path: path.to_owned(),
                cause,
            },
            // These concern ignore files and file types, which are not used.
            other @ (ignore::Error::Partial(_)
            | ignore::Error::Glob { .. }
            | ignore::Error::UnrecognizedFileType(_)
            | ignore::Error::InvalidDefinition) => Self::Unreadable {
                path: path.to_owned(),
                cause: io::Error::other(other),
            },
        }
    }
}

impl DiagnosticCause for WalkError {
    fn code(&self) -> &'static str {
        match self {
            Self::Roots(cause) => cause.code(),
            Self::RootUnavailable { .. } => "root-unavailable",
            Self::RootNotDirectory { .. } => "root-not-directory",
            Self::OverlappingRoots { .. } => "roots-overlap",
            Self::RootInsideOutput { .. } => "root-inside-output",
            Self::OutputUnavailable { .. } => "output-unavailable",
            Self::Unreadable { .. } => "source-tree-unreadable",
            Self::LinkLoop { .. } => "link-loop",
            Self::LinkIntoRoot { .. } => "link-into-root",
            Self::Location(cause) => cause.code(),
        }
    }

    fn severity(&self) -> Severity {
        Severity::Error
    }

    fn system_paths(&self) -> Vec<&Path> {
        match self {
            Self::Roots(cause) => cause.path().into_iter().collect(),
            Self::RootUnavailable { path, .. }
            | Self::RootNotDirectory { path }
            | Self::OutputUnavailable { path, .. }
            | Self::Unreadable { path, .. } => vec![path],
            Self::OverlappingRoots { first, second } => {
                vec![first, second]
            }
            Self::RootInsideOutput { root, output } => {
                vec![root, output]
            }
            Self::LinkLoop { ancestor, link } => vec![link, ancestor],
            Self::LinkIntoRoot { path, target, .. } => {
                vec![path, target]
            }
            Self::Location(cause) => vec![&cause.root],
        }
    }
}
