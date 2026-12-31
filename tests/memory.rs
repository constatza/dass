//! The planned size of a file is an upper bound for the memory that loading
//! it takes. Batches rely on this.
//!
//! The allocator of this program counts what is in use, for all threads
//! together. The tests therefore run one after the other.

#![cfg(test)]

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

use common::SourceFixture;
use common::project::{
    CSV, Project, ROWS, collection, stream, workers,
};
use dass::adapter::{
    CommentPrefix, DelimitedOptions, DelimitedSpec, Delimiter,
    FileColumns, Header, Selection, SourceDatasetPath, SourceFormat,
};
use dass::domain::count::ByteCount;
use dass::domain::datatype::DataType;
use dass::domain::payload::{Column, Nullability, TableSchema};
use dass::domain::stability::StabilityPolicy;
use hdf5::types::{FixedUnicode, VarLenUnicode};
use hdf5::{File, H5Type};
use ndarray::{Array1, ArrayD, IxDyn, ShapeBuilder};
use ndarray_npy::write_npy;
use nonempty::nonempty;
use peak_alloc::PeakAlloc;

#[global_allocator]
static MEMORY: PeakAlloc = PeakAlloc;

/// Just above a power of two. A buffer that doubles until the text fits is
/// then almost twice as long as the text, which is the worst case for the
/// estimate.
const LONG_TEXT: usize = 4_200_000;

/// Just above a power of two as well, for the list of the fields.
const FIELDS: usize = 524_289;

/// CSV with one declared column, `c0`.
const DECLARED: &str = "{ csv = { header = true, columns = [{ name = \"c0\", type = \"f64\" }] } }";

/// A file and how closely its size must be estimated.
struct Case {
    name: &'static str,
    format: SourceFormat,
    /// Creates the file. Only one of them exists at a time, because together
    /// they are large.
    create: Box<dyn FnOnce() -> SourceFixture>,
    /// The largest accepted estimate in percent of the measured memory, or
    /// [`None`] where only the bound itself matters.
    tightness: Option<usize>,
}

/// CSV files with a header and these columns.
fn csv(columns: FileColumns) -> SourceFormat {
    let spec = DelimitedSpec::try_new(DelimitedOptions {
        delimiter: Delimiter::COMMA,
        comment: Some(CommentPrefix::try_new('#').unwrap()),
        columns,
        selection: Selection::All,
        null_tokens: BTreeSet::new(),
    });
    SourceFormat::Csv(spec.unwrap())
}

/// The column `c0`, declared by its name.
fn one_column(datatype: DataType, header: Header) -> FileColumns {
    let column = Column {
        name: "c0".to_owned(),
        datatype,
        nullability: Nullability::Nullable,
    };
    FileColumns::Declared {
        schema: TableSchema::try_new(nonempty![column]).unwrap(),
        header,
    }
}

/// Columns of one type that the header names.
fn uniform(datatype: DataType) -> FileColumns {
    FileColumns::Uniform {
        datatype,
        nullability: Nullability::Nullable,
    }
}

/// A CSV file whose header names all columns, which have the same type.
fn text(
    name: &'static str,
    datatype: DataType,
    content: String,
    tightness: Option<usize>,
) -> Case {
    Case {
        name,
        format: csv(uniform(datatype)),
        create: Box::new(|| SourceFixture::new(content)),
        tightness,
    }
}

/// A header and one row with this value in each of 5000 columns, whose
/// names start with `prefix`.
fn wide(prefix: &str, value: &str) -> String {
    let names: Vec<_> = (0..5000)
        .map(|index| format!("{prefix}{index}"))
        .collect();
    format!("{}\n{}\n", names.join(","), vec![value; 5000].join(","))
}

/// An NPY file of this many `f64` elements.
fn npy(
    name: &'static str,
    shape: impl ShapeBuilder<Dim = IxDyn>,
    tightness: Option<usize>,
) -> Case {
    let array = ArrayD::<f64>::from_elem(shape, 1.5);
    Case {
        name,
        format: SourceFormat::Npy,
        create: Box::new(move || {
            SourceFixture::written(|path| {
                write_npy(path, &array).unwrap();
            })
        }),
        tightness,
    }
}

