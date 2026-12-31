use std::collections::BTreeSet;
use std::ops::Range;

use dass_domain::datatype::DataType;
use dass_domain::payload::{Column, Nullability};
use dass_domain::plan::ValidatedPlan;
use dass_domain::planned_output::PlannedOutput;
use nonempty::{NonEmpty, nonempty};
use polars::df;
use polars::prelude::{
    Column as FrameColumn, ParquetReader, SerReader,
};
use tempfile::TempDir;

use super::*;
use crate::output::inventory::{Damage, Mismatch};
use crate::output::portable::portable;
use crate::output::provenance::provenance;
use crate::output::schedule::{Schedule, WrittenOutput};
use crate::output::test_support::{
    Synthetic, array_stream, noted, placements, table_schema,
    table_stream, with_companion,
};
use crate::payload::{LoadedPayload, TableError};

/// A directory with the folders of a collection.
fn collection_directory() -> TempDir {
    let directory = TempDir::new().unwrap();
    for folder in ["tables", "index"] {
        std::fs::create_dir(directory.path().join(folder)).unwrap();
    }
    directory
}

fn read(directory: &TempDir, artifact: &Artifact) -> DataFrame {
    let path = artifact.below(directory.path());
    ParquetReader::new(File::open(path).unwrap())
        .finish()
        .unwrap()
}

/// The number of rows of each row group.
fn row_groups(
    directory: &TempDir,
    artifact: &Artifact,
) -> Vec<usize> {
    let path = artifact.below(directory.path());
    let mut reader = ParquetReader::new(File::open(path).unwrap());
    let mut lengths = Vec::new();
    for group in &reader
        .get_metadata()
        .unwrap()
        .row_groups
    {
        lengths.push(group.num_rows());
    }
    lengths
}

/// The names of the ways in which the pages of a file are compressed.
fn codecs(
    directory: &TempDir,
    artifact: &Artifact,
) -> BTreeSet<String> {
    let path = artifact.below(directory.path());
    let mut reader = ParquetReader::new(File::open(path).unwrap());
    let mut names = BTreeSet::new();
    for group in &reader
        .get_metadata()
        .unwrap()
        .row_groups
    {
        for column in group.parquet_columns() {
            names.insert(format!("{:?}", column.compression()));
        }
    }
    names
}

/// The only table of `plan`.
fn planned_table(plan: &ValidatedPlan) -> &PlannedTable {
    let PlannedOutput::Table(table) = plan.planned()[0].output()
    else {
        panic!("the first stream has no table");
    };
    table
}

fn table_artifact(plan: &ValidatedPlan) -> Artifact {
    Artifact::Table(planned_table(plan).table().clone())
}

/// Write `sources` into the only table of `plan`.
fn write_table(
    directory: &TempDir,
    plan: &ValidatedPlan,
    sources: &[LoadedTable],
) {
    let mut file =
        StreamTable::create(directory.path(), planned_table(plan))
            .unwrap();
    for source in sources {
        file.write(source).unwrap();
    }
    file.finish().unwrap();
}

/// Write each of `groups` as one row group, as another writer may do.
fn write_groups(
    directory: &TempDir,
    plan: &ValidatedPlan,
    groups: &[LoadedTable],
) {
    let mut file = TableFile::create(
        directory.path(),
        table_artifact(plan),
        &table_schema(),
    )
    .unwrap();
    for group in groups {
        file.write_group(group.frame()).unwrap();
    }
    file.finish().unwrap();
}

/// A column for each type, all of which may lack values.
fn every_type() -> TableSchema {
    let columns = [
        ("bool", DataType::Bool),
        ("i8", DataType::I8),
        ("i16", DataType::I16),
        ("i32", DataType::I32),
        ("i64", DataType::I64),
        ("u8", DataType::U8),
        ("u16", DataType::U16),
        ("u32", DataType::U32),
        ("u64", DataType::U64),
        ("f32", DataType::F32),
        ("f64", DataType::F64),
        ("string", DataType::String),
    ]
    .map(|(name, datatype)| Column {
        name: name.to_owned(),
        datatype,
        nullability: Nullability::Nullable,
    });
    TableSchema::try_new(NonEmpty::collect(columns).unwrap()).unwrap()
}

