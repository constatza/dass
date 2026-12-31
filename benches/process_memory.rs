//! Writing an output and reading it back take no more memory of the process
//! than planned, that of the C libraries included.
//!
//! This is no test, because its outputs have to be large: the bound contains
//! 16 MiB of overhead and a chunk cache of 64 MiB, so a small output would
//! stay below it whatever the program does. Together they take about 400 MiB
//! of temporary files in the default place and 800 MiB in the target
//! directory. Run it by hand on Linux after a change of the writers, of the
//! workers or of the memory estimate: `cargo bench --bench process_memory`.

#![cfg(test)]

#[path = "../tests/common.rs"]
mod common;

use std::env;
use std::path::Path;

use common::described::{array_stream, table_stream};
use common::process::{
    Case, Collection, Freed, array, chunked, estimate, in_use,
    is_benchmark, measure, peak, ran_own_case, require_within,
    run_apart, table, within_plan,
};
use common::project::{
    CSV, NPY, Project, ROWS, collection, start_with, stream, workers,
};
use common::{UNSIGNED, definition};
use dass::adapter::SourceFormat;
use dass::domain::compression::ArrayCompression;
use dass::domain::output_target::StreamOutput;
use dass::domain::payload::Payload;
use dass::domain::schema::TagSpec;
use dass::domain::stream::StreamDef;
use dass::orchestration::verify;
use dass::output::MEMORY_OVERHEAD;
use ndarray::arr1;

const MIB: usize = 1024 * 1024;

/// How much more memory ten times the output may take. This is what the
/// allocator adds by chance and what describes the sources.
const MARGIN: usize = 4 * MIB;

const CASES: [Case; 9] = [
    (
        "a table, then an array",
        || within_plan(&table_then_array()),
    ),
    ("a compressed array, then a table", || {
        within_plan(&compressed_then_table());
    }),
    ("two tables, then an array", || {
        within_plan(&tables_then_array());
    }),
    ("an array with long tags", || {
        within_plan(&long_tags(uncompressed("a"), array(MIB)));
    }),
    ("a table with long tags", || {
        within_plan(&long_tags(table_stream("a"), table(1, 200_000)));
    }),
    ("an array in one chunk", || within_plan(&one_chunk())),
    ("ten times the output", ten_times_the_output),
    ("real files with one worker", || real_files(1)),
    ("real files with eight workers", || real_files(8)),
];

#[expect(
    clippy::print_stdout,
    reason = "whoever runs this by hand wants to know how much was used"
)]
fn main() {
    if ran_own_case(&CASES) || !is_benchmark() {
        return;
    }
    assert_eq!(
        env::consts::OS,
        "linux",
        "only Linux tells the memory that is measured here"
    );
    for freed in [Freed::AsUsual, Freed::Returned] {
        let used = run_apart(&CASES, freed);
        println!(
            "{freed:?}: {} cases took no more memory than planned\n{used}",
            CASES.len()
        );
    }
}

/// Inspecting, loading and writing files takes no more than planned, whatever
/// the number of workers is. Threads could keep memory for themselves.
fn real_files(count: usize) {
    const SAMPLES: u32 = 24;
    let before = in_use();
    let project =
        Project::below(Path::new(env!("CARGO_TARGET_TMPDIR")));
    for sample in 0..SAMPLES {
        project.table(
            &format!("a-{sample}.x"),
            ",",
            [80_000, 10],
            1_000_000,
        );
        let values = mixed(sample.into(), 1024 * 1024);
        project.npy(&format!("b-{sample}.x"), &arr1(&values));
    }
    let text = collection(
        "max_files = 8",
        &[stream("a", CSV, ROWS), stream("b", NPY, ROWS)],
    );
    let workers = workers(count);

    let (planned, planning) = peak(|| {
        project
            .plan_with(&text, workers)
            .unwrap()
    });
    let allowed = estimate(planned.plan()).strict_add(
        MEMORY_OVERHEAD
            .get()
            .try_into()
            .unwrap(),
    );
    let (output, writing) = peak(|| {
        start_with(&planned, workers, SourceFormat::load).unwrap()
    });
    let (_complete, reading) = peak(|| verify(output).unwrap());

    let used = [
        ("planning", planning),
        ("loading and writing", writing),
        ("reading back", reading),
    ]
    .map(|(step, most)| (step, most.saturating_sub(before)));
    require_within(allowed, &used);
}

