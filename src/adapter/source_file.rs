//! The only place that opens a source file.
//!
//! A [`SourceFile`] watches the file while an adapter reads it. The
//! fingerprint it returns at the end therefore describes the bytes that the
//! adapter got, and not another version that was on disk before or after.

mod error;

use std::fs::{File, Metadata};
use std::io::{self, Read};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use blake3::Hasher;
use dass_domain::count::ByteCount;
use dass_domain::stability::{
    ContentDigest, Fingerprint, ModificationTime, StabilityPolicy,
};

use crate::payload::widen;

pub use error::SourceFileError;

/// An open source file whose state is observed as the policy asks.
#[derive(Debug)]
pub(super) struct SourceFile {
    file: File,
    length: ByteCount,
    /// The file as it was when it was opened.
    identity: FileIdentity,
    observation: Observation,
    progress: Progress,
}

/// A source file whose state is known.
#[derive(Debug)]
pub(super) struct ObservedFile {
    /// The file stays open because its inode number could be given to
    /// another file otherwise.
    _file: File,
    identity: FileIdentity,
    fingerprint: Fingerprint,
}

/// What tells a file from another one with equal content, and from itself
/// after it was written again.
#[derive(Debug, PartialEq, Eq)]
struct FileIdentity {
    length: u64,
    modified: SystemTime,
    #[cfg(unix)]
    inode: InodeState,
    /// The time does not tell a copy from its original, because Windows
    /// gives both the same one.
    #[cfg(not(unix))]
    handle: same_file::Handle,
}

/// What a program cannot restore after it replaced or wrote a file.
#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
struct InodeState {
    device: u64,
    number: u64,
    /// When data or metadata were last changed: seconds and nanoseconds.
    changed: (i64, i64),
}

/// How far a file was read.
#[derive(Debug, Clone, Copy)]
enum Progress {
    /// There may be more bytes.
    Reading,
    /// The end of the file was seen.
    Ended,
}

/// What is recorded about a file while it is read.
#[derive(Debug)]
enum Observation {
    /// Nothing.
    Unchecked,
    /// The state that the file system reported when the file was opened.
    Metadata(Fingerprint),
    /// The digest of the bytes read so far. It is boxed because a hasher is
    /// about two kilobytes large.
    ContentHash(Box<Hasher>),
}

impl SourceFile {
    /// Open the file at `path` and start to observe it under `policy`.
    ///
    /// # Errors
    ///
    /// Returns [`SourceFileError::Unavailable`] when the file or its
    /// metadata cannot be accessed.
    pub(super) fn open(
        path: &Path,
        policy: StabilityPolicy,
    ) -> Result<Self, SourceFileError> {
        let file =
            File::open(path).map_err(SourceFileError::Unavailable)?;
        let metadata = file
            .metadata()
            .map_err(SourceFileError::Unavailable)?;
        let observation = match policy {
            StabilityPolicy::Unchecked => Observation::Unchecked,
            StabilityPolicy::Metadata => Observation::Metadata(
                metadata_fingerprint(&metadata)?,
            ),
            StabilityPolicy::ContentHash => {
                Observation::ContentHash(Box::default())
            }
        };
        Ok(Self {
            length: ByteCount::new(metadata.len()),
            identity: FileIdentity::new(&file, &metadata)?,
            file,
            observation,
            progress: Progress::Reading,
        })
    }

    /// Return the size of the file when it was opened.
    pub(super) fn length(&self) -> ByteCount {
        self.length
    }

