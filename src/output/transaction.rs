//! The states of an output, from the first file to its publication.
//!
//! Every step consumes the state before it. An output whose write failed is
//! therefore gone, one that was not compared with the plan cannot be
//! published, and nothing can be added to one that was.
//!
//! A step that fails leaves the unfinished directory where it is. It is
//! never removed automatically, and its name tells the next run about it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use dass_domain::count::ByteCount;
use dass_domain::destination::Placement;
use dass_domain::plan::ValidatedPlan;

use super::description::Description;
use super::destination::{
    Destination, DestinationError, OutputPaths,
};
use super::error::{CreateError, PublishError, WriteError};
use super::file_states::FileStates;
use super::hdf5_output::{ArrayFile, replace};
use super::inventory::KnownDataset;
use super::layout::{Artifact, artifacts};
use super::parquet_output::{
    StreamTable, write_provenance, write_sidecar,
};
use super::record::{CollectionRecord, RunFacts, completion_dataset};
use super::schedule::{Released, Schedule, Turn};
use super::staging::StagingDirectory;
use super::verification::{verify, verify_record, verify_untouched};
use crate::payload::LoadedPayload;

/// The most memory that writing and verifying take beyond
/// [`ValidatedPlan::estimated_active_memory`].
///
/// The estimate counts what depends on the sources. This is the rest: the
/// threads and tables of the libraries, the buffers for one page of a table,
/// and what the allocator keeps for later. It was measured, with a reserve,
/// and does not grow with the number of sources, streams or rows. The plan
/// and the descriptions of the sources come on top, as do mapped files, whose
/// memory the system takes back whenever it needs some.
///
/// [`ValidatedPlan::estimated_active_memory`]:
///     dass_domain::plan::ValidatedPlan::estimated_active_memory
pub const MEMORY_OVERHEAD: ByteCount =
    ByteCount::new(16 * 1024 * 1024);

/// A collection that is being written.
///
/// Its files are in [`OutputPaths::staging`]; nothing is at the destination
/// itself. Sources are written one after the other in the order of the plan:
/// the streams of [`ValidatedPlan::planned`], and the placements of each.
#[derive(Debug)]
#[must_use = "an output must be verified and published to appear"]
pub struct OutputInProgress<'p> {
    plan: &'p ValidatedPlan,
    destination: Destination,
    staging: StagingDirectory,
    description: Description,
    schedule: Schedule<'p>,
    /// The file for all arrays, once the first of them is written.
    arrays: Option<ArrayFile>,
    /// The table that is being written, until its last source is.
    table: Option<StreamTable>,
}

/// A collection whose files were read back and are as planned.
///
/// Only this state can be published:
///
/// ```
/// use dass::output::{Complete, PublishError, Verified};
///
/// fn publish(output: Verified) -> Result<Complete, PublishError> {
///     output.publish()
/// }
/// ```
///
/// An output that is still being written has no such operation:
///
/// ```compile_fail,E0599
/// use dass::output::{Complete, OutputInProgress, PublishError};
///
/// fn publish(
///     output: OutputInProgress<'_>,
/// ) -> Result<Complete, PublishError> {
///     output.publish()
/// }
/// ```
#[derive(Debug)]
#[must_use = "an output must be published to appear"]
pub struct Verified {
    destination: Destination,
    record: CollectionRecord,
    artifacts: Vec<Artifact>,
    /// The files as they were verified.
    states: FileStates,
}

/// A verified collection that says it is complete, but still has the name of
/// an unfinished one.
#[derive(Debug)]
struct Marked {
    destination: Destination,
    record: CollectionRecord,
    /// All files that belong to the collection.
    artifacts: Vec<Artifact>,
    /// The values of the mark in the HDF5 file, if there is one.
    datasets: Vec<KnownDataset>,
    /// The files as they should appear at the destination.
    states: FileStates,
}

/// A marked collection that survives a sudden stop of the system.
#[derive(Debug)]
struct Stored(Marked);

/// A complete collection whose files were compared right now, and which only
/// needs its final name.
#[derive(Debug)]
struct Confirmed {
    destination: Destination,
}

/// A published collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Complete {
    path: PathBuf,
}

impl<'p> OutputInProgress<'p> {
    /// Start to write the collection of `plan`.
    ///
    /// This creates the directory for building with the files that describe
    /// the sources. No source is needed yet.
    ///
    /// # Errors
    ///
    /// Returns [`CreateError::Refused`] when the destination or the directory
    /// for building exists by now or when a fact about the run or a source
    /// cannot be stored, [`CreateError::NotWithdrawn`] when the destination
    /// exists and the new directory for building cannot be removed again, and
    /// [`CreateError::Interrupted`] when a file cannot be written.
    pub fn create(
        plan: &'p ValidatedPlan,
        destination: Destination,
        run: RunFacts,
    ) -> Result<Self, CreateError> {
        let description = Description::of(plan, run)
            .map_err(CreateError::Refused)?;
        let staging = claim(&destination)?;
        Self::describe(
            plan,
            destination,
            staging.clone(),
            description,
        )
        .map_err(|cause| CreateError::Interrupted { staging, cause })
    }

