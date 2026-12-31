//! Writing tables into Parquet files.
//!
//! The library compares neither names nor types of a batch with those of the
//! file, and stores exchanged columns under each other's name. Therefore only
//! a [`LoadedTable`] can be written, which was compared with its schema.
//!
//! The rows of all sources of a stream are divided into row groups of
//! [`ROW_GROUP_ROWS`]. The library keeps a description of every group until
//! the file is finished, which would need much memory for a group per source.

mod read_back;

use std::fmt;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use dass_domain::payload::TableSchema;
use dass_domain::plan::PlannedStream;
use dass_domain::planned_output::{PlannedTable, ROW_GROUP_ROWS};
use polars::frame::builder::DataFrameBuilder;
use polars::prelude::{
    BatchedWriter, DataFrame, ParquetCompression, ParquetWriter,
};
use polars_arrow::array::builder::ShareStrategy;

use super::companion::blocks;
use super::described_tables::{
    provenance_rows, provenance_schema, sidecar_rows, sidecar_schema,
};
use super::error::WriteError;
use super::layout::{Artifact, tag_sidecar};
use super::provenance::StreamProvenance;
use crate::payload::{LoadedTable, frame_schema};

pub(super) use read_back::{
    different_provenance, different_sidecar, different_table,
    stored_sources, stored_table,
};

/// How the pages of every table are compressed.
///
/// It is stated here because an update of the library could change its own
/// choice, and with it the bytes of equal collections. The level stays that of
/// the library, which does not export the type for one.
const COMPRESSION: ParquetCompression =
    ParquetCompression::Zstd(None);

/// The table of a stream that is being filled with the rows of its sources.
pub(super) struct StreamTable {
    file: TableFile,
    /// The rows of the group that is not in the file yet.
    ///
    /// They are copies. Parts of the sources would keep the whole sources in
    /// memory, and each of them would need a description of its own.
    group: DataFrameBuilder,
    /// The number of rows of a complete group.
    group_rows: usize,
    /// The number of planned rows that were not handed over yet.
    due: usize,
}

/// A Parquet file to which row groups are added.
struct TableFile {
    artifact: Artifact,
    writer: BatchedWriter<File>,
}

impl StreamTable {
    /// Create an empty file for `table` below `directory`.
    ///
    /// # Errors
    ///
    /// Returns a [`WriteError`] when the file exists or cannot be created.
    pub(super) fn create(
        directory: &Path,
        table: &PlannedTable,
    ) -> Result<Self, WriteError> {
        let artifact = Artifact::Table(table.table().clone());
        let count = |rows: u64| {
            usize::try_from(rows).map_err(|error| {
                WriteError::parquet(&artifact, &error)
            })
        };
        let group_rows = count(ROW_GROUP_ROWS.get())?;
        let due = count(table.rows().get())?;
        Ok(Self {
            file: TableFile::create(
                directory,
                artifact,
                table.schema(),
            )?,
            group: DataFrameBuilder::new(Arc::new(frame_schema(
                table.schema(),
            ))),
            group_rows,
            due,
        })
    }

    /// Append the rows of one source, which must have the columns of the
    /// table.
    ///
    /// Every group that becomes complete is written. The others of the rows
    /// stay in memory until more follow, so the file does not depend on how
    /// they are divided into sources.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Parquet`] when the library fails.
    pub(super) fn write(
        &mut self,
        rows: &LoadedTable,
    ) -> Result<(), WriteError> {
        let frame = rows.frame();
        let mut start = 0;
        while start < frame.height() {
            if self.group.is_empty() {
                // Growing step by step would need up to twice the memory.
                self.group
                    .reserve(self.due.min(self.group_rows));
            }
            let room = self
                .group_rows
                .saturating_sub(self.group.len());
            let taken =
                room.min(frame.height().saturating_sub(start));
            self.group.subslice_extend(
                frame,
                start,
                taken,
                ShareStrategy::Never,
            );
            start = start.saturating_add(taken);
            self.due = self.due.saturating_sub(taken);
            if self.group.len() >= self.group_rows {
                self.write_group()?;
            }
        }
        Ok(())
    }

    /// Write the last group and the footer, without which the file cannot be
    /// read.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Parquet`] when the library fails.
    pub(super) fn finish(mut self) -> Result<(), WriteError> {
        if !self.group.is_empty() {
            self.write_group()?;
        }
        self.file.finish()
    }

    fn write_group(&mut self) -> Result<(), WriteError> {
        let group = self.group.freeze_reset();
        self.file.write_group(&group)
    }
}

impl TableFile {
    fn create(
        directory: &Path,
        artifact: Artifact,
        schema: &TableSchema,
    ) -> Result<Self, WriteError> {
        let path = artifact.below(directory);
        let file = File::create_new(&path)
            .map_err(WriteError::file("create", &path))?;
        // One column after the other is encoded. Those that the library
        // stores as numbered distinct values all wait in memory until the
        // group is written, which the estimate of the plan counts.
        let writer = ParquetWriter::new(file)
            .set_parallel(false)
            .with_compression(COMPRESSION)
            .batched(&frame_schema(schema))
            .map_err(|error| {
                WriteError::parquet(&artifact, &error)
            })?;
        Ok(Self { artifact, writer })
    }

    /// Write rows as one group, or nothing when there are none.
    ///
    /// The library starts a group for every piece of a column, so the
    /// columns must consist of one.
    fn write_group(
        &mut self,
        rows: &DataFrame,
    ) -> Result<(), WriteError> {
        self.writer
            .write_batch(rows)
            .map_err(|error| {
                WriteError::parquet(&self.artifact, &error)
            })
    }

    fn finish(self) -> Result<(), WriteError> {
        self.writer
            .finish()
            .map(drop)
            .map_err(|error| {
                WriteError::parquet(&self.artifact, &error)
            })
    }
}

/// The rows are left out, and the writer of the library cannot be printed.
impl fmt::Debug for StreamTable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StreamTable")
            .field("artifact", &self.file.artifact)
            .field("due", &self.due)
            .finish_non_exhaustive()
    }
}

/// Write the tags of each row of a table stream, if they are asked for.
///
/// # Errors
///
/// Returns a [`WriteError`] when the file cannot be written.
pub(super) fn write_sidecar(
    directory: &Path,
    stream: &PlannedStream,
) -> Result<(), WriteError> {
    let (Some(artifact), Some(companion)) =
        (tag_sidecar(stream), stream.companion_tags())
    else {
        return Ok(());
    };
    let schema = sidecar_schema(&artifact, &companion)?;
    let mut file =
        TableFile::create(directory, artifact.clone(), &schema)?;
    for block in blocks(&companion) {
        let rows = sidecar_rows(
            &artifact, &schema, stream, &companion, &block,
        )?;
        file.write_group(rows.frame())?;
    }
    file.finish()
}

/// Write one row for each source of any stream.
///
/// # Errors
///
/// Returns a [`WriteError`] when the file cannot be written.
pub(super) fn write_provenance(
    directory: &Path,
    streams: &[StreamProvenance],
) -> Result<(), WriteError> {
    let schema = provenance_schema()?;
    let mut file =
        TableFile::create(directory, Artifact::Provenance, &schema)?;
    for stream in streams {
        let rows = provenance_rows(&schema, stream)?;
        file.write_group(rows.frame())?;
    }
    file.finish()
}

#[cfg(test)]
mod tests;
