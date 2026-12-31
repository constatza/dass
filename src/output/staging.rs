//! The directory in which one run builds its output.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use same_file::Handle;

/// A directory for building that this run created.
///
/// Its path has a fixed name, so another run can create a directory of its
/// own there as soon as somebody moves this one away. The open handle tells
/// the two apart. It also keeps the system from giving the number of a
/// removed directory to a new one.
#[derive(Debug, Clone)]
pub struct StagingDirectory {
    path: PathBuf,
    handle: Arc<Handle>,
}

/// What is at the path of a directory for building when its run fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remains {
    /// The directory that the run created, with everything it wrote.
    Own(PathBuf),
    /// Nothing, or something that does not belong to the run. The files it
    /// wrote were moved or removed by somebody else.
    Lost(PathBuf),
    /// Unknown, because the path cannot be examined now. The files may be
    /// there again later, for example when a network drive is back.
    Unknown(PathBuf),
}

impl StagingDirectory {
    /// Create a directory at `path`, where nothing may be yet.
    ///
    /// The error is [`io::ErrorKind::AlreadyExists`] if something is.
    pub(crate) fn create(path: &Path) -> io::Result<Self> {
        fs::create_dir(path)?;
        let handle = Handle::from_path(path).inspect_err(|_| {
            // Nobody would know whose it is. The first failure counts.
            fs::remove_dir(path).ok();
        })?;
        Ok(Self {
            path: path.to_owned(),
            handle: Arc::new(handle),
        })
    }

    /// Return the path at which the directory was created.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Find out whether the directory is still at its path.
    ///
    /// Something that cannot be examined is neither claimed to be this run's
    /// nor said to be gone.
    #[must_use]
    pub fn remains(&self) -> Remains {
        match Handle::from_path(&self.path) {
            Ok(found) if found == *self.handle => {
                Remains::Own(self.path.clone())
            }
            Ok(_) => Remains::Lost(self.path.clone()),
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => {
                Remains::Lost(self.path.clone())
            }
            Err(_) => Remains::Unknown(self.path.clone()),
        }
    }

    /// Remove the directory if it is empty.
    pub(super) fn remove_empty(&self) -> io::Result<()> {
        fs::remove_dir(&self.path)
    }
}

impl Remains {
    /// Return the path that the run used.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Own(path)
            | Self::Lost(path)
            | Self::Unknown(path) => path,
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn a_directory_is_known_by_more_than_its_path() {
        let place = TempDir::new().unwrap();
        let path = place.path().join("x");
        let staging = StagingDirectory::create(&path).unwrap();
        assert_eq!(staging.remains(), Remains::Own(path.clone()));

        // It is still the same after others wrote into it.
        fs::write(path.join("file"), "").unwrap();
        assert_eq!(staging.remains(), Remains::Own(path.clone()));

        fs::rename(&path, place.path().join("elsewhere")).unwrap();
        assert_eq!(staging.remains(), Remains::Lost(path.clone()));

        fs::create_dir(&path).unwrap();
        assert_eq!(staging.remains(), Remains::Lost(path));
    }

    /// A link to itself fails for every user, unlike a missing permission.
    #[cfg(unix)]
    #[test]
    fn a_path_that_cannot_be_examined_is_not_called_empty() {
        let place = TempDir::new().unwrap();
        let path = place.path().join("x");
        let staging = StagingDirectory::create(&path).unwrap();
        fs::remove_dir(&path).unwrap();
        std::os::unix::fs::symlink(&path, &path).unwrap();

        assert_eq!(staging.remains(), Remains::Unknown(path));
    }

    /// A file system may use the number of a removed directory again.
    #[test]
    fn a_new_directory_is_never_taken_for_a_removed_one() {
        let place = TempDir::new().unwrap();
        let path = place.path().join("x");
        let staging = StagingDirectory::create(&path).unwrap();

        fs::remove_dir(&path).unwrap();
        fs::create_dir(&path).unwrap();

        assert_eq!(staging.remains(), Remains::Lost(path));
    }

    #[test]
    fn an_existing_directory_is_nobodys() {
        let place = TempDir::new().unwrap();

        let error =
            StagingDirectory::create(place.path()).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    }
}
