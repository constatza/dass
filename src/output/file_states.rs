//! The files of an unfinished output and whether something else touched
//! them.
//!
//! A verified output is not protected: another process can still change it.
//! Reading all values once more would only move the problem, so what is
//! compared instead is what the file system says about each file. This costs
//! nothing and shows every change except one that keeps the size and also
//! happens within the resolution of the modification time.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::error::WriteError;
use super::inventory::Mismatch;
use super::layout::Artifact;

/// What the file system says about one entry of a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryState {
    /// The times of a folder are left out, because its entries are listed.
    Folder,
    File {
        size: u64,
        modified: SystemTime,
    },
    /// A link or a device, none of which an output has. A link is not
    /// followed, since the file behind it is not part of the output.
    Other,
}

/// Everything below a directory, by its path from there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileStates(BTreeMap<PathBuf, EntryState>);

impl FileStates {
    /// List everything below `directory`.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::File`] when a folder or the state of a file
    /// cannot be read.
    pub(super) fn below(
        directory: &Path,
    ) -> Result<Self, WriteError> {
        let mut states = BTreeMap::new();
        let mut folders = vec![PathBuf::new()];
        while let Some(folder) = folders.pop() {
            let path = directory.join(&folder);
            let failed = || WriteError::file("list", &path);
            for entry in fs::read_dir(&path).map_err(failed())? {
                let entry = entry.map_err(failed())?;
                let name = folder.join(entry.file_name());
                let state = state(&entry).map_err(
                    WriteError::file("inspect", &entry.path()),
                )?;
                if state == EntryState::Folder {
                    folders.push(name.clone());
                }
                states.insert(name, state);
            }
        }
        Ok(Self(states))
    }

    /// Return the size of all files together.
    pub(super) fn size(&self) -> u64 {
        self.0
            .values()
            .map(|state| match state {
                EntryState::File { size, .. } => *size,
                EntryState::Folder | EntryState::Other => 0,
            })
            .fold(0, u64::saturating_add)
    }

    /// Compare the list with the files that a collection consists of.
    pub(super) fn different_from(
        &self,
        artifacts: &[Artifact],
    ) -> Vec<Mismatch> {
        let foreign = self
            .foreign_to(artifacts)
            .into_iter()
            .map(|path| Mismatch::UnplannedFile { path });
        self.missing_from(artifacts)
            .into_iter()
            .chain(foreign)
            .collect()
    }

    /// List the files of a collection that are not there. A folder or a link
    /// in the place of a file is not that file.
    pub(super) fn missing_from(
        &self,
        artifacts: &[Artifact],
    ) -> Vec<Mismatch> {
        files_of(artifacts)
            .into_iter()
            .filter(|file| {
                !matches!(
                    self.0.get(file),
                    Some(EntryState::File { .. })
                )
            })
            .map(|path| Mismatch::MissingFile { path })
            .collect()
    }

