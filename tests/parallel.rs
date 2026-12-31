//! Several workers give exactly what one gives: the same files, the same
//! plan and the same errors.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::Duration;

use common::project::{
    CSV, NPY, Project, ROWS, STACK, TSV, collection, start_with,
    stream, workers,
};
use dass::adapter::{AdapterError, SourceFormat};
use dass::domain::diagnostic::{Diagnostic, DiagnosticCause};
use dass::domain::manifest::InspectedSource;
use dass::domain::plan::PlannedStream;
use dass::orchestration::{
    ExecutionError, Interruption, PlanError, PlannedCollection,
    verify,
};
use dass::output::Remains;
use dass::payload::{LoadedArray, LoadedPayload};
use ndarray::{Array1, Array2, arr1};

const HDF5: &str = "{ hdf5 = { dataset = \"/x\" } }";

/// The number of samples, each with a file in every stream.
const SAMPLES: usize = 7;

/// One batch for all files of a stream.
const ONE_BATCH: &str = "max_files = 100";

/// How long a test waits for something that has to happen.
const PATIENCE: Duration = Duration::from_secs(60);

/// Numbers that threads increase and wait for, each with a name.
#[derive(Default)]
struct Counters {
    values: Mutex<BTreeMap<String, usize>>,
    changed: Condvar,
}

impl Counters {
    fn add_one(&self, name: &str) {
        let mut values = self.values.lock().unwrap();
        let value = values
            .entry(name.to_owned())
            .or_default();
        *value = value.strict_add(1);
        self.changed.notify_all();
    }

    fn wait_for(&self, name: &str, least: usize) {
        let values = self.values.lock().unwrap();
        let waited = self
            .changed
            .wait_timeout_while(values, PATIENCE, |values| {
                values.get(name).copied().unwrap_or(0) < least
            })
            .unwrap();
        assert!(!waited.1.timed_out(), "waited for {name} in vain");
    }

    fn get(&self, name: &str) -> usize {
        let values = self.values.lock().unwrap();
        values.get(name).copied().unwrap_or(0)
    }
}

/// Files of very different sizes in all four formats.
fn four_formats() -> Project {
    let project = Project::new();
    for sample in 1..=SAMPLES {
        let number = u32::try_from(sample).unwrap();
        // The first file is the largest one, so it is ready last.
        let rows = if sample == 1 { 3000 } else { number % 3 };
        project.table(
            &format!("c-{sample}.x"),
            ",",
            [rows, 2],
            number,
        );
        project.table(
            &format!("t-{sample}.x"),
            "\t",
            [number, 1],
            number,
        );
        let length = usize::try_from(rows).unwrap();
        project.npy(
            &format!("n-{sample}.x"),
            &Array2::from_elem((length, 3), f64::from(number)),
        );
        hdf5::File::create(project.source(&format!("h-{sample}.x")))
            .unwrap()
            .new_dataset_builder()
            .with_data(&Array1::from_elem(4, f64::from(number)))
            .create("x")
            .unwrap();
    }
    project
}

fn four_streams(batch: &str) -> String {
    let rows = format!("{ROWS}\ntag_output = \"companion\"");
    collection(
        batch,
        &[
            stream("c", CSV, &rows),
            stream("h", HDF5, STACK),
            stream("n", NPY, &rows),
            stream("t", TSV, ROWS),
        ],
    )
}

/// The position of a source in its stream, which is ordered by `sample`.
fn position(source: &InspectedSource) -> usize {
    let (_, sample, _) = source.raw_tags().next().unwrap();
    sample
        .parse::<usize>()
        .unwrap()
        .strict_sub(1)
}

/// Execute and verify the plan, and return every file of the output, which
/// is removed again.
fn collected(
    project: &Project,
    planned: &PlannedCollection,
    count: usize,
    load: impl Fn(
        &SourceFormat,
        &InspectedSource,
    ) -> Result<LoadedPayload, Diagnostic<AdapterError>>
    + Sync,
) -> BTreeMap<String, Vec<u8>> {
    let output = start_with(planned, workers(count), load).unwrap();
    verify(output).unwrap();
    let contents = project.contents();
    fs::remove_dir_all(project.output()).unwrap();
    contents
}

