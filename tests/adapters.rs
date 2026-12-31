//! Reading real files: the state of the file, the limits, and the place that
//! every failure is reported with.

#![cfg(test)]

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use common::SourceFixture;
use dass::adapter::{
    AdapterError, AdapterErrorCategory, CommentPrefix,
    DelimitedOptions, DelimitedSpec, Delimiter, FileColumns, Header,
    Selection, SourceDatasetPath, SourceFormat,
};
use dass::domain::count::{ByteCount, ElementCount};
use dass::domain::datatype::DataType;
use dass::domain::diagnostic::{Diagnostic, Severity};
use dass::domain::payload::{
    Column, Nullability, Payload, TableSchema,
};
use dass::domain::stability::StabilityPolicy;
use dass::payload::{LoadedPayload, LoadedTable};
use ndarray::Array1;
use ndarray_npy::write_npy;
use nonempty::nonempty;

const CONTENT: &str = "id,note\n1,a\n2,\n";

/// Inspect a CSV file of [`CONTENT`], replace it by `content` and load it.
fn load_replaced(
    policy: StabilityPolicy,
    content: &str,
) -> Diagnostic<AdapterError> {
    let fixture = SourceFixture::new(CONTENT);
    let planned = fixture.inspect(&csv(), policy).unwrap();
    fs::write(&fixture.path, content).unwrap();
    csv().load(&planned).unwrap_err()
}

/// Columns `id: i64` and `note: string?` with a header.
fn spec(delimiter: Delimiter) -> DelimitedSpec {
    let column = |name: &str, datatype, nullability| Column {
        name: name.to_owned(),
        datatype,
        nullability,
    };
    DelimitedSpec::try_new(DelimitedOptions {
        delimiter,
        comment: Some(CommentPrefix::try_new('#').unwrap()),
        columns: FileColumns::Declared {
            schema: TableSchema::try_new(nonempty![
                column("id", DataType::I64, Nullability::Required),
                column(
                    "note",
                    DataType::String,
                    Nullability::Nullable
                ),
            ])
            .unwrap(),
            header: Header::Present,
        },
        selection: Selection::All,
        null_tokens: BTreeSet::new(),
    })
    .unwrap()
}

fn csv() -> SourceFormat {
    SourceFormat::Csv(spec(Delimiter::COMMA))
}

fn table(payload: LoadedPayload) -> LoadedTable {
    match payload {
        LoadedPayload::Table(table) => table,
        LoadedPayload::Array(array) => {
            panic!("expected a table, found {array:?}")
        }
    }
}

#[test]
fn loading_gives_what_the_inspection_announced() {
    let fixture = SourceFixture::new(CONTENT);
    let planned = fixture
        .inspect(&csv(), StabilityPolicy::default())
        .unwrap();

    let first = table(csv().load(&planned).unwrap());
    let second = table(csv().load(&planned).unwrap());

    assert_eq!(
        *planned.payload(),
        Payload::Table {
            schema: first.schema().clone(),
            rows: ElementCount::new(2),
        }
    );
    assert!(
        first
            .frame()
            .equals_missing(second.frame())
    );
}

#[test]
fn csv_and_txt_with_equal_content_give_equal_tables() {
    let comma = SourceFixture::new(CONTENT);
    let tab = SourceFixture::new(CONTENT.replace(',', "\t"));
    let txt =
        SourceFormat::Txt(spec(Delimiter::try_new('\t').unwrap()));
    let policy = StabilityPolicy::default();

    let from_csv = table(
        csv()
            .load(&comma.inspect(&csv(), policy).unwrap())
            .unwrap(),
    );
    let planned = tab.inspect(&txt, policy).unwrap();
    let from_txt = table(txt.load(&planned).unwrap());

    assert_eq!(from_csv.schema(), from_txt.schema());
    assert!(
        from_csv
            .frame()
            .equals_missing(from_txt.frame())
    );
}

#[test]
fn a_failure_names_the_file_and_the_place_in_it() {
    let fixture = SourceFixture::new("id,note\n1,a\nx,b\n");

    let error = fixture
        .inspect(&csv(), StabilityPolicy::default())
        .unwrap_err();

    assert_eq!(error.code(), "text-value-invalid");
    assert_eq!(error.severity(), Severity::Error);
    assert_eq!(
        error.cause().category(),
        AdapterErrorCategory::DatatypeMismatch
    );
    let text = error.to_string();
    for part in [
        "Line 3, column \"id\": \"x\" is not a valid i64",
        "stream \"x\"",
        "sample=1",
        "x1.csv",
    ] {
        assert!(text.contains(part), "{part} not in {text}");
    }
}

