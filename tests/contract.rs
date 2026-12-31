//! What every input format has in common, whatever its files look like.

#![cfg(test)]

mod common;

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::Path;
use std::time::Duration;

use common::SourceFixture;
use dass::adapter::{
    AdapterError, AdapterErrorCategory, DelimitedOptions,
    DelimitedSpec, Delimiter, FileColumns, Header, Selection,
    SourceDatasetPath, SourceFormat,
};
use dass::document::Finding;
use dass::domain::count::ByteCount;
use dass::domain::datatype::DataType;
use dass::domain::diagnostic::{
    Diagnostic, DiagnosticCause, Severity,
};
use dass::domain::payload::{Column, Nullability, TableSchema};
use dass::domain::stability::StabilityPolicy;
use dass::payload::LoadedPayload;
use ndarray::arr1;
use ndarray_npy::write_npy;
use nonempty::nonempty;

const POLICIES: [StabilityPolicy; 3] = [
    StabilityPolicy::Unchecked,
    StabilityPolicy::Metadata,
    StabilityPolicy::ContentHash,
];

const VALUES: [i64; 3] = [1, 2, 3];

/// Other values, but as many bytes in every format.
const OTHER_VALUES: [i64; 3] = [1, 2, 4];

/// An input format and a program that writes it.
struct Subject {
    name: &'static str,
    format: SourceFormat,
    write: fn(&Path, &[i64]),
}

impl Subject {
    /// A file with [`VALUES`].
    fn fixture(&self) -> SourceFixture {
        SourceFixture::written(|path| (self.write)(path, &VALUES))
    }
}