/// Execute the plan until it fails, remove what is left, and return the
/// error.
fn failure<L: Into<LoadedPayload> + Send>(
    project: &Project,
    planned: &PlannedCollection,
    count: usize,
    load: impl Fn(
        &SourceFormat,
        &InspectedSource,
    ) -> Result<L, Diagnostic<AdapterError>>
    + Sync,
) -> Interruption {
    let error =
        start_with(planned, workers(count), load).unwrap_err();
    let ExecutionError::Unfinished { staging, cause } = error else {
        panic!("{error:?}");
    };
    project.assert_only_sources_and(&["out.dass-staging"]);
    let expected = project.root().join("out.dass-staging");
    assert_eq!(staging, Remains::Own(expected));
    fs::remove_dir_all(staging.path()).unwrap();
    cause
}

/// Compare values, shapes, types, order, tags and provenance at once: all
/// are in the files, and the time of the run is always the same here.
#[test]
fn l_every_number_of_workers_writes_the_same_bytes() {
    let project = four_formats();
    for batch in ["max_files = 1", "max_files = 3", ONE_BATCH] {
        let text = four_streams(batch);
        project.collect(&text).unwrap();
        let expected = project.contents();
        fs::remove_dir_all(project.output()).unwrap();
        // The arrays, two tables, their tags, the provenance, the record.
        assert!(expected.len() >= 5, "{:?}", expected.keys());

        for count in [2, 3, 8] {
            project
                .collect_with(&text, workers(count))
                .unwrap();
            assert!(
                project.contents() == expected,
                "{batch}, {count} workers"
            );
            fs::remove_dir_all(project.output()).unwrap();
        }
    }
}

#[test]
fn a_byte_limit_gives_the_same_bytes_too() {
    let project = four_formats();
    let largest = project
        .plan(&four_streams(ONE_BATCH))
        .unwrap()
        .plan()
        .planned()
        .iter()
        .flat_map(PlannedStream::placements)
        .map(|placement| placement.source().decoded_size().get())
        .max()
        .unwrap();
    let text = four_streams(&format!("max_bytes = {largest}"));
    project.collect(&text).unwrap();
    let expected = project.contents();
    fs::remove_dir_all(project.output()).unwrap();

    project
        .collect_with(&text, workers(8))
        .unwrap();

    assert!(project.contents() == expected, "other bytes");
}

/// Every file of a batch is ready only after all files that come after it.
#[test]
fn files_that_are_ready_in_reverse_are_written_in_order() {
    let project = four_formats();
    let planned = project
        .plan(&four_streams(ONE_BATCH))
        .unwrap();
    let expected =
        collected(&project, &planned, 1, SourceFormat::load);
    let ready = Counters::default();

    let reversed =
        collected(&project, &planned, SAMPLES, |format, source| {
            let payload = format.load(source)?;
            if format.gains_from_threads() {
                let stream = source.stream().as_str();
                ready
                    .wait_for(stream, SAMPLES - 1 - position(source));
                ready.add_one(stream);
            }
            Ok(payload)
        });

    assert!(reversed == expected, "other bytes");
}

#[test]
fn hdf5_files_are_never_loaded_at_the_same_time() {
    let project = four_formats();
    let planned = project
        .plan(&four_streams(ONE_BATCH))
        .unwrap();
    let active = AtomicUsize::new(0);
    let caller = thread::current().id();

    collected(&project, &planned, 8, |format, source| {
        if source.stream().as_str() != "h" {
            return format.load(source);
        }
        assert_eq!(active.fetch_add(1, Ordering::SeqCst), 0);
        assert_eq!(thread::current().id(), caller);
        let payload = format.load(source);
        active.fetch_sub(1, Ordering::SeqCst);
        payload
    });
}

/// A batch with more files than workers is loaded a few files at a time.
#[test]
fn no_more_files_are_loaded_at_once_than_workers_are_allowed() {
    let project = four_formats();
    let planned = project
        .plan(&four_streams(ONE_BATCH))
        .unwrap();
    for count in 1..=3 {
        let active = AtomicUsize::new(0);
        let most = AtomicUsize::new(0);
        let started = Counters::default();

        collected(&project, &planned, count, |format, source| {
            let now = active
                .fetch_add(1, Ordering::SeqCst)
                .strict_add(1);
            most.fetch_max(now, Ordering::SeqCst);
            if format.gains_from_threads() {
                let stream = source.stream().as_str();
                started.add_one(stream);
                // The first ones meet, which needs all workers.
                started.wait_for(stream, count);
            }
            // More of them would get the time to start.
            for _ in 0..100 {
                thread::yield_now();
            }
            let payload = format.load(source);
            active.fetch_sub(1, Ordering::SeqCst);
            payload
        });

        assert_eq!(most.into_inner(), count);
    }
}

