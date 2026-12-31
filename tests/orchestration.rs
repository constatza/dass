//! What the stages promise beyond the scenarios.

mod common;

use std::fs;
use std::sync::{Arc, Mutex};

use common::project::{
    CSV, NPY, Project, ROWS, STACK, collection, start, start_with,
    stream, workers,
};
use dass::adapter::SourceFormat;
use dass::domain::plan::PlannedStream;
use dass::orchestration::{
    ExecutionError, Interruption, PlanError, discover, plan, verify,
};
use dass::output::{DestinationError, Remains, WriteError};
use dass::parallel::Workers;
use dass::payload::LoadedPayload;
use ndarray::{Array1, arr1};

/// How many loaded sources exist, and the most there ever were.
#[derive(Default)]
struct Live {
    now: usize,
    most: usize,
    loaded: usize,
    bytes: u64,
    most_bytes: u64,
}

/// Counts as one loaded source while it exists.
struct Alive {
    live: Arc<Mutex<Live>>,
    size: u64,
}

/// A payload that is counted until it is handed over to be written.
struct Counted {
    payload: LoadedPayload,
    _alive: Alive,
}

impl Alive {
    fn new(live: &Arc<Mutex<Live>>, size: u64) -> Self {
        let mut count = live.lock().unwrap();
        count.now = count.now.strict_add(1);
        count.most = count.most.max(count.now);
        count.loaded = count.loaded.strict_add(1);
        count.bytes = count.bytes.strict_add(size);
        count.most_bytes = count.most_bytes.max(count.bytes);
        Self {
            live: Arc::clone(live),
            size,
        }
    }
}

impl Drop for Alive {
    fn drop(&mut self) {
        let mut count = self.live.lock().unwrap();
        count.now = count.now.strict_sub(1);
        count.bytes = count.bytes.strict_sub(self.size);
    }
}

impl From<Counted> for LoadedPayload {
    fn from(counted: Counted) -> Self {
        counted.payload
    }
}

/// Seven files each of a table stream and an array stream.
fn fourteen_files() -> Project {
    let project = Project::new();
    for sample in 1..=7 {
        project.table(&format!("x-{sample}.x"), ",", [5, 1], sample);
        let values = Array1::from_elem(1000, f64::from(sample));
        project.npy(&format!("y-{sample}.x"), &values);
    }
    project
}

fn two_streams(batch: &str) -> String {
    collection(
        batch,
        &[stream("x", CSV, ROWS), stream("y", NPY, STACK)],
    )
}

/// Collect the files and return the most sources, and the most planned
/// bytes, that existed at once.
fn most_loaded(
    project: &Project,
    batch: &str,
    workers: Workers,
) -> (usize, u64) {
    let planned = project
        .plan(&two_streams(batch))
        .unwrap();
    let live = Arc::new(Mutex::new(Live::default()));

    let output = start_with(&planned, workers, |format, source| {
        let payload = format.load(source)?;
        let size = source.decoded_size().get();
        Ok(Counted {
            payload,
            _alive: Alive::new(&live, size),
        })
    })
    .unwrap();

    verify(output).unwrap();
    fs::remove_dir_all(project.output()).unwrap();
    let live = live.lock().unwrap();
    assert_eq!(live.now, 0);
    assert_eq!(live.loaded, 14);
    (live.most, live.most_bytes)
}

#[test]
fn i_loaded_sources_never_exceed_the_batch() {
    let project = fourteen_files();
    let most = |batch: &str, count| {
        most_loaded(&project, batch, workers(count)).0
    };

    for count in [1, 2, 8] {
        for files in 1..=3 {
            let batch = format!("max_files = {files}");
            assert_eq!(most(&batch, count), files, "{count} workers");
        }
        assert_eq!(most("max_files = 100", count), 7);
    }
}