#[test]
fn an_oversized_file_is_refused_before_it_is_read() {
    // Reading this file would fail in another way.
    let fixture = SourceFixture::new([0xff; 9]);
    let inspect = |limit| {
        csv()
            .inspect(
                &fixture.source,
                StabilityPolicy::default(),
                Some(ByteCount::new(limit)),
            )
            .unwrap_err()
            .code()
    };

    assert_eq!(inspect(8), "source-too-large");
    assert_eq!(inspect(9), "text-not-utf8");
}

#[test]
fn a_file_that_vanished_is_an_input_error() {
    let fixture = SourceFixture::new(CONTENT);
    fs::remove_file(&fixture.path).unwrap();

    let error = fixture
        .inspect(&csv(), StabilityPolicy::default())
        .unwrap_err();

    assert_eq!(error.code(), "source-unavailable");
    assert_eq!(
        error.cause().category(),
        AdapterErrorCategory::InputOutput
    );
}

#[test]
fn a_file_that_changed_after_planning_is_not_loaded() {
    let same_length = "id,note\n1,a\n3,\n";
    let longer = "id,note\n1,a\n2,b\n";
    // The change is found first, although the new content is invalid too.
    let invalid = "id,note\n1,a\nx,\n";

    for (policy, content) in [
        (StabilityPolicy::Metadata, longer),
        (StabilityPolicy::ContentHash, longer),
        (StabilityPolicy::ContentHash, same_length),
        (StabilityPolicy::ContentHash, invalid),
    ] {
        let error = load_replaced(policy, content);

        assert_eq!(
            error.code(),
            "source-changed",
            "{policy}: {error}"
        );
    }
}

#[test]
fn other_content_is_noticed_even_without_a_fingerprint() {
    let error =
        load_replaced(StabilityPolicy::Unchecked, "id,note\n1,a\n");

    assert_eq!(error.code(), "source-not-as-planned");
    assert!(
        error.to_string().starts_with(
            "File contains a table [id: i64, note: string?] (rows: 1), but a table [id: i64, note: string?] (rows: 2) is planned"
        ),
        "{error}"
    );
}

/// More text than was planned for, and not even valid.
fn outgrown() -> String {
    "\u{e9}".repeat(100_000)
}

#[test]
fn a_file_that_outgrew_its_planned_memory_is_not_parsed() {
    // Parsing it would show that the content is wrong, but could take more
    // memory than the batch was planned for.
    let error =
        load_replaced(StabilityPolicy::Unchecked, &outgrown());

    assert_eq!(error.code(), "source-too-large");
    assert_eq!(
        error.cause().category(),
        AdapterErrorCategory::MemoryPolicyViolation
    );
}

#[test]
fn a_change_is_reported_as_such_even_when_the_file_outgrew_its_plan()
{
    for policy in
        [StabilityPolicy::Metadata, StabilityPolicy::ContentHash]
    {
        let error = load_replaced(policy, &outgrown());

        assert_eq!(error.code(), "source-changed", "{error}");
        assert!(
            error
                .to_string()
                .contains("200000 bytes"),
            "{error}"
        );
    }
}

/// Writes an array of this many numbers to a file.
type Write = fn(&Path, usize);

/// Files that declare their own size are refused by it, not by their shape,
/// which would only be compared after everything was loaded.
#[test]
fn an_array_that_outgrew_its_planned_memory_is_not_loaded() {
    let npy = |path: &Path, length| {
        write_npy(path, &Array1::from_elem(length, 1.5)).unwrap();
    };
    let hdf5 = |path: &Path, length| {
        hdf5::File::create(path)
            .unwrap()
            .new_dataset_builder()
            .with_data(&Array1::from_elem(length, 1.5))
            .create("x")
            .unwrap();
    };
    let dataset = SourceDatasetPath::try_new("/x").unwrap();
    let formats: [(_, Write); 2] = [
        (SourceFormat::Npy, npy),
        (SourceFormat::Hdf5(dataset), hdf5),
    ];

    for (format, write) in formats {
        let fixture = SourceFixture::written(|path| write(path, 1));
        let planned = fixture
            .inspect(&format, StabilityPolicy::Unchecked)
            .unwrap();
        write(&fixture.path, 100_000);

        let error = format.load(&planned).unwrap_err();

        assert_eq!(error.code(), "source-too-much-memory", "{error}");
    }
}

#[test]
fn longer_texts_than_planned_are_refused() {
    let longer = format!("id,note\n1,{}\n2,\n", "a".repeat(1000));

    let error = load_replaced(StabilityPolicy::Unchecked, &longer);

    assert_eq!(error.code(), "source-too-much-memory");
    assert_eq!(
        error.cause().category(),
        AdapterErrorCategory::MemoryPolicyViolation
    );
}