/// The delays differ from file to file and from run to run, but not from one
/// execution of this test to the next.
#[test]
fn many_runs_with_random_delays_write_the_same_bytes() {
    const RUNS: u64 = 25;
    let project = four_formats();
    let planned = project
        .plan(&four_streams("max_files = 4"))
        .unwrap();
    let expected =
        collected(&project, &planned, 1, SourceFormat::load);

    for run in 0..RUNS {
        let count = [2, 3, 8][usize::try_from(run % 3).unwrap()];
        let contents =
            collected(&project, &planned, count, |format, source| {
                let seed = source.path().to_string().bytes().fold(
                    run,
                    |seed, byte| {
                        (seed ^ u64::from(byte))
                            .wrapping_mul(0x0100_0000_01b3)
                    },
                );
                thread::sleep(Duration::from_micros(seed % 1000));
                format.load(source)
            });
        assert!(contents == expected, "run {run}");
    }
}

#[test]
fn every_number_of_workers_makes_the_same_plan() {
    let project = four_formats();
    for batch in ["max_files = 2", "max_bytes = 10_000_000"] {
        let text = four_streams(batch);
        let expected = project.plan(&text).unwrap();
        for count in [2, 8] {
            let planned = project
                .plan_with(&text, workers(count))
                .unwrap();
            assert_eq!(planned.plan(), expected.plan());
            assert_eq!(planned.files(), expected.files());
        }
    }
}

#[test]
fn unreadable_sources_are_listed_in_the_same_order() {
    let project = four_formats();
    for name in ["c-1.x", "c-5.x", "t-7.x", "n-2.x", "h-3.x"] {
        fs::write(project.source(name), "damaged\nx\n").unwrap();
    }
    fs::write(project.source("c-name.x"), "").unwrap();
    let findings = |batch: &str, count| {
        let error = project
            .plan_with(&four_streams(batch), workers(count))
            .unwrap_err();
        let error: Box<PlanError> = error.downcast().unwrap();
        let PlanError::Sources {
            unreadable,
            rejected,
        } = &*error
        else {
            panic!("{error:?}");
        };
        assert_eq!(rejected.len(), 1);
        let names: Vec<_> = unreadable
            .iter()
            .map(|finding| {
                let path = finding.paths().next().unwrap().full();
                let name = path.file_name().unwrap();
                name.to_str().unwrap().to_owned()
            })
            .collect();
        (names, error.to_string())
    };

    for batch in ["max_files = 3", "max_bytes = 10_000_000"] {
        let expected = findings(batch, 1);
        assert_eq!(
            expected.0,
            ["c-1.x", "c-5.x", "h-3.x", "n-2.x", "t-7.x"]
        );
        for count in [2, 8] {
            assert_eq!(findings(batch, count), expected);
        }
    }
}

/// The error does not depend on where in a batch the file is.
#[test]
fn a_source_that_cannot_be_loaded_is_reported_like_by_one_worker() {
    for (name, value) in
        [("n", None), ("n", Some(1.0)), ("c", None), ("h", None)]
    {
        for sample in [1, 4, SAMPLES] {
            let project = four_formats();
            let planned = project
                .plan(&four_streams(ONE_BATCH))
                .unwrap();
            let path = project.source(&format!("{name}-{sample}.x"));
            match value {
                Some(value) => {
                    let name = format!("{name}-{sample}.x");
                    project.npy(&name, &arr1(&[value]));
                }
                None => fs::remove_file(&path).unwrap(),
            }

            let [expected, two, eight] = [1, 2, 8].map(|count| {
                let cause = failure(
                    &project,
                    &planned,
                    count,
                    SourceFormat::load,
                );
                let Interruption::Load(finding) = cause else {
                    panic!("{cause:?}");
                };
                assert_eq!(
                    finding.paths().next().unwrap().full(),
                    path
                );
                finding.to_string()
            });

            assert_eq!(two, expected);
            assert_eq!(eight, expected);
        }
    }
}

