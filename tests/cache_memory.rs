//! The HDF5 library gives its chunk cache back when a stream ends, before
//! the first source of the next one is loaded.
//!
//! The allocator of Rust does not see that cache, so the memory of the whole
//! process is measured. All values are equal and take almost no room in the
//! files, but as much in memory as any others. Outputs that are large on
//! the disk are measured by `cargo bench --bench process_memory`.

#![cfg(test)]
#![cfg(target_os = "linux")]

mod common;

use common::described::{array_stream, table_stream};
use common::process::{
    Case, Collection, Freed, array, chunked, ran_own_case, run_apart,
    table, within_plan,
};

const MIB: usize = 1024 * 1024;

const CASES: [Case; 1] =
    [("a compressed array, then a table", || {
        within_plan(&compressed_then_table());
    })];

#[test]
fn a_finished_dataset_leaves_no_cache_in_memory() {
    if !ran_own_case(&CASES) {
        // Otherwise the plan allows for what the C library keeps, and that
        // is as much as the cache.
        run_apart(&CASES, Freed::Returned);
    }
}

/// The chunks of the array all fit into the cache, and the table comes from
/// a source that is as large as the plan allows for.
fn compressed_then_table() -> Collection {
    // Every sample needs a source in both streams.
    let sources = (0..40).flat_map(|sample| {
        let rows = if sample == 0 { 400_000 } else { 0 };
        [("a", sample, array(MIB)), ("b", sample, table(20, rows))]
    });
    Collection {
        streams: vec![
            chunked(array_stream("a"), MIB),
            table_stream("b"),
        ],
        tags: Vec::new(),
        sources: sources.collect(),
        fill: |seed, count| (0..count).map(|_| seed).collect(),
    }
}
