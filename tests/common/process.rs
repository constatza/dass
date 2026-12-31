//! Measuring the memory of a whole process, C libraries included.
//!
//! The memory of a process depends on all that it did before, so every case
//! runs in a process of its own. These inherit the open files of the first
//! one, and with them the locks of the HDF5 library, so nothing else may run
//! beside them in the same program. Only Linux tells what is measured here.

use std::env;
use std::fs;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use dass::domain::count::{ByteCount, ElementCount};
use dass::domain::datatype::DataType;
use dass::domain::output_target::StreamOutput;
use dass::domain::payload::{
    Column as DeclaredColumn, Nullability, Payload, TableSchema,
};
use dass::domain::plan::ValidatedPlan;
use dass::domain::shape::Shape;
use dass::domain::storage_layout::Chunking;
use dass::domain::stream::StreamDef;
use dass::output::MEMORY_OVERHEAD;
use dass::payload::{LoadedArray, LoadedPayload, LoadedTable};
use ndarray::Array1;
use nonempty::NonEmpty;
use polars::prelude::{Column, DataFrame, NamedFrom, Series};
use tempfile::TempDir;

use super::described::{plan_tagged, written};

/// Which case the process shall run, if it was started for one.
const CASE: &str = "DASS_TEST_MEMORY_CASE";

/// The setting of the C library for the size from which on a block goes back
/// to the system as soon as it is given up. Unless it is set, the library
/// raises it while it runs, and keeps most of what was given up.
const RETURNED_FROM: &str = "MALLOC_MMAP_THRESHOLD_";

const MIB: usize = 1024 * 1024;

/// The time between two looks at the memory. Filling the overhead takes the
/// system several times as long.
const INTERVAL: Duration = Duration::from_micros(200);

/// Whether the C library keeps blocks that were given up.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Freed {
    /// It decides itself, as in every run of the program.
    AsUsual,
    /// All but small ones go back to the system at once.
    Returned,
}

/// What a process of its own shall run, and its name.
pub(crate) type Case = (&'static str, fn());

/// Makes the values of a column or an array from a seed and their number.
pub(crate) type Fill = fn(u64, u64) -> Vec<u64>;

/// Streams, tags that all sources have, and the sources themselves.
pub(crate) struct Collection {
    pub(crate) streams: Vec<StreamDef>,
    pub(crate) tags: Vec<(&'static str, String)>,
    pub(crate) sources: Vec<(&'static str, u32, Payload)>,
    pub(crate) fill: Fill,
}

/// Tell whether this program was started by `cargo bench`.
///
/// `cargo test --all-targets` starts the programs in `benches/` as well, but
/// without this argument.
pub(crate) fn is_benchmark() -> bool {
    env::args().any(|argument| argument == "--bench")
}

/// Run the case that this process was started for, and tell whether there
/// is one.
pub(crate) fn ran_own_case(cases: &[Case]) -> bool {
    let Ok(name) = env::var(CASE) else {
        return false;
    };
    let (_, case) = cases
        .iter()
        .find(|(case, _)| *case == name)
        .unwrap();
    case();
    true
}

/// Run all `cases` at the same time, because each can take several seconds,
/// and return what they printed, each after its name.
///
/// # Panics
///
/// Panics with the messages of all cases that failed.
pub(crate) fn run_apart(cases: &[Case], freed: Freed) -> String {
    let processes: Vec<_> = cases
        .iter()
        .map(|(case, _)| {
            let mut process =
                Command::new(env::current_exe().unwrap());
            process
                .arg("--nocapture")
                .env(CASE, case)
                .env_remove(RETURNED_FROM)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            match freed {
                Freed::AsUsual => {}
                Freed::Returned => {
                    process.env(RETURNED_FROM, "65536");
                }
            }
            (case, process.spawn().unwrap())
        })
        .collect();
    let mut failed = Vec::new();
    let mut printed = Vec::new();
    for (case, process) in processes {
        let output = process.wait_with_output().unwrap();
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            printed.push(format!("{case}: {}\n", text.trim()));
        } else {
            let messages = [output.stdout, output.stderr].concat();
            failed.push(format!(
                "{case}, {freed:?}: {}",
                String::from_utf8_lossy(&messages)
            ));
        }
    }

    assert!(failed.is_empty(), "{}", failed.concat());
    printed.concat()
}

/// Print the most memory that each step used, and require that none used
/// more than `allowed`.
#[expect(
    clippy::print_stdout,
    reason = "the process that started this one shows it"
)]
pub(crate) fn require_within(allowed: usize, used: &[(&str, usize)]) {
    let steps: Vec<_> = used
        .iter()
        .map(|(step, used)| {
            format!("{step} {} MiB", used.div_ceil(MIB))
        })
        .collect();
    println!("{} of {} MiB", steps.join(", "), allowed / MIB);
    assert!(
        used.iter()
            .all(|(_, used)| *used <= allowed),
        "{allowed} bytes allowed, {used:?} used"
    );
}

