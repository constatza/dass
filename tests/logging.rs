//! The events of the library: what they say, and that nothing depends on
//! them.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use common::project::{
    CSV, NPY, Project, ROWS, collection, start_with, stream, workers,
};
use dass::adapter::SourceFormat;
use dass::orchestration::verify;
use ndarray::Array2;
use serde_json::Value;
use tracing::Level;
use tracing::subscriber::{NoSubscriber, with_default};

/// Keeps what a subscriber writes.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Collect three arrays and three tables, two files at a time, and return
/// every file of the output. The time of the run is always the same.
fn collect(count: usize) -> BTreeMap<PathBuf, Vec<u8>> {
    let project = Project::new();
    for sample in 1_u8..=3 {
        project.npy(
            &format!("a-{sample}.x"),
            &Array2::from_elem((2, 2), f64::from(sample)),
        );
        project.table(&format!("t-{sample}.x"), ",", [2, 1], 0);
    }
    let text = collection(
        "max_files = 2",
        &[stream("a", NPY, ROWS), stream("t", CSV, ROWS)],
    );
    let workers = workers(count);
    let planned = project
        .plan_with(&text, workers)
        .unwrap();
    let output =
        start_with(&planned, workers, SourceFormat::load).unwrap();
    verify(output).unwrap();
    let mut files = BTreeMap::new();
    read(&project.output(), Path::new(""), &mut files);
    files
}

fn read(
    root: &Path,
    folder: &Path,
    files: &mut BTreeMap<PathBuf, Vec<u8>>,
) {
    for entry in fs::read_dir(root.join(folder)).unwrap() {
        let entry = entry.unwrap();
        let name = folder.join(entry.file_name());
        if entry.path().is_dir() {
            read(root, &name, files);
        } else {
            files.insert(name, fs::read(entry.path()).unwrap());
        }
    }
}

/// Collect with this many workers while somebody listens, and return the
/// files and the events.
fn observed(
    level: Level,
    count: usize,
) -> (BTreeMap<PathBuf, Vec<u8>>, Vec<Value>) {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .json()
        .with_max_level(level)
        .with_writer(move || writer.clone())
        .finish();
    let files = with_default(subscriber, || collect(count));
    let text =
        String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    let events = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    (files, events)
}

/// Return the fields of the events with this `message`.
fn fields<'e>(events: &'e [Value], message: &str) -> Vec<&'e Value> {
    events
        .iter()
        .map(|event| &event["fields"])
        .filter(|fields| fields["message"] == message)
        .collect()
}

/// Both facts are in one test, because the library `tracing` remembers for
/// the whole process which events nobody listens to.
#[test]
fn events_tell_the_steps_and_change_no_file() {
    let silent = with_default(NoSubscriber::new(), || collect(1));
    let (steps, events) = observed(Level::INFO, 1);
    let (details, all) = observed(Level::DEBUG, 1);
    let (_, of_threads) = observed(Level::DEBUG, 2);
    assert!(silent.len() >= 4);
    assert!(silent == steps, "the files depend on the log level");
    assert!(silent == details, "the files depend on the log level");

    let found = fields(&events, "searched the source roots");
    assert_eq!(found[0]["found"], 6);
    assert_eq!(found[0]["accepted"], 6);
    assert_eq!(found[0]["rejected"], 0);
    let planned = fields(&events, "planned the collection");
    assert_eq!(planned[0]["inspected"], 6);
    assert_eq!(planned[0]["records"], 3);
    let batches: Vec<_> = fields(&events, "write the batch")
        .iter()
        .map(|batch| {
            assert!(batch["bytes_read"].as_u64().unwrap() > 0);
            assert_eq!(batch["batches"], 2);
            (
                batch["stream"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
                batch["batch"].as_u64().unwrap(),
            )
        })
        .collect();
    let expected = [("a", 1), ("a", 2), ("t", 1), ("t", 2)];
    assert_eq!(
        batches,
        expected.map(|(name, batch)| (name.to_owned(), batch))
    );
    let written: usize = silent.values().map(Vec::len).sum();
    let finished = fields(&events, "finished the collection");
    // The mark of completeness is one character longer than the one before.
    let reported = finished[0]["bytes_written"]
        .as_u64()
        .unwrap();
    assert!(
        written.abs_diff(usize::try_from(reported).unwrap()) <= 1,
        "{written} and {reported}"
    );

    assert_eq!(fields(&events, "load").len(), 0);
    for all in [all, of_threads] {
        assert_eq!(fields(&all, "load").len(), 6);
        assert_eq!(fields(&all, "inspect").len(), 6);
    }
}
