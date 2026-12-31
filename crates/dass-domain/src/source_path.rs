//! The location of one source, as a plain value that is never opened here.
//!
//! The root and the path below it are kept apart because outputs record the
//! root's identifier and the relative part, which stay valid when a dataset
//! is moved. Paths are not assumed to be UTF-8.

mod error;

use std::fmt;
use std::path::{Component, Path, PathBuf};

use super::source_root::SourceRoot;

pub use error::SourcePathError;

/// A source file below one of the configured source roots.
///
/// Created by [`SourceRoot::locate`], so it always names an entry of some
/// list of roots. Paths are ordered by the position of their root first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourcePath {
    root: SourceRoot,
    relative: PathBuf,
}

impl SourcePath {
    /// Locate `relative` below `root`, refusing paths that could leave it.
    pub(super) fn try_new(
        root: &SourceRoot,
        relative: PathBuf,
    ) -> Result<Self, SourcePathError> {
        let is_below_root = relative.file_name().is_some()
            && relative.components().all(|component| {
                matches!(component, Component::Normal(_))
            });
        if is_below_root {
            Ok(Self {
                root: root.clone(),
                relative,
            })
        } else {
            Err(SourcePathError {
                root: root.path().to_owned(),
                relative,
            })
        }
    }

    /// Return the source root.
    #[must_use]
    pub fn root(&self) -> &SourceRoot {
        &self.root
    }

    /// Return the path below the root.
    #[must_use]
    pub fn relative(&self) -> &Path {
        &self.relative
    }

    /// Return the path that opens the file.
    #[must_use]
    pub fn full(&self) -> PathBuf {
        self.root.path().join(&self.relative)
    }
}

/// Write the full path, replacing characters that are not UTF-8.
impl fmt::Display for SourcePath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.full().display().fmt(formatter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source_root::SourceRoots;

    fn roots() -> SourceRoots {
        SourceRoots::try_new(["/data", "/archive"].map(Into::into))
            .unwrap()
    }

    fn locate(
        relative: impl Into<PathBuf>,
    ) -> Result<SourcePath, SourcePathError> {
        roots()
            .iter()
            .next()
            .unwrap()
            .locate(relative)
    }

    #[test]
    fn full_path_joins_root_and_relative_part() {
        let path = locate("run/a.csv").unwrap();

        assert_eq!(path.full(), Path::new("/data/run/a.csv"));
        assert_eq!(path.relative(), Path::new("run/a.csv"));
        assert_eq!(path.root().id().index(), 0);
    }

    #[test]
    fn equal_relative_paths_below_two_roots_stay_distinct() {
        let paths: Vec<_> = roots()
            .iter()
            .map(|root| root.locate("a.csv").unwrap())
            .collect();

        assert_ne!(paths[0], paths[1]);
        // The configured order decides, although "/archive" sorts first.
        assert!(paths[0] < paths[1]);
    }

    #[test]
    fn paths_that_could_leave_the_root_are_rejected() {
        for relative in ["", "/etc/passwd", "../a.csv", "a/../../b"] {
            assert_eq!(
                locate(relative),
                Err(SourcePathError {
                    root: "/data".into(),
                    relative: relative.into(),
                })
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn names_that_are_not_utf8_survive_unchanged() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let name = OsStr::from_bytes(b"\xe9_1.csv");
        let path = locate(name).unwrap();

        assert_eq!(path.relative().as_os_str(), name);
        assert_eq!(path.full().file_name(), Some(name));
    }
}