#[test]
fn a_byte_limit_bounds_the_loaded_sources_too() {
    let project = fourteen_files();
    let planned = project
        .plan(&two_streams("max_files = 1"))
        .unwrap();
    let largest = planned
        .plan()
        .planned()
        .iter()
        .flat_map(PlannedStream::placements)
        .map(|placement| placement.source().decoded_size().get())
        .max()
        .unwrap();

    let limit = largest * 2;
    for count in [1, 2, 8] {
        let batch = format!("max_bytes = {limit}");
        let (_, bytes) =
            most_loaded(&project, &batch, workers(count));
        assert!(bytes <= limit, "{bytes} of {limit}");
        // More than one file was loaded at once.
        assert!(bytes > largest, "{bytes} of {limit}");
    }
}

#[test]
fn a_failed_load_leaves_no_collection() {
    let project = fourteen_files();
    let planned = project
        .plan(&two_streams("max_files = 2"))
        .unwrap();
    // The sixth array is replaced after planning.
    project.npy("y-6.x", &arr1(&[1.0]));

    let error = start(&planned, SourceFormat::load).unwrap_err();

    let ExecutionError::Unfinished {
        staging,
        cause: Interruption::Load(finding),
    } = &error
    else {
        panic!("{error:?}");
    };
    assert_eq!(finding.stream().unwrap().as_str(), "y");
    assert_eq!(
        finding.paths().next().unwrap().full(),
        project.source("y-6.x")
    );
    let expected = project.root().join("out.dass-staging");
    assert_eq!(*staging, Remains::Own(expected));
    assert!(!project.output().exists());
}

#[test]
fn a_payload_that_is_not_planned_names_its_source() {
    let project = fourteen_files();
    let planned = project
        .plan(&two_streams("max_files = 2"))
        .unwrap();
    let other = planned.plan().planned()[1]
        .placements()
        .next()
        .unwrap()
        .source()
        .clone();

    // The loader returns an array for every source, tables included.
    let error =
        start(&planned, |_, _| SourceFormat::Npy.load(&other))
            .unwrap_err();

    let ExecutionError::Unfinished {
        cause: Interruption::Write(finding),
        ..
    } = &error
    else {
        panic!("{error:?}");
    };
    assert_eq!(
        finding.paths().next().unwrap().full(),
        project.source("x-1.x")
    );
}

/// Two runs that were both planned while the place was free.
#[test]
fn a_run_never_speaks_about_the_files_of_another() {
    let project = fourteen_files();
    let planned = project
        .plan(&two_streams("max_files = 2"))
        .unwrap();
    let first = start(&planned, SourceFormat::load).unwrap();

    let while_running =
        start(&planned, SourceFormat::load).unwrap_err();
    let complete = verify(first).unwrap();
    let afterwards = start(&planned, SourceFormat::load).unwrap_err();

    assert!(matches!(
        while_running,
        ExecutionError::NotStarted(WriteError::Destination(
            DestinationError::Unfinished { .. }
        ))
    ));
    assert!(matches!(
        afterwards,
        ExecutionError::NotStarted(WriteError::Destination(
            DestinationError::Exists { .. }
        ))
    ));
    assert_eq!(complete.path(), project.output());
}