/// The same sources ten times take the same memory.
fn ten_times_the_output() {
    let collection = |samples: u32| Collection {
        streams: vec![uncompressed("a"), table_stream("b")],
        tags: Vec::new(),
        sources: (0..samples)
            .flat_map(|sample| {
                [
                    ("a", sample, array(MIB / 4)),
                    ("b", sample, table(4, 8192)),
                ]
            })
            .collect(),
        fill: mixed,
    };
    let [once, ten_times] = [10, 100].map(|samples| {
        let plan = collection(samples).plan();
        (estimate(&plan), plan)
    });
    assert_eq!(once.0, ten_times.0);

    let before = in_use();
    // What the allocator kept of the first run counts for the second one,
    // so the parts of the runs cannot be compared.
    let [once, ten_times] = [once.1, ten_times.1].map(|plan| {
        measure(&plan, mixed, before)
            .into_iter()
            .max()
    });

    // The bound is what the smaller output took, plus the margin.
    require_within(
        once.unwrap().strict_add(MARGIN),
        &[("ten times the output", ten_times.unwrap())],
    );
}

/// The group of the table is not complete when its last source is written,
/// and the array needs as much memory as the table.
fn table_then_array() -> Collection {
    let sources = (0..40).flat_map(|sample| {
        let size = if sample == 0 { 80 * MIB } else { 0 };
        [("a", sample, table(100, 1000)), ("b", sample, array(size))]
    });
    Collection {
        streams: vec![table_stream("a"), uncompressed("b")],
        tags: Vec::new(),
        sources: sources.collect(),
        fill: mixed,
    }
}

/// The chunks of the array do not fill the cache.
fn compressed_then_table() -> Collection {
    // Every sample needs a source in both streams.
    let sources = (0..40).flat_map(|sample| {
        let rows = if sample == 0 { 400_000 } else { 0 };
        [("a", sample, array(MIB)), ("b", sample, table(20, rows))]
    });
    Collection {
        streams: vec![
            large_chunks(array_stream("a")),
            table_stream("b"),
        ],
        tags: Vec::new(),
        sources: sources.collect(),
        fill: mixed,
    }
}

/// Every stream needs blocks of another size, so none can use what the
/// allocator kept of those before.
fn tables_then_array() -> Collection {
    Collection {
        streams: vec![
            table_stream("a"),
            table_stream("b"),
            uncompressed("c"),
        ],
        tags: Vec::new(),
        sources: vec![
            ("a", 1, table(200, 10_000)),
            ("b", 1, table(20, 200_000)),
            ("c", 1, array(40 * MIB)),
        ],
        fill: mixed,
    }
}

/// The library could build the chunk in memory before it writes it.
fn one_chunk() -> Collection {
    Collection {
        streams: vec![chunked(uncompressed("a"), 40 * MIB)],
        tags: Vec::new(),
        sources: vec![("a", 1, array(40 * MIB))],
        fill: mixed,
    }
}

/// One source of `stream` with a tag that takes much more space than its
/// values.
fn long_tags(stream: StreamDef, content: Payload) -> Collection {
    let described = definition(
        "a",
        &[("sample", UNSIGNED), ("label", TagSpec::String)],
    );
    Collection {
        streams: vec![StreamDef {
            schema: described.schema,
            ..stream
        }],
        tags: vec![("label", "x".repeat(400))],
        sources: vec![("a", 1, content)],
        fill: mixed,
    }
}

fn uncompressed(name: &str) -> StreamDef {
    let mut stream = large_chunks(array_stream(name));
    if let StreamOutput::Array { compression, .. } =
        &mut stream.output
    {
        *compression = ArrayCompression::None;
    }
    stream
}

fn large_chunks(stream: StreamDef) -> StreamDef {
    chunked(stream, MIB)
}

/// Numbers that look random and follow from `seed`, so that no compression
/// makes them smaller.
fn mixed(seed: u64, count: u64) -> Vec<u64> {
    const ODD: u64 = 0x9E37_79B9_7F4A_7C15;
    (0..count)
        .map(|index| {
            let mixed = (index ^ (seed << 48)).wrapping_mul(ODD);
            let mixed = (mixed ^ (mixed >> 32)).wrapping_mul(ODD);
            mixed ^ (mixed >> 29)
        })
        .collect()
}