/// Write and verify `collection`, and compare the memory with the estimate.
///
/// If the C library returns all memory, not even that of two streams adds
/// up, so the largest estimate of a single one must be enough.
pub(crate) fn within_plan(collection: &Collection) {
    let planned = if env::var(RETURNED_FROM).is_ok() {
        collection
            .streams
            .iter()
            .map(|stream| estimate(&collection.only(stream).plan()))
            .max()
            .unwrap()
    } else {
        estimate(&collection.plan())
    };
    let allowed = planned.strict_add(bytes(MEMORY_OVERHEAD));

    let [writing, reading] =
        measure(&collection.plan(), collection.fill, in_use());

    require_within(
        allowed,
        &[("writing", writing), ("reading", reading)],
    );
}

/// Write and verify the output of `plan`, and return the most memory beyond
/// `before` while it was written and while it was read back.
pub(crate) fn measure(
    plan: &ValidatedPlan,
    fill: Fill,
    before: usize,
) -> [usize; 2] {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("collection");

    let (output, writing) = peak(|| {
        written(plan, &path, |placement| {
            values(placement.source().payload(), fill)
        })
        .unwrap()
    });
    let (verified, reading) = peak(|| output.verify().unwrap());
    drop(verified);
    [writing, reading].map(|peak| peak.saturating_sub(before))
}

pub(crate) fn estimate(plan: &ValidatedPlan) -> usize {
    bytes(plan.estimated_active_memory())
}

fn bytes(count: ByteCount) -> usize {
    count.get().try_into().unwrap()
}

impl Collection {
    pub(crate) fn plan(&self) -> ValidatedPlan {
        let tags: Vec<_> = self
            .tags
            .iter()
            .map(|(name, text)| (*name, text.as_str()))
            .collect();
        plan_tagged(self.streams.clone(), &tags, self.sources.clone())
    }

    /// Return the collection with one of its streams.
    fn only(&self, stream: &StreamDef) -> Self {
        Self {
            streams: vec![stream.clone()],
            tags: self.tags.clone(),
            sources: self
                .sources
                .iter()
                .filter(|(name, _, _)| {
                    *name == stream.name.to_string()
                })
                .cloned()
                .collect(),
            fill: self.fill,
        }
    }
}

/// Run `action` and return the most memory of the process meanwhile.
///
/// The system keeps a peak itself, but that includes the pages of mapped
/// files, such as the code of this program and the files that are read back.
/// It drops them whenever it needs the space, so they are not counted here.
pub(crate) fn peak<T>(action: impl FnOnce() -> T) -> (T, usize) {
    thread::scope(|scope| {
        // It is dropped when `action` is over, even by a panic.
        let (running, ended) = mpsc::channel::<()>();
        let sampler = scope.spawn(move || {
            let mut most = in_use();
            while ended.recv_timeout(INTERVAL)
                == Err(RecvTimeoutError::Timeout)
            {
                most = most.max(in_use());
            }
            most.max(in_use())
        });
        let result = action();
        drop(running);
        (result, sampler.join().unwrap())
    })
}

/// Return the bytes that belong to this process alone, in memory or swapped
/// out.
pub(crate) fn in_use() -> usize {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    ["RssAnon:", "VmSwap:"]
        .iter()
        .map(|entry| {
            let kilobytes: usize = status
                .lines()
                .find_map(|line| line.strip_prefix(entry))
                .and_then(|value| value.split_whitespace().next())
                .unwrap()
                .parse()
                .unwrap();
            kilobytes.strict_mul(1024)
        })
        .sum()
}

pub(crate) fn chunked(
    mut stream: StreamDef,
    bytes: usize,
) -> StreamDef {
    if let StreamOutput::Array { chunking, .. } = &mut stream.output {
        let size = ByteCount::new(bytes.try_into().unwrap());
        *chunking = Chunking::TargetSize(size);
    }
    stream
}

/// Describe an array of this many bytes.
pub(crate) fn array(bytes: usize) -> Payload {
    let length = bytes.strict_div(size_of::<u64>());
    Payload::Array {
        shape: Shape::new(vec![length.try_into().unwrap()]),
        datatype: DataType::U64,
    }
}

pub(crate) fn table(columns: usize, rows: u64) -> Payload {
    let columns = (0..columns).map(|column| DeclaredColumn {
        name: format!("x{column}"),
        datatype: DataType::U64,
        nullability: Nullability::Required,
    });
    Payload::Table {
        schema: TableSchema::try_new(
            NonEmpty::collect(columns).unwrap(),
        )
        .unwrap(),
        rows: ElementCount::new(rows),
    }
}

fn values(payload: &Payload, fill: Fill) -> LoadedPayload {
    match payload {
        Payload::Array { shape, .. } => {
            let values =
                Array1::from_vec(fill(0, shape.dimensions()[0]));
            LoadedPayload::Array(LoadedArray::U64(
                values.into_dyn().into(),
            ))
        }
        Payload::Table { schema, rows } => {
            let columns = (1..)
                .zip(schema.columns())
                .map(|(seed, column)| {
                    let values = fill(seed, rows.get());
                    Column::from(Series::new(
                        column.name.as_str().into(),
                        values,
                    ))
                })
                .collect();
            let frame = DataFrame::new_infer_height(columns).unwrap();
            LoadedPayload::Table(
                LoadedTable::try_new(schema.clone(), frame).unwrap(),
            )
        }
    }
}
