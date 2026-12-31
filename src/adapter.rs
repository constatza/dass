//! From a source file to its metadata and its values.
//!
//! An adapter reads one file completely or not at all, and it reports
//! everything that contradicts the declared format. It never repairs or
//! guesses, because a silent repair in one of many files would go unnoticed
//! in the output.
//!
//! The formats are a closed set, so [`SourceFormat`] dispatches to them
//! without a trait. Every format shares the same reader for source files and
//! the same error categories.

// Loaded here only once, because the tests of two formats need it.
#[cfg(test)]
#[path = "../tests/common/damaged.rs"]
mod damaged;
mod delimited;
mod error;
mod excerpt;
mod hdf5_input;
mod npy;
mod source_file;

use std::fs;
use std::io::{self, Read};
use std::path::Path;

use dass_domain::count::ByteCount;
use dass_domain::diagnostic::Diagnostic;
use dass_domain::manifest::{
    AcceptedSource, InspectedSource, Inspection,
};
use dass_domain::payload::Payload;
use dass_domain::shape::Shape;
use dass_domain::stability::{Fingerprint, StabilityPolicy};

use crate::payload::{LoadedPayload, widen};
use source_file::SourceFile;

pub use delimited::{
    Cell, CommentPrefix, DelimitedError, DelimitedOptions,
    DelimitedSpec, DelimitedSpecError, Delimiter, FileColumns,
    Header, Selection,
};
pub use error::{AdapterError, AdapterErrorCategory};
pub use excerpt::Excerpt;
pub use hdf5_input::{
    ForeignStorage, Hdf5Error, SourceDatasetPath,
    SourceDatasetPathError,
};
pub use npy::NpyError;
pub use source_file::SourceFileError;

/// How much of a file is read to learn how many columns it has. A header of
/// thousands of columns fits, and a file without any line end is no problem.
const FIRST_BYTES: u64 = 64 * 1024;

/// A loaded payload with the memory that it took.
#[derive(Debug)]
struct Loaded {
    payload: LoadedPayload,
    /// An upper bound for the memory in use at any time of the loading. It
    /// depends only on the content of the file, so the sizes measured while
    /// planning and while loading can be compared.
    loading_size: ByteCount,
}

/// What a file contains, without its values.
#[derive(Debug)]
struct Contents {
    payload: Payload,
    /// See [`Loaded::loading_size`].
    loading_size: ByteCount,
}

/// How the files of one stream are to be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceFormat {
    /// Comma-separated values, or a variant with another delimiter.
    Csv(DelimitedSpec),
    /// Any other delimited text. It is read exactly like CSV; only the
    /// declared intent differs.
    Txt(DelimitedSpec),
    /// One array as NPY. The file describes itself, so nothing is declared.
    Npy,
    /// One dataset of an HDF5 file.
    Hdf5(SourceDatasetPath),
}

impl SourceFormat {
    /// Read what `source` contains, without keeping its values.
    ///
    /// - `policy` decides which fingerprint of the file is taken. It must be
    ///   the policy of the plan.
    /// - `limit` is the most memory that loading the file may take, usually
    ///   the byte limit of a batch. A file that is too large is refused
    ///   before its values are read, as far as its size shows this.
    ///
    /// # Errors
    ///
    /// Returns the [`AdapterError`] with stream, tags and path of the file
    /// when it cannot be read or is not what the format declares.
    pub fn inspect(
        &self,
        source: &AcceptedSource,
        policy: StabilityPolicy,
        limit: Option<ByteCount>,
    ) -> Result<Inspection, Diagnostic<AdapterError>> {
        self.inspect_file(&source.path().full(), policy, limit)
            .map_err(|error| source.diagnostic(error))
    }

    /// Load the values of `source`.
    ///
    /// # Errors
    ///
    /// Returns the [`AdapterError`] with stream, tags and path of the file
    /// when it cannot be read, was changed since its inspection, or does not
    /// contain what was planned.
    pub fn load(
        &self,
        source: &InspectedSource,
    ) -> Result<LoadedPayload, Diagnostic<AdapterError>> {
        self.load_file(source)
            .and_then(|loaded| require_planned(source, loaded))
            .map_err(|error| source.diagnostic(error))
    }