    /// Return the directory in which this output is built. It tells after a
    /// failure whether the files of this run are still there.
    #[must_use]
    pub fn staging(&self) -> &StagingDirectory {
        &self.staging
    }

    /// Return the paths of this output.
    #[must_use]
    pub fn paths(&self) -> &OutputPaths {
        self.destination.paths()
    }

    /// Write the files that describe the sources.
    fn describe(
        plan: &'p ValidatedPlan,
        destination: Destination,
        staging: StagingDirectory,
        description: Description,
    ) -> Result<Self, WriteError> {
        let directory = staging.path();
        for folder in folders(directory, &artifacts(plan)) {
            fs::create_dir_all(&folder)
                .map_err(WriteError::file("create", &folder))?;
        }
        write_record(directory, &description.record)?;
        write_provenance(directory, &description.provenance)?;
        for stream in plan.planned() {
            write_sidecar(directory, stream)?;
        }
        Ok(Self {
            plan,
            destination,
            staging,
            description,
            schedule: Schedule::of(plan),
            arrays: None,
            table: None,
        })
    }

    /// Write the content of the source at `placement`.
    ///
    /// The error does not name the source, since the caller knows it;
    /// [`InspectedSource::diagnostic`] adds it.
    ///
    /// [`InspectedSource::diagnostic`]:
    ///     dass_domain::manifest::InspectedSource::diagnostic
    ///
    /// # Errors
    ///
    /// Returns a [`WriteError`] when another source is due, when `payload`
    /// is not what the plan expects, or when it cannot be stored.
    pub fn write(
        mut self,
        placement: &Placement,
        payload: LoadedPayload,
    ) -> Result<Self, WriteError> {
        let (released, turn) = self
            .schedule
            .release(placement, payload)?;
        match released {
            Released::Array(values) => {
                self.array_file()?
                    .write(&values, turn)?;
            }
            Released::Table(rows) => {
                let mut table = match self.table.take() {
                    Some(open) => open,
                    None => StreamTable::create(
                        self.destination.paths().staging(),
                        rows.table(),
                    )?,
                };
                table.write(rows.rows())?;
                match turn {
                    Turn::Continues => self.table = Some(table),
                    Turn::Ends => table.finish()?,
                }
            }
        }
        Ok(self)
    }

    /// Close all files, read them back and compare them with the plan.
    ///
    /// # Errors
    ///
    /// Returns [`ContributionError::Missing`] when a planned source was not
    /// written, [`WriteError::Verification`] with all differences, or another
    /// [`WriteError`] when a file cannot be finished or read.
    ///
    /// [`ContributionError::Missing`]:
    ///     super::ContributionError::Missing
    pub fn verify(self) -> Result<Verified, WriteError> {
        let written = self.schedule.finish()?;
        if let Some(arrays) = self.arrays {
            arrays.close()?;
        }
        let states = verify(
            self.destination.paths().staging(),
            self.plan,
            &self.description,
            &written,
        )?;
        Ok(Verified {
            destination: self.destination,
            record: self.description.record,
            artifacts: artifacts(self.plan),
            states,
        })
    }

    /// Return the file for arrays, which is created for the first of them.
    fn array_file(&mut self) -> Result<&mut ArrayFile, WriteError> {
        let file = match self.arrays.take() {
            Some(file) => file,
            None => ArrayFile::create(
                &Artifact::Arrays
                    .below(self.destination.paths().staging()),
                self.plan.chunk_cache(),
                &self.description.datasets()?,
            )?,
        };
        Ok(self.arrays.insert(file))
    }
}

impl Verified {
    /// Return the number of bytes in all files together.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.states.size()
    }

    /// Mark the collection as complete and let it appear at its destination.
    ///
    /// The mark is written last and read back, all files are stored safely,
    /// and only then the directory gets its final name.
    ///
    /// # Errors
    ///
    /// Returns [`PublishError::Unconfirmed`] when something else changed the
    /// files since they were verified or when the mark cannot be stored, and
    /// [`PublishError::Unnamed`] when something is at the destination by now
    /// or the directory cannot be renamed. Nothing was published then.
    pub fn publish(self) -> Result<Complete, PublishError> {
        self.mark()
            .and_then(Marked::store)
            .and_then(Stored::confirm)
            .map_err(PublishError::Unconfirmed)?
            .appear()
            .map_err(PublishError::Unnamed)
    }

    /// Mark the collection as complete.
    ///
    /// The new states of the marked files are listed right after the mark.
    /// Storing a large file can last long, and a change by something else in
    /// that time would be taken for the mark if they were listed later.
    fn mark(self) -> Result<Marked, WriteError> {
        let directory = self.destination.paths().staging();
        // Marking changes files as well, so a change by something else could
        // not be told apart afterwards.
        verify_untouched(directory, &self.states)?;
        let record = self.record.completed();
        let mut datasets = Vec::new();
        if self
            .artifacts
            .contains(&Artifact::Arrays)
        {
            datasets = record.datasets()?;
            datasets.retain(|dataset| {
                dataset.path == completion_dataset()
            });
            replace(&Artifact::Arrays.below(directory), &datasets)?;
        }
        write_record(directory, &record)?;
        let states = self.states.updated(
            &FileStates::below(directory)?,
            &[Artifact::Arrays, Artifact::Record],
        );
        Ok(Marked {
            destination: self.destination,
            record,
            artifacts: self.artifacts,
            datasets,
            states,
        })
    }
}