/// One column `x: i64` with a header.
fn spec(delimiter: Delimiter) -> DelimitedSpec {
    DelimitedSpec::try_new(DelimitedOptions {
        delimiter,
        comment: None,
        columns: FileColumns::Declared {
            schema: TableSchema::try_new(nonempty![Column {
                name: "x".to_owned(),
                datatype: DataType::I64,
                nullability: Nullability::Required,
            }])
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

fn hdf5(dataset: &str) -> SourceFormat {
    SourceFormat::Hdf5(SourceDatasetPath::try_new(dataset).unwrap())
}

fn write_text(path: &Path, values: &[i64]) {
    let lines: Vec<_> = values
        .iter()
        .map(ToString::to_string)
        .collect();
    fs::write(path, format!("x\n{}\n", lines.join("\n"))).unwrap();
}

fn write_array(path: &Path, values: &[i64]) {
    write_npy(path, &arr1(values)).unwrap();
}

/// Write the dataset `/group/x`.
fn write_dataset(path: &Path, values: &[i64]) {
    hdf5::File::create(path)
        .and_then(|file| {
            file.create_group("group")?
                .new_dataset_builder()
                .with_data(&arr1(values))
                .create("x")
        })
        .unwrap();
}

fn subjects() -> [Subject; 4] {
    let tab = Delimiter::try_new('\t').unwrap();
    [
        Subject {
            name: "CSV",
            format: csv(),
            write: write_text,
        },
        Subject {
            name: "TXT",
            format: SourceFormat::Txt(spec(tab)),
            write: write_text,
        },
        Subject {
            name: "NPY",
            format: SourceFormat::Npy,
            write: write_array,
        },
        Subject {
            name: "HDF5",
            format: hdf5("/group/x"),
            write: write_dataset,
        },
    ]
}

/// Return the only column or the array.
fn values(payload: &LoadedPayload) -> Vec<i64> {
    match payload {
        LoadedPayload::Table(table) => table.frame().columns()[0]
            .i64()
            .unwrap()
            .into_no_null_iter()
            .collect(),
        LoadedPayload::Array(dass::payload::LoadedArray::I64(
            array,
        )) => array.view().iter().copied().collect(),
        LoadedPayload::Array(array) => panic!("{array:?}"),
    }
}

/// Require that the message leads to the file.
fn assert_located(error: &Diagnostic<AdapterError>) {
    let text = error.to_string();
    for part in ["x1.csv", "stream \"x\"", "sample=1"] {
        assert!(text.contains(part), "{part} not in {text}");
    }
    assert_eq!(error.severity(), Severity::Error);
    assert_eq!(error.code(), error.cause().code());
}

#[test]
fn loading_gives_what_was_announced_as_often_as_wanted() {
    for subject in subjects() {
        for policy in POLICIES {
            let fixture = subject.fixture();
            let planned = fixture
                .inspect(&subject.format, policy)
                .unwrap();
            assert_eq!(planned.fingerprint().policy(), policy);

            for _ in 0..2 {
                let loaded = subject.format.load(&planned).unwrap();

                assert_eq!(loaded.describe(), *planned.payload());
                assert_eq!(
                    values(&loaded),
                    VALUES,
                    "{} {policy}",
                    subject.name
                );
            }
            // Nothing but the file decides the result.
            assert_eq!(
                fixture
                    .inspect(&subject.format, policy)
                    .unwrap(),
                planned
            );
        }
    }
}

#[test]
fn an_oversized_source_is_refused_before_it_is_loaded() {
    for subject in subjects() {
        let fixture = subject.fixture();
        let size = fixture
            .inspect(&subject.format, StabilityPolicy::Unchecked)
            .unwrap()
            .decoded_size();
        let inspect = |limit| {
            subject.format.inspect(
                &fixture.source,
                StabilityPolicy::Unchecked,
                Some(limit),
            )
        };

        inspect(size).unwrap();
        let below = ByteCount::new(size.get() - 1);
        let error = inspect(below).unwrap_err();

        assert_located(&error);
        assert_eq!(
            error.cause().category(),
            AdapterErrorCategory::MemoryPolicyViolation,
            "{}",
            subject.name
        );
    }
}

#[test]
fn a_changed_file_is_noticed_as_the_policy_promises() {
    for subject in subjects() {
        for policy in POLICIES {
            let fixture = subject.fixture();
            let before = fs::metadata(&fixture.path).unwrap();
            let time = before.modified().unwrap();
            let planned = fixture
                .inspect(&subject.format, policy)
                .unwrap();

            (subject.write)(&fixture.path, &OTHER_VALUES);
            // The content hash must not depend on the time, and the other
            // policy not on the resolution of the clock.
            let time = match policy {
                StabilityPolicy::Metadata => {
                    time + Duration::from_secs(1)
                }
                StabilityPolicy::Unchecked
                | StabilityPolicy::ContentHash => time,
            };
            File::options()
                .write(true)
                .open(&fixture.path)
                .and_then(|file| file.set_modified(time))
                .unwrap();
            let after = fs::metadata(&fixture.path).unwrap();
            assert_eq!(before.len(), after.len());
            let result = subject.format.load(&planned);

            if policy == StabilityPolicy::Unchecked {
                assert_eq!(values(&result.unwrap()), OTHER_VALUES);
            } else {
                let error = result.unwrap_err();
                assert_located(&error);
                assert_eq!(
                    error.code(),
                    "source-changed",
                    "{} {policy}",
                    subject.name
                );
            }
        }
    }
}

/// The limit of the default policy: such a file looks unchanged. The hash
/// finds it, and the error tells where it is and what both states are.
#[test]
fn only_the_hash_finds_other_content_of_the_same_size_and_time() {
    for subject in subjects() {
        for policy in POLICIES {
            let fixture = subject.fixture();
            let time = fs::metadata(&fixture.path)
                .and_then(|before| before.modified())
                .unwrap();
            let planned = fixture
                .inspect(&subject.format, policy)
                .unwrap();
            (subject.write)(&fixture.path, &OTHER_VALUES);
            File::options()
                .write(true)
                .open(&fixture.path)
                .and_then(|file| file.set_modified(time))
                .unwrap();
            let now = fixture
                .inspect(&subject.format, policy)
                .unwrap();

            let result = subject.format.load(&planned);

            if policy == StabilityPolicy::ContentHash {
                let finding = Finding::of(&result.unwrap_err());
                assert_eq!(finding.code, "source-changed");
                assert_eq!(finding.paths.len(), 1);
                assert_eq!(
                    [finding.expected, finding.observed],
                    [&planned, &now].map(|source| Some(
                        source.fingerprint().to_string()
                    ))
                );
            } else {
                assert_eq!(values(&result.unwrap()), OTHER_VALUES);
            }
        }
    }
}

#[test]
fn a_file_of_another_shape_is_noticed_without_a_policy() {
    for subject in subjects() {
        let fixture = subject.fixture();
        let planned = fixture
            .inspect(&subject.format, StabilityPolicy::Unchecked)
            .unwrap();

        (subject.write)(&fixture.path, &VALUES[..2]);
        let error = subject
            .format
            .load(&planned)
            .unwrap_err();

        assert_located(&error);
        assert_eq!(error.code(), "source-not-as-planned");
    }
}

#[test]
fn a_file_that_vanished_is_an_input_error() {
    for subject in subjects() {
        for policy in POLICIES {
            let fixture = subject.fixture();
            let planned = fixture
                .inspect(&subject.format, policy)
                .unwrap();
            fs::remove_file(&fixture.path).unwrap();

            for error in [
                fixture
                    .inspect(&subject.format, policy)
                    .unwrap_err(),
                subject
                    .format
                    .load(&planned)
                    .unwrap_err(),
            ] {
                assert_located(&error);
                assert_eq!(
                    error.cause().category(),
                    AdapterErrorCategory::InputOutput
                );
            }
        }
    }
}

/// Text has no such promise: a file that ends after a whole record looks
/// complete.
#[test]
fn an_array_file_is_refused_wherever_it_was_cut_off() {
    let [_, _, npy, hdf5] = subjects();
    for subject in [npy, hdf5] {
        let fixture = subject.fixture();
        let complete = fs::read(&fixture.path).unwrap();
        for length in (0..complete.len()).rev() {
            File::options()
                .write(true)
                .open(&fixture.path)
                .and_then(|file| {
                    file.set_len(length.try_into().unwrap())
                })
                .unwrap();

            let error = fixture
                .inspect(&subject.format, StabilityPolicy::Unchecked)
                .unwrap_err();

            assert_eq!(
                error.cause().category(),
                AdapterErrorCategory::MalformedFile,
                "{length} bytes: {error}"
            );
        }
    }
}
