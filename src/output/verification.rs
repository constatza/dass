//! Comparing finished files with the plan.
//!
//! The files are opened again, so what is compared is what a later reader
//! finds and not what a writer believes. All values are read: those that
//! follow from the plan are compared with it, and those of the sources with
//! the digests that were taken when they were written. This needs no more
//! memory than writing, because at most one source is in memory at a time.

use std::fs;
use std::path::Path;

use dass_domain::compression::ArrayCompression;
use dass_domain::count::ByteCount;
use dass_domain::destination::ArrayPart;
use dass_domain::plan::{PlannedStream, ValidatedPlan};
use dass_domain::planned_output::PlannedArray;
use dass_domain::stream::StreamName;
use nonempty::NonEmpty;

use super::companion::blocks;
use super::description::Description;
use super::digest::ValuesDigest;
use super::error::WriteError;
use super::file_states::FileStates;
use super::hdf5_output::WrittenArrays;
use super::inventory::{
    Damage, KnownDataset, Mismatch, StoredType, companion_link,
    compare, planned_inventory,
};
use super::layout::{Artifact, artifacts, companion_dataset};
use super::parquet_output::{
    different_provenance, different_sidecar, different_table,
};
use super::record::CollectionRecord;
use super::schedule::{WrittenOutput, WrittenSource, WrittenStream};
use super::tiles::tiles;
use crate::document::DocumentError;

/// The size up to which the description of a collection is read.
///
/// It contains the text of the configuration and little else, which is a few
/// kilobytes, and some megabytes if a program lists every file in it.
const LARGEST_RECORD: u64 = 64 * 1024 * 1024;