fn npy_cases() -> Vec<Case> {
    vec![
        npy(
            "NPY in C order",
            IxDyn(&[1000, 300]).into_shape_with_order(),
            Some(110),
        ),
        npy(
            "NPY in Fortran order",
            IxDyn(&[1000, 300]).f(),
            Some(110),
        ),
        npy("NPY scalar", IxDyn(&[]).into_shape_with_order(), None),
        npy(
            "NPY with many dimensions",
            IxDyn(&[1; 5000]).into_shape_with_order(),
            None,
        ),
    ]
}

/// An HDF5 file with these elements in one dataset, in chunks of this many
/// elements if there are any.
fn hdf5<T: H5Type>(
    name: &'static str,
    values: Vec<T>,
    chunk: Option<usize>,
    tightness: Option<usize>,
) -> Case {
    let values = Array1::from_vec(values);
    let write = move |path: &Path| {
        let file = File::create(path).unwrap();
        let builder = file
            .new_dataset_builder()
            .with_data(&values);
        match chunk {
            Some(chunk) => builder.chunk([chunk]).deflate(1),
            None => builder,
        }
        .create("x")
        .unwrap();
    };
    let dataset = SourceDatasetPath::try_new("/x").unwrap();
    Case {
        name,
        format: SourceFormat::Hdf5(dataset),
        create: Box::new(|| SourceFixture::written(write)),
        tightness,
    }
}

/// The library is written in C, so its own buffers are not measured here.
fn hdf5_cases() -> Vec<Case> {
    let text = "a text that needs its own memory";
    let fixed: FixedUnicode<40> = text.parse().unwrap();
    let variable: VarLenUnicode = text.parse().unwrap();
    vec![
        hdf5("HDF5", vec![1.5; 1_000_000], None, Some(120)),
        hdf5(
            "HDF5 in compressed chunks",
            vec![1.5; 1_000_000],
            Some(10_000),
            Some(120),
        ),
        hdf5("HDF5 booleans", vec![true; 1_000_000], None, None),
        hdf5("HDF5 fixed text", vec![fixed; 10_000], None, None),
        hdf5(
            "HDF5 variable text",
            vec![variable; 10_000],
            None,
            None,
        ),
        hdf5("tiny HDF5", vec![1.5], None, None),
    ]
}

fn delimited_cases() -> Vec<Case> {
    let numbers = "1.5,2.25\n".repeat(100_000);
    let short_texts = "abc,d\n".repeat(100_000);
    let long_texts =
        "abcdefghijklmnopqrst,abcdefghijklmnopqrst\n".repeat(100_000);
    vec![
        text(
            "long table of numbers",
            DataType::F64,
            format!("a,b\n{numbers}"),
            Some(110),
        ),
        text(
            "long table of short texts",
            DataType::String,
            format!("a,b\n{short_texts}"),
            Some(110),
        ),
        text(
            "long table of long texts",
            DataType::String,
            format!("a,b\n{long_texts}"),
            Some(200),
        ),
        text(
            "rows with gaps",
            DataType::I8,
            format!("a,b\n{}", "1,\n".repeat(100_000)),
            Some(110),
        ),
        text(
            "many columns of numbers",
            DataType::F64,
            wide("c", "1"),
            None,
        ),
        text(
            "many columns with long names",
            DataType::F64,
            wide(&"c".repeat(400), "1"),
            None,
        ),
        // Long enough that the fixed size of a column does not hide it.
        text(
            "one column with a long name",
            DataType::F64,
            format!("{}\n1\n", "c".repeat(60_000)),
            None,
        ),
        text(
            "one column with a very long name",
            DataType::F64,
            format!("{}\n1\n", "c".repeat(LONG_TEXT)),
            None,
        ),
        text(
            "many columns of text",
            DataType::String,
            wide("c", "abcdefghijklm"),
            None,
        ),
        text(
            "one very long text",
            DataType::String,
            format!("a\n{}\n", "x".repeat(LONG_TEXT)),
            None,
        ),
        Case {
            name: "one very long text in the first line",
            format: csv(one_column(DataType::String, Header::Absent)),
            create: Box::new(|| {
                SourceFixture::new("x".repeat(LONG_TEXT) + "\n")
            }),
            tightness: None,
        },
        text(
            "many comments",
            DataType::F64,
            format!("a\n{}1\n", "#\n".repeat(200_000)),
            Some(110),
        ),
        text("tiny file", DataType::F64, "a\n1\n".to_owned(), None),
    ]
}

