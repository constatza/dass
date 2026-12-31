mod damage;
mod provenance;

use std::collections::BTreeMap;
use std::thread;
use std::time::Duration;

use dass_domain::count::ElementCount;
use dass_domain::datatype::DataType;
use dass_domain::payload::{
    Column, Nullability, Payload, TableSchema,
};
use hdf5::File;
use hdf5::types::VarLenUnicode;
use ndarray::ArrayD;
use nonempty::NonEmpty;
use polars::df;
use polars::prelude::DataFrame;
use serde_json::Value;
use tempfile::TempDir;

use super::*;
use crate::output::destination::{DestinationError, OutputPaths};
use crate::output::error::PublishError;
use crate::output::inventory::Mismatch;
use crate::output::schedule::ContributionError;
use crate::output::test_support::{
    DEFLATE, Synthetic, array_stream, compressed, noted, numbers,
    placements, rows, run_facts, stacked_stream, table_stream,
    with_companion,
};
use crate::payload::{LoadedArray, LoadedTable};

/// A directory with room for one output.
struct Place(TempDir);

impl Place {
    fn new() -> Self {
        Self(TempDir::new().unwrap())
    }

    fn path(&self) -> PathBuf {
        self.0.path().join("out")
    }

    fn staging(&self) -> PathBuf {
        self.0.path().join("out.dass-staging")
    }

    fn start<'p>(
        &self,
        plan: &'p ValidatedPlan,
    ) -> Result<OutputInProgress<'p>, WriteError> {
        OutputInProgress::create(plan, self.examine()?, run_facts())
            .map_err(|error| match error {
                CreateError::Refused(cause)
                | CreateError::Interrupted { cause, .. } => cause,
                CreateError::NotWithdrawn { cause, .. } => {
                    cause.into()
                }
            })
    }

    fn examine(&self) -> Result<Destination, DestinationError> {
        let paths = OutputPaths::try_new(&self.path()).unwrap();
        Destination::try_new(paths)
    }

    /// Start the output of `plan` and write all its sources.
    fn written<'p>(
        &self,
        plan: &'p ValidatedPlan,
    ) -> OutputInProgress<'p> {
        placements(plan).into_iter().fold(
            self.start(plan).unwrap(),
            |output, placement| {
                output
                    .write(placement, content(placement))
                    .unwrap()
            },
        )
    }

    fn publish(&self, plan: &ValidatedPlan) -> Complete {
        self.written(plan)
            .verify()
            .unwrap()
            .publish()
            .unwrap()
    }
}

/// Values of the planned shape and type, none of which is zero. Sources of
/// different records have different ones.
fn content(placement: &Placement) -> LoadedPayload {
    let length = |count: u64| usize::try_from(count).unwrap();
    let first = placement
        .record()
        .index()
        .strict_mul(100)
        .strict_add(1);
    match placement.source().payload() {
        Payload::Array { shape, datatype } => {
            let shape: Vec<_> = shape
                .dimensions()
                .iter()
                .copied()
                .map(length)
                .collect();
            let numbers = (first..)
                .take(shape.iter().product())
                .collect::<Vec<_>>();
            let numbers =
                ArrayD::from_shape_vec(shape, numbers).unwrap();
            LoadedPayload::Array(if *datatype == DataType::Bool {
                LoadedArray::Bool(
                    numbers
                        .mapv(|number| number % 100 == first / 100)
                        .into(),
                )
            } else if *datatype == DataType::String {
                LoadedArray::String(
                    numbers
                        .mapv(|number| number.to_string())
                        .into(),
                )
            } else {
                LoadedArray::F64(
                    numbers
                        .mapv(|number| {
                            f64::from(u32::try_from(number).unwrap())
                        })
                        .into(),
                )
            })
        }
        Payload::Table { rows: count, .. } => {
            let count = length(ElementCount::get(*count));
            let rows: Vec<_> = (first..first.strict_add(count))
                .map(|number| {
                    let number = u32::try_from(number).unwrap();
                    let note =
                        (!number.is_multiple_of(3)).then_some("note");
                    (f64::from(number), note)
                })
                .collect();
            LoadedPayload::Table(noted(&rows))
        }
    }
}