/// The rows `rows` of a table with the columns of [`every_type`].
///
/// Each column has extreme values and lacks others, in rows of its own.
fn typed_rows(rows: Range<usize>) -> LoadedTable {
    fn column<T: Clone>(
        rows: &Range<usize>,
        gap: usize,
        values: &[T; 3],
    ) -> Vec<Option<T>> {
        rows.clone()
            .map(|row| {
                let missing = row.is_multiple_of(gap);
                (!missing).then(|| values[row % 3].clone())
            })
            .collect()
    }
    let frame = df!(
        "bool" => column(&rows, 5, &[true, false, true]),
        "i8" => column(&rows, 6, &[i8::MIN, i8::MAX, -1]),
        "i16" => column(&rows, 7, &[i16::MIN, i16::MAX, -1]),
        "i32" => column(&rows, 8, &[i32::MIN, i32::MAX, -1]),
        "i64" => column(&rows, 9, &[i64::MIN, i64::MAX, -1]),
        "u8" => column(&rows, 10, &[0, u8::MAX, 1]),
        "u16" => column(&rows, 11, &[0, u16::MAX, 1]),
        "u32" => column(&rows, 12, &[0, u32::MAX, 1]),
        "u64" => column(&rows, 13, &[0, u64::MAX, 1]),
        "f32" => column(&rows, 14, &[f32::MIN, f32::INFINITY, -0.0]),
        "f64" => column(&rows, 15, &[f64::MAX, f64::NAN, -0.0]),
        "string" => column(&rows, 16, &["", "\u{3b1} ", "0"]),
    )
    .unwrap();
    LoadedTable::try_new(every_type(), frame).unwrap()
}

/// Rows with different values, counted from `start`.
fn counted(start: u32, count: u32) -> LoadedTable {
    let texts: Vec<_> = (start..start.strict_add(count))
        .map(|row| format!("the note of row {row}"))
        .collect();
    let rows: Vec<_> = (start..)
        .zip(&texts)
        .map(|(row, text)| {
            (f64::from(row), (row % 3 > 0).then_some(text.as_str()))
        })
        .collect();
    noted(&rows)
}

/// A plan for one table with sources of these lengths, and their rows.
fn counted_sources(
    lengths: &[u32],
) -> (ValidatedPlan, Vec<LoadedTable>) {
    let mut files = Synthetic::new([table_stream("t")]);
    let mut sources = Vec::new();
    let mut start = 0;
    for (sample, length) in (1..).zip(lengths) {
        files = files.table("t", sample, u64::from(*length));
        sources.push(counted(start, *length));
        start = start.strict_add(*length);
    }
    (files.plan(), sources)
}

/// Compare the file of the only table of `plan` with `sources`.
fn differences(
    directory: &TempDir,
    plan: &ValidatedPlan,
    sources: &[LoadedTable],
) -> Vec<Mismatch> {
    let mut schedule = Schedule::of(plan);
    for (placement, source) in placements(plan).iter().zip(sources) {
        let payload = LoadedPayload::Table(source.clone());
        schedule
            .release(placement, payload)
            .unwrap();
    }
    let written = schedule.finish().unwrap();
    let WrittenOutput::Table(table, sources) = written[0].output()
    else {
        panic!("the first stream has no table");
    };
    let stream = &written[0].stream().definition().name;
    different_table(directory.path(), stream, table, sources).unwrap()
}

#[test]
fn rows_of_many_sources_follow_each_other() {
    let directory = collection_directory();
    let plan = Synthetic::new([table_stream("t")])
        .table("t", 1, 2)
        .table("t", 2, 0)
        .table("t", 3, 1)
        .plan();

    let sources = [
        noted(&[(1.0, None), (f64::NAN, Some("\u{3b1}"))]),
        noted(&[]),
        noted(&[(-0.0, Some(""))]),
    ];

    write_table(&directory, &plan, &sources);

    let artifact = table_artifact(&plan);
    let expected = df!(
        "x" => [1.0, f64::NAN, -0.0],
        "note" => [None, Some("\u{3b1}"), Some("")],
    )
    .unwrap();
    assert!(read(&directory, &artifact).equals_missing(&expected));
    assert_eq!(row_groups(&directory, &artifact), [3]);
    assert_eq!(differences(&directory, &plan, &sources), []);
}

