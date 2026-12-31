//! How fast many small files and single large ones are collected.
//!
//! This is no test, because its files take up to 800 MiB at a time and the
//! result depends on the machine. Run it by hand on an idle one after a
//! change of the search, the adapters or the writers:
//! `cargo bench --bench throughput`. It fails when a rate is below its floor.
//! The floors are far below what a current computer reaches. They notice work
//! that grows with the square of the number of files, but not work that is
//! done twice.
//!
//! The sources are written right before, so they are read from the memory in
//! which the system keeps files, and not from the disk.

#![cfg(test)]

#[path = "../tests/common.rs"]
mod common;

use std::fs::{self, File};
use std::io::{BufWriter, Write as _};
use std::path::Path;
use std::time::Instant;

use common::process::is_benchmark;
use common::project::{CSV, NPY, Project, ROWS, collection, stream};
use ndarray::Array2;

/// Files of many small ones.
const FILES: u32 = 10_000;
const MIB: u32 = 1024 * 1024;

/// How often each case is measured. The best time counts, because other
/// programs can only make it longer.
const REPETITIONS: usize = 3;

/// The part of the work that is measured.
#[derive(Debug, Clone, Copy)]
enum Stage {
    /// All that `dass validate` does.
    Plan,
    /// All that `dass collect` does, reading the output back included.
    Collect,
}

struct Case {
    name: &'static str,
    format: &'static str,
    stage: Stage,
    /// Writes the sources.
    write: fn(&Project),
    /// How much is collected, in the unit of the rate.
    amount: u32,
    unit: &'static str,
    /// The lowest rate per second that is accepted.
    floor: f64,
}

const CASES: [Case; 6] = [
    Case {
        name: "plan 10,000 CSV files of 10 rows",
        format: CSV,
        stage: Stage::Plan,
        write: small_tables,
        amount: FILES,
        unit: "files",
        floor: 5_000.0,
    },
    Case {
        name: "collect 10,000 CSV files of 10 rows",
        format: CSV,
        stage: Stage::Collect,
        write: small_tables,
        amount: FILES,
        unit: "files",
        floor: 2_500.0,
    },
    Case {
        name: "plan 10,000 NPY files of 80 numbers",
        format: NPY,
        stage: Stage::Plan,
        write: small_arrays,
        amount: FILES,
        unit: "files",
        floor: 5_000.0,
    },
    Case {
        name: "collect 10,000 NPY files of 80 numbers",
        format: NPY,
        stage: Stage::Collect,
        write: small_arrays,
        amount: FILES,
        unit: "files",
        floor: 2_000.0,
    },
    Case {
        name: "collect one CSV file of 64 MiB",
        format: CSV,
        stage: Stage::Collect,
        write: |project| large_table(&project.source("a-1.x"), 64),
        amount: 64,
        unit: "MiB",
        floor: 12.0,
    },
    Case {
        name: "collect one NPY file of 400 MiB",
        format: NPY,
        stage: Stage::Collect,
        write: |project| {
            let rows = 400 * MIB / (8 * 100);
            project.npy("a-1.x", &numbers([rows, 100]));
        },
        amount: 400,
        unit: "MiB",
        floor: 100.0,
    },
];

#[expect(
    clippy::print_stdout,
    reason = "the rates are the result of this program"
)]
fn main() {
    if !is_benchmark() {
        return;
    }
    let slow: Vec<_> = CASES
        .iter()
        .filter(|case| {
            let rate = case.rate();
            println!(
                "{}: {rate:.0} {unit}/s, at least {:.0} {unit}/s",
                case.name,
                case.floor,
                unit = case.unit
            );
            rate < case.floor
        })
        .map(|case| case.name)
        .collect();
    assert!(slow.is_empty(), "too slow: {slow:?}");
}

impl Case {
    /// Return the best rate of all repetitions.
    fn rate(&self) -> f64 {
        let project =
            Project::below(Path::new(env!("CARGO_TARGET_TMPDIR")));
        (self.write)(&project);
        // Without the setting the state of each file is compared, as in most
        // runs, which counts for many small files.
        let text = collection(
            "max_files = 64",
            &[stream("a", self.format, ROWS)],
        )
        .replace("source_check = \"none\"\n", "");
        assert!(!text.contains("source_check"));
        let best = (0..REPETITIONS)
            .map(|_| {
                let start = Instant::now();
                match self.stage {
                    Stage::Plan => {
                        drop(project.plan(&text).unwrap());
                    }
                    Stage::Collect => {
                        drop(project.collect(&text).unwrap());
                    }
                }
                let time = start.elapsed();
                if project.output().exists() {
                    fs::remove_dir_all(project.output()).unwrap();
                }
                time
            })
            .min()
            .unwrap();
        f64::from(self.amount) / best.as_secs_f64()
    }
}

fn numbers([rows, columns]: [u32; 2]) -> Array2<f64> {
    let shape = [rows, columns].map(|size| size.try_into().unwrap());
    let mut count = 0.0;
    Array2::from_shape_simple_fn(shape, || {
        count += 0.1;
        count
    })
}

fn small_tables(project: &Project) {
    for sample in 0..FILES {
        project.table(&format!("a-{sample}.x"), ",", [10, 4], sample);
    }
}

fn small_arrays(project: &Project) {
    for sample in 0..FILES {
        project.npy(&format!("a-{sample}.x"), &numbers([10, 8]));
    }
}

/// Write a CSV file of ten columns that has at least this size.
fn large_table(path: &Path, mebibytes: u32) {
    let mut file = BufWriter::new(File::create(path).unwrap());
    let header: Vec<_> = (0..10)
        .map(|column| format!("c{column}"))
        .collect();
    writeln!(file, "{}", header.join(",")).unwrap();
    let size = usize::try_from(mebibytes.strict_mul(MIB)).unwrap();
    let mut written = 0_usize;
    let mut number = 0.0_f64;
    while written < size {
        let record: Vec<_> = (0..10)
            .map(|_| {
                number += 0.37;
                format!("{number:.4}")
            })
            .collect();
        let line = record.join(",") + "\n";
        file.write_all(line.as_bytes()).unwrap();
        written = written.strict_add(line.len());
    }
    file.flush().unwrap();
}