impl Marked {
    /// Store all files safely, so that they survive a sudden stop.
    fn store(self) -> Result<Stored, WriteError> {
        let directory = self.destination.paths().staging();
        for artifact in &self.artifacts {
            let path = artifact.below(directory);
            // Windows stores a file only through a writable handle.
            fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .and_then(|file| file.sync_all())
                .map_err(WriteError::file("store", &path))?;
        }
        for folder in folders(directory, &self.artifacts) {
            sync_directory(&folder)?;
        }
        Ok(Stored(self))
    }
}

impl Stored {
    /// Read the mark back and require that all files are untouched.
    fn confirm(self) -> Result<Confirmed, WriteError> {
        let Self(marked) = self;
        let directory = marked.destination.paths().staging();
        verify_record(directory, &marked.record, &marked.datasets)?;
        verify_untouched(directory, &marked.states)?;
        Ok(Confirmed {
            destination: marked.destination,
        })
    }
}

impl Confirmed {
    /// Give the collection its final name.
    fn appear(self) -> Result<Complete, WriteError> {
        let paths = self.destination.paths();
        self.destination
            .occupy(paths.staging())?;
        let path = paths.path();
        if let Some(parent) = path.parent() {
            // The collection is published, so this cannot fail it any more.
            // If the system stops now, the directory may have its old name.
            sync_directory(parent).ok();
        }
        Ok(Complete {
            path: path.to_owned(),
        })
    }
}

impl Complete {
    /// Return the directory with the collection.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Create the directory for building, which nothing else may have created.
///
/// The destination is tested afterwards. Before, another run could give its
/// own directory the final name between the two steps, and this one would
/// write everything in vain.
fn claim(
    destination: &Destination,
) -> Result<StagingDirectory, CreateError> {
    let path = destination.paths().staging();
    let staging = StagingDirectory::create(path)
        .map_err(|cause| {
            if cause.kind() == io::ErrorKind::AlreadyExists {
                destination.unfinished().into()
            } else {
                WriteError::file("create", path)(cause)
            }
        })
        .map_err(CreateError::Refused)?;
    match destination.require_free() {
        Ok(()) => Ok(staging),
        Err(cause) => Err(withdrawn(&staging, cause)),
    }
}

/// Take back the directory `staging`, since nothing can be written.
///
/// Only an empty directory can be removed. If something else put a file into
/// it, the directory stays and has to be mentioned.
fn withdrawn(
    staging: &StagingDirectory,
    cause: DestinationError,
) -> CreateError {
    match staging.remove_empty() {
        Ok(()) => CreateError::Refused(cause.into()),
        Err(obstacle) => CreateError::NotWithdrawn {
            staging: staging.path().to_owned(),
            cause,
            obstacle,
        },
    }
}

/// List the directories that contain `artifacts`, each once.
fn folders(directory: &Path, artifacts: &[Artifact]) -> Vec<PathBuf> {
    let mut folders: Vec<_> = artifacts
        .iter()
        .filter_map(|artifact| {
            artifact
                .below(directory)
                .parent()
                .map(Path::to_owned)
        })
        .collect();
    folders.sort();
    folders.dedup();
    folders
}

fn write_record(
    directory: &Path,
    record: &CollectionRecord,
) -> Result<(), WriteError> {
    let path = Artifact::Record.below(directory);
    fs::write(&path, record.to_json()?)
        .map_err(WriteError::file("write", &path))
}

/// Store the names in a directory, so that they survive a sudden stop.
#[cfg(unix)]
fn sync_directory(directory: &Path) -> Result<(), WriteError> {
    fs::File::open(directory)
        .and_then(|directory| directory.sync_all())
        .map_err(WriteError::file("store", directory))
}

/// Other systems offer no way to do this and need none.
#[cfg(not(unix))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "callers handle the failure that Unix systems can report"
)]
fn sync_directory(_: &Path) -> Result<(), WriteError> {
    Ok(())
}

#[cfg(test)]
mod tests;
