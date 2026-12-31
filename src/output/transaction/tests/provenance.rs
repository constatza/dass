//! What a finished collection says about its sources.
//!
//! The expected facts are written down by hand, since a comparison with the
//! code that makes them would accept a wrong one in both places.

use hdf5::types::VarLenUnicode;
use polars::prelude::{ParquetReader, SerReader};

use super::*;
use crate::output::test_support::{columns_stream, optional};

/// Arrays are joined along their second axis and come from two roots. The
/// optional stream lacks the second sample and has two that nobody else
/// has, so those two are dropped.
fn uneven() -> ValidatedPlan {
    Synthetic::new([
        with_companion(columns_stream("a")),
        optional(table_stream("t")),
    ])
    .array("a", 1, &[2, 3])
    .table("t", 3, 5)
    .table("t", 8, 1)
    .root(1)
    .array("a", 2, &[2, 1])
    .array("a", 3, &[2, 4])
    .table("t", 1, 6)
    .table("t", 9, 1)
    .plan()
}

#[test]
fn the_provenance_table_lists_every_collected_source() {
    let place = Place::new();

    place.publish(&uneven());

    let expected = df!(
        "stream" => ["a", "a", "a", "t", "t"],
        "record" => [0_u64, 1, 2, 0, 2],
        "source_root" => [0_u64, 1, 1, 1, 0],
        "source_file" => ["in/a1", "in/a2", "in/a3", "in/t1", "in/t3"],
        "source_shape" => ["[2, 3]", "[2, 1]", "[2, 4]", "[6, 2]", "[5, 2]"],
        "source_offset" => [0_u64; 5],
        "source_length" => [3_u64, 1, 4, 6, 5],
        "output_axis" => [1_u64, 1, 1, 0, 0],
        "output_offset" => [0_u64, 3, 4, 0, 6],
        "output_length" => [3_u64, 1, 4, 6, 5],
    )
    .unwrap();
    let path = place
        .path()
        .join("index/provenance.parquet");
    let found = ParquetReader::new(fs::File::open(path).unwrap())
        .finish()
        .unwrap()
        .select(expected.get_column_names_owned())
        .unwrap();
    assert!(found.equals(&expected), "{found}");
}

#[test]
fn the_hdf5_index_lists_the_sources_of_its_arrays() {
    let place = Place::new();

    place.publish(&uneven());

    let file = File::open(place.path().join("arrays.h5")).unwrap();
    let numbers = |path: &str| {
        file.dataset(path)
            .unwrap()
            .read_raw::<u64>()
            .unwrap()
    };
    for (path, expected) in [
        ("/index/records/a", [0, 1, 2]),
        ("/index/source_roots/a", [0, 1, 1]),
        ("/index/source_lengths/a", [3, 1, 4]),
        ("/index/output_offsets/a", [0, 3, 4]),
        ("/index/output_lengths/a", [3, 1, 4]),
        ("/index/tags/a/sample", [1, 2, 3]),
    ] {
        assert_eq!(numbers(path), expected, "{path}");
    }
    let shared = |path: &str| file.dataset(path).unwrap();
    assert_eq!(
        shared("/index/output_axes/a")
            .read_scalar::<u64>()
            .unwrap(),
        1
    );
    assert_eq!(
        shared("/index/output_objects/a")
            .read_scalar::<VarLenUnicode>()
            .unwrap()
            .as_str(),
        "/data/a"
    );
    assert_eq!(
        numbers("/index/materialized_tags/a/sample"),
        [1, 1, 1, 2, 3, 3, 3, 3]
    );
    let axis = file
        .group("/index/materialized_tags/a")
        .unwrap()
        .attr("axis")
        .unwrap()
        .read_scalar::<u64>()
        .unwrap();
    assert_eq!(axis, 1);
}

/// Every dropped record is a warning, and so is the missing sample.
#[test]
fn the_record_counts_what_was_left_out() {
    let place = Place::new();

    place.publish(&uneven());

    let text =
        fs::read(place.path().join("collection.json")).unwrap();
    let record: Value = serde_json::from_slice(&text).unwrap();
    let validation = &record["validation_summary"];
    assert_eq!(validation["dropped_records"], 2);
    assert_eq!(validation["warnings"], 3);
}
