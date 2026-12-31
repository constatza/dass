//! Reading finished Parquet files, to compare them with the plan.

use std::fs::File;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use dass_domain::destination::TablePart;
use dass_domain::payload::TableSchema;
use dass_domain::plan::PlannedStream;
use dass_domain::planned_output::PlannedTable;
use dass_domain::stream::StreamName;
use dass_domain::tag_output::CompanionTagPlan;
use polars::prelude::{
    DataFrame, FileMetadata, ParallelStrategy, ParquetReader,
    PolarsResult, SerReader,
};

use crate::caught::caught;
use crate::output::companion::blocks;
use crate::output::described_tables::{
    provenance_rows, provenance_schema, sidecar_rows, sidecar_schema,
};
use crate::output::digest::{TableHasher, ValuesDigest};
use crate::output::error::WriteError;
use crate::output::inventory::{Damage, Mismatch};
use crate::output::layout::{Artifact, tag_sidecar};
use crate::output::provenance::StreamProvenance;
use crate::output::reader::{ListedSource, StoredColumn};
use crate::output::schedule::WrittenSource;
use crate::payload::{LoadedTable, shown_columns, widen};

/// What a finished file says about its content.
struct Footer {
    metadata: Arc<FileMetadata>,
    /// The columns without any values.
    no_rows: DataFrame,
    /// For each group, the number of rows up to its end.
    ends: Vec<u64>,
}

/// A finished file with the planned columns and number of rows.
///
/// Its rows are read one group at a time, and the last group stays in
/// memory, because the next rows are often in the same one.
struct WrittenTable {
    artifact: Artifact,
    schema: TableSchema,
    file: File,
    metadata: Arc<FileMetadata>,
    /// The footer except for the list of groups, which can be long.
    without_groups: FileMetadata,
    /// For each group, the number of rows up to its end.
    ends: Vec<u64>,
    /// The group that was read last, by its index.
    current: Option<(usize, Result<DataFrame, String>)>,
}

impl Footer {
    /// Read the end of the file `artifact`.
    fn read(
        directory: &Path,
        artifact: &Artifact,
    ) -> Result<Self, WriteError> {
        let failed =
            |reason: String| WriteError::parquet(artifact, &reason);
        let mut reader =
            ParquetReader::new(open_file(directory, artifact)?);
        let metadata =
            guarded(|| reader.get_metadata().map(Arc::clone))
                .map_err(failed)?;
        let no_rows =
            guarded(|| reader.with_slice(Some((0, 0))).finish())
                .map_err(failed)?;
        let ends = metadata
            .row_groups
            .iter()
            .scan(0_u64, |end, group| {
                *end = end.saturating_add(widen(group.num_rows()));
                Some(*end)
            })
            .collect();
        Ok(Self {
            metadata,
            no_rows,
            ends,
        })
    }

    fn rows(&self) -> u64 {
        self.ends.last().copied().unwrap_or(0)
    }
}

impl WrittenTable {
    /// Open a file that should have these columns and this number of
    /// `rows`. The inner error says how it differs from that.
    fn open(
        directory: &Path,
        artifact: Artifact,
        schema: &TableSchema,
        rows: u64,
    ) -> Result<Result<Self, Mismatch>, WriteError> {
        let footer = Footer::read(directory, &artifact)?;
        let observed = footer.rows();
        let Footer {
            metadata,
            no_rows,
            ends,
        } = footer;
        if let Err(cause) =
            LoadedTable::try_new(schema.clone(), no_rows)
        {
            return Ok(Err(Mismatch::Columns { artifact, cause }));
        }
        if observed != rows {
            return Ok(Err(Mismatch::Rows {
                artifact,
                expected: rows,
                observed,
            }));
        }
        let mut without_groups = FileMetadata::clone(&metadata);
        without_groups.row_groups = Vec::new();
        Ok(Ok(Self {
            file: open_file(directory, &artifact)?,
            artifact,
            schema: schema.clone(),
            metadata,
            without_groups,
            ends,
            current: None,
        }))
    }

    /// Compare the rows from `start` on with the `expected` ones, which are
    /// about `object`.
    ///
    /// The expected rows are given up before the others are read, and those
    /// before the next block is made, so only one of the two is in memory.
    fn different_block(
        &mut self,
        object: &str,
        start: u64,
        expected: LoadedTable,
    ) -> Result<Option<Mismatch>, WriteError> {
        let end = start.saturating_add(expected.rows().get());
        let written =
            ValuesDigest::of_table(&expected).map_err(|error| {
                WriteError::parquet(&self.artifact, &error)
            })?;
        drop(expected);
        let damage =
            Damage::between(written, self.digest(start..end));
        self.current = None;
        Ok(damage.map(|damage| Mismatch::Block {
            artifact: self.artifact.clone(),
            object: object.to_owned(),
            positions: start..end,
            damage,
        }))
    }

