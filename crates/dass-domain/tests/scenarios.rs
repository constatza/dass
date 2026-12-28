//! Acceptance scenarios, planned end to end from synthetic metadata.
//!
//! Scenario E asks what happens when no operation is declared. Such a stream
//! cannot be expressed here, which a compile-fail example on `StreamOutput`
//! proves. The test below shows why nothing may be inferred instead.

mod common;

use common::{
    Collection, ROWS, array_stream, batched_files, files_limit,
    matching, output_shape, planned, ranges, record_order,
};
use dass_domain::batch::BatchLimits;
use dass_domain::count::ByteCount;
use dass_domain::operation::CollectionOperation;
use dass_domain::stream::StreamMatching;

const GIB: u64 = 1 << 30;

fn features_and_targets() -> Collection {
    Collection::new([
        array_stream("features", ROWS),
        array_stream("targets", ROWS),
    ])
}

fn two_equal_files(operation: CollectionOperation) -> Collection {
    Collection::new([array_stream("a", operation)])
        .array("a", "1", &[10, 20])
        .array("a", "2", &[10, 20])
}

#[test]
fn a_ordered_shards_are_matched_ordered_and_placed() {
    let plan = features_and_targets()
        .array("targets", "002", &[250])
        .array("features", "002", &[250, 64])
        .array("features", "001", &[100, 64])
        .array("targets", "001", &[100])
        .aligned("examples", &["features", "targets"])
        .plan()
        .unwrap();

    assert_eq!(record_order(&plan), ["(sample=1)", "(sample=2)"]);
    assert_eq!(output_shape(&plan, "features"), [350, 64]);
    assert_eq!(output_shape(&plan, "targets"), [350]);
    for stream in ["features", "targets"] {
        assert_eq!(ranges(&plan, stream), [(0, 100), (100, 250)]);
    }
    assert_eq!(plan.warnings(), []);
}

#[test]
fn c_missing_target_fails_and_names_the_record() {
    let errors = features_and_targets()
        .array("features", "001", &[100, 64])
        .array("features", "002", &[250, 64])
        .array("targets", "001", &[100])
        .errors();

    assert_eq!(
        errors,
        ["Missing tags (sample=2) from stream \"targets\"."]
    );
}

#[test]
fn d_equal_totals_do_not_hide_misaligned_records() {
    let errors = features_and_targets()
        .array("features", "001", &[100, 64])
        .array("features", "002", &[200, 64])
        .array("targets", "001", &[150])
        .array("targets", "002", &[150])
        .aligned("examples", &["features", "targets"])
        .errors();

    assert_eq!(
        errors,
        [
            "Shape mismatch for tags (sample=1):\n\n    \
             features: [100, 64]\n    \
             targets:  [150]\n\n\
             Expected equal sample counts in alignment group \"examples\".",
            "Shape mismatch for tags (sample=2):\n\n    \
             features: [200, 64]\n    \
             targets:  [150]\n\n\
             Expected equal sample counts in alignment group \"examples\".",
        ]
    );
}

#[test]
fn e_equal_shapes_get_their_meaning_only_from_the_operation() {
    let shape = |operation| {
        let plan = two_equal_files(operation)
            .plan()
            .unwrap();
        output_shape(&plan, "a")
    };

    assert_ne!(shape(ROWS), shape(CollectionOperation::Stack));
}

#[test]
fn f_explicit_concatenation_extends_the_axis() {
    let plan = two_equal_files(ROWS).plan().unwrap();

    assert_eq!(output_shape(&plan, "a"), [20, 20]);
    assert_eq!(ranges(&plan, "a"), [(0, 10), (10, 10)]);
}

#[test]
fn g_explicit_stacking_adds_a_leading_axis() {
    let plan = two_equal_files(CollectionOperation::Stack)
        .plan()
        .unwrap();

    assert_eq!(output_shape(&plan, "a"), [2, 10, 20]);
    assert_eq!(ranges(&plan, "a"), [(0, 1), (1, 1)]);
}

#[test]
fn h_normalized_duplicates_report_both_paths() {
    let errors = Collection::new([array_stream("features", ROWS)])
        .array("features", "1", &[10])
        .array("features", "01", &[10])
        .errors();

    assert_eq!(
        errors,
        ["Duplicate tags (sample=1) in stream \"features\":\n\n    \
          /data/features-01.dat\n    \
          /data/features-1.dat"]
    );
}

#[test]
fn i_files_are_batched_two_by_two() {
    let mut collection =
        Collection::new([array_stream("features", ROWS)])
            .limits(files_limit(2));
    for sample in ["004", "002", "001", "003"] {
        collection = collection.array("features", sample, &[10]);
    }
    let plan = collection.plan().unwrap();

    assert_eq!(
        batched_files(&plan, "features"),
        [
            ["features-001.dat", "features-002.dat"],
            ["features-003.dat", "features-004.dat"],
        ]
    );
    // Two files of ten f64 values, never all four.
    assert_eq!(plan.estimated_active_memory(), ByteCount::new(160));
    assert_eq!(plan.estimated_output_size(), ByteCount::new(320));
}

#[test]
fn j_oversized_source_is_rejected_with_path_size_and_limit() {
    let mut collection =
        Collection::new([array_stream("features", ROWS)])
            .array("features", "001", &[10])
            .limits(BatchLimits::Bytes(ByteCount::new(4 * GIB)));
    collection.files[0].decoded_size = ByteCount::new(12 * GIB);

    assert_eq!(
        collection.errors(),
        [
            "Estimated size of 12884901888 bytes exceeds the batch limit \
          of 4294967296 bytes for tags (sample=1) in stream \
          \"features\":\n\n    /data/features-001.dat"
        ]
    );
}

#[test]
fn o_gap_in_an_aligned_optional_stream_is_an_error() {
    let errors = Collection::new([
        array_stream("features", ROWS),
        matching(
            array_stream("weights", ROWS),
            StreamMatching::OptionalLeft,
        ),
    ])
    .array("features", "001", &[100, 64])
    .array("features", "002", &[250, 64])
    .array("weights", "001", &[100])
    .aligned("examples", &["features", "weights"])
    .errors();

    assert_eq!(
        errors,
        ["Missing tags (sample=2) from stream \"weights\" in \
          alignment group \"examples\"."]
    );
}

#[test]
fn wholly_absent_optional_stream_is_legal_and_reported() {
    let plan = Collection::new([
        array_stream("features", ROWS),
        matching(
            array_stream("weights", ROWS),
            StreamMatching::OptionalLeft,
        ),
    ])
    .array("features", "001", &[100, 64])
    .aligned("examples", &["features", "weights"])
    .plan()
    .unwrap();

    assert_eq!(plan.planned().len(), 1);
    assert_eq!(
        planned(&plan, "features")
            .definition()
            .name
            .as_str(),
        "features"
    );
    assert_eq!(
        plan.warnings()[0].to_string(),
        "No accepted sources in stream \"weights\"."
    );
}
