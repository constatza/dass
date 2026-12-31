//! Failure type for locating a source below its root.

use std::path::PathBuf;

/// A path does not name a file below its source root.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "{relative:?} is not a plain relative path below source root {root:?}"
)]
pub struct SourcePathError {
    /// The configured source root.
    pub root: PathBuf,
    /// The rejected path.
    pub relative: PathBuf,
}

impl SourcePathError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        "source-path-invalid"
    }
}
