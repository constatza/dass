//! Writing a table and reading it back take as much memory as planned,
//! however many sources its rows come from.
//!
//! The allocator of this program counts what is in use, for all threads
//! together. There is therefore only one test here.

#![cfg(test)]

mod common;

use common::described::{plan, table_stream, written};
use dass::domain::count::ElementCount;
use dass::domain::datatype::DataType;
use dass::domain::payload::{
    Column as DeclaredColumn, Nullability, Payload, TableSchema,
};
use dass::domain::plan::ValidatedPlan;
use dass::payload::{LoadedPayload, LoadedTable};
use nonempty::{NonEmpty, nonempty};
use peak_alloc::PeakAlloc;
use polars::prelude::{
    Column, DataFrame, IntoColumn, NewChunkedArray, StringChunked,
};
use tempfile::TempDir;

#[global_allocator]
static MEMORY: PeakAlloc = PeakAlloc;

/// Several times as many rows as [`OVERHEAD`] and a row group have room for.
const ROWS: usize = 800_000;

/// The rows of a row group, which are read together.
const GROUP_ROWS: usize = 65_536;

/// At least what a row of [`rows`] takes: a number, and a text of up to 27
/// bytes with its description of 16 bytes.
const ROW_SIZE: usize = 8 + 27 + 16;

/// The number of columns of a wide table. Its row group takes 50 MiB.
const COLUMNS: usize = 100;

/// What compressing one column takes, and the description of 8000 sources.
/// The plan does not count either.
const OVERHEAD: usize = 8 * 1024 * 1024;

fn schema() -> TableSchema {
    let column = |name: &str, datatype| DeclaredColumn {
        name: name.to_owned(),
        datatype,
        nullability: Nullability::Required,
    };
    TableSchema::try_new(nonempty![
        column("x", DataType::F64),
        column("note", DataType::String),
    ])
    .unwrap()
}

/// This many rows with different numbers and texts, made without more
/// memory than they take themselves.
fn rows(count: usize) -> LoadedPayload {
    let numbers = (0..count)
        .map(|row| f64::from(u32::try_from(row).unwrap()).sqrt())
        .collect::<Vec<_>>();
    let texts = StringChunked::from_iter_values(
        "note".into(),
        (0..count).map(|row| format!("a note about row {row}")),
    );
    let frame = DataFrame::new(
        count,
        vec![Column::new("x".into(), numbers), texts.into_column()],
    )
    .unwrap();
    LoadedPayload::Table(
        LoadedTable::try_new(schema(), frame).unwrap(),
    )
}

/// The columns of a table with many columns.
fn wide_schema() -> TableSchema {
    let columns = (0..COLUMNS).map(|column| DeclaredColumn {
        name: format!("c{column}"),
        datatype: DataType::F64,
        nullability: Nullability::Required,
    });
    TableSchema::try_new(NonEmpty::collect(columns).unwrap()).unwrap()
}

/// This many equal rows, which take almost no room once they are encoded.
fn wide_rows(count: usize) -> LoadedPayload {
    let columns = (0..COLUMNS)
        .map(|column| {
            Column::new(
                format!("c{column}").into(),
                vec![0.5_f64; count],
            )
        })
        .collect();
    let frame = DataFrame::new(count, columns).unwrap();
    LoadedPayload::Table(
        LoadedTable::try_new(wide_schema(), frame).unwrap(),
    )
}

/// Plan one table from this many sources of `rows` rows each.
fn table_of(
    sources: usize,
    schema: &TableSchema,
    rows: usize,
) -> ValidatedPlan {
    let payload = Payload::Table {
        schema: schema.clone(),
        rows: ElementCount::new(rows.try_into().unwrap()),
    };
    plan(
        [table_stream("t")],
        (0..sources.try_into().unwrap())
            .map(|sample| ("t", sample, payload.clone())),
    )
}

/// Run `action` and return the most memory that it needed.
fn peak<T>(action: impl FnOnce() -> T) -> (T, usize) {
    let before = MEMORY.current_usage();
    MEMORY.reset_peak_usage();
    let result = action();
    (
        result,
        MEMORY
            .peak_usage()
            .saturating_sub(before),
    )
}

#[test]
fn many_sources_take_no_more_memory_than_planned() {
    for sources in [1, 8000] {
        let count = ROWS / sources;
        let plan = table_of(sources, &schema(), count);
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("collection");
        let planned =
            usize::try_from(plan.estimated_active_memory().get())
                .unwrap();

        let (output, writing) =
            peak(|| written(&plan, &path, |_| rows(count)).unwrap());
        let (verified, reading) = peak(|| output.verify().unwrap());
        drop(verified);

        assert!(
            writing <= planned + OVERHEAD,
            "{sources} sources: {writing} bytes used, {planned} planned"
        );
        // A source is digested one group at a time, however long it is.
        let groups = GROUP_ROWS * ROW_SIZE;
        assert!(
            reading <= groups + OVERHEAD,
            "{sources} sources: {reading} bytes used to read groups of {groups}"
        );
    }
    a_row_group_takes_only_the_room_of_its_rows();
}

/// The length of the sources is chosen so that doubling it again and again
/// ends far above the length of a row group.
fn a_row_group_takes_only_the_room_of_its_rows() {
    let count = 50;
    let plan = table_of(GROUP_ROWS / count, &wide_schema(), count);
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("collection");

    let (output, writing) =
        peak(|| written(&plan, &path, |_| wide_rows(count)).unwrap());
    drop(output);

    let group = GROUP_ROWS
        .strict_mul(COLUMNS)
        .strict_mul(size_of::<f64>());
    assert!(
        writing <= group.strict_add(OVERHEAD),
        "{writing} bytes used for a group of {group}"
    );
}
