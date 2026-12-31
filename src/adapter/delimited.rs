//! Tables in delimited text, which serves CSV and other text files alike.
//!
//! [`parse`] is a pure function from the bytes of a file to its table, and
//! [`read`] only connects it to a source file. Knowing
//! the number of rows needs a complete parse, so planning a file and loading
//! it do the same work, and an invalid value is found before anything is
//! written.

mod error;
mod footprint;
mod records;
mod spec;
mod values;

use csv::StringRecord;
use dass_domain::count::ByteCount;
use dass_domain::payload::{Column, Nullability, TableSchema};
use nonempty::NonEmpty;
use polars::prelude::DataFrame;

use super::Loaded;
use super::error::AdapterError;
use super::excerpt::Excerpt;
use super::source_file::SourceFile;
use crate::payload::{LoadedPayload, LoadedTable, TableError, widen};
use footprint::{
    ColumnFootprint, largest_loading_size, loading_size,
    stored_length,
};
use records::{Records, decode};
use spec::SelectedColumn;
use values::{ColumnValues, LONGEST_TEXT, ValueError};

pub use error::{Cell, DelimitedError};
pub use spec::{
    CommentPrefix, DelimitedOptions, DelimitedSpec,
    DelimitedSpecError, Delimiter, FileColumns, Header, Selection,
};

/// The largest number of rows in a Polars table with 32-bit row indices, of
/// which the last one is reserved.
const ROW_LIMIT: usize = 4_294_967_294;

/// The table in a text, and what it took to get it.
#[derive(Debug)]
struct Parsed {
    table: LoadedTable,
    /// The most memory that was in use, the text included, or [`None`] when
    /// no `u64` can hold it.
    loading_size: Option<ByteCount>,
}

/// A selected column while its values are collected.
struct GrowingColumn {
    index: usize,
    column: Column,
    values: ColumnValues,
    /// The bytes of the texts that need room besides their references.
    stored_text: usize,
}

/// Load the table in `file`, whose size may be at most `limit`.
///
/// # Errors
///
/// Returns an [`AdapterError`] when the file cannot be read, is larger than
/// `limit`, or does not have the declared form.
pub(super) fn read(
    spec: &DelimitedSpec,
    file: &mut SourceFile,
    limit: Option<ByteCount>,
) -> Result<Loaded, AdapterError> {
    let bytes = file.read_all(limit)?;
    let Parsed {
        table,
        loading_size,
    } = parse(spec, &bytes)?;
    Ok(Loaded {
        payload: LoadedPayload::Table(table),
        loading_size: loading_size
            .ok_or(AdapterError::SizeOverflow)?,
    })
}

/// Return the most memory that reading any file of `length` bytes takes, or
/// [`None`] when no `u64` can hold it.
///
/// If the file itself decides how many columns there are, the bound assumes
/// a header of nothing but the shortest names. It is then several hundred
/// times as large as the file, and [`largest_size_after`] gives a lower one.
pub(super) fn largest_size(
    spec: &DelimitedSpec,
    length: ByteCount,
) -> Option<ByteCount> {
    let length = length.get();
    match spec.columns() {
        FileColumns::Declared { schema, .. } => {
            let names = schema
                .columns()
                .iter()
                .map(|column| column.name.len())
                .fold(0, usize::saturating_add);
            let columns = schema
                .columns()
                .iter()
                .map(|column| (column.datatype, 1));
            largest_loading_size(length, widen(names), columns)
        }
        FileColumns::Uniform { datatype, .. } => {
            // The names differ, so only one of them can be empty, and the
            // others take a byte each besides their delimiter.
            let columns = length.div_ceil(2).checked_add(1)?;
            largest_loading_size(
                length,
                length,
                [(*datatype, columns)],
            )
        }
    }
}