/// Require that the files below `directory` are what `plan` and
/// `description` say, with the values that were `written`.
///
/// Returns the states of the files from before they were read. A file that
/// was changed while it was being read is therefore noticed by a later
/// comparison with them.
///
/// # Errors
///
/// Returns [`WriteError::Verification`] with all differences, or another
/// [`WriteError`] when a file cannot be read. When files are missing or
/// surplus, only this is reported and no file is read.
pub(super) fn verify(
    directory: &Path,
    plan: &ValidatedPlan,
    description: &Description,
    written: &[WrittenStream<'_>],
) -> Result<FileStates, WriteError> {
    let artifacts = artifacts(plan);
    let states = FileStates::below(directory)?;
    require_none(states.different_from(&artifacts))?;

    let mut mismatches = Vec::new();
    if artifacts.contains(&Artifact::Arrays) {
        mismatches.extend(array_mismatches(
            directory,
            plan,
            description,
            written,
        )?);
    }
    for written in written {
        let stream = written.stream();
        if let WrittenOutput::Table(table, sources) = written.output()
        {
            mismatches.extend(different_table(
                directory,
                &stream.definition().name,
                table,
                sources,
            )?);
            mismatches.extend(different_sidecar(directory, stream)?);
        }
    }
    mismatches.extend(different_provenance(
        directory,
        &description.provenance,
    )?);
    mismatches
        .extend(different_record(directory, &description.record)?);
    require_none(mismatches)?;
    Ok(states)
}

/// Require that nothing below `directory` differs from the `expected`
/// states.
///
/// # Errors
///
/// Returns [`WriteError::Verification`] with all differences, or
/// [`WriteError::File`] when the directory cannot be read.
pub(super) fn verify_untouched(
    directory: &Path,
    expected: &FileStates,
) -> Result<(), WriteError> {
    require_none(expected.changes(&FileStates::below(directory)?))
}

/// Require that both descriptions of the collection are `record`. The one in
/// the HDF5 file is given as `datasets`, which are empty without such a file.
///
/// # Errors
///
/// Returns the same errors as [`verify`].
pub(super) fn verify_record(
    directory: &Path,
    record: &CollectionRecord,
    datasets: &[KnownDataset],
) -> Result<(), WriteError> {
    let mut mismatches = Vec::new();
    if !datasets.is_empty() {
        let file = open_arrays(directory, ByteCount::ZERO)?;
        mismatches.extend(different_values(&file, datasets)?);
    }
    mismatches.extend(different_record(directory, record)?);
    require_none(mismatches)
}

/// Compare the HDF5 file with the plan and with what was `written`.
fn array_mismatches(
    directory: &Path,
    plan: &ValidatedPlan,
    description: &Description,
    written: &[WrittenStream<'_>],
) -> Result<Vec<Mismatch>, WriteError> {
    let known = description.datasets()?;
    let planned = planned_inventory(plan, &known);
    let mut mismatches = {
        let file = open_arrays(directory, ByteCount::ZERO)?;
        let mut mismatches = compare(&planned, &file.inventory()?);
        if !mismatches.is_empty() {
            // Values can be compared only where the types are as planned.
            return Ok(mismatches);
        }
        mismatches.extend(different_values(&file, &known)?);
        for link in plan
            .planned()
            .iter()
            .filter_map(companion_link)
        {
            if !file.holds_link(&link)? {
                mismatches.push(Mismatch::Values {
                    artifact: Artifact::Arrays,
                    object: link.group,
                });
            }
        }
        mismatches
    };
    for written in written {
        let stream = written.stream();
        let WrittenOutput::Array(array, sources) = written.output()
        else {
            continue;
        };
        // The writer keeps chunks in memory only for compressed arrays, and
        // the estimate of the plan counts them only there. The file is opened
        // again for each stream, because its size cannot change later.
        let file = open_arrays(
            directory,
            match array.compression() {
                ArrayCompression::None => ByteCount::ZERO,
                ArrayCompression::Deflate(_) => plan.chunk_cache(),
            },
        )?;
        mismatches.extend(different_sources(
            &file,
            &stream.definition().name,
            array,
            sources,
        )?);
        mismatches.extend(different_companions(&file, stream)?);
    }
    Ok(mismatches)
}

/// Compare the values of an array with those of its `sources`.
fn different_sources(
    file: &WrittenArrays,
    stream: &StreamName,
    array: &PlannedArray,
    sources: &[WrittenSource<'_, ArrayPart>],
) -> Result<Vec<Mismatch>, WriteError> {
    let dataset = file.dataset(&array.dataset().to_string())?;
    let damaged = sources.iter().filter_map(|source| {
        let contribution = source.contribution();
        let tiles =
            tiles(contribution.part().region(), array.layout());
        let stored = StoredType::Plain(array.datatype());
        let observed = dataset.digest(stored, &tiles);
        let damage = Damage::between(source.digest(), observed)?;
        Some(Mismatch::contribution(
            Artifact::Arrays,
            stream,
            contribution.placement(),
            damage,
        ))
    });
    Ok(damaged.collect())
}

/// Compare the companions of an array, if it has any, with the blocks in
/// which they were written.
fn different_companions(
    file: &WrittenArrays,
    stream: &PlannedStream,
) -> Result<Vec<Mismatch>, WriteError> {
    let Some(companion) = stream.companion_tags() else {
        return Ok(Vec::new());
    };
    let name = &stream.definition().name;
    let mut mismatches = Vec::new();
    for (tag, kind) in companion.fields() {
        let object = companion_dataset(name, tag);
        let dataset = file.dataset(&object)?;
        let stored = StoredType::of_companion(&companion, tag, kind);
        for block in blocks(&companion) {
            let cells = block.cells(name, tag, kind)?;
            let start = block.offset();
            let positions =
                start..start.saturating_add(cells.length());
            let observed =
                dataset.digest(stored, &[vec![positions.clone()]]);
            let written = ValuesDigest::of_cells(&cells);
            if let Some(damage) = Damage::between(written, observed) {
                mismatches.push(Mismatch::Block {
                    artifact: Artifact::Arrays,
                    object: object.clone(),
                    positions,
                    damage,
                });
            }
        }
    }
    Ok(mismatches)
}

/// Return which of the `known` datasets have other values in `file`. All of
/// them must have the expected type and shape.
pub(super) fn different_values(
    file: &WrittenArrays,
    known: &[KnownDataset],
) -> Result<Vec<Mismatch>, WriteError> {
    let mut mismatches = Vec::new();
    for dataset in known {
        if !file.holds(dataset)? {
            mismatches.push(Mismatch::Values {
                artifact: Artifact::Arrays,
                object: dataset.path.clone(),
            });
        }
    }
    Ok(mismatches)
}

fn different_record(
    directory: &Path,
    record: &CollectionRecord,
) -> Result<Option<Mismatch>, WriteError> {
    let observed = record_bytes(&Artifact::Record.below(directory))?;
    let expected = record.to_json()?.into_bytes();
    // Whatever is there instead of a readable file is not the record.
    let same = observed.is_ok_and(|observed| observed == expected);
    Ok((!same).then(|| Mismatch::Values {
        artifact: Artifact::Record,
        object: "the collection".to_owned(),
    }))
}

/// Read the description of a collection at `path`.
///
/// The inner error says why the file cannot be one, whatever it contains.
/// Such a file is not opened: reading a pipe would wait for ever, and a file
/// of any size could take all memory.
///
/// # Errors
///
/// Returns [`WriteError::File`] when the file cannot be examined or read.
pub(super) fn record_bytes(
    path: &Path,
) -> Result<Result<Vec<u8>, DocumentError>, WriteError> {
    let failed = || WriteError::file("read", path);
    let refused =
        |reason| Ok(Err(DocumentError::Malformed { reason }));
    let state = fs::metadata(path).map_err(failed())?;
    if !state.is_file() {
        refused("it is no regular file".to_owned())
    } else if state.len() > LARGEST_RECORD {
        refused(format!("it is larger than {LARGEST_RECORD} bytes"))
    } else {
        fs::read(path).map(Ok).map_err(failed())
    }
}

fn open_arrays(
    directory: &Path,
    chunk_cache: ByteCount,
) -> Result<WrittenArrays, WriteError> {
    WrittenArrays::open(
        &Artifact::Arrays.below(directory),
        chunk_cache,
    )
}

fn require_none(mismatches: Vec<Mismatch>) -> Result<(), WriteError> {
    match NonEmpty::from_vec(mismatches) {
        None => Ok(()),
        Some(mismatches) => {
            Err(WriteError::Verification(Box::new(mismatches)))
        }
    }
}