/// The sources end within a byte of the bits for values and gaps, and one of
/// them lacks no value.
#[test]
fn every_type_of_column_keeps_its_values_and_gaps() {
    let ends = [0, 1, 2, 13, 13, 40];
    let ranges = ends
        .windows(2)
        .map(|pair| pair[0]..pair[1]);
    let sources: Vec<_> = ranges.map(typed_rows).collect();
    let plan = (1..)
        .zip(&sources)
        .fold(
            Synthetic::new([table_stream("t")]),
            |files, (sample, source)| {
                let rows = source.rows().get();
                files.table_of("t", sample, every_type(), rows)
            },
        )
        .plan();
    let directory = collection_directory();

    write_table(&directory, &plan, &sources);

    let found = read(&directory, &table_artifact(&plan));
    let expected = typed_rows(0..40);
    assert!(found.equals_missing(expected.frame()), "{found}");
    let gaps = |frame: &DataFrame| {
        frame
            .columns()
            .iter()
            .map(FrameColumn::null_count)
            .collect::<Vec<_>>()
    };
    assert_eq!(gaps(&found), [8, 7, 6, 5, 5, 4, 4, 4, 4, 3, 3, 3]);
    assert_eq!(differences(&directory, &plan, &sources), []);

    let mut changed = sources.clone();
    changed[4] = typed_rows(14..41);
    assert_eq!(differences(&directory, &plan, &changed).len(), 1);
}

/// Readers have to support the way in which a file is compressed.
#[test]
fn every_table_is_compressed_with_zstandard() {
    let directory = collection_directory();
    let plan = Synthetic::new([with_companion(table_stream("t"))])
        .table("t", 1, 2)
        .plan();
    let stream = &plan.planned()[0];

    write_table(&directory, &plan, &[counted(0, 2)]);
    write_sidecar(directory.path(), stream).unwrap();
    write_provenance(directory.path(), &provenance(&plan).unwrap())
        .unwrap();

    for artifact in [
        table_artifact(&plan),
        tag_sidecar(stream).unwrap(),
        Artifact::Provenance,
    ] {
        assert_eq!(
            codecs(&directory, &artifact),
            BTreeSet::from(["Zstd".to_owned()]),
            "{artifact}"
        );
    }
}

/// Groups with other rows than the sources, as a writer may choose them.
#[test]
fn the_row_groups_do_not_matter_when_values_are_compared() {
    let directory = collection_directory();
    let plan = Synthetic::new([table_stream("t")])
        .table("t", 1, 3)
        .table("t", 2, 1)
        .table("t", 3, 2)
        .plan();
    let row = |number: u32| (f64::from(number), Some("n"));
    let sources = [
        noted(&[row(1), row(2), row(3)]),
        noted(&[row(4)]),
        noted(&[row(5), row(6)]),
    ];

    write_groups(
        &directory,
        &plan,
        &[
            noted(&[row(1), row(2)]),
            noted(&[row(3), row(4), row(5)]),
            noted(&[row(6)]),
        ],
    );

    assert_eq!(differences(&directory, &plan, &sources), []);
    let changed =
        [sources[0].clone(), noted(&[row(7)]), sources[2].clone()];
    let messages: Vec<_> = differences(&directory, &plan, &changed)
        .iter()
        .map(portable)
        .collect();
    assert_eq!(
        messages,
        [
            "tables/t.parquet: /data0/in/t2 of stream \"t\", at positions 3..4 of axis 0, has other values than were written"
        ]
    );
}