/// Do the same as [`largest_size`] for a file that begins with what `start`
/// returns.
///
/// Only a header that supplies the names can lower the bound, and only if it
/// is complete. For declared columns `start` is therefore not called.
/// Anything else in the file is left to [`read`].
pub(super) fn largest_size_after(
    spec: &DelimitedSpec,
    length: ByteCount,
    start: impl FnOnce() -> Vec<u8>,
) -> Option<ByteCount> {
    match spec.columns() {
        FileColumns::Declared { .. } => largest_size(spec, length),
        FileColumns::Uniform { datatype, .. } => {
            match header_size(spec, &start()) {
                Some((columns, names)) => largest_loading_size(
                    length.get(),
                    names,
                    [(*datatype, columns)],
                ),
                None => largest_size(spec, length),
            }
        }
    }
}

/// Return the number of columns in the first record of a file that begins
/// with `start`, and a length that their names do not exceed together.
///
/// Returns [`None`] unless the record and its line end are in `start`. Only
/// complete lines are parsed, so a line break that belongs to a quoted name
/// leaves a quote open, which is an error like any other.
fn header_size(
    spec: &DelimitedSpec,
    start: &[u8],
) -> Option<(u64, u64)> {
    let last = start
        .iter()
        .rposition(|byte| *byte == b'\n')?;
    let text = decode(start.get(..=last)?).ok()?;
    let mut records = Records::new(text, spec);
    let mut record = StringRecord::new();
    records.read(&mut record).ok()??;
    Some((widen(record.len()), widen(records.longest())))
}

/// Convert the content of a file into the table that `spec` declares.
///
/// # Errors
///
/// Returns a [`DelimitedError`] for the first place where the content
/// differs from the declaration.
fn parse(
    spec: &DelimitedSpec,
    bytes: &[u8],
) -> Result<Parsed, DelimitedError> {
    let text = decode(bytes)?;
    let mut records = Records::new(text, spec);
    let mut record = StringRecord::new();

    let first = records
        .read(&mut record)?
        .ok_or(DelimitedError::Empty)?;
    let file = file_columns(spec.columns(), first, &record)?;
    let selected = spec.select(&file).map_err(|name| {
        DelimitedError::UnknownColumn { line: first, name }
    })?;
    let schema = TableSchema::try_new(
        selected
            .clone()
            .map(|selected| selected.column),
    )
    .map_err(|cause| DelimitedError::RepeatedName {
        line: first,
        cause,
    })?;

    let width = file.columns().len();
    let capacity = largest_row_count(text, spec.comment(), width);
    let mut columns: Vec<_> = selected
        .into_iter()
        .map(|SelectedColumn { index, column }| GrowingColumn {
            values: ColumnValues::new(
                &column.name,
                column.datatype,
                capacity,
            ),
            index,
            column,
            stored_text: 0,
        })
        .collect();
    let mut rows = 0;
    let mut next = match spec.columns().header() {
        Header::Present => records.read(&mut record)?,
        Header::Absent => Some(first),
    };
    while let Some(line) = next {
        rows = next_row_count(rows, line)?;
        append(spec, &mut columns, width, line, &record)?;
        next = records.read(&mut record)?;
    }

    let footprints = columns
        .iter()
        .map(|column| ColumnFootprint {
            datatype: column.column.datatype,
            name: column.column.name.len(),
            stored_text: column.stored_text,
        });
    let loading_size = loading_size(
        bytes.len(),
        records.longest(),
        capacity,
        footprints,
    );
    let columns = columns
        .into_iter()
        .map(|column| column.values.finish())
        .collect();
    let frame = DataFrame::new(rows, columns)
        .map_err(|error| TableError::Frame(error.to_string()))?;
    Ok(Parsed {
        table: LoadedTable::try_new(schema, frame)?,
        loading_size,
    })
}

/// Return the columns of a file whose first record is `record`.
///
/// # Errors
///
/// Returns an error when that record is a header without the declared names,
/// or when it has to supply the names and repeats one.
fn file_columns(
    columns: &FileColumns,
    line: u64,
    record: &StringRecord,
) -> Result<TableSchema, DelimitedError> {
    match columns {
        FileColumns::Declared { schema, header } => {
            match header {
                Header::Present => {
                    check_header(schema, line, record)?;
                }
                Header::Absent => {}
            }
            Ok(schema.clone())
        }
        FileColumns::Uniform {
            datatype,
            nullability,
        } => {
            let names = record.iter().map(|name| Column {
                name: name.to_owned(),
                datatype: *datatype,
                nullability: *nullability,
            });
            let names = NonEmpty::collect(names)
                .ok_or(DelimitedError::Empty)?;
            TableSchema::try_new(names).map_err(|cause| {
                DelimitedError::RepeatedName { line, cause }
            })
        }
    }
}