/// A valid header and then a record of nothing but delimiters. The parser
/// notes the end of each field before it is known that there are too many.
fn too_many_fields(count: usize) -> String {
    format!("c0\n{}\n", ",".repeat(count))
}

/// Only one test may use memory at a time, since all of it is counted.
static ALONE: Mutex<()> = Mutex::new(());

/// Return how much memory `action` takes at most while it runs.
fn peak_of<T>(action: impl FnOnce() -> T) -> (T, usize) {
    let before = MEMORY.current_usage();
    MEMORY.reset_peak_usage();
    let result = action();
    (result, MEMORY.peak_usage().strict_sub(before))
}

/// Each of the files needs most of the limit for itself. Two of them at once
/// would exceed it, even if the threads do not start at the same moment.
#[test]
fn sources_that_do_not_fit_together_are_inspected_apart() {
    let _alone = ALONE.lock().unwrap();
    let project = Project::new();
    for sample in 0..8 {
        project.table(&format!("a-{sample}.x"), ",", [20_000, 4], 0);
    }
    let text = |limit: u64| {
        collection(
            &format!("max_bytes = {limit}"),
            &[stream("a", CSV, ROWS)],
        )
    };
    let planned = project
        .plan(&text(100_000_000))
        .unwrap();
    let one = planned.plan().planned()[0]
        .placements()
        .next()
        .unwrap()
        .source()
        .decoded_size()
        .get();
    let limit = one + one / 4;

    let (planned, peak) = peak_of(|| {
        project
            .plan_with(&text(limit), workers(8))
            .unwrap()
    });

    drop(planned);
    let peak = u64::try_from(peak).unwrap();
    assert!(peak <= limit, "{peak} bytes used, {limit} allowed");
}

/// Three of the files fit into the limit by their bound and need most of it.
/// The lists of eight would exceed it.
#[test]
fn sources_that_fit_together_stay_within_the_limit() {
    let _alone = ALONE.lock().unwrap();
    let project = Project::new();
    let text = too_many_fields(FIELDS);
    for sample in 0..8 {
        let path = project.source(&format!("a-{sample}.x"));
        fs::write(path, &text).unwrap();
    }
    let fixture = SourceFixture::new(&text);
    for (columns, format) in [
        (DECLARED, csv(one_column(DataType::F64, Header::Present))),
        (CSV, csv(uniform(DataType::F64))),
    ] {
        let bound = format
            .largest_inspection(&fixture.source, ByteCount::ZERO)
            .unwrap();
        let limit = 3 * bound.get();
        let text = collection(
            &format!("max_bytes = {limit}"),
            &[stream("a", columns, ROWS)],
        );

        let (result, peak) =
            peak_of(|| project.plan_with(&text, workers(8)));

        let error = result.unwrap_err().to_string();
        assert!(
            error.contains("has 524290 fields, expected 1"),
            "{error}"
        );
        let peak = u64::try_from(peak).unwrap();
        assert!(peak <= limit, "{peak} bytes used, {limit} allowed");
    }
}