    /// Digest the values of `rows`, which can be in several groups. Only one
    /// of them is in memory at a time.
    ///
    /// # Errors
    ///
    /// Returns the reason why a value cannot be read, or is missing where
    /// the column requires one.
    fn digest(
        &mut self,
        rows: Range<u64>,
    ) -> Result<ValuesDigest, String> {
        let mut hasher = TableHasher::new(&self.schema);
        let mut next = rows.start;
        while next < rows.end {
            let index = self
                .ends
                .partition_point(|end| *end <= next);
            let Some(end) = self.ends.get(index).copied() else {
                return Err("rows are missing".to_owned());
            };
            let start = index
                .checked_sub(1)
                .and_then(|before| self.ends.get(before))
                .copied()
                .unwrap_or(0);
            let end_here = end.min(rows.end);
            let part = self.group(index)?.slice(
                i64::try_from(next.saturating_sub(start))
                    .map_err(|error| error.to_string())?,
                length(&(next..end_here))?,
            );
            LoadedTable::try_new(self.schema.clone(), part)
                .and_then(|part| hasher.update(&part))
                .map_err(|error| error.to_string())?;
            next = end_here;
        }
        Ok(hasher.finish())
    }

    /// Return all rows of the group at `index`.
    fn group(&mut self, index: usize) -> Result<&DataFrame, String> {
        let frame = match self.current.take() {
            Some((last, frame)) if last == index => frame,
            other => {
                // Two groups are never in memory together.
                drop(other);
                self.read(index)
            }
        };
        self.current
            .insert((index, frame))
            .1
            .as_ref()
            .map_err(Clone::clone)
    }

    fn read(&self, index: usize) -> Result<DataFrame, String> {
        let file = self
            .file
            .try_clone()
            .map_err(|error| error.to_string())?;
        // The library would also look into all groups before this one. That
        // takes long for many groups, and a damaged one would hide all that
        // follow. So it only gets to know this one.
        let group = self
            .metadata
            .row_groups
            .get(index)
            .cloned();
        let metadata = FileMetadata {
            num_rows: match &group {
                Some(group) => group.num_rows(),
                None => 0,
            },
            row_groups: group.into_iter().collect(),
            ..self.without_groups.clone()
        };
        guarded(|| {
            let mut reader = ParquetReader::new(file)
                // One column after the other, so that only one is in
                // memory in both forms. The library also needs no threads
                // of its own for this, whose panics would be printed.
                .read_parallel(ParallelStrategy::None);
            reader.set_metadata(Arc::new(metadata));
            reader.finish()
        })
    }
}

/// Return the number of rows and the columns of the table `artifact`.
///
/// # Errors
///
/// Returns a [`WriteError`] when the file cannot be opened or has no valid
/// footer.
pub(in crate::output) fn stored_table(
    directory: &Path,
    artifact: &Artifact,
) -> Result<(u64, Vec<StoredColumn>), WriteError> {
    let footer = Footer::read(directory, artifact)?;
    let columns = shown_columns(&footer.no_rows)
        .map(|(name, datatype)| StoredColumn { name, datatype })
        .collect();
    Ok((footer.rows(), columns))
}

/// Read where the values of all sources are. The inner error says why the
/// provenance table is not one.
///
/// # Errors
///
/// Returns a [`WriteError`] when the file cannot be read.
pub(in crate::output) fn stored_sources(
    directory: &Path,
) -> Result<Result<Vec<ListedSource>, Mismatch>, WriteError> {
    let artifact = Artifact::Provenance;
    let rows = Footer::read(directory, &artifact)?.rows();
    let schema = provenance_schema()?;
    let mut table = match WrittenTable::open(
        directory,
        artifact.clone(),
        &schema,
        rows,
    )? {
        Ok(table) => table,
        Err(mismatch) => return Ok(Err(mismatch)),
    };
    let mut sources = Vec::new();
    for index in 0..table.ends.len() {
        let listed = table
            .group(index)
            .and_then(|rows| {
                listed(rows).map_err(|error| error.to_string())
            })
            .map_err(|reason| {
                WriteError::parquet(&artifact, &reason)
            })?;
        let Some(listed) = listed else {
            return Ok(Err(Mismatch::Values {
                artifact,
                object: "the sources".to_owned(),
            }));
        };
        sources.extend(listed);
    }
    Ok(Ok(sources))
}