#[test]
fn groups_have_a_fixed_length_whatever_the_sources_are() {
    const GROUP: u32 = 65_536;
    // A source ends one row before a group does, one is in two groups, and
    // one fills a group by itself.
    let (plan, sources) =
        counted_sources(&[GROUP - 1, 5, 0, 2 * GROUP, 1]);
    let total = 3 * GROUP + 5;
    let (whole_plan, whole) = counted_sources(&[total]);
    let (parts, one) =
        (collection_directory(), collection_directory());

    write_table(&parts, &plan, &sources);
    write_table(&one, &whole_plan, &whole);

    let artifact = table_artifact(&plan);
    let group = usize::try_from(GROUP).unwrap();
    assert_eq!(
        row_groups(&parts, &artifact),
        [group, group, group, 5]
    );
    let bytes = |directory: &TempDir| {
        std::fs::read(artifact.below(directory.path())).unwrap()
    };
    assert!(bytes(&parts) == bytes(&one), "the files differ");
    assert!(read(&parts, &artifact).equals_missing(whole[0].frame()));
    assert_eq!(differences(&parts, &plan, &sources), []);
}

#[test]
fn a_file_that_ends_with_a_complete_group_has_no_empty_one() {
    let (plan, sources) = counted_sources(&[65_535, 1]);
    let directory = collection_directory();

    write_table(&directory, &plan, &sources);

    assert_eq!(
        row_groups(&directory, &table_artifact(&plan)),
        [65_536]
    );
}

#[test]
fn a_source_in_several_pieces_is_one_group() {
    let directory = collection_directory();
    let plan = Synthetic::new([table_stream("t")])
        .table("t", 1, 2)
        .plan();
    let mut pieces = noted(&[(1.0, None)]).frame().clone();
    pieces
        .vstack_mut(noted(&[(2.0, None)]).frame())
        .unwrap();
    let source =
        LoadedTable::try_new(table_schema(), pieces).unwrap();

    write_table(&directory, &plan, &[source]);

    assert_eq!(row_groups(&directory, &table_artifact(&plan)), [2]);
}

#[test]
fn a_table_without_rows_keeps_its_columns() {
    let directory = collection_directory();
    let plan = Synthetic::new([table_stream("t")])
        .table("t", 1, 0)
        .plan();

    let sources = [noted(&[])];
    write_table(&directory, &plan, &sources);

    let found = read(&directory, &table_artifact(&plan));
    assert_eq!(found.shape(), (0, 2));
    assert_eq!(differences(&directory, &plan, &sources), []);
}

#[test]
fn a_different_table_is_noticed() {
    let plan = Synthetic::new([table_stream("t")])
        .table("t", 1, 2)
        .plan();
    let artifact = table_artifact(&plan);

    let short = collection_directory();
    write_table(&short, &plan, &[noted(&[(1.0, None)])]);
    let other = collection_directory();
    let renamed = TableSchema::try_new(nonempty![Column {
        name: "y".to_owned(),
        datatype: DataType::F64,
        nullability: Nullability::Required,
    }])
    .unwrap();
    TableFile::create(other.path(), artifact.clone(), &renamed)
        .unwrap()
        .finish()
        .unwrap();

    let sources = [noted(&[(1.0, None), (2.0, None)])];
    assert_eq!(
        differences(&short, &plan, &sources),
        [Mismatch::Rows {
            artifact: artifact.clone(),
            expected: 2,
            observed: 1
        }]
    );
    // The planned rows are all there, and one more follows.
    let long = collection_directory();
    let surplus = noted(&[(1.0, None), (2.0, None), (3.0, None)]);
    write_table(&long, &plan, &[surplus]);
    assert_eq!(
        differences(&long, &plan, &sources),
        [Mismatch::Rows {
            artifact: artifact.clone(),
            expected: 2,
            observed: 3
        }]
    );
    assert_eq!(
        differences(&other, &plan, &sources),
        [Mismatch::Columns {
            artifact,
            cause: TableError::ColumnCount {
                expected: 2,
                observed: 1
            }
        }]
    );
}