    /// Read all bytes of the file, of which there may be at most `limit`.
    ///
    /// The bytes are counted while they are read. The size that the file had
    /// when it was opened only serves to refuse it early, because a file can
    /// grow in the meantime.
    ///
    /// # Errors
    ///
    /// Returns [`SourceFileError::TooLarge`] when there are more bytes, and
    /// [`SourceFileError::Unreadable`] when reading fails or memory for the
    /// file is not available.
    pub(super) fn read_all(
        &mut self,
        limit: Option<ByteCount>,
    ) -> Result<Vec<u8>, SourceFileError> {
        let limit = limit.unwrap_or(ByteCount::new(u64::MAX));
        let require_at_most_limit = |observed| {
            if observed <= limit {
                Ok(())
            } else {
                Err(SourceFileError::TooLarge { observed, limit })
            }
        };
        require_at_most_limit(self.length)?;
        let mut bytes = Vec::new();
        // A length that does not fit into memory is left for the
        // reservation to report.
        let expected =
            usize::try_from(self.length.get()).unwrap_or(usize::MAX);
        bytes
            .try_reserve_exact(expected)
            .map_err(|_| {
                SourceFileError::Unreadable(
                    io::ErrorKind::OutOfMemory.into(),
                )
            })?;
        let count = self
            .take(limit.get().saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(SourceFileError::Unreadable)?;
        require_at_most_limit(ByteCount::new(widen(count)))?;
        Ok(bytes)
    }

    /// End the observation and return the fingerprint of the file.
    ///
    /// When the policy asks for the complete content, bytes that the adapter
    /// did not need are still read. This ends where the adapter has seen the
    /// end of the file: bytes that were appended after that are not part of
    /// what it got, and hiding them in the digest would let the start of a
    /// rewritten file pass for the whole of it.
    ///
    /// # Errors
    ///
    /// Returns [`SourceFileError::ChangedWhileReading`] when size or
    /// modification time are not what they were at the start, and
    /// [`SourceFileError::Unreadable`] when the rest cannot be read.
    pub(super) fn finish(
        self,
    ) -> Result<Fingerprint, SourceFileError> {
        self.observe()
            .map(|observed| observed.fingerprint)
    }

    /// End the observation like [`finish`](Self::finish), but keep the file
    /// for a library that opens it by its path.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`finish`](Self::finish).
    pub(super) fn observe(
        mut self,
    ) -> Result<ObservedFile, SourceFileError> {
        if matches!(self.observation, Observation::ContentHash(_)) {
            // This reads nothing when the end was reached before.
            io::copy(&mut self, &mut io::sink())
                .map_err(SourceFileError::Unreadable)?;
        }
        let fingerprint = match self.observation {
            Observation::Unchecked => Fingerprint::Unchecked,
            Observation::Metadata(before) => {
                let after = self
                    .file
                    .metadata()
                    .map_err(SourceFileError::Unavailable)
                    .and_then(|now| metadata_fingerprint(&now))?;
                if before != after {
                    return Err(
                        SourceFileError::ChangedWhileReading {
                            before,
                            after,
                        },
                    );
                }
                before
            }
            Observation::ContentHash(hasher) => {
                Fingerprint::ContentHash {
                    length: ByteCount::new(hasher.count()),
                    digest: ContentDigest::new(
                        *hasher.finalize().as_bytes(),
                    ),
                }
            }
        };
        Ok(ObservedFile {
            _file: self.file,
            identity: self.identity,
            fingerprint,
        })
    }
}

/// Reading passes every byte to the hasher, so the digest always covers the
/// bytes that the caller saw. The first end of the file is final, even if
/// another program appends to it.
impl Read for SourceFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = match self.progress {
            Progress::Reading => self.file.read(buffer)?,
            Progress::Ended => 0,
        };
        if count == 0 && !buffer.is_empty() {
            self.progress = Progress::Ended;
        }
        if let Observation::ContentHash(hasher) =
            &mut self.observation
        {
            hasher.update(buffer.get(..count).unwrap_or_default());
        }
        Ok(count)
    }
}