#[test]
fn a_source_that_was_changed_is_reported_like_by_one_worker() {
    let project = four_formats();
    let text = four_streams(ONE_BATCH).replace(
        "source_check = \"none\"",
        "source_check = \"hash\"",
    );
    let planned = project.plan(&text).unwrap();
    for name in ["n-3.x", "n-6.x"] {
        project.npy(name, &Array2::from_elem((1, 3), 0.5));
    }

    let causes = [1, 2, 8].map(|count| {
        failure(&project, &planned, count, SourceFormat::load)
            .to_string()
    });

    assert!(causes[0].contains("n-3.x"), "{}", causes[0]);
    assert!(causes[0].contains("changed"), "{}", causes[0]);
    assert_eq!(causes[1], causes[0]);
    assert_eq!(causes[2], causes[0]);
}

/// The sixth file fails first, and only then the third one.
#[test]
fn the_first_failure_of_the_plan_is_reported_and_not_the_earliest() {
    let project = four_formats();
    let planned = project
        .plan(&four_streams(ONE_BATCH))
        .unwrap();
    for name in ["n-3.x", "n-6.x"] {
        fs::write(project.source(name), "damaged").unwrap();
    }
    let failed = Counters::default();

    let cause =
        failure(&project, &planned, SAMPLES, |format, source| {
            let loaded = format.load(source);
            if loaded.is_err() {
                if position(source) == 2 {
                    failed.wait_for("n", 1);
                }
                failed.add_one("n");
            }
            loaded
        });

    let Interruption::Load(finding) = cause else {
        panic!("{cause:?}");
    };
    let text = finding.to_string();
    // Waiting in vain would be an error of the third file too.
    assert_ne!(
        finding.cause().code(),
        "source-library-panic",
        "{text}"
    );
    assert_eq!(failed.get("n"), 2);
    assert!(text.contains("n-3.x"), "{text}");
    assert!(!text.contains("n-6.x"), "{text}");
}

/// A payload that is not planned stands for all failures of the writers.
#[test]
fn a_source_that_cannot_be_written_is_reported_like_by_one_worker() {
    let project = four_formats();
    let planned = project
        .plan(&four_streams("max_files = 3"))
        .unwrap();

    for wrong in [0, 3, SAMPLES - 1] {
        let texts = [1, 2, 8].map(|count| {
            let cause = failure(
                &project,
                &planned,
                count,
                |format, source| {
                    if source.stream().as_str() == "n"
                        && position(source) == wrong
                    {
                        let other =
                            Array1::from_elem(1, 0_u8).into_dyn();
                        return Ok(LoadedPayload::Array(
                            LoadedArray::U8(other.into()),
                        ));
                    }
                    format.load(source)
                },
            );
            assert!(
                matches!(cause, Interruption::Write(_)),
                "{cause:?}"
            );
            cause.to_string()
        });

        let name = format!("n-{}.x", wrong + 1);
        assert!(texts[0].contains(&name), "{}", texts[0]);
        assert_eq!(texts[1], texts[0]);
        assert_eq!(texts[2], texts[0]);
    }
}

/// The libraries panic for some damaged files.
#[test]
fn a_panic_while_loading_is_an_error_of_the_source() {
    let project = four_formats();
    let planned = project
        .plan(&four_streams(ONE_BATCH))
        .unwrap();

    for name in ["c-2.x", "h-2.x"] {
        let texts = [1, 8].map(|count| {
            let cause = failure(
                &project,
                &planned,
                count,
                |format, source| {
                    let path = source.path().to_string();
                    assert!(!path.ends_with(name), "no such page");
                    format.load(source)
                },
            );
            let Interruption::Load(finding) = &cause else {
                panic!("{cause:?}");
            };
            assert_eq!(
                finding.cause().code(),
                "source-library-panic"
            );
            finding.to_string()
        });

        assert!(texts[0].contains(name), "{}", texts[0]);
        assert!(texts[0].contains("no such page"), "{}", texts[0]);
        assert_eq!(texts[1], texts[0]);
    }
}
