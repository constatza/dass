//! Reading a collection without its plan.
//!
//! A collection says itself what it consists of: its record tells whether it
//! is finished, and its provenance lists every source with the place of its
//! values. All of this is compared with the files, by the functions that
//! compare a new output with its plan.
//!
//! The values themselves are not read. A collection holds no digest of
//! them, so a value that was changed later cannot be told from the right
//! one.

mod error;
mod listing;

use std::fs;
use std::path::{Path, PathBuf};

use dass_domain::count::ByteCount;
use dass_domain::shape::Shape;
use nonempty::NonEmpty;

use super::destination::is_staging;
use super::error::WriteError;
use super::file_states::FileStates;
use super::hdf5_output::WrittenArrays;
use super::inventory::{
    Inventory, Mismatch, compare, require_length, shown_type,
};
use super::layout::Artifact;
use super::parquet_output::{stored_sources, stored_table};
use super::record::{CollectionRecord, CreationTime};
use super::verification::{different_values, record_bytes};
use listing::{ListedStream, TagPlace, list_streams};

pub use error::{ReadError, Unfinished};
pub(super) use listing::ListedSource;

/// A finished collection whose files are as it describes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCollection {
    directory: PathBuf,
    record: CollectionRecord,
    streams: Vec<StoredStream>,
    foreign_files: Vec<PathBuf>,
}

/// One stream of a collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredStream {
    /// The name.
    pub name: String,
    /// The number of its sources.
    pub sources: usize,
    /// The file with the values.
    pub artifact: Artifact,
    /// The path of the dataset or the name of the table.
    pub object: String,
    /// What the file says about the values.
    pub content: StoredContent,
    /// The file or the HDF5 group with the tags of each position, if there
    /// is one.
    pub tags: Option<String>,
}

/// What a dataset or a table contains.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredContent {
    /// One array.
    Array {
        /// The length of each axis.
        shape: Shape,
        /// The type of the elements.
        datatype: String,
    },
    /// One table.
    Table {
        /// The number of rows.
        rows: u64,
        /// The columns in their order.
        columns: Vec<StoredColumn>,
    },
}

/// One column of a stored table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredColumn {
    /// The name.
    pub name: String,
    /// The type of the values.
    pub datatype: String,
}

impl StoredCollection {
    /// Return the directory of the collection.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Return the name of the collection.
    #[must_use]
    pub fn name(&self) -> &str {
        self.record.collection()
    }

    /// Return the version of the program that made it.
    #[must_use]
    pub fn tool_version(&self) -> &str {
        self.record.tool_version()
    }

    /// Return when it was made.
    #[must_use]
    pub fn created(&self) -> CreationTime {
        self.record.creation_time()
    }

    /// Return the number of matched records.
    #[must_use]
    pub fn records(&self) -> u64 {
        self.record.summary().records
    }

    /// Return the streams in the order of their names.
    #[must_use]
    pub fn streams(&self) -> &[StoredStream] {
        &self.streams
    }

    /// Return the files and folders in the directory that are not part of
    /// the collection, as paths from there.
    ///
    /// They are no damage. File managers and people put such files into any
    /// directory, and nothing that reads the collection looks at them.
    #[must_use]
    pub fn foreign_files(&self) -> &[PathBuf] {
        &self.foreign_files
    }
}

/// Read what the collection in `directory` contains and compare its files
/// with its own description.
///
/// This finds missing files, tables and datasets of another length, and files
/// that no longer open. It does not find changed values. Surplus files are
/// no fault, and only listed.
///
/// # Errors
///
/// - [`ReadError::Access`] when the directory or a file in it cannot be
///   read, which includes a file that is damaged.
/// - [`ReadError::NoRecord`] when the directory is no collection.
/// - [`ReadError::Unfinished`] when it is the directory of a run that did
///   not end, or that did not give the collection its name.
/// - [`ReadError::Record`] when the description is damaged or was written in
///   another version.
/// - [`ReadError::Damaged`] with all differences that were found.
pub fn inspect(
    directory: &Path,
) -> Result<StoredCollection, ReadError> {
    let record = read_record(directory)?;
    let states = FileStates::below(directory)?;
    // Without the provenance nobody knows which other files there should be.
    require_none(states.missing_from(&[Artifact::Provenance]))?;
    let sources = stored_sources(directory)?.map_err(|mismatch| {
        ReadError::Damaged(Box::new(NonEmpty::new(mismatch)))
    })?;
    let listed = list_streams(&sources, record.summary())
        .map_err(ReadError::Damaged)?;
    let artifacts = artifacts(&listed);
    require_none(states.missing_from(&artifacts))?;

    let mut mismatches = Vec::new();
    let arrays = listed
        .iter()
        .any(|stream| stream.artifact == Artifact::Arrays)
        .then(|| read_arrays(directory, &record, &mut mismatches))
        .transpose()?
        .unwrap_or_default();
    let mut streams = Vec::new();
    for stream in listed {
        match stored_stream(directory, &arrays, stream)? {
            Ok(stream) => streams.push(stream),
            Err(found) => mismatches.extend(found),
        }
    }
    require_none(mismatches)?;
    Ok(StoredCollection {
        directory: directory.to_owned(),
        record,
        streams,
        foreign_files: states.foreign_to(&artifacts),
    })
}

