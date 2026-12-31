//! The tables that describe sources: the tags of each row of a table, and
//! the provenance of all sources.
//!
//! Their columns and rows follow from the plan alone. The writer stores them
//! and verification compares them with what it reads, so both have to take
//! them from here.

use dass_domain::payload::{Column, Nullability, TableSchema};
use dass_domain::plan::PlannedStream;
use dass_domain::tag_output::CompanionTagPlan;
use nonempty::NonEmpty;
use polars::prelude::{
    Column as FrameColumn, DataFrame, Int64Chunked, IntoColumn,
    NewChunkedArray, PolarsResult, StringChunked, UInt64Chunked,
};

use super::cells::{CellKind, Cells, positions};
use super::companion::Block;
use super::error::WriteError;
use super::layout::Artifact;
use super::provenance::{StreamProvenance, empty_columns};
use crate::payload::{LoadedTable, frame_schema};

/// Declare a column for each tag, all of which have a value in every row.
pub(super) fn sidecar_schema(
    artifact: &Artifact,
    companion: &CompanionTagPlan<'_>,
) -> Result<TableSchema, WriteError> {
    let columns = companion
        .fields()
        .map(|(tag, kind)| Column {
            name: tag.to_string(),
            datatype: CellKind::of_tag(kind).datatype(),
            nullability: Nullability::Required,
        });
    table_schema(artifact, columns)
}

/// Declare the columns of the provenance table.
///
/// Some facts are unknown for some streams, so all columns may lack values.
pub(super) fn provenance_schema() -> Result<TableSchema, WriteError> {
    let columns = empty_columns()
        .into_iter()
        .map(|column| Column {
            name: column.name.to_owned(),
            datatype: column.kind.datatype(),
            nullability: Nullability::Nullable,
        });
    table_schema(&Artifact::Provenance, columns)
}

fn table_schema(
    artifact: &Artifact,
    columns: impl IntoIterator<Item = Column>,
) -> Result<TableSchema, WriteError> {
    let columns = NonEmpty::collect(columns).ok_or_else(|| {
        WriteError::parquet(artifact, &"table has no columns")
    })?;
    TableSchema::try_new(columns)
        .map_err(|error| WriteError::parquet(artifact, &error))
}

/// Make the rows of a tag sidecar for one block of positions.
pub(super) fn sidecar_rows(
    artifact: &Artifact,
    schema: &TableSchema,
    stream: &PlannedStream,
    companion: &CompanionTagPlan<'_>,
    block: &Block<'_>,
) -> Result<LoadedTable, WriteError> {
    let columns = companion
        .fields()
        .map(|(tag, kind)| {
            let cells =
                block.cells(&stream.definition().name, tag, kind)?;
            Ok(cells_column(tag.as_str(), &cells))
        })
        .collect::<Result<Vec<_>, WriteError>>()?;
    described(artifact, schema, DataFrame::new_infer_height(columns))
}

/// Make the rows about the sources of one stream.
pub(super) fn provenance_rows(
    schema: &TableSchema,
    stream: &StreamProvenance,
) -> Result<LoadedTable, WriteError> {
    let artifact = Artifact::Provenance;
    let height = usize::try_from(stream.length)
        .map_err(|error| WriteError::parquet(&artifact, &error))?;
    let types = frame_schema(schema);
    let columns = stream
        .columns
        .iter()
        .zip(types.iter_values())
        .map(|(column, datatype)| match &column.cells {
            Some(cells) => cells_column(column.name, cells),
            None => FrameColumn::full_null(
                column.name.into(),
                height,
                datatype,
            ),
        })
        .collect();
    described(&artifact, schema, DataFrame::new(height, columns))
}

/// Compare a table made here with the schema of its file.
fn described(
    artifact: &Artifact,
    schema: &TableSchema,
    rows: PolarsResult<DataFrame>,
) -> Result<LoadedTable, WriteError> {
    let rows =
        rows.map_err(|error| WriteError::parquet(artifact, &error))?;
    LoadedTable::try_new(schema.clone(), rows)
        .map_err(|error| WriteError::parquet(artifact, &error))
}

/// Expand cells to one value per row.
fn cells_column(name: &str, cells: &Cells) -> FrameColumn {
    let name = name.into();
    match cells {
        Cells::Unsigned(runs) => UInt64Chunked::from_iter_values(
            name,
            positions(runs).copied(),
        )
        .into_column(),
        Cells::Signed(runs) => Int64Chunked::from_iter_values(
            name,
            positions(runs).copied(),
        )
        .into_column(),
        Cells::Text(runs) => {
            StringChunked::from_iter_values(name, positions(runs))
                .into_column()
        }
    }
}
