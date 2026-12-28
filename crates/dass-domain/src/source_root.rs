//! The configured source roots, as an ordered list that paths refer to.
//!
//! A source is recorded by the identifier of its root and its path below
//! that root. The identifier alone would say nothing about a different list,
//! so a [`SourceRoot`] can only be taken from the [`SourceRoots`] that
//! contains it, and a manifest refuses sources whose root is not in its own
//! list.

mod error;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nonempty::NonEmpty;

use super::source_path::{SourcePath, SourcePathError};

pub use error::SourceRootError;

/// The position of one root in the configured list.
///
/// Together with a relative path it identifies a source even when two roots
/// contain files with equal relative paths, and it stays valid when the
/// roots are moved.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
pub struct RootId(usize);

/// One configured directory below which sources are located.
///
/// Every source of a root refers to it, so the path is shared.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceRoot {
    id: RootId,
    path: Arc<Path>,
}

/// All source roots of one collection, in the configured order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRoots(NonEmpty<SourceRoot>);

impl RootId {
    /// Return the zero-based position in the list of roots.
    #[must_use]
    pub fn index(self) -> usize {
        self.0
    }
}

impl SourceRoot {
    /// Return the identifier of the root.
    #[must_use]
    pub fn id(&self) -> RootId {
        self.id
    }

    /// Return the path of the root.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Locate the file `relative` below this root.
    ///
    /// # Errors
    ///
    /// Returns [`SourcePathError`] unless `relative` consists only of
    /// ordinary names. An absolute path would silently replace the root when
    /// joined, and `..` could leave it.
    pub fn locate(
        &self,
        relative: impl Into<PathBuf>,
    ) -> Result<SourcePath, SourcePathError> {
        SourcePath::try_new(self, relative.into())
    }
}

impl SourceRoots {
    /// Number `paths` in the given order.
    ///
    /// Paths are compared as they are spelled. Whether two spellings or two
    /// nested directories lead to the same files only a file system knows.
    ///
    /// # Errors
    ///
    /// Returns [`SourceRootError::NoRoots`] for an empty list and
    /// [`SourceRootError::RepeatedRoot`] when a path occurs twice, since one
    /// file would then have two identities.
    pub fn try_new(
        paths: impl IntoIterator<Item = PathBuf>,
    ) -> Result<Self, SourceRootError> {
        let mut roots: Vec<SourceRoot> = Vec::new();
        for path in paths {
            if roots
                .iter()
                .any(|root| *root.path == *path)
            {
                return Err(SourceRootError::RepeatedRoot { path });
            }
            roots.push(SourceRoot {
                id: RootId(roots.len()),
                path: path.into(),
            });
        }
        NonEmpty::from_vec(roots)
            .map(Self)
            .ok_or(SourceRootError::NoRoots)
    }

    /// Iterate the roots in the configured order.
    pub fn iter(&self) -> impl Iterator<Item = &SourceRoot> {
        self.0.iter()
    }

    /// Return the root with this identifier.
    ///
    /// Returns [`None`] for an identifier from a longer list.
    #[must_use]
    pub fn get(&self, id: RootId) -> Option<&SourceRoot> {
        self.0.get(id.0)
    }

    /// Require that `root` is an entry of this list.
    ///
    /// # Errors
    ///
    /// Returns [`SourceRootError::UnknownRoot`] when the list has another
    /// path, or none, at the position of `root`.
    pub(super) fn require(
        &self,
        root: &SourceRoot,
    ) -> Result<(), SourceRootError> {
        if self.get(root.id) == Some(root) {
            Ok(())
        } else {
            Err(SourceRootError::UnknownRoot {
                id: root.id,
                path: root.path().to_owned(),
            })
        }
    }
}

impl fmt::Display for RootId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots(paths: &[&str]) -> SourceRoots {
        SourceRoots::try_new(paths.iter().map(PathBuf::from)).unwrap()
    }

    #[test]
    fn roots_are_numbered_in_the_configured_order() {
        let roots = roots(&["/b", "/a"]);

        let listed: Vec<_> = roots
            .iter()
            .map(|root| (root.id().index(), root.path()))
            .collect();
        assert_eq!(
            listed,
            [(0, Path::new("/b")), (1, Path::new("/a"))]
        );
        for root in roots.iter() {
            assert_eq!(roots.get(root.id()), Some(root));
        }
    }

    #[test]
    fn empty_and_repeated_lists_are_refused() {
        assert_eq!(
            SourceRoots::try_new([]),
            Err(SourceRootError::NoRoots)
        );
        assert_eq!(
            SourceRoots::try_new(["/a", "/b", "/a/"].map(Into::into)),
            Err(SourceRootError::RepeatedRoot { path: "/a/".into() })
        );
    }

    #[test]
    fn roots_of_another_list_are_not_accepted() {
        let own = roots(&["/a"]);
        let other = roots(&["/b", "/a"]);

        assert_eq!(own.require(&own.0.head), Ok(()));
        for foreign in other.iter() {
            assert_eq!(
                own.require(foreign),
                Err(SourceRootError::UnknownRoot {
                    id: foreign.id(),
                    path: foreign.path().to_owned(),
                })
            );
        }
    }
}