/// Read the description of a finished collection.
fn read_record(
    directory: &Path,
) -> Result<CollectionRecord, ReadError> {
    let unfinished = |reason| ReadError::Unfinished {
        path: directory.to_owned(),
        reason,
    };
    // A directory that is not there is another fault than one without a
    // description.
    fs::read_dir(directory)
        .map_err(WriteError::file("open", directory))?;
    // The argument can be `.` or a link, which do not show the name.
    let resolved = fs::canonicalize(directory)
        .map_err(WriteError::file("open", directory))?;
    let is_staging = is_staging(&resolved);
    let path = Artifact::Record.below(directory);
    if !path
        .try_exists()
        .map_err(WriteError::file("read", &path))?
    {
        return Err(if is_staging {
            unfinished(Unfinished::NotDescribed)
        } else {
            ReadError::NoRecord {
                path: directory.to_owned(),
            }
        });
    }
    let record = record_bytes(&path)?
        .and_then(|bytes| CollectionRecord::from_json(&bytes))
        .map_err(|cause| ReadError::Record { path, cause })?;
    if !record.is_complete() {
        Err(unfinished(Unfinished::NotWritten))
    } else if is_staging {
        Err(unfinished(Unfinished::NotNamed))
    } else {
        Ok(record)
    }
}

/// List the files of a collection with these streams.
fn artifacts(streams: &[ListedStream]) -> Vec<Artifact> {
    streams
        .iter()
        .flat_map(|stream| {
            let tags = match &stream.tags {
                Some(TagPlace::File(sidecar)) => {
                    Some(sidecar.clone())
                }
                Some(TagPlace::Group(_)) | None => None,
            };
            [Some(stream.artifact.clone()), tags]
        })
        .flatten()
        .chain([Artifact::Record, Artifact::Provenance])
        .collect()
}

/// List the datasets of the HDF5 file, and compare its copy of the `record`.
fn read_arrays(
    directory: &Path,
    record: &CollectionRecord,
    mismatches: &mut Vec<Mismatch>,
) -> Result<Inventory, ReadError> {
    let file = WrittenArrays::open(
        &Artifact::Arrays.below(directory),
        ByteCount::ZERO,
    )?;
    let inventory = file.inventory()?;
    let known = record
        .datasets()
        .map_err(WriteError::from)?;
    let expected: Inventory = known
        .iter()
        .map(|dataset| (dataset.path.clone(), dataset.facts()))
        .collect();
    let copy = inventory
        .iter()
        .filter(|(path, _)| expected.contains_key(*path))
        .map(|(path, facts)| (path.clone(), facts.clone()))
        .collect();
    let different = compare(&expected, &copy);
    if different.is_empty() {
        mismatches.extend(different_values(&file, &known)?);
    } else {
        // Values can be compared only where the types are right.
        mismatches.extend(different);
    }
    Ok(inventory)
}

/// Compare the length of one stream and of its tags with its sources. The
/// inner error lists the differences.
fn stored_stream(
    directory: &Path,
    arrays: &Inventory,
    listed: ListedStream,
) -> Result<Result<StoredStream, Vec<Mismatch>>, ReadError> {
    let mut mismatches = Vec::new();
    let content = match &listed.artifact {
        Artifact::Arrays => {
            match require_length(
                arrays,
                &listed.object,
                listed.axis,
                listed.length,
            ) {
                Ok(facts) => Some(StoredContent::Array {
                    shape: facts.shape.clone(),
                    datatype: shown_type(&facts.datatype),
                }),
                Err(mismatch) => {
                    mismatches.push(*mismatch);
                    None
                }
            }
        }
        table @ (Artifact::Table(_)
        | Artifact::TagSidecar(_)
        | Artifact::Record
        | Artifact::Provenance) => {
            let (rows, columns) = stored_table(directory, table)?;
            mismatches.extend(different_rows(
                table,
                listed.length,
                rows,
            ));
            Some(StoredContent::Table { rows, columns })
        }
    };
    match &listed.tags {
        None => {}
        Some(TagPlace::File(sidecar)) => {
            let (rows, _) = stored_table(directory, sidecar)?;
            mismatches.extend(different_rows(
                sidecar,
                listed.length,
                rows,
            ));
        }
        Some(TagPlace::Group(group)) => {
            let prefix = format!("{group}/");
            let mut datasets = arrays
                .keys()
                .filter(|path| path.starts_with(&prefix))
                .peekable();
            if datasets.peek().is_none() {
                mismatches.push(Mismatch::MissingDataset {
                    dataset: group.clone(),
                });
            }
            mismatches.extend(datasets.filter_map(|path| {
                require_length(arrays, path, 0, listed.length)
                    .err()
                    .map(|mismatch| *mismatch)
            }));
        }
    }
    Ok(match content {
        Some(content) if mismatches.is_empty() => Ok(StoredStream {
            name: listed.name,
            sources: listed.sources,
            artifact: listed.artifact,
            object: listed.object,
            content,
            tags: listed
                .tags
                .map(|place| place.to_string()),
        }),
        Some(_) | None => Err(mismatches),
    })
}

fn different_rows(
    artifact: &Artifact,
    expected: u64,
    observed: u64,
) -> Option<Mismatch> {
    (expected != observed).then(|| Mismatch::Rows {
        artifact: artifact.clone(),
        expected,
        observed,
    })
}

fn require_none(mismatches: Vec<Mismatch>) -> Result<(), ReadError> {
    match NonEmpty::from_vec(mismatches) {
        None => Ok(()),
        Some(mismatches) => {
            Err(ReadError::Damaged(Box::new(mismatches)))
        }
    }
}