#[test]
fn a_sidecar_has_the_tags_of_every_row() {
    let directory = collection_directory();
    // The second source continues in the second block.
    let lengths = [65_530, 10];
    let plan = Synthetic::new([with_companion(table_stream("t"))])
        .table("t", 7, lengths[0])
        .table("t", 8, lengths[1])
        .plan();
    let stream = &plan.planned()[0];

    write_sidecar(directory.path(), stream).unwrap();

    let artifact = tag_sidecar(stream).unwrap();
    let expected = [(7_u64, lengths[0]), (8, lengths[1])]
        .into_iter()
        .flat_map(|(tag, length)| (0..length).map(move |_| tag))
        .collect::<Vec<_>>();
    let expected = df!("sample" => expected).unwrap();
    assert!(read(&directory, &artifact).equals(&expected));
    assert_eq!(
        row_groups(&directory, &artifact),
        [65_536, 65_540 - 65_536]
    );
    assert_eq!(
        different_sidecar(directory.path(), stream).unwrap(),
        []
    );
}

#[test]
fn a_sidecar_of_another_length_is_noticed() {
    let directory = collection_directory();
    let plan = |rows| {
        Synthetic::new([with_companion(table_stream("t"))])
            .table("t", 1, rows)
            .plan()
    };

    write_sidecar(directory.path(), &plan(3).planned()[0]).unwrap();

    let found =
        different_sidecar(directory.path(), &plan(4).planned()[0])
            .unwrap();
    assert!(
        matches!(
            found.as_slice(),
            [Mismatch::Rows {
                expected: 4,
                observed: 3,
                ..
            }]
        ),
        "{found:?}"
    );
}

/// The second source begins one row too early.
#[test]
fn a_sidecar_with_shifted_tags_is_noticed() {
    let directory = collection_directory();
    let plan = |lengths: [u64; 2]| {
        Synthetic::new([with_companion(table_stream("t"))])
            .table("t", 1, lengths[0])
            .table("t", 2, lengths[1])
            .plan()
    };

    write_sidecar(directory.path(), &plan([65_537, 3]).planned()[0])
        .unwrap();

    assert_eq!(
        different_sidecar(
            directory.path(),
            &plan([65_538, 2]).planned()[0]
        )
        .unwrap(),
        [Mismatch::Block {
            artifact: Artifact::TagSidecar(
                planned_table(&plan([1, 1]))
                    .table()
                    .clone()
            ),
            object: "the tags".to_owned(),
            positions: 65_536..65_540,
            damage: Damage::Different,
        }]
    );
}

#[test]
fn provenance_has_a_row_for_each_source_of_any_stream() {
    let directory = collection_directory();
    let plan = Synthetic::new([
        with_companion(array_stream("a")),
        table_stream("t"),
    ])
    .array("a", 1, &[3, 2])
    .array("a", 2, &[1, 2])
    .table("t", 1, 4)
    .table("t", 2, 0)
    .plan();
    let streams = provenance(&plan).unwrap();

    write_provenance(directory.path(), &streams).unwrap();

    let found = read(&directory, &Artifact::Provenance);
    let columns = [
        "stream",
        "output_offset",
        "output_length",
        "materialized_tags",
        "source_blake3",
    ];
    let companions = Some("/index/materialized_tags/a");
    let expected = df!(
        "stream" => ["a", "a", "t", "t"],
        "output_offset" => [0_u64, 3, 0, 4],
        "output_length" => [3_u64, 1, 4, 0],
        "materialized_tags" => [companions, companions, None, None],
        "source_blake3" => [None::<&str>; 4],
    )
    .unwrap();
    assert!(
        found
            .select(columns)
            .unwrap()
            .equals_missing(&expected),
        "{found}"
    );
    assert_eq!(row_groups(&directory, &Artifact::Provenance), [2, 2]);
    assert_eq!(
        different_provenance(directory.path(), &streams).unwrap(),
        []
    );
}

#[test]
fn a_different_fact_in_the_provenance_is_noticed() {
    let directory = collection_directory();
    let facts = |rows| {
        let plan =
            Synthetic::new([array_stream("a"), table_stream("t")])
                .array("a", 1, &[3])
                .table("t", 1, rows)
                .plan();
        provenance(&plan).unwrap()
    };

    write_provenance(directory.path(), &facts(4)).unwrap();

    assert_eq!(
        different_provenance(directory.path(), &facts(5)).unwrap(),
        [Mismatch::Block {
            artifact: Artifact::Provenance,
            object: "stream \"t\"".to_owned(),
            positions: 1..2,
            damage: Damage::Different,
        }]
    );
}