impl ObservedFile {
    /// Return the fingerprint of the file.
    pub(super) fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }

    /// Let `read` open the file at `path` on its own, and require that this
    /// was the observed file, unchanged, all the time.
    ///
    /// Libraries that take a path do not show which bytes they read. The
    /// state is therefore observed a second time, which means reading the
    /// whole file again when the policy asks for its content. A change
    /// explains any failure of `read`, so it is reported instead.
    ///
    /// Equal content before and after does not prove what was there in
    /// between, so it must also be the same file, last written at the same
    /// time. What stays unnoticed is another file that `path` led to for a
    /// moment, because a directory or a link on the way was exchanged and
    /// put back, and, where the file system keeps coarse times, a file
    /// that was rewritten twice within one step of its clock. Systems
    /// other than Unix also hide a file that was rewritten in place and then
    /// given its former modification time.
    ///
    /// # Errors
    ///
    /// Returns [`SourceFileError::ChangedWhileReading`] or
    /// [`SourceFileError::RewrittenWhileReading`] on a change, other
    /// [`SourceFileError`]s when the state cannot be observed, and the
    /// error of `read`.
    pub(super) fn read_by_path<T, E: From<SourceFileError>>(
        self,
        path: &Path,
        read: impl FnOnce(&Path) -> Result<T, E>,
    ) -> Result<T, E> {
        let result = read(path);
        let policy = self.fingerprint.policy();
        let after = SourceFile::open(path, policy)?.observe()?;
        self.require_same(&after)?;
        result
    }

    /// Require that `after` is this file in the same state, as far as the
    /// policy asks for it.
    fn require_same(
        &self,
        after: &Self,
    ) -> Result<(), SourceFileError> {
        if self.fingerprint != after.fingerprint {
            return Err(SourceFileError::ChangedWhileReading {
                before: self.fingerprint,
                after: after.fingerprint,
            });
        }
        match self.fingerprint {
            Fingerprint::Unchecked => Ok(()),
            Fingerprint::Metadata { .. }
            | Fingerprint::ContentHash { .. } => {
                if self.identity == after.identity {
                    Ok(())
                } else {
                    Err(SourceFileError::RewrittenWhileReading)
                }
            }
        }
    }
}

impl FileIdentity {
    /// Take from the open `file` and its `metadata` what tells one version of
    /// a file from another.
    ///
    /// # Errors
    ///
    /// Returns [`SourceFileError::Unavailable`] when the system keeps no
    /// modification times or cannot say which file this is.
    #[cfg_attr(
        unix,
        expect(
            unused_variables,
            reason = "the metadata of Unix systems name the file"
        )
    )]
    fn new(
        file: &File,
        metadata: &Metadata,
    ) -> Result<Self, SourceFileError> {
        Ok(Self {
            length: metadata.len(),
            modified: metadata
                .modified()
                .map_err(SourceFileError::Unavailable)?,
            #[cfg(unix)]
            inode: InodeState {
                device: metadata.dev(),
                number: metadata.ino(),
                changed: (metadata.ctime(), metadata.ctime_nsec()),
            },
            #[cfg(not(unix))]
            handle: file
                .try_clone()
                .and_then(same_file::Handle::from_file)
                .map_err(SourceFileError::Unavailable)?,
        })
    }
}

/// Return what the file system says about a file.
fn metadata_fingerprint(
    metadata: &Metadata,
) -> Result<Fingerprint, SourceFileError> {
    let modified = metadata
        .modified()
        .map_err(SourceFileError::Unavailable)?;
    Ok(Fingerprint::Metadata {
        length: ByteCount::new(metadata.len()),
        modified: modification_time(modified),
    })
}

/// Convert a time of the system into the number that the domain compares.
fn modification_time(time: SystemTime) -> ModificationTime {
    let nanoseconds = match time.duration_since(UNIX_EPOCH) {
        Ok(after) => signed_nanoseconds(after),
        Err(before) => {
            signed_nanoseconds(before.duration()).saturating_neg()
        }
    };
    ModificationTime::from_unix_nanoseconds(nanoseconds)
}