/// Another program creates the output while this run writes.
#[test]
fn a_verified_output_that_cannot_appear_is_reported_as_such() {
    let project = fourteen_files();
    let planned = project
        .plan(&two_streams("max_files = 2"))
        .unwrap();
    let output = start(&planned, SourceFormat::load).unwrap();
    fs::create_dir(project.output()).unwrap();

    let error = verify(output).unwrap_err();

    let ExecutionError::Unpublished { staging, cause } = &error
    else {
        panic!("{error:?}");
    };
    assert!(matches!(
        cause,
        WriteError::Destination(DestinationError::Exists { .. })
    ));
    assert!(
        staging
            .path()
            .join("tables/x.parquet")
            .is_file()
    );
    assert_eq!(
        fs::read_dir(project.output())
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn a_damaged_output_is_unfinished() {
    let project = fourteen_files();
    let planned = project
        .plan(&two_streams("max_files = 2"))
        .unwrap();
    let output = start(&planned, SourceFormat::load).unwrap();
    let staging = output.paths().staging().to_owned();
    fs::remove_file(staging.join("collection.json")).unwrap();

    let error = verify(output).unwrap_err();

    assert!(matches!(
        error,
        ExecutionError::Unfinished {
            staging: Remains::Own(named),
            cause: Interruption::Output(_),
        } if named == staging
    ));
    assert!(!project.output().exists());
}

/// Somebody follows the advice for the directory of an unfinished run while
/// that run is alive, and starts another one. Windows does not let them,
/// because the run has files open in that directory.
#[cfg(unix)]
#[test]
fn a_failed_run_never_claims_the_directory_of_its_successor() {
    let project = fourteen_files();
    let planned = project
        .plan(&two_streams("max_files = 2"))
        .unwrap();
    let first = start(&planned, SourceFormat::load).unwrap();
    let staging = first.staging().path().to_owned();
    fs::rename(&staging, project.root().join("aside")).unwrap();
    let second = start(&planned, SourceFormat::load).unwrap();
    // This makes the first run fail, whose files are expected here.
    let foreign = staging.join("notes");
    fs::write(&foreign, "").unwrap();

    let error = verify(first).unwrap_err();

    assert!(
        matches!(
            &error,
            ExecutionError::Unfinished {
                staging: Remains::Lost(named), ..
            } if *named == staging
        ),
        "{error:?}"
    );
    fs::remove_file(foreign).unwrap();
    verify(second).unwrap();
}

#[test]
fn every_unreadable_source_and_every_misnamed_file_is_reported() {
    let project = fourteen_files();
    fs::write(project.source("x-2.x"), "c0\nword\n").unwrap();
    fs::write(project.source("y-3.x"), "no array").unwrap();
    fs::write(project.source("y-last.x"), "").unwrap();
    let configuration =
        project.configuration(&two_streams("max_files = 2"));

    let error =
        plan(discover(configuration).unwrap(), Workers::SEQUENTIAL)
            .unwrap_err();

    let PlanError::Sources {
        unreadable,
        rejected,
    } = &error
    else {
        panic!("{error:?}");
    };
    assert_eq!(unreadable.len(), 2);
    assert_eq!(rejected.len(), 1);
    let text = error.to_string();
    for name in ["x-2.x", "y-3.x", "y-last.x"] {
        assert!(text.contains(name), "{text}");
    }
}

/// Two streams with an output whose files, and those of the directory for
/// building, are meant for the first of them by its globs.
fn output_among_the_sources() -> String {
    two_streams("max_files = 2")
        .replace("output = \"out\"", "output = \"data/x-out\"")
        .replace("[\"x-*\"]", "[\"x-*\", \"x-out*/**\"]")
}

#[test]
fn an_output_below_a_source_root_is_no_source() {
    let project = fourteen_files();
    let text = output_among_the_sources();

    project.collect(&text).unwrap();
    // The same sources can be checked again beside the finished output.
    let again = project.plan(&text).unwrap();

    assert!(
        project
            .source("x-out/collection.json")
            .is_file()
    );
    assert_eq!(again.files().found, 14);
}

#[test]
fn the_directory_of_another_run_is_no_source() {
    let project = fourteen_files();
    let text = output_among_the_sources();
    let planned = project.plan(&text).unwrap();
    let running = start(&planned, SourceFormat::load).unwrap();
    assert!(
        project
            .source("x-out.dass-staging/collection.json")
            .is_file()
    );

    let again = project.plan(&text).unwrap();

    assert_eq!(again.files().found, 14);
    drop(running);
}

#[test]
fn the_facts_about_the_run_are_recorded() {
    let project = fourteen_files();
    let text = two_streams("max_files = 2");

    project.collect(&text).unwrap();

    let record =
        fs::read_to_string(project.output().join("collection.json"))
            .unwrap();
    let record: serde_json::Value =
        serde_json::from_str(&record).unwrap();
    let recorded = |fact: &str| record[fact].clone();
    assert_eq!(recorded("tool_version"), "test");
    assert_eq!(recorded("creation_time"), 1);
    assert_eq!(recorded("configuration"), text);
}