/// Two arrays with two tables between them.
fn mixed() -> ValidatedPlan {
    Synthetic::new([
        compressed(with_companion(array_stream("a")), DEFLATE),
        with_companion(table_stream("t")),
        compressed(stacked_stream("v"), DEFLATE),
        table_stream("u"),
    ])
    .array("a", 1, &[3, 2])
    .array("a", 2, &[2, 2])
    .table("t", 1, 4)
    .table("t", 2, 1)
    .array("v", 1, &[2])
    .array("v", 2, &[2])
    .table("u", 1, 0)
    .table("u", 2, 0)
    .plan()
}

/// The bytes of all files below `directory`.
fn files(directory: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut directories = vec![directory.to_owned()];
    while let Some(next) = directories.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else {
                let name = path
                    .strip_prefix(directory)
                    .unwrap()
                    .to_owned();
                files.insert(name, fs::read(&path).unwrap());
            }
        }
    }
    files
}

fn names(directory: &Path) -> Vec<String> {
    files(directory)
        .into_keys()
        .map(|path| {
            path.to_str()
                .unwrap()
                .replace('\\', "/")
        })
        .collect()
}

fn mismatches(result: Result<Verified, WriteError>) -> Vec<Mismatch> {
    match result {
        Err(WriteError::Verification(mismatches)) => {
            (*mismatches).into()
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_published_collection_has_all_its_files_and_nothing_else() {
    let arrays = Synthetic::new([array_stream("a")])
        .array("a", 1, &[3])
        .plan();
    let tables = Synthetic::new([table_stream("t")])
        .table("t", 1, 3)
        .plan();
    let all = [
        "arrays.h5",
        "collection.json",
        "index/provenance.parquet",
        "tables/t.parquet",
        "tables/t.tags.parquet",
        "tables/u.parquet",
    ];
    for (plan, expected) in [
        (mixed(), all.to_vec()),
        (arrays, all[..3].to_vec()),
        (tables, all[1..4].to_vec()),
    ] {
        let place = Place::new();

        let complete = place.publish(&plan);

        assert_eq!(complete.path(), place.path());
        assert_eq!(names(complete.path()), expected);
        assert!(!place.staging().exists());
    }
}

#[test]
fn both_descriptions_say_that_the_collection_is_complete() {
    let place = Place::new();

    place.publish(&mixed());

    let text =
        fs::read(place.path().join("collection.json")).unwrap();
    let record: Value = serde_json::from_slice(&text).unwrap();
    let file = File::open(place.path().join("arrays.h5")).unwrap();
    let meta = file.group("/meta").unwrap();
    let mut entries = meta.member_names().unwrap();
    let mut expected: Vec<_> = record
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    entries.sort();
    expected.sort();
    assert_eq!(entries, expected);
    assert_eq!(record["completion_state"], "complete");
    for entry in entries {
        let dataset = meta.dataset(&entry).unwrap();
        let found = match &record[&entry] {
            Value::Number(_) => {
                Value::from(dataset.read_scalar::<u64>().unwrap())
            }
            Value::String(_) => Value::from(
                dataset
                    .read_scalar::<VarLenUnicode>()
                    .unwrap()
                    .as_str(),
            ),
            Value::Null
            | Value::Bool(_)
            | Value::Array(_)
            | Value::Object(_) => serde_json::from_str(
                &dataset
                    .read_scalar::<VarLenUnicode>()
                    .unwrap(),
            )
            .unwrap(),
        };
        assert_eq!(found, record[&entry], "{entry}");
    }
}

/// The pause is longer than the resolution of the times that the library
/// could store in the files.
#[test]
fn equal_runs_make_equal_files() {
    let (first, second) = (Place::new(), Place::new());
    let plan = mixed();

    first.publish(&plan);
    thread::sleep(Duration::from_millis(1100));
    second.publish(&plan);

    let second = files(&second.path());
    for (name, content) in files(&first.path()) {
        let differing = content
            .iter()
            .zip(&second[&name])
            .position(|(a, b)| a != b);
        assert_eq!(differing, None, "{name:?}");
        assert_eq!(content.len(), second[&name].len());
    }
}

#[test]
fn nothing_is_at_the_destination_before_publication() {
    let place = Place::new();
    let plan = mixed();

    let output = place.written(&plan);
    assert!(!place.path().exists());
    let verified = output.verify().unwrap();
    assert!(!place.path().exists());
    let text =
        fs::read_to_string(place.staging().join("collection.json"))
            .unwrap();
    assert!(text.contains(r#""completion_state": "writing""#));
    verified.publish().unwrap();
    assert!(place.path().exists());
}

#[test]
fn a_missing_source_prevents_verification() {
    let place = Place::new();
    let plan = mixed();
    let first = placements(&plan)[0];

    let output = place
        .start(&plan)
        .unwrap()
        .write(first, content(first))
        .unwrap();

    assert!(matches!(
        output.verify(),
        Err(WriteError::Contribution(ContributionError::Missing {
            count: 7,
            ..
        }))
    ));
    assert!(!place.path().exists());
}

#[test]
fn a_failed_write_ends_the_output() {
    let place = Place::new();
    let plan = mixed();
    let first = placements(&plan)[0];

    let error = place
        .start(&plan)
        .unwrap()
        .write(first, numbers(&[1]))
        .unwrap_err();

    assert!(matches!(
        error,
        WriteError::Contribution(
            ContributionError::NotAsPlanned { .. }
        )
    ));
    assert!(!place.path().exists());
    // The rest tells the next run what happened.
    assert!(matches!(
        place.start(&plan),
        Err(WriteError::Destination(
            DestinationError::Unfinished { .. }
        ))
    ));
}

#[test]
fn a_table_with_other_columns_is_refused() {
    let plan = Synthetic::new([table_stream("t")])
        .table("t", 1, 1)
        .plan();
    let placement = placements(&plan)[0];
    let none = None::<&str>;
    let refused = |frame: DataFrame| {
        let columns = TableSchema::try_new(
            NonEmpty::collect(frame.columns().iter().map(|column| {
                let text = column.dtype().is_string();
                Column {
                    name: column.name().to_string(),
                    datatype: if text {
                        DataType::String
                    } else {
                        DataType::F64
                    },
                    nullability: if text {
                        Nullability::Nullable
                    } else {
                        Nullability::Required
                    },
                }
            }))
            .unwrap(),
        )
        .unwrap();
        LoadedPayload::Table(
            LoadedTable::try_new(columns, frame).unwrap(),
        )
    };
    for frame in [
        df!("note" => [none], "x" => [0.5]),
        df!("y" => [0.5], "note" => [none]),
        df!("x" => [0.5]),
    ] {
        let place = Place::new();

        let result = place
            .start(&plan)
            .unwrap()
            .write(placement, refused(frame.unwrap()));

        assert!(matches!(
            result,
            Err(WriteError::Contribution(
                ContributionError::NotAsPlanned { .. }
            ))
        ));
    }
}

#[test]
fn a_changed_file_prevents_verification() {
    let plan = mixed();
    let other = Synthetic::new([
        array_stream("a"),
        with_companion(table_stream("t")),
    ])
    .array("a", 1, &[1])
    .table("t", 1, 1)
    .plan();

    for artifact in [
        "collection.json",
        "index/provenance.parquet",
        "tables/t.parquet",
        "tables/t.tags.parquet",
        "arrays.h5",
    ] {
        let donor = Place::new();
        donor.publish(&other);
        let place = Place::new();
        let mut output = place.written(&plan);
        // Nothing of a table stays in memory after its last source.
        assert!(output.table.is_none());
        // The file is finished first, as verification would do.
        output
            .arrays
            .take()
            .unwrap()
            .close()
            .unwrap();
        fs::copy(
            donor.path().join(artifact),
            place.staging().join(artifact),
        )
        .unwrap();

        let mismatches = mismatches(output.verify());

        assert!(
            mismatches
                .iter()
                .all(|found| found.to_string().starts_with(artifact)),
            "{mismatches:?}"
        );
        assert!(!place.path().exists());
    }
}

/// The size of a file says nothing about its content.
#[test]
fn a_changed_description_of_the_same_length_is_noticed() {
    let place = Place::new();
    let plan = mixed();
    let output = place.written(&plan);
    let path = place.staging().join("collection.json");
    let text = fs::read_to_string(&path).unwrap();
    let changed = text.replace("example", "exomple");
    assert_ne!(changed, text);
    fs::write(&path, changed).unwrap();

    assert_eq!(
        mismatches(output.verify()),
        [Mismatch::Values {
            artifact: Artifact::Record,
            object: "the collection".to_owned()
        }]
    );
}

#[test]
fn a_changed_description_in_the_hdf5_file_is_noticed() {
    let place = Place::new();
    let plan = mixed();
    let mut output = place.written(&plan);
    output
        .arrays
        .take()
        .unwrap()
        .close()
        .unwrap();
    let file =
        File::open_rw(place.staging().join("arrays.h5")).unwrap();
    file.dataset("/index/output_offsets/a")
        .unwrap()
        .write_raw(&[0_u64, 0])
        .unwrap();
    let companions = file
        .group("/index/materialized_tags/a")
        .unwrap();
    companions
        .attr("axis")
        .unwrap()
        .write_scalar(&1_u64)
        .unwrap();
    drop((companions, file));

    assert_eq!(
        mismatches(output.verify()),
        ["/index/output_offsets/a", "/index/materialized_tags/a"]
            .map(|object| Mismatch::Values {
                artifact: Artifact::Arrays,
                object: object.to_owned()
            })
    );
}

#[test]
fn companions_of_another_dataset_are_noticed() {
    let place = Place::new();
    let plan = mixed();
    let mut output = place.written(&plan);
    output
        .arrays
        .take()
        .unwrap()
        .close()
        .unwrap();
    let other: VarLenUnicode = "/data/b".parse().unwrap();
    File::open_rw(place.staging().join("arrays.h5"))
        .unwrap()
        .group("/index/materialized_tags/a")
        .unwrap()
        .attr("primary_dataset")
        .unwrap()
        .write_scalar(&other)
        .unwrap();

    assert_eq!(
        mismatches(output.verify()),
        [Mismatch::Values {
            artifact: Artifact::Arrays,
            object: "/index/materialized_tags/a".to_owned()
        }]
    );
}

#[test]
fn a_file_lost_after_verification_prevents_publication() {
    for artifact in ["arrays.h5", "tables/t.parquet"] {
        let place = Place::new();
        let plan = mixed();
        let verified = place.written(&plan).verify().unwrap();
        fs::remove_file(place.staging().join(artifact)).unwrap();

        let error = verified.publish().unwrap_err();

        assert!(matches!(error, PublishError::Unconfirmed(_)));
        assert!(!place.path().exists());
    }
}

#[test]
fn whatever_appears_at_the_destination_is_kept() {
    type Creation = fn(&Path);
    let creations: [Creation; 3] = [
        |path| fs::write(path, "mine").unwrap(),
        |path| fs::create_dir(path).unwrap(),
        |path| fs::create_dir_all(path.join("mine")).unwrap(),
    ];
    for create in creations {
        let place = Place::new();
        let plan = mixed();
        let verified = place.written(&plan).verify().unwrap();
        create(&place.path());

        let error = verified.publish().unwrap_err();

        assert!(matches!(
            error,
            PublishError::Unnamed(WriteError::Destination(
                DestinationError::Exists { .. }
            ))
        ));
        assert!(
            !place
                .path()
                .join("collection.json")
                .exists()
        );
        assert!(place.staging().exists());
    }
}

/// The destination was free when it was chosen, which was before planning.
#[test]
fn nothing_is_written_when_the_destination_exists_by_now() {
    let place = Place::new();
    let plan = mixed();
    let destination = place.examine().unwrap();
    fs::create_dir(place.path()).unwrap();

    let error =
        OutputInProgress::create(&plan, destination, run_facts())
            .unwrap_err();

    assert!(matches!(
        error,
        CreateError::Refused(WriteError::Destination(
            DestinationError::Exists { .. }
        ))
    ));
    assert!(!place.staging().exists());
}

/// Something that another program put into the new directory is not removed
/// with it, so the directory has to be mentioned.
#[test]
fn a_directory_that_is_not_empty_is_not_taken_back() {
    let place = Place::new();
    let destination = place.examine().unwrap();
    let cause = || destination.unfinished();
    let staging = StagingDirectory::create(&place.staging()).unwrap();
    let foreign = place.staging().join("foreign");
    fs::write(&foreign, "").unwrap();

    let error = withdrawn(&staging, cause());

    assert!(matches!(
        error,
        CreateError::NotWithdrawn { staging, obstacle, .. }
            if staging == place.staging()
                && obstacle.kind()
                    == io::ErrorKind::DirectoryNotEmpty
    ));
    assert!(foreign.exists());

    fs::remove_file(foreign).unwrap();
    let error = withdrawn(&staging, cause());

    assert!(matches!(error, CreateError::Refused(_)));
    assert!(!place.staging().exists());
}

#[cfg(unix)]
#[test]
fn a_link_that_appears_at_the_destination_is_kept() {
    let place = Place::new();
    let plan = mixed();
    let verified = place.written(&plan).verify().unwrap();
    std::os::unix::fs::symlink("nowhere", place.path()).unwrap();

    verified.publish().unwrap_err();

    assert!(place.path().is_symlink());
}

#[test]
fn two_runs_cannot_write_the_same_output() {
    let place = Place::new();
    let plan = mixed();
    let destination = place.examine().unwrap();
    let start = |destination| {
        OutputInProgress::create(&plan, destination, run_facts())
    };

    let first = start(destination.clone()).unwrap();
    let second = start(destination);

    assert!(matches!(
        second,
        Err(CreateError::Refused(WriteError::Destination(
            DestinationError::Unfinished { .. }
        )))
    ));
    drop(first);
}

/// Collections with and without an HDF5 file are treated alike.
#[test]
fn a_run_text_with_a_null_character_is_refused_before_any_file() {
    let plans = [
        mixed(),
        Synthetic::new([table_stream("t")])
            .table("t", 1, 1)
            .plan(),
    ];
    let configuration = RunFacts {
        configuration: "\u{3b1} = \0".to_owned(),
        ..run_facts()
    };
    let version = RunFacts {
        tool_version: "1\0".to_owned(),
        ..run_facts()
    };
    for plan in &plans {
        for (run, message) in [
            (
                &configuration,
                "the configuration contains a null character at byte 5, which HDF5 cannot store",
            ),
            (
                &version,
                "the tool version contains a null character at byte 1, which HDF5 cannot store",
            ),
        ] {
            let place = Place::new();

            let error = OutputInProgress::create(
                plan,
                place.examine().unwrap(),
                run.clone(),
            )
            .unwrap_err();

            assert_eq!(error.to_string(), message);
            assert!(!place.staging().exists());
        }
    }
}

#[test]
fn values_of_streams_in_turn_are_all_stored() {
    let place = Place::new();
    let plan = Synthetic::new([
        array_stream("a"),
        table_stream("t"),
        array_stream("v"),
    ])
    .array("a", 1, &[2])
    .table("t", 1, 1)
    .array("v", 1, &[2])
    .plan();
    let values = |start: f64| {
        LoadedPayload::Array(LoadedArray::F64(
            ndarray::arr1(&[start, start + 1.0])
                .into_dyn()
                .into(),
        ))
    };

    placements(&plan)
        .into_iter()
        .zip([values(1.0), rows(1), values(5.0)])
        .fold(
            place.start(&plan).unwrap(),
            |output, (placement, payload)| {
                output
                    .write(placement, payload)
                    .unwrap()
            },
        )
        .verify()
        .unwrap()
        .publish()
        .unwrap();

    let file = File::open(place.path().join("arrays.h5")).unwrap();
    let read = |name| {
        file.dataset(name)
            .unwrap()
            .read_raw::<f64>()
            .unwrap()
    };
    assert_eq!(read("/data/a"), [1.0, 2.0]);
    assert_eq!(read("/data/v"), [5.0, 6.0]);
}