/// Return the length of `duration`. The longest one needs 94 bits, so the
/// fallback value is never used.
fn signed_nanoseconds(duration: Duration) -> i128 {
    i128::try_from(duration.as_nanos()).unwrap_or(i128::MAX)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{Seek, Write};
    use std::path::PathBuf;

    use tempfile::TempDir;

    use super::*;

    const CONTENT: &[u8] = b"a,b\n1,2\n";

    /// A directory with one file of [`CONTENT`].
    fn file() -> (TempDir, PathBuf) {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("data.csv");
        fs::write(&path, CONTENT).unwrap();
        (directory, path)
    }

    /// Write more bytes to the end of an existing file.
    fn append(path: &Path, bytes: &[u8]) {
        fs::OpenOptions::new()
            .append(true)
            .open(path)
            .and_then(|mut file| file.write_all(bytes))
            .unwrap();
    }

    fn length(bytes: &[u8]) -> ByteCount {
        ByteCount::new(u64::try_from(bytes.len()).unwrap())
    }

    fn observe(path: &Path, policy: StabilityPolicy) -> ObservedFile {
        SourceFile::open(path, policy)
            .and_then(SourceFile::observe)
            .unwrap()
    }

    /// Copy the file and move the copy to its place.
    fn replace_by_copy(path: &Path) {
        let copy = path.with_extension("copy");
        fs::copy(path, &copy).unwrap();
        fs::rename(&copy, path).unwrap();
    }

    fn hashed(bytes: &[u8]) -> Fingerprint {
        Fingerprint::ContentHash {
            length: length(bytes),
            digest: ContentDigest::new(
                *blake3::hash(bytes).as_bytes(),
            ),
        }
    }

    #[test]
    fn reading_returns_the_bytes_and_the_requested_fingerprint() {
        let (_directory, path) = file();
        let modified = fs::metadata(&path).unwrap().modified();

        for (policy, expected) in [
            (StabilityPolicy::Unchecked, Fingerprint::Unchecked),
            (
                StabilityPolicy::Metadata,
                Fingerprint::Metadata {
                    length: length(CONTENT),
                    modified: modification_time(modified.unwrap()),
                },
            ),
            (StabilityPolicy::ContentHash, hashed(CONTENT)),
        ] {
            let mut source = SourceFile::open(&path, policy).unwrap();

            assert_eq!(source.read_all(None).unwrap(), CONTENT);
            assert_eq!(source.finish().unwrap(), expected);
        }
    }

    #[test]
    fn the_hash_covers_bytes_that_were_not_asked_for() {
        let (_directory, path) = file();
        let mut source =
            SourceFile::open(&path, StabilityPolicy::ContentHash)
                .unwrap();
        source.read_exact(&mut [0; 2]).unwrap();

        assert_eq!(source.finish().unwrap(), hashed(CONTENT));
    }

    /// Another program may write a file in two steps. Its first half must
    /// not get the digest of the whole.
    #[test]
    fn the_hash_covers_only_bytes_that_were_returned() {
        let (_directory, path) = file();
        let mut source =
            SourceFile::open(&path, StabilityPolicy::ContentHash)
                .unwrap();

        let bytes = source.read_all(None).unwrap();
        append(&path, b"3,4\n");

        assert_eq!(bytes, CONTENT);
        assert_eq!(source.finish().unwrap(), hashed(CONTENT));
    }

    #[test]
    fn a_change_while_reading_is_noticed() {
        let (_directory, path) = file();
        let mut source =
            SourceFile::open(&path, StabilityPolicy::Metadata)
                .unwrap();
        append(&path, b"3,4\n");
        source.read_all(None).unwrap();

        let error = source.finish().unwrap_err();

        assert!(
            matches!(
                error,
                SourceFileError::ChangedWhileReading { .. }
            ),
            "{error}"
        );
    }

    #[test]
    fn the_size_is_checked_against_an_inclusive_limit() {
        let (_directory, path) = file();
        let mut source =
            SourceFile::open(&path, StabilityPolicy::Unchecked)
                .unwrap();
        let below = ByteCount::new(length(CONTENT).get() - 1);

        assert_eq!(
            source
                .read_all(Some(below))
                .unwrap_err()
                .to_string(),
            "file has 8 bytes, but at most 7 bytes may be read"
        );
        assert_eq!(
            source
                .read_all(Some(length(CONTENT)))
                .unwrap(),
            CONTENT
        );
    }

    #[test]
    fn a_file_that_grows_while_it_is_read_stays_limited() {
        let (_directory, path) = file();
        let mut source =
            SourceFile::open(&path, StabilityPolicy::Unchecked)
                .unwrap();
        append(&path, &[b'x'; 1000]);

        let error = source
            .read_all(Some(length(CONTENT)))
            .unwrap_err();

        assert!(
            matches!(error, SourceFileError::TooLarge { .. }),
            "{error}"
        );
        // One byte beyond the limit shows that there are too many.
        assert_eq!(
            source.file.stream_position().unwrap(),
            length(CONTENT).get() + 1
        );
    }

    #[test]
    fn a_change_during_a_read_by_path_is_noticed() {
        for policy in
            [StabilityPolicy::Metadata, StabilityPolicy::ContentHash]
        {
            let (_directory, path) = file();
            let unchanged: Result<_, SourceFileError> =
                observe(&path, policy).read_by_path(&path, |_| Ok(1));
            assert_eq!(unchanged.unwrap(), 1);

            // The change is reported, not the failure that it caused.
            let error = observe(&path, policy)
                .read_by_path(&path, |path| {
                    append(path, b"3,4\n");
                    Err::<(), _>(SourceFileError::Unreadable(
                        io::ErrorKind::InvalidData.into(),
                    ))
                })
                .unwrap_err();

            assert!(
                matches!(
                    error,
                    SourceFileError::ChangedWhileReading { .. }
                ),
                "{policy}: {error}"
            );
        }
    }

    /// The library may have read another version in the meantime.
    #[test]
    fn a_file_that_was_replaced_and_restored_is_noticed() {
        let (_directory, path) = file();

        let error = observe(&path, StabilityPolicy::ContentHash)
            .read_by_path(&path, |path| {
                replace_by_copy(path);
                Ok::<_, SourceFileError>(())
            })
            .unwrap_err();

        assert!(
            matches!(error, SourceFileError::RewrittenWhileReading),
            "{error}"
        );
    }

    #[test]
    fn nothing_is_compared_when_no_check_is_asked_for() {
        let (_directory, path) = file();

        observe(&path, StabilityPolicy::Unchecked)
            .read_by_path(&path, |path| {
                replace_by_copy(path);
                Ok::<_, SourceFileError>(())
            })
            .unwrap();
    }

    /// Equal size and modification time do not make two files the same.
    #[test]
    fn a_copy_with_the_same_times_is_another_file() {
        let (_directory, path) = file();
        let before = observe(&path, StabilityPolicy::ContentHash);
        let modified = fs::metadata(&path)
            .unwrap()
            .modified()
            .unwrap();
        replace_by_copy(&path);
        File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(modified))
            .unwrap();
        let after = observe(&path, StabilityPolicy::ContentHash);

        assert_eq!(after.identity.modified, modified);
        assert_ne!(before.identity, after.identity);
    }

    #[test]
    fn a_missing_file_is_unavailable() {
        let (directory, _) = file();

        let error = SourceFile::open(
            &directory.path().join("absent.csv"),
            StabilityPolicy::Unchecked,
        )
        .unwrap_err();

        assert!(
            matches!(error, SourceFileError::Unavailable(_)),
            "{error}"
        );
    }

    #[test]
    fn times_before_1970_are_negative() {
        let second = Duration::from_secs(1);

        for (time, expected) in [
            (UNIX_EPOCH + second, 1_000_000_000),
            (UNIX_EPOCH - second, -1_000_000_000),
        ] {
            assert_eq!(
                modification_time(time).unix_nanoseconds(),
                expected
            );
        }
    }
}