/// Require that a header has exactly the declared names in their order.
///
/// Matching the names in any order would be possible, but another order
/// often means another version of the program that wrote the file.
fn check_header(
    schema: &TableSchema,
    line: u64,
    header: &StringRecord,
) -> Result<(), DelimitedError> {
    let declared = schema.columns();
    if declared.len() != header.len() {
        return Err(DelimitedError::HeaderLength {
            line,
            expected: declared.len(),
            observed: header.len(),
        });
    }
    let difference = declared
        .iter()
        .zip(header)
        .zip(1..)
        .find(|((column, name), _)| column.name != *name);
    match difference {
        None => Ok(()),
        Some(((column, name), position)) => {
            Err(DelimitedError::HeaderName {
                line,
                position,
                expected: column.name.clone(),
                observed: Excerpt::new(name),
            })
        }
    }
}

/// Append the selected fields of one record to their columns.
///
/// `width` is the number of columns in the file.
fn append(
    spec: &DelimitedSpec,
    columns: &mut [GrowingColumn],
    width: usize,
    line: u64,
    record: &StringRecord,
) -> Result<(), DelimitedError> {
    let wrong_count = || DelimitedError::FieldCount {
        line,
        expected: width,
        observed: record.len(),
    };
    if record.len() != width {
        return Err(wrong_count());
    }
    for GrowingColumn {
        index,
        column,
        values,
        stored_text,
    } in columns
    {
        let field = record
            .get(*index)
            .ok_or_else(wrong_count)?;
        let cell = || Cell {
            line,
            column: column.name.clone(),
            expected: column.datatype,
            observed: Excerpt::new(field),
        };
        if spec.is_missing(field) {
            match column.nullability {
                Nullability::Nullable => values.push_missing(),
                Nullability::Required => {
                    return Err(DelimitedError::MissingValue(cell()));
                }
            }
        } else {
            *stored_text =
                stored_text.saturating_add(stored_length(field));
            values
                .push(field)
                .map_err(|error| match error {
                    ValueError::Invalid => {
                        DelimitedError::InvalidValue(cell())
                    }
                    ValueError::OutOfRange => {
                        DelimitedError::OutOfRange(cell())
                    }
                    ValueError::TooLong => {
                        DelimitedError::TextTooLong {
                            line,
                            column: column.name.clone(),
                            limit: LONGEST_TEXT,
                        }
                    }
                })?;
        }
    }
    Ok(())
}

/// Return the number of rows after one more, which starts at `line`.
///
/// # Errors
///
/// Returns [`DelimitedError::TooManyRows`] where Polars would panic.
fn next_row_count(
    rows: usize,
    line: u64,
) -> Result<usize, DelimitedError> {
    let next = rows.saturating_add(1);
    if next <= ROW_LIMIT {
        Ok(next)
    } else {
        Err(DelimitedError::TooManyRows {
            line,
            limit: ROW_LIMIT,
        })
    }
}

