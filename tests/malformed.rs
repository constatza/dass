//! Damaged and unsuitable files of every format, through the real program.
//!
//! The only test of this file starts other processes. They inherit the open
//! files of this one, and with them the locks of the HDF5 library, so no
//! other test may run beside it.

#![cfg(test)]

mod common;

use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::process::Command;

use common::damaged::{hdf5, npy, npy_of, patch};
use common::project::{Project, ROWS, collection, start, stream};
use dass::adapter::{AdapterErrorCategory as Category, SourceFormat};
use dass::document::{Finding, Level, StagingState};
use dass::orchestration::{ExecutionError, Interruption, PlanError};
use hdf5::types::{
    FixedAscii, FloatSize, TypeDescriptor, VarLenUnicode,
};
use ndarray::arr1;
use ndarray_npy::write_npy;

const CONFIG: &str = "dass.toml";
const TWO_FILES: &str = "max_files = 2";
const GOOD: &str = "x-1.x";
const BAD: &str = "x-2.x";
/// Where the output is built, beside its final place.
const STAGING: &str = "out.dass-staging";

const NPY: &str = "\"npy\"";
const HDF5: &str = "{ hdf5 = { dataset = \"/x\" } }";

/// When a fault can be found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    /// By the inspection, so nothing is ever written.
    Planning,
    /// Only by reading all values, which planning does not do.
    Loading,
}

use Found::{Loading, Planning};

/// One file that cannot be collected.
struct Case {
    fault: String,
    /// The format as the configuration declares it.
    format: String,
    /// Writes a file that can be collected.
    good: Box<dyn Fn(&Path)>,
    bad: Box<dyn Fn(&Path)>,
    category: Category,
    code: &'static str,
    found: Found,
}