/// The bound holds for a file that is no table of the declared form, because
/// this is not known before.
#[test]
fn a_record_with_too_many_fields_stays_within_the_bound() {
    let _alone = ALONE.lock().unwrap();
    // A parser can keep copies of the first record, as if it was a header.
    for (place, text) in [
        ("second", too_many_fields(FIELDS)),
        ("first", ",".repeat(FIELDS) + "\n"),
    ] {
        let fixture = SourceFixture::new(text);
        for columns in [DataType::I8, DataType::F64, DataType::String]
            .into_iter()
            .flat_map(|datatype| {
                [
                    one_column(datatype, Header::Present),
                    one_column(datatype, Header::Absent),
                    uniform(datatype),
                ]
            })
        {
            let format = csv(columns);
            let bound = format
                .largest_inspection(&fixture.source, ByteCount::ZERO)
                .unwrap();

            let (result, peak) = peak_of(|| {
                fixture.inspect(&format, StabilityPolicy::ContentHash)
            });

            result.unwrap_err();
            assert!(
                u64::try_from(peak).unwrap() <= bound.get(),
                "{format:?}, {place} record: {peak} bytes used, {bound} expected at most"
            );
        }
    }
}

/// A header tells how many columns there are, but reading it takes time and
/// memory too, so it is only read when that helps and only up to a limit.
#[test]
fn the_start_of_a_file_lowers_the_bound() {
    const ENOUGH: ByteCount = ByteCount::new(u64::MAX);
    let _alone = ALONE.lock().unwrap();
    let format = csv(uniform(DataType::F64));
    let bound = |fixture: &SourceFixture, sufficient| {
        let (bound, peak) = peak_of(|| {
            format.largest_inspection(&fixture.source, sufficient)
        });
        assert!(peak < 1_000_000, "{peak} bytes used");
        bound.unwrap().get()
    };

    let rows =
        SourceFixture::new("c0\n".to_owned() + &"1\n".repeat(FIELDS));
    let length = fs::metadata(&rows.path).unwrap().len();
    assert!(bound(&rows, ByteCount::ZERO) < 40 * length);
    assert!(bound(&rows, ENOUGH) > 500 * length);

    let header = SourceFixture::new(",".repeat(LONG_TEXT));
    let length = fs::metadata(&header.path)
        .unwrap()
        .len();
    assert!(bound(&header, ByteCount::ZERO) > 500 * length);

    fs::remove_file(&header.path).unwrap();
    assert_eq!(bound(&header, ByteCount::ZERO), 0);
}

/// The bound that decides how many files are inspected at the same time.
#[test]
fn the_length_of_a_file_bounds_the_memory_of_its_inspection() {
    let _alone = ALONE.lock().unwrap();
    for Case {
        name,
        format,
        create,
        ..
    } in delimited_cases()
        .into_iter()
        .chain(npy_cases())
    {
        let fixture = create();
        let bound = format
            .largest_inspection(&fixture.source, ByteCount::ZERO)
            .unwrap();

        let (inspected, peak) = peak_of(|| {
            fixture
                .inspect(&format, StabilityPolicy::ContentHash)
                .unwrap()
        });

        drop(inspected);
        assert!(
            u64::try_from(peak).unwrap() <= bound.get(),
            "{name}: {peak} bytes used, {bound} expected at most"
        );
    }
}

#[test]
fn the_planned_size_covers_all_memory_that_loading_takes() {
    let _alone = ALONE.lock().unwrap();
    for Case {
        name,
        format,
        create,
        tightness,
    } in delimited_cases()
        .into_iter()
        .chain(npy_cases())
        .chain(hdf5_cases())
    {
        let fixture = create();
        for policy in
            [StabilityPolicy::Unchecked, StabilityPolicy::ContentHash]
        {
            let planned = fixture
                .inspect(&format, policy)
                .unwrap();
            let estimate =
                usize::try_from(planned.decoded_size().get())
                    .unwrap();

            let (loaded, peak) =
                peak_of(|| format.load(&planned).unwrap());

            drop(loaded);
            assert!(
                peak <= estimate,
                "{name}: {peak} bytes used, {estimate} planned"
            );
            if let Some(percent) = tightness {
                assert!(
                    estimate <= peak / 100 * percent,
                    "{name}: {peak} bytes used, {estimate} planned"
                );
            }
        }
    }
}