    /// Tell whether several files of this format are read faster at the same
    /// time than one after the other.
    ///
    /// The HDF5 library does one thing at a time: every call waits for a lock
    /// that the whole process shares. Threads were measured and left out:
    ///
    /// - Reading 2000 small files with eight of them took twice as long.
    /// - Loading 16 files of 25 MiB took 76 instead of 129 ms. This would
    ///   save 53 of the 820 ms of the whole run, and nothing for compressed
    ///   files.
    #[must_use]
    pub fn gains_from_threads(&self) -> bool {
        match self {
            Self::Csv(_) | Self::Txt(_) | Self::Npy => true,
            Self::Hdf5(_) => false,
        }
    }

    /// Return a bound for the memory that [`Self::inspect`] takes for
    /// `source`, or [`None`] when there is none.
    ///
    /// It decides how many files may be inspected at the same time, before
    /// anything else is known about them. It holds for damaged files too and
    /// can be far above what a usual file takes. For a file whose length is
    /// not known, for example because it is gone, it is zero. Inspecting the
    /// file reports what is wrong with it.
    ///
    /// The length of the file gives the bound. If that is more than
    /// `sufficient` and the file has a header that supplies the names, its
    /// first bytes are read as well, since the header can give a lower one.
    /// For thousands of small files this would take longer than it saves.
    #[must_use]
    pub fn largest_inspection(
        &self,
        source: &AcceptedSource,
        sufficient: ByteCount,
    ) -> Option<ByteCount> {
        let path = source.path().full();
        let Ok(state) = fs::metadata(&path) else {
            return Some(ByteCount::ZERO);
        };
        let length = ByteCount::new(state.len());
        match self {
            Self::Csv(spec) | Self::Txt(spec) => {
                delimited::largest_size(spec, length)
                    .filter(|bound| *bound <= sufficient)
                    .or_else(|| {
                        delimited::largest_size_after(
                            spec,
                            length,
                            || first_bytes(&path),
                        )
                    })
            }
            Self::Npy => Some(npy::largest_inspection_size(length)),
            // A short file can contain long texts that are compressed.
            Self::Hdf5(_) => None,
        }
    }

    /// Read what the file at `path` contains.
    fn inspect_file(
        &self,
        path: &Path,
        policy: StabilityPolicy,
        limit: Option<ByteCount>,
    ) -> Result<Inspection, AdapterError> {
        let mut file = SourceFile::open(path, policy)?;
        let (contents, fingerprint) = match self {
            Self::Csv(spec) | Self::Txt(spec) => {
                let loaded = delimited::read(spec, &mut file, limit)?;
                (loaded.into_contents(), file.finish()?)
            }
            Self::Npy => {
                (npy::inspect(&mut file, limit)?, file.finish()?)
            }
            Self::Hdf5(dataset) => {
                let file = file.observe()?;
                let fingerprint = file.fingerprint();
                let contents = file.read_by_path(path, |path| {
                    hdf5_input::inspect(path, dataset, limit)
                })?;
                (contents, fingerprint)
            }
        };
        require_within(limit, contents.loading_size)?;
        Ok(Inspection::try_new(
            contents.payload,
            contents.loading_size,
            fingerprint,
        )?)
    }

    /// Load a planned file, and prove that it is still the planned one.
    ///
    /// Any failure of a changed file is a consequence of the change, so the
    /// change is what gets reported.
    fn load_file(
        &self,
        source: &InspectedSource,
    ) -> Result<Loaded, AdapterError> {
        let path = source.path().full();
        let limit = Some(source.decoded_size());
        let mut file =
            SourceFile::open(&path, source.fingerprint().policy())?;
        let loaded = match self {
            Self::Csv(spec) | Self::Txt(spec) => {
                delimited::read(spec, &mut file, limit)
            }
            Self::Npy => npy::read(&mut file, limit),
            Self::Hdf5(dataset) => {
                let file = file.observe()?;
                require_unchanged(source, &file.fingerprint())?;
                return file.read_by_path(&path, |path| {
                    hdf5_input::read(path, dataset, limit)
                });
            }
        };
        require_unchanged(source, &file.finish()?)?;
        loaded
    }
}

impl Loaded {
    /// Describe the payload and drop it.
    fn into_contents(self) -> Contents {
        Contents {
            payload: self.payload.describe(),
            loading_size: self.loading_size,
        }
    }
}