/// A row of the table of text files: the fault, the bytes, and what is reported.
type TextRow = (&'static str, &'static [u8], Category, &'static str);

/// A row of the tables of NPY files, whose bytes are put together.
type NpyRow = (&'static str, Vec<u8>, Category, &'static str);

/// A row of the table of HDF5 files, which only the library can write.
type Hdf5Row = (&'static str, fn(&Path), Category, &'static str);

fn content(bytes: &[u8]) -> Box<dyn Fn(&Path)> {
    let bytes = bytes.to_vec();
    Box::new(move |path| fs::write(path, &bytes).unwrap())
}

/// Columns `id: i64` and `note: string?` with a header, and `#` for comments.
fn two_columns(format: &str) -> String {
    format!(
        "{{ {format}, header = true, comment = \"#\", columns = [\
         {{ name = \"id\", type = \"i64\" }}, \
         {{ name = \"note\", type = \"string\", nullable = true }}\
         ] }} }}"
    )
}

/// Text files with commas between the values.
const TEXTS: [TextRow; 15] = [
    ("empty", b"", Category::MissingData, "text-empty"),
    (
        "comments only",
        b"# made by a program\n",
        Category::MissingData,
        "text-empty",
    ),
    (
        "no text",
        b"id,note\n1,\xff\n",
        Category::MalformedFile,
        "text-not-utf8",
    ),
    (
        "UTF-16",
        b"\xff\xfei\0d\0\n\0",
        Category::MalformedFile,
        "text-not-utf8",
    ),
    (
        "two byte-order marks",
        b"\xef\xbb\xbf\xef\xbb\xbfid,note\n",
        Category::MalformedFile,
        "text-repeated-byte-order-mark",
    ),
    (
        "blank line",
        b"id,note\n\n1,a\n",
        Category::MalformedFile,
        "text-blank-line",
    ),
    (
        "line ends of an old system",
        b"id,note\r1,a\r",
        Category::MalformedFile,
        "text-lone-carriage-return",
    ),
    (
        "cut off in quotes",
        b"id,note\n1,\"a",
        Category::MalformedFile,
        "text-quoting",
    ),
    (
        "text after the closing quote",
        b"id,note\n1,\"a\"b\n",
        Category::MalformedFile,
        "text-quoting",
    ),
    (
        "another header",
        b"id,Note\n1,a\n",
        Category::ShapeMismatch,
        "text-header-name",
    ),
    (
        "one column too many",
        b"id,note,x\n1,a,2\n",
        Category::ShapeMismatch,
        "text-header-length",
    ),
    (
        "cut off in a record",
        b"id,note\n1,a\n2",
        Category::MalformedFile,
        "text-field-count",
    ),
    (
        "word instead of a number",
        b"id,note\none,a\n",
        Category::DatatypeMismatch,
        "text-value-invalid",
    ),
    (
        "too large a number",
        b"id,note\n9223372036854775808,a\n",
        Category::DatatypeMismatch,
        "text-value-out-of-range",
    ),
    (
        "missing number",
        b"id,note\n,a\n",
        Category::MissingData,
        "text-value-missing",
    ),
];

/// The same text files as CSV and with tabs instead of commas as TXT.
fn delimited() -> Vec<Case> {
    let formats = [
        ("csv = { delimiter = \",\"", b','),
        ("txt = { delimiter = \"\\t\"", b'\t'),
    ];
    formats
        .iter()
        .flat_map(|(format, delimiter)| {
            let written = |bytes: &[u8]| {
                let bytes: Vec<_> = bytes
                    .iter()
                    .map(|byte| match byte {
                        b',' => *delimiter,
                        other => *other,
                    })
                    .collect();
                content(&bytes)
            };
            TEXTS
                .iter()
                .map(move |(fault, bytes, category, code)| Case {
                    fault: (*fault).to_owned(),
                    format: two_columns(format),
                    good: written(b"id,note\n1,a\n"),
                    bad: written(bytes),
                    category: *category,
                    code,
                    found: Planning,
                })
        })
        .collect()
}

/// Names that the header has to supply, because none are declared.
fn names_from_a_header() -> Vec<Case> {
    let case = |fault: &str, select, bytes, category, code| Case {
        fault: fault.to_owned(),
        format: format!(
            "{{ csv = {{ header = true, select = [\"{select}\"], every_column = {{ type = \"i64\" }} }} }}"
        ),
        good: content(b"a,b\n1,2\n"),
        bad: content(bytes),
        category,
        code,
        found: Planning,
    };
    vec![
        case(
            "repeated name",
            "a",
            b"a,a\n1,2\n",
            Category::MalformedFile,
            "text-header-repeated-name",
        ),
        case(
            "selected column is missing",
            "b",
            b"a,c\n1,2\n",
            Category::MissingData,
            "text-column-unknown",
        ),
    ]
}

/// An array with these two numbers can be collected.
fn two_numbers() -> Vec<u8> {
    [1.5_f64, 2.5]
        .map(f64::to_le_bytes)
        .concat()
}

/// NPY files whose header cannot be read.
fn npy_headers() -> Vec<NpyRow> {
    let values = two_numbers();
    let complete = npy_of("'<f8'", "(2,)", &values);
    let mut version = complete.clone();
    // It stands behind the six bytes that every such file starts with.
    *version.get_mut(6).unwrap() = 9;
    let nested = format!("{}1{}", "[".repeat(40), "]".repeat(40));
    let malformed = Category::MalformedFile;
    let unsupported = Category::UnsupportedFeature;
    vec![
        ("empty", Vec::new(), malformed, "npy-header"),
        ("text", b"id,note\n1,a\n".to_vec(), malformed, "npy-header"),
        (
            "cut off in the header",
            complete.get(..20).unwrap().to_vec(),
            malformed,
            "npy-header",
        ),
        ("version of the future", version, malformed, "npy-header"),
        (
            "no shape",
            npy("{'descr': '<f8'}\n", &[]),
            malformed,
            "npy-header",
        ),
        (
            "negative length",
            npy_of("'<f8'", "(-1,)", &[]),
            malformed,
            "npy-header",
        ),
        (
            "header of 4 GiB",
            b"\x93NUMPY\x02\x00\xff\xff\xff\xff{}".to_vec(),
            unsupported,
            "npy-header-too-long",
        ),
        (
            "nested header",
            npy_of(&nested, "(2,)", &values),
            unsupported,
            "npy-header-too-nested",
        ),
    ]
}

/// NPY files with another number of values than their header says.
fn npy_lengths() -> Vec<NpyRow> {
    let values = two_numbers();
    let complete = npy_of("'<f8'", "(2,)", &values);
    let (_, cut_off) = complete.split_last().unwrap();
    let huge = "(4294967296, 4294967296, 4294967296)";
    let malformed = Category::MalformedFile;
    vec![
        (
            "cut off in the values",
            cut_off.to_vec(),
            malformed,
            "npy-length",
        ),
        (
            "surplus bytes",
            [complete.as_slice(), b"\n"].concat(),
            malformed,
            "npy-length",
        ),
        (
            "8 TiB of values that are not there",
            npy_of("'<f8'", "(1099511627776,)", &values),
            malformed,
            "npy-length",
        ),
        (
            "more elements than can be counted",
            npy_of("'<f8'", huge, &[]),
            Category::MemoryPolicyViolation,
            "source-dimensions",
        ),
    ]
}

/// NPY files of types that no collection has.
fn npy_types() -> Vec<NpyRow> {
    let values = two_numbers();
    [
        ("texts", npy_of("'<U1'", "(1,)", b"a\0\0\0")),
        ("Python objects", npy_of("'|O'", "(1,)", b"\x80\x03N.")),
        ("half floats", npy_of("'<f2'", "(2,)", &[0; 4])),
        ("complex numbers", npy_of("'<c16'", "(1,)", &values)),
        ("named fields", npy_of("[('a', '<f8')]", "(2,)", &values)),
    ]
    .into_iter()
    .map(|(fault, bytes)| {
        (
            fault,
            bytes,
            Category::UnsupportedFeature,
            "npy-type-unsupported",
        )
    })
    .collect()
}

fn npy_files() -> Vec<Case> {
    let boolean = Case {
        fault: "number that is no boolean".to_owned(),
        format: NPY.to_owned(),
        good: Box::new(|path| {
            write_npy(path, &arr1(&[true, false])).unwrap();
        }),
        bad: content(&npy_of("'|b1'", "(2,)", &[1, 2])),
        category: Category::MalformedFile,
        code: "npy-element-invalid",
        found: Loading,
    };
    [npy_headers(), npy_lengths(), npy_types()]
        .into_iter()
        .flatten()
        .map(|(fault, bytes, category, code)| Case {
            fault: fault.to_owned(),
            format: NPY.to_owned(),
            good: Box::new(|path| {
                write_npy(path, &arr1(&[1.5, 2.5])).unwrap();
            }),
            bad: content(&bytes),
            category,
            code,
            found: Planning,
        })
        .chain([boolean])
        .collect()
}

/// Create an HDF5 file whose `/x` has this type and no values.
fn unwritten(path: &Path, datatype: &TypeDescriptor) {
    hdf5(path, |file| {
        file.new_dataset_builder()
            .empty_as(datatype)
            .shape([2])
            .create("x")
            .map(drop)
    });
}

fn floats(path: &Path) {
    hdf5(path, |file| {
        file.new_dataset_builder()
            .with_data(&arr1(&[1.5, 2.5]))
            .create("x")
            .map(drop)
    });
}

/// Files of the HDF5 library, some of which were changed afterwards.
const HDF5_FILES: [Hdf5Row; 16] = [
    (
        "empty",
        |path| fs::write(path, "").unwrap(),
        Category::MalformedFile,
        "hdf5-not-opened",
    ),
    (
        "text",
        |path| fs::write(path, "id,note\n1,a\n").unwrap(),
        Category::MalformedFile,
        "hdf5-not-opened",
    ),
    (
        "cut off in the values",
        |path| {
            floats(path);
            let bytes = fs::read(path).unwrap();
            let (_, cut_off) = bytes.split_last().unwrap();
            fs::write(path, cut_off).unwrap();
        },
        Category::MalformedFile,
        "hdf5-not-opened",
    ),
    (
        "no such dataset",
        |path| hdf5(path, |_| Ok(())),
        Category::MissingData,
        "hdf5-dataset-missing",
    ),
    (
        "group instead of a dataset",
        |path| {
            hdf5(path, |file| file.create_group("x").map(drop));
        },
        Category::InvalidConfiguration,
        "hdf5-not-a-dataset",
    ),
    (
        "link to nothing",
        |path| {
            hdf5(path, |file| file.link_soft("/nowhere", "x"));
        },
        Category::MalformedFile,
        "hdf5-library",
    ),
    (
        "link into another file",
        |path| {
            hdf5(path, |file| file.link_external("x-1.x", "/x", "x"));
        },
        Category::UnsupportedFeature,
        "hdf5-stored-elsewhere",
    ),
    (
        "values in another file",
        |path| {
            hdf5(path, |file| {
                file.new_dataset::<f64>()
                    .shape([2])
                    .external("values.bin", 0, 16)
                    .create("x")
                    .map(drop)
            });
        },
        Category::UnsupportedFeature,
        "hdf5-stored-elsewhere",
    ),
    (
        "virtual dataset",
        |path| {
            hdf5(path, |file| {
                file.new_dataset::<f64>()
                    .shape([2])
                    .virtual_map("x-1.x", "x", [2], .., [2], ..)
                    .create("x")
                    .map(drop)
            });
        },
        Category::UnsupportedFeature,
        "hdf5-stored-elsewhere",
    ),
    (
        "no value at all",
        |path| {
            hdf5(path, |file| {
                file.new_dataset::<f64>()
                    .shape(hdf5::Extents::Null)
                    .create("x")
                    .map(drop)
            });
        },
        Category::UnsupportedFeature,
        "hdf5-null-dataspace",
    ),
    (
        "declared but never written",
        |path| {
            unwritten(path, &TypeDescriptor::Float(FloatSize::U8));
        },
        Category::MissingData,
        "hdf5-never-written",
    ),
    (
        "partly written",
        |path| {
            hdf5(path, |file| {
                file.new_dataset::<f64>()
                    .shape([4])
                    .chunk([2])
                    .create("x")?
                    .write_slice(&arr1(&[1.5, 2.5]), 0..2)
            });
        },
        Category::MissingData,
        "hdf5-partly-written",
    ),
    (
        "filter that is not there",
        |path| {
            hdf5(path, |file| {
                file.new_dataset_builder()
                    .with_data(&arr1(&[1.5, 2.5]))
                    .chunk([2])
                    .deflate(4)
                    .create("x")
                    .map(drop)
            });
            // The number of the filter, the length of its name, flags,
            // the number of its parameters and its name.
            patch(
                path,
                b"\x01\0\x08\0\x01\0\x01\0deflate\0",
                b"\x0f\x7d\x08\0\x01\0\x01\0",
            );
        },
        Category::UnsupportedFeature,
        "hdf5-filter-unavailable",
    ),
    (
        "arrays as elements",
        |path| {
            let number = TypeDescriptor::Float(FloatSize::U8);
            let array =
                TypeDescriptor::FixedArray(Box::new(number), 3);
            unwritten(path, &array);
        },
        Category::UnsupportedFeature,
        "hdf5-type-unsupported",
    ),
    (
        "more elements than can be counted",
        |path| {
            let bytes = |dimensions: [u64; 3]| {
                dimensions
                    .map(u64::to_le_bytes)
                    .concat()
                    .repeat(2)
            };
            hdf5(path, |file| {
                file.new_dataset::<f64>()
                    .shape([54321, 12345, 0])
                    .create("x")
                    .map(drop)
            });
            patch(
                path,
                &bytes([54321, 12345, 0]),
                &bytes([1 << 32, 1 << 32, 0]),
            );
        },
        Category::MemoryPolicyViolation,
        "source-dimensions",
    ),
    (
        "missing text",
        |path| {
            hdf5(path, |file| {
                file.new_dataset::<VarLenUnicode>()
                    .shape([2])
                    .chunk([2])
                    .create("x")?
                    .write_slice(
                        &arr1(&[""
                            .parse::<VarLenUnicode>()
                            .unwrap()]),
                        0..1,
                    )
            });
        },
        Category::MissingData,
        "hdf5-text-missing",
    ),
];

fn hdf5_files() -> Vec<Case> {
    HDF5_FILES
        .into_iter()
        .map(|(fault, bad, category, code)| Case {
            fault: fault.to_owned(),
            format: HDF5.to_owned(),
            good: Box::new(floats),
            bad: Box::new(bad),
            category,
            code,
            found: Planning,
        })
        .collect()
}

/// Values whose bytes `old` are `new` in the bad file.
fn hdf5_values() -> Vec<Case> {
    fn case<T: hdf5::H5Type + Clone + 'static>(
        fault: &str,
        values: &[T],
        [old, new]: [&'static [u8]; 2],
        code: &'static str,
        found: Found,
    ) -> Case {
        let values = arr1(values);
        let good = move |path: &Path| {
            hdf5(path, |file| {
                file.new_dataset_builder()
                    .with_data(&values)
                    .create("x")
                    .map(drop)
            });
        };
        Case {
            fault: fault.to_owned(),
            format: HDF5.to_owned(),
            good: Box::new(good.clone()),
            bad: Box::new(move |path| {
                good(path);
                patch(path, old, new);
            }),
            category: Category::MalformedFile,
            code,
            found,
        }
    }

    let words = [b"some words".as_slice(), b"some\xffword"];
    vec![
        case(
            "number that is no boolean",
            &[
                true, false, true, true, false, false, true, false,
                true,
            ],
            [b"\x01\0\x01\x01\0\0\x01\0\x01", b"\x01\0\x02"],
            "hdf5-boolean-invalid",
            Loading,
        ),
        case(
            "text that is no UTF-8",
            &[FixedAscii::<10>::from_ascii("some words").unwrap()],
            words,
            "hdf5-not-utf8",
            Loading,
        ),
        case(
            "text of any length that is no UTF-8",
            &["some words"
                .parse::<VarLenUnicode>()
                .unwrap()],
            words,
            "hdf5-not-utf8",
            Planning,
        ),
        case(
            "text with a null character",
            &[FixedAscii::<5>::from_ascii("aXb").unwrap()],
            [b"aXb", b"a\0b"],
            "hdf5-null-character",
            Loading,
        ),
    ]
}

/// Collect with the program, and return the only thing that it reports.
fn reported(project: &Project, code: i32) -> Finding {
    let output = Command::new(env!("CARGO_BIN_EXE_dass"))
        .args(["collect", "--format", "json", CONFIG])
        .current_dir(project.root())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let text = String::from_utf8(output.stderr).unwrap();
    let mut lines = text.lines();
    let finding = serde_json::from_str(lines.next().unwrap());
    assert_eq!(lines.next(), None);
    finding.unwrap()
}

/// Return the category of the failure, which only the library tells.
fn category(project: &Project, text: &str, found: Found) -> Category {
    match (found, project.plan(text)) {
        (Planning, Err(error)) => {
            match *error.downcast::<PlanError>().unwrap() {
                PlanError::Sources { unreadable, .. } => {
                    unreadable.first().cause().category()
                }
                PlanError::Rules(rules) => panic!("{rules:?}"),
            }
        }
        (Loading, Ok(planned)) => {
            match start(&planned, SourceFormat::load) {
                Err(ExecutionError::Unfinished {
                    cause: Interruption::Load(error),
                    ..
                }) => error.cause().category(),
                other => panic!("{other:?}"),
            }
        }
        (Planning | Loading, other) => {
            panic!("{found:?} instead of {:?}", other.is_ok())
        }
    }
}

/// Return the documented exit code for a file of this category.
fn exit_code(category: Category) -> i32 {
    match category {
        Category::InvalidConfiguration => 2,
        Category::UnsupportedFeature
        | Category::MalformedFile
        | Category::MissingData
        | Category::DatatypeMismatch
        | Category::ShapeMismatch
        | Category::MemoryPolicyViolation => 1,
        Category::InputOutput => 3,
    }
}

/// Collect a good file and a bad one, and check all that is said and left.
fn check(case: &Case) {
    let project = Project::new();
    (case.good)(&project.source(GOOD));
    (case.bad)(&project.source(BAD));
    let text =
        collection(TWO_FILES, &[stream("x", &case.format, ROWS)]);
    fs::write(project.root().join(CONFIG), &text).unwrap();

    let finding = reported(&project, exit_code(case.category));

    assert_eq!(finding.code, case.code, "{finding}");
    assert_eq!(finding.severity, Level::Error);
    let paths: Vec<_> = finding
        .paths
        .iter()
        .map(|location| location.path.as_str())
        .collect();
    assert_eq!(paths, [BAD]);
    // No part of a file may flood the message.
    assert!(finding.message.len() < 1000, "{finding}");
    match case.found {
        Planning => {
            assert_eq!(finding.staging, None);
            project.assert_only_sources_and(&[CONFIG]);
        }
        Loading => {
            let staging = finding.staging.unwrap();
            assert_eq!(staging.state, StagingState::Unfinished);
            project.assert_only_sources_and(&[CONFIG, STAGING]);
            fs::remove_dir_all(project.root().join(STAGING)).unwrap();
        }
    }
    assert_eq!(category(&project, &text, case.found), case.category);
}

#[test]
fn every_unusable_file_is_refused_by_name_and_leaves_no_collection() {
    let cases = [
        delimited(),
        names_from_a_header(),
        npy_files(),
        hdf5_files(),
        hdf5_values(),
    ];
    // The message of each failure does not say which file it is about.
    let failed: Vec<_> = cases
        .iter()
        .flatten()
        .filter(|case| {
            panic::catch_unwind(AssertUnwindSafe(|| check(case)))
                .is_err()
        })
        .map(|case| (&case.fault, &case.format))
        .collect();
    assert_eq!(failed, []);
}