    /// List what is there and does not belong to a collection of
    /// `artifacts`.
    pub(super) fn foreign_to(
        &self,
        artifacts: &[Artifact],
    ) -> Vec<PathBuf> {
        let files = files_of(artifacts);
        let folders: BTreeSet<_> = files
            .iter()
            .flat_map(|file| file.ancestors().skip(1))
            .collect();
        self.0
            .iter()
            .filter(|(path, state)| match state {
                EntryState::Folder => {
                    !folders.contains(path.as_path())
                }
                EntryState::File { .. } => !files.contains(*path),
                EntryState::Other => true,
            })
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// List what appeared, disappeared or changed between this state and a
    /// `later` one.
    pub(super) fn changes(&self, later: &Self) -> Vec<Mismatch> {
        let missing_or_changed =
            self.0
                .iter()
                .filter_map(|(path, state)| {
                    let path = path.clone();
                    match later.0.get(&path) {
                        None => Some(Mismatch::MissingFile { path }),
                        Some(later) if later != state => {
                            Some(Mismatch::ChangedFile { path })
                        }
                        Some(_) => None,
                    }
                });
        let unplanned = later
            .0
            .keys()
            .filter(|path| !self.0.contains_key(*path))
            .map(|path| Mismatch::UnplannedFile {
                path: path.clone(),
            });
        missing_or_changed
            .chain(unplanned)
            .collect()
    }

    /// Take over the `later` states of `artifacts`, which were changed on
    /// purpose. Those of all other files stay as they are.
    pub(super) fn updated(
        mut self,
        later: &Self,
        artifacts: &[Artifact],
    ) -> Self {
        for artifact in artifacts {
            let path = artifact.below(Path::new(""));
            if let Some(state) = later.0.get(&path) {
                self.0.insert(path, *state);
            }
        }
        self
    }
}

/// Return the paths of `artifacts` below the directory of the collection.
fn files_of(artifacts: &[Artifact]) -> BTreeSet<PathBuf> {
    artifacts
        .iter()
        .map(|artifact| artifact.below(Path::new("")))
        .collect()
}

fn state(entry: &fs::DirEntry) -> std::io::Result<EntryState> {
    // This is the state of a link itself and not of its target.
    let metadata = entry.metadata()?;
    Ok(if metadata.is_dir() {
        EntryState::Folder
    } else if metadata.is_file() {
        EntryState::File {
            size: metadata.len(),
            modified: metadata.modified()?,
        }
    } else {
        EntryState::Other
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tempfile::TempDir;

    use super::*;

    const ARTIFACTS: [Artifact; 2] =
        [Artifact::Record, Artifact::Provenance];

    /// A directory with `collection.json` and `index/provenance.parquet`.
    fn directory() -> TempDir {
        let directory = TempDir::new().unwrap();
        fs::create_dir(directory.path().join("index")).unwrap();
        for artifact in ARTIFACTS {
            fs::write(artifact.below(directory.path()), "12")
                .unwrap();
        }
        directory
    }

    fn states(directory: &TempDir) -> FileStates {
        FileStates::below(directory.path()).unwrap()
    }

    fn missing(path: &str) -> Mismatch {
        Mismatch::MissingFile { path: path.into() }
    }

    fn unplanned(path: &str) -> Mismatch {
        Mismatch::UnplannedFile { path: path.into() }
    }

    fn changed(path: &str) -> Mismatch {
        Mismatch::ChangedFile { path: path.into() }
    }

    #[test]
    fn a_collection_has_its_files_and_their_folders_only() {
        let directory = directory();
        let path = directory.path();
        assert_eq!(states(&directory).different_from(&ARTIFACTS), []);

        fs::remove_file(path.join("collection.json")).unwrap();
        // A folder is not the planned file, even under its name.
        fs::create_dir(path.join("collection.json")).unwrap();
        fs::create_dir(path.join("empty")).unwrap();
        fs::write(path.join("index/notes"), "").unwrap();

        assert_eq!(
            states(&directory).different_from(&ARTIFACTS),
            [
                missing("collection.json"),
                unplanned("collection.json"),
                unplanned("empty"),
                unplanned("index/notes"),
            ]
        );
    }

    #[test]
    fn every_change_of_a_file_is_noticed() {
        let directory = directory();
        let path = directory.path();
        let before = states(&directory);
        assert_eq!(before.changes(&states(&directory)), []);

        fs::write(path.join("collection.json"), "123").unwrap();
        fs::remove_file(path.join("index/provenance.parquet"))
            .unwrap();
        fs::write(path.join("index/other"), "12").unwrap();

        assert_eq!(
            before.changes(&states(&directory)),
            [
                changed("collection.json"),
                missing("index/provenance.parquet"),
                unplanned("index/other"),
            ]
        );
    }

    #[test]
    fn another_time_is_a_change_without_another_size() {
        let directory = directory();
        let before = states(&directory);
        let file = fs::OpenOptions::new()
            .write(true)
            .open(directory.path().join("collection.json"))
            .unwrap();
        let modified = file
            .metadata()
            .unwrap()
            .modified()
            .unwrap();

        file.set_modified(modified + Duration::from_millis(10))
            .unwrap();

        assert_eq!(
            before.changes(&states(&directory)),
            [changed("collection.json")]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_an_equal_file_is_a_change() {
        let directory = directory();
        let path = directory.path().join("collection.json");
        let before = states(&directory);
        let target = TempDir::new().unwrap();
        fs::rename(&path, target.path().join("file")).unwrap();

        std::os::unix::fs::symlink(target.path().join("file"), &path)
            .unwrap();

        assert_eq!(
            before.changes(&states(&directory)),
            [changed("collection.json")]
        );
        assert_eq!(
            states(&directory).different_from(&ARTIFACTS),
            [
                missing("collection.json"),
                unplanned("collection.json")
            ]
        );
    }

    #[test]
    fn only_the_named_files_are_updated() {
        let directory = directory();
        let before = states(&directory);
        for artifact in ARTIFACTS {
            fs::write(artifact.below(directory.path()), "123")
                .unwrap();
        }
        let after = states(&directory);

        let updated = before.updated(&after, &[Artifact::Record]);

        assert_eq!(
            updated.changes(&after),
            [changed("index/provenance.parquet")]
        );
    }
}