/// Return the first bytes of the file at `path`, of which there are none if
/// it cannot be read.
fn first_bytes(path: &Path) -> Vec<u8> {
    let mut bytes = Vec::new();
    SourceFile::open(path, StabilityPolicy::Unchecked)
        .map_err(io::Error::other)
        .and_then(|file| {
            file.take(FIRST_BYTES)
                .read_to_end(&mut bytes)
        })
        .map_or_else(|_| Vec::new(), |_| bytes)
}

/// Return the number of elements of an array with these dimensions.
///
/// The dimensions other than zero must be countable even when the array is
/// empty, since the libraries multiply them without looking for a zero.
///
/// # Errors
///
/// Returns [`AdapterError::Dimensions`] when they are not.
fn element_count(
    dimensions: &[usize],
) -> Result<usize, AdapterError> {
    dimensions
        .iter()
        .filter(|length| **length != 0)
        .try_fold(1_usize, |count, length| count.checked_mul(*length))
        .filter(|count| isize::try_from(*count).is_ok())
        .map(|count| if dimensions.contains(&0) { 0 } else { count })
        .ok_or_else(|| AdapterError::Dimensions {
            shape: Excerpt::new(&format!("{dimensions:?}")),
        })
}

/// Require that memory for `count` values is available.
///
/// A small file can declare a huge array, and the libraries that read the
/// values would end the program when they cannot reserve its memory. The
/// system may still promise more than it can give in the end.
///
/// # Errors
///
/// Returns [`SourceFileError::Unreadable`] when the memory is refused.
fn require_memory<T>(count: usize) -> Result<(), SourceFileError> {
    Vec::<T>::new()
        .try_reserve_exact(count)
        .map_err(|_| {
            SourceFileError::Unreadable(
                io::ErrorKind::OutOfMemory.into(),
            )
        })
}

/// Return the shape that the domain compares.
fn shape(dimensions: &[usize]) -> Shape {
    Shape::new(
        dimensions
            .iter()
            .copied()
            .map(widen)
            .collect(),
    )
}

/// Require that loading a file takes no more than `limit`, if there is one.
fn require_within(
    limit: Option<ByteCount>,
    observed: ByteCount,
) -> Result<(), AdapterError> {
    match limit {
        Some(limit) if observed > limit => {
            Err(AdapterError::TooMuchMemory { observed, limit })
        }
        Some(_) | None => Ok(()),
    }
}

/// Require that `observed` is the state in which `source` was planned.
fn require_unchanged(
    source: &InspectedSource,
    observed: &Fingerprint,
) -> Result<(), AdapterError> {
    source
        .require_unchanged(observed)
        .map_err(|error| {
            AdapterError::Changed(Box::new(error.cause().clone()))
        })
}

/// Require that a file has the content and the size that were planned.
///
/// A fingerprint alone does not show this: the plan may ask for none, or the
/// file may be loaded with another format than it was inspected with. Shape
/// and types do not show the size of texts, but the batches rely on it.
fn require_planned(
    source: &InspectedSource,
    loaded: Loaded,
) -> Result<LoadedPayload, AdapterError> {
    let observed = loaded.payload.describe();
    if observed != *source.payload() {
        return Err(AdapterError::NotAsPlanned {
            expected: Box::new(source.payload().clone()),
            observed: Box::new(observed),
        });
    }
    require_within(Some(source.decoded_size()), loaded.loading_size)?;
    Ok(loaded.payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_array_has_countable_dimensions_too() {
        let half = 1 << (usize::BITS / 2);
        for (dimensions, expected) in [
            (vec![], Some(1)),
            (vec![3, 4], Some(12)),
            (vec![3, 0, 4], Some(0)),
            (vec![half, half], None),
            (vec![half, half, 0], None),
            (vec![0, half, half], None),
            (vec![half, half / 2], None),
            (vec![half, half / 4, 0], Some(0)),
        ] {
            assert_eq!(
                element_count(&dimensions).ok(),
                expected,
                "{dimensions:?}"
            );
        }
    }

    #[test]
    fn memory_is_refused_before_it_is_used() {
        require_memory::<u64>(1000).unwrap();
        require_memory::<u64>(1 << (usize::BITS - 4)).unwrap_err();
    }
}