/// Return a number of rows that `text` cannot exceed.
///
/// Columns that start with this capacity never grow, and growing would need
/// up to three times the memory of the values. Every record takes a line and
/// at least one byte per column, so the result stays in proportion to the
/// text even if that is nonsense. No record starts in a line that starts
/// with the comment prefix.
fn largest_row_count(
    text: &str,
    comment: Option<CommentPrefix>,
    columns: usize,
) -> usize {
    let comment = comment.map(CommentPrefix::byte);
    let lines = text
        .as_bytes()
        .split(|byte| *byte == b'\n')
        .filter(|line| {
            comment.is_none() || line.first().copied() != comment
        })
        .count();
    let by_length = text
        .len()
        .saturating_add(1)
        .checked_div(columns)
        .unwrap_or(0);
    lines.min(by_length)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use dass_domain::count::ElementCount;
    use dass_domain::datatype::DataType;
    use nonempty::nonempty;
    use polars::df;

    use super::*;

    fn column(
        name: &str,
        datatype: DataType,
        nullability: Nullability,
    ) -> Column {
        Column {
            name: name.to_owned(),
            datatype,
            nullability,
        }
    }

    /// A file with `id: i64`, `x: f64?` and `note: string?`.
    fn declared(header: Header) -> FileColumns {
        FileColumns::Declared {
            schema: TableSchema::try_new(nonempty![
                column("id", DataType::I64, Nullability::Required),
                column("x", DataType::F64, Nullability::Nullable),
                column(
                    "note",
                    DataType::String,
                    Nullability::Nullable
                ),
            ])
            .unwrap(),
            header,
        }
    }

    fn uniform() -> FileColumns {
        FileColumns::Uniform {
            datatype: DataType::I64,
            nullability: Nullability::Required,
        }
    }

    fn spec(
        columns: FileColumns,
        selection: &[&str],
    ) -> DelimitedSpec {
        let selection = selection
            .iter()
            .map(|&name| name.to_owned());
        DelimitedSpec::try_new(DelimitedOptions {
            delimiter: Delimiter::COMMA,
            comment: Some(CommentPrefix::try_new('#').unwrap()),
            columns,
            selection: NonEmpty::collect(selection)
                .map_or(Selection::All, Selection::Named),
            null_tokens: BTreeSet::from(["NA".to_owned()]),
        })
        .unwrap()
    }

    /// Parse a file of the declared columns with a header.
    fn parse_declared(
        text: &str,
    ) -> Result<LoadedTable, DelimitedError> {
        table(&spec(declared(Header::Present), &[]), text)
    }

    fn table(
        spec: &DelimitedSpec,
        text: &str,
    ) -> Result<LoadedTable, DelimitedError> {
        parse(spec, text.as_bytes()).map(|parsed| parsed.table)
    }

    fn assert_frame(table: &LoadedTable, expected: &DataFrame) {
        assert!(
            table.frame().equals_missing(expected),
            "{} instead of {expected}",
            table.frame()
        );
    }

    #[test]
    fn declared_columns_are_loaded_with_missing_values() {
        let table =
            parse_declared("id,x,note\n1,0.5,a\n2,,NA\n3,NA,\"\"\n")
                .unwrap();

        assert_frame(
            &table,
            &df!(
                "id" => [1_i64, 2, 3],
                "x" => [Some(0.5), None, None],
                "note" => [Some("a"), None, None],
            )
            .unwrap(),
        );
    }

    #[test]
    fn without_a_header_the_first_record_is_data() {
        let table = table(
            &spec(declared(Header::Absent), &[]),
            "# units: 1, m\n1,0.5,a\n",
        )
        .unwrap();

        assert_frame(
            &table,
            &df!("id" => [1_i64], "x" => [0.5], "note" => ["a"])
                .unwrap(),
        );
    }

    #[test]
    fn a_header_supplies_the_names_of_uniform_columns() {
        let table =
            table(&spec(uniform(), &[]), "a,b\n1,2\n3,4\n").unwrap();

        assert_frame(
            &table,
            &df!("a" => [1_i64, 3], "b" => [2_i64, 4]).unwrap(),
        );
    }

    #[test]
    fn the_selection_decides_the_columns_and_their_order() {
        let expected = df!("c" => [3_i64], "a" => [1_i64]).unwrap();
        let spec = spec(uniform(), &["c", "a"]);

        let table = table(&spec, "a,b,c\n1,not read,3\n").unwrap();

        assert_frame(&table, &expected);
    }

    #[test]
    fn a_header_alone_is_a_table_without_rows() {
        let table = parse_declared("id,x,note\n").unwrap();

        assert_eq!(table.rows(), ElementCount::ZERO);
        assert_eq!(table.schema().columns().len(), 3);
    }

    #[test]
    fn a_file_without_records_is_refused() {
        for header in [Header::Present, Header::Absent] {
            for text in ["", "\u{feff}", "# comment\n"] {
                assert_eq!(
                    parse(
                        &spec(declared(header), &[]),
                        text.as_bytes()
                    )
                    .unwrap_err(),
                    DelimitedError::Empty,
                    "{text:?}"
                );
            }
        }
    }

    #[test]
    fn the_header_must_be_the_declared_one() {
        for (header, expected) in [
            (
                "id,x",
                DelimitedError::HeaderLength {
                    line: 1,
                    expected: 3,
                    observed: 2,
                },
            ),
            (
                "x,id,note",
                DelimitedError::HeaderName {
                    line: 1,
                    position: 1,
                    expected: "id".to_owned(),
                    observed: Excerpt::new("x"),
                },
            ),
            (
                "id,x,Note",
                DelimitedError::HeaderName {
                    line: 1,
                    position: 3,
                    expected: "note".to_owned(),
                    observed: Excerpt::new("Note"),
                },
            ),
        ] {
            assert_eq!(
                parse_declared(header).unwrap_err(),
                expected,
                "{header}"
            );
        }
    }

    #[test]
    fn a_header_that_supplies_names_must_be_usable() {
        let error = |text: &str| {
            parse(&spec(uniform(), &["b"]), text.as_bytes())
                .unwrap_err()
                .to_string()
        };

        assert_eq!(
            error("#\na,a,b\n"),
            "line 2: header is unusable: column \"a\" is declared more than once"
        );
        assert_eq!(
            error("a,c\n"),
            "line 1: header does not contain selected column \"b\""
        );
    }

    #[test]
    fn every_record_must_have_one_field_per_column() {
        for (record, observed) in
            [("2,1.0", 2), ("2,1.0,a,b", 4), ("   ", 1), (",,,", 4)]
        {
            let text = format!("id,x,note\n1,,\n{record}\n");

            assert_eq!(
                parse_declared(&text).unwrap_err(),
                DelimitedError::FieldCount {
                    line: 3,
                    expected: 3,
                    observed
                },
                "{record:?}"
            );
        }
    }

    #[test]
    fn surplus_fields_are_noticed_when_columns_are_selected() {
        assert_eq!(
            parse(&spec(uniform(), &["a"]), b"a,b\n1,2,3\n")
                .unwrap_err(),
            DelimitedError::FieldCount {
                line: 2,
                expected: 2,
                observed: 3
            }
        );
    }

    #[test]
    fn a_bad_value_is_reported_with_its_place() {
        for (record, expected) in [
            (
                "1,abc,",
                "line 4, column \"x\": \"abc\" is not a valid f64",
            ),
            (
                "1,1e400,",
                "line 4, column \"x\": \"1e400\" is outside the range of f64",
            ),
            (
                "NA,1,",
                "line 4, column \"id\": \"NA\" is a missing value, but the column requires i64",
            ),
            (
                ",1,",
                "line 4, column \"id\": \"\" is a missing value, but the column requires i64",
            ),
            (
                "1,null,",
                "line 4, column \"x\": \"null\" is not a valid f64",
            ),
        ] {
            let text = format!("id,x,note\n1,,\"a\nb\"\n{record}\n");

            assert_eq!(
                parse_declared(&text)
                    .unwrap_err()
                    .to_string(),
                expected
            );
        }
    }

    #[test]
    fn comment_lines_get_no_room_in_the_columns() {
        let comment = Some(CommentPrefix::try_new('#').unwrap());
        let text = "a\n#\n#\n#\n1";

        assert_eq!(largest_row_count(text, comment, 1), 2);
        assert_eq!(largest_row_count(text, None, 1), 5);
    }

    #[test]
    fn the_number_of_rows_is_limited() {
        assert_eq!(next_row_count(0, 1), Ok(1));
        assert_eq!(next_row_count(ROW_LIMIT - 1, 7), Ok(ROW_LIMIT));
        assert_eq!(
            next_row_count(ROW_LIMIT, 7),
            Err(DelimitedError::TooManyRows {
                line: 7,
                limit: ROW_LIMIT
            })
        );
    }

    /// The files are as unfavourable as possible: many columns without rows,
    /// the shortest values, one long text, and the longest inline texts.
    #[test]
    fn no_file_takes_more_memory_than_its_length_allows() {
        let mut names: Vec<_> =
            ('a'..='z').map(String::from).collect();
        for first in 'a'..='z' {
            names.extend(
                ('a'..='z').map(|next| format!("{first}{next}")),
            );
        }
        let rows =
            |row: &str| format!("id,x,note\n{}", row.repeat(500));
        let text = |length| format!("1,1,{}\n", "y".repeat(length));
        let header = names.join(",");
        let cases = [
            (uniform(), "a".to_owned()),
            (uniform(), ",a\n1,1\n".to_owned()),
            (uniform(), format!("a\n{}", "1\n".repeat(3000))),
            (uniform(), header.clone()),
            (uniform(), format!("{header}\n{}1", "1,".repeat(701))),
            (declared(Header::Present), rows("1,,\n")),
            (declared(Header::Present), rows(&text(12))),
            (declared(Header::Present), rows(&text(13))),
            (declared(Header::Present), rows(&text(9000))),
            (declared(Header::Present), "id,x,note".to_owned()),
        ];
        for (columns, text) in cases {
            let spec = spec(columns, &[]);
            let bound = largest_size(
                &spec,
                ByteCount::new(widen(text.len())),
            )
            .unwrap();

            let length = ByteCount::new(widen(text.len()));
            let after = largest_size_after(&spec, length, || {
                text.clone().into()
            })
            .unwrap();

            let size = parse(&spec, text.as_bytes())
                .unwrap()
                .loading_size
                .unwrap();

            assert!(
                size <= after && after <= bound,
                "{size}, {after} and {bound} for {text:.40}"
            );
        }
        let spec = spec(uniform(), &[]);
        assert_eq!(
            largest_size(&spec, ByteCount::new(u64::MAX)),
            None
        );
    }

    /// Otherwise large files would be inspected one by one.
    #[test]
    fn known_columns_keep_the_bound_in_proportion() {
        const LENGTH: ByteCount = ByteCount::new(1_000_000);
        for (columns, start, most) in [
            (declared(Header::Present), "", 50_000_000),
            (uniform(), "#c\na,\"b\nc\"\n1,2\n1,", 40_000_000),
        ] {
            let bound = largest_size_after(
                &spec(columns, &[]),
                LENGTH,
                || start.into(),
            );

            assert!(bound < Some(ByteCount::new(most)), "{bound:?}");
        }
    }

    /// Opening and reading a file would be in vain.
    #[test]
    fn declared_columns_need_no_look_into_the_file() {
        let spec = spec(declared(Header::Present), &[]);
        let length = ByteCount::new(1000);

        assert_eq!(
            largest_size_after(&spec, length, || panic!("asked")),
            largest_size(&spec, length)
        );
    }

    #[test]
    fn only_a_complete_header_tells_the_number_of_columns() {
        let spec = spec(uniform(), &[]);
        for (start, expected) in [
            ("a,b\n", Some((2, 4))),
            ("#,,,\na,bc\r\n1,", Some((2, 5))),
            ("\u{feff}\"a\n,\",b,c\n\u{e4}", Some((3, 10))),
            // The next bytes could be more columns.
            ("", None),
            ("a,b", None),
            ("a,b\r", None),
            ("#c\n", None),
            ("#c\na,b", None),
            ("a,\"b\n", None),
            ("a,\"b\n1,2\n", None),
            // Inspecting the file reports these.
            ("\na,b\n", None),
        ] {
            assert_eq!(
                header_size(&spec, start.as_bytes()),
                expected,
                "{start:?}"
            );
        }
        assert_eq!(header_size(&spec, b"\xe9,b\n"), None);
    }

    #[test]
    fn the_row_estimate_is_never_too_low() {
        let comment = Some(CommentPrefix::try_new('#').unwrap());
        for (text, columns, rows) in [
            ("1\n2\n3", 1, 3),
            ("1\n2\n3\n", 1, 3),
            ("#1\n2\n#\n3", 1, 2),
            (",\n,\n,", 2, 3),
            (",\r\n,\r\n", 2, 2),
        ] {
            assert!(
                largest_row_count(text, comment, columns) >= rows,
                "{text:?}"
            );
        }
    }
}