/// Take the places out of rows of the provenance table. Returns [`None`]
/// when a value is missing that every source has.
fn listed(
    rows: &DataFrame,
) -> PolarsResult<Option<Vec<ListedSource>>> {
    let stream = rows.column("stream")?.str()?;
    let artifact = rows.column("output_artifact")?.str()?;
    let object = rows.column("output_object")?.str()?;
    let axis = rows.column("output_axis")?.u64()?;
    let offset = rows.column("output_offset")?.u64()?;
    let length = rows.column("output_length")?.u64()?;
    let tags = rows
        .column("materialized_tags")?
        .str()?;
    let source = |row| {
        Some(ListedSource {
            stream: stream.get(row)?.to_owned(),
            artifact: artifact.get(row)?.to_owned(),
            object: object.get(row)?.to_owned(),
            axis: axis.get(row)?,
            offset: offset.get(row)?,
            length: length.get(row)?,
            tags: tags.get(row).map(str::to_owned),
        })
    };
    Ok((0..rows.height()).map(source).collect())
}

fn open_file(
    directory: &Path,
    artifact: &Artifact,
) -> Result<File, WriteError> {
    let path = artifact.below(directory);
    File::open(&path).map_err(WriteError::file("open", &path))
}

/// Compare a table with its plan and with the rows of `sources`, which were
/// written into it.
///
/// # Errors
///
/// Returns a [`WriteError`] when the file cannot be opened or has no valid
/// footer.
pub(in crate::output) fn different_table(
    directory: &Path,
    stream: &StreamName,
    table: &PlannedTable,
    sources: &[WrittenSource<'_, TablePart>],
) -> Result<Vec<Mismatch>, WriteError> {
    let artifact = Artifact::Table(table.table().clone());
    let mut found = match WrittenTable::open(
        directory,
        artifact,
        table.schema(),
        table.rows().get(),
    )? {
        Ok(found) => found,
        Err(mismatch) => return Ok(vec![mismatch]),
    };
    let damaged = sources.iter().filter_map(|source| {
        let placement = source.contribution().placement();
        let range = placement.range();
        let observed =
            found.digest(range.offset().get()..range.end().get());
        let damage = Damage::between(source.digest(), observed)?;
        Some(Mismatch::contribution(
            found.artifact.clone(),
            stream,
            placement,
            damage,
        ))
    });
    Ok(damaged.collect())
}

/// Compare the tag table of a stream, if it has one, with its plan.
///
/// # Errors
///
/// Returns a [`WriteError`] when the file cannot be opened or has no valid
/// footer.
pub(in crate::output) fn different_sidecar(
    directory: &Path,
    stream: &PlannedStream,
) -> Result<Vec<Mismatch>, WriteError> {
    let (Some(artifact), Some(companion)) =
        (tag_sidecar(stream), stream.companion_tags())
    else {
        return Ok(Vec::new());
    };
    let schema = sidecar_schema(&artifact, &companion)?;
    let found = WrittenTable::open(
        directory,
        artifact,
        &schema,
        companion.length().get(),
    )?;
    match found {
        Ok(found) => different_tags(found, stream, &companion),
        Err(mismatch) => Ok(vec![mismatch]),
    }
}

/// Compare the rows of a tag table with those that were written, one block
/// at a time.
fn different_tags(
    mut found: WrittenTable,
    stream: &PlannedStream,
    companion: &CompanionTagPlan<'_>,
) -> Result<Vec<Mismatch>, WriteError> {
    let mut mismatches = Vec::new();
    for block in blocks(companion) {
        let expected = sidecar_rows(
            &found.artifact,
            &found.schema,
            stream,
            companion,
            &block,
        )?;
        mismatches.extend(found.different_block(
            "the tags",
            block.offset(),
            expected,
        )?);
    }
    Ok(mismatches)
}

/// Compare the provenance table with the plan.
///
/// # Errors
///
/// Returns a [`WriteError`] when the file cannot be opened or has no valid
/// footer.
pub(in crate::output) fn different_provenance(
    directory: &Path,
    streams: &[StreamProvenance],
) -> Result<Vec<Mismatch>, WriteError> {
    let schema = provenance_schema()?;
    let rows = streams
        .iter()
        .map(|stream| stream.length)
        .fold(0, u64::saturating_add);
    let mut found = match WrittenTable::open(
        directory,
        Artifact::Provenance,
        &schema,
        rows,
    )? {
        Ok(found) => found,
        Err(mismatch) => return Ok(vec![mismatch]),
    };
    let mut mismatches = Vec::new();
    let mut start = 0_u64;
    for stream in streams {
        mismatches.extend(found.different_block(
            &format!("stream \"{}\"", stream.stream),
            start,
            provenance_rows(&schema, stream)?,
        )?);
        start = start.saturating_add(stream.length);
    }
    Ok(mismatches)
}

/// Read with the library, which panics for some damaged files instead of
/// returning an error.
fn guarded<T>(
    read: impl FnOnce() -> PolarsResult<T>,
) -> Result<T, String> {
    caught(read)
        .map_err(|panic| panic.to_string())?
        .map_err(|error| error.to_string())
}

/// Convert a number of rows, which may be too large for a 32-bit system.
fn length(rows: &Range<u64>) -> Result<usize, String> {
    usize::try_from(rows.end.saturating_sub(rows.start))
        .map_err(|error| error.to_string())
}
