//! Rules of the single planning stages, observed through complete plans.

mod common;

use std::num::NonZeroU64;

use common::{
    Collection, ROWS, UNSIGNED, array, array_output, array_stream,
    batched_files, converted_stream, files_limit, matching, metadata,
    output_shape, path, path_in, planned, portable, ranges,
    record_order, roots, sample, schema, stream_name, table,
    table_stream, tag,
};
use dass_domain::alignment::{
    AlignmentError, AlignmentGroup, GroupName,
};
use dass_domain::batch::{Batch, BatchError, BatchLimits};
use dass_domain::compression::{ArrayCompression, DeflateLevel};
use dass_domain::count::ByteCount;
use dass_domain::datatype::{Conversion, DataType};
use dass_domain::diagnostic::{
    Cause, Diagnostic, DiagnosticCause, Severity,
};
use dass_domain::manifest::{
    Candidate, Inspection, Manifest, RejectionReason,
};
use dass_domain::operation::CollectionOperation;
use dass_domain::ordering::{
    Direction, ExplicitOrder, OrderField, OrderingError, TagOrder,
};
use dass_domain::output_target::{OutputError, StreamOutput};
use dass_domain::planned_output::{PlannedOutput, ROW_GROUP_ROWS};
use dass_domain::schema::TagSpec;
use dass_domain::shape::Axis;
use dass_domain::stability::{
    ContentDigest, Fingerprint, StabilityError, StabilityPolicy,
};
use dass_domain::storage_layout::{
    ChunkShape, Chunking, StorageLayout,
};
use dass_domain::stream::{
    StreamDef, StreamMatching, StreamSet, StreamSetError,
};
use dass_domain::tag_output::{
    COMPANION_CHUNK_POSITIONS, FixedTextLength, TagOutput,
    TextEncoding,
};
use nonempty::nonempty;

const STACK: CollectionOperation = CollectionOperation::Stack;

fn inner(name: &str) -> StreamDef {
    matching(array_stream(name, ROWS), StreamMatching::RequiredInner)
}

fn optional(name: &str) -> StreamDef {
    matching(array_stream(name, ROWS), StreamMatching::OptionalLeft)
}

/// Add a one-element array per sample to `stream`.
fn with_samples(
    collection: Collection,
    stream: &str,
    samples: &[&str],
) -> Collection {
    samples
        .iter()
        .fold(collection, |collection, raw| {
            collection.array(stream, raw, &[1])
        })
}

fn companion(stream: StreamDef) -> StreamDef {
    StreamDef {
        tag_output: TagOutput::Companion,
        ..stream
    }
}

fn compressed(
    mut stream: StreamDef,
    declared: ArrayCompression,
) -> StreamDef {
    if let StreamOutput::Array { compression, .. } =
        &mut stream.output
    {
        *compression = declared;
    }
    stream
}

// --- Stream sets -------------------------------------------------------

#[test]
fn stream_set_reports_every_conflict_at_once() {
    let text_tagged = StreamDef {
        schema: schema(&[("sample", TagSpec::String)]),
        ..optional("b")
    };
    let untagged = StreamDef {
        schema: schema(&[("run", UNSIGNED)]),
        ..optional("c")
    };
    let same_place = StreamDef {
        output: optional("a").output,
        ..optional("d")
    };

    let errors = StreamSet::try_new(
        [
            optional("a"),
            optional("a"),
            text_tagged,
            untagged,
            same_place,
        ],
        [tag("sample")],
    )
    .unwrap_err();

    let texts: Vec<_> = errors
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        texts,
        [
            "stream \"a\" is defined more than once",
            "streams \"a\" and \"d\" write to conflicting outputs: \
             dataset /data/a and dataset /data/a",
            "at least one stream must be required",
            "match tag \"sample\" is string in stream \"b\" but \
             unsigned in stream \"a\"",
            "stream \"c\": tag \"sample\" is not declared in the schema",
        ]
    );
}

#[test]
fn stream_names_that_differ_only_in_case_are_refused() {
    // The outputs are apart, so only the names can be the reason.
    let apart = |name: &str, place: &str| StreamDef {
        output: array_stream(place, ROWS).output,
        ..array_stream(name, ROWS)
    };
    let set = |names: [&str; 2]| {
        StreamSet::try_new(
            [apart(names[0], "x"), apart(names[1], "y")],
            [tag("sample")],
        )
    };

    let errors = set(["features", "Features"]).unwrap_err();
    assert_eq!(
        errors,
        nonempty![StreamSetError::NamesDifferInCase {
            first: stream_name("Features"),
            second: stream_name("features"),
        }]
    );
    assert_eq!(
        errors.head.to_string(),
        "stream names \"Features\" and \"features\" differ only in case"
    );
    assert!(set(["features", "feature"]).is_ok());
}

#[test]
fn stream_set_needs_streams_and_match_tags() {
    assert_eq!(
        StreamSet::try_new([], [tag("sample")]),
        Err(nonempty![StreamSetError::NoRequiredStream])
    );
    assert_eq!(
        StreamSet::try_new([array_stream("a", ROWS)], []),
        Err(nonempty![StreamSetError::NoMatchTags])
    );
}

// --- Manifest ----------------------------------------------------------

#[test]
fn rejected_candidates_fail_the_plan_with_their_paths() {
    let mut collection = Collection::new([array_stream("a", ROWS)])
        .array("a", "1", &[1])
        .array("a", "x", &[1]);
    collection.mismatched =
        vec![(stream_name("a"), path("a-1.dat.bak"))];

    assert_eq!(
        collection.errors(),
        [
            "Path does not match pattern \"a-{sample}.dat\" in stream \
             \"a\":\n\n    /data/a-1.dat.bak",
            "Tag \"sample\": \"x\" is not a valid unsigned tag in \
             stream \"a\":\n\n    /data/a-x.dat",
        ]
    );
}

#[test]
fn sources_below_a_root_of_another_list_are_refused() {
    let mut collection = with_samples(
        Collection::new([array_stream("a", ROWS)]),
        "a",
        &["1", "2"],
    );
    let other = roots(&["/data", "/archive"]);
    collection.files[1].path = path_in(&other, 1, "a-2.dat");
    // The first root is the same in both lists, so the first file is fine.
    collection.files[0].path = path_in(&other, 0, "a-1.dat");

    assert_eq!(
        collection.errors(),
        [
            "Source root \"/archive\" is not number 1 in the list of source \
          roots in stream \"a\":\n\n    /archive/a-2.dat"
        ]
    );

    collection.roots = other;
    assert!(collection.plan().is_ok());
}

#[test]
fn rejected_candidates_must_refer_to_a_known_root_too() {
    let mut collection = with_samples(
        Collection::new([array_stream("a", ROWS)]),
        "a",
        &["1"],
    );
    collection.mismatched = vec![(
        stream_name("a"),
        path_in(&roots(&["/archive"]), 0, "a.dat"),
    )];

    assert_eq!(collection.error_codes(), ["root-unknown"]);
}

#[test]
fn equal_relative_paths_are_told_apart_by_their_root() {
    let roots = roots(&["/new", "/archive"]);
    let mut collection = with_samples(
        Collection::new([array_stream("a", ROWS)]),
        "a",
        &["1", "2"],
    );
    for (index, file) in collection.files.iter_mut().enumerate() {
        file.path = path_in(&roots, index, "a.dat");
    }
    collection.roots = roots.clone();
    let plan = collection.plan().unwrap();

    assert_eq!(*plan.roots(), roots);
    let recorded: Vec<_> = planned(&plan, "a")
        .placements()
        .map(|placement| {
            let path = placement.source().path();
            let root = plan
                .roots()
                .get(path.root().id())
                .unwrap();
            (root.path().join(path.relative()), path.full())
        })
        .collect();
    assert_eq!(
        recorded,
        [
            ("/new/a.dat".into(), "/new/a.dat".into()),
            ("/archive/a.dat".into(), "/archive/a.dat".into()),
        ]
    );
}

#[test]
fn every_source_needs_a_fingerprint_of_the_declared_policy() {
    let digest = Fingerprint::ContentHash {
        length: ByteCount::new(8),
        digest: ContentDigest::new([7; 32]),
    };
    let states = [Fingerprint::Unchecked, metadata(8), digest];
    let mut collection = with_samples(
        Collection::new([array_stream("a", ROWS)]),
        "a",
        &["1", "2"],
    );

    for state in states {
        collection.stability = state.policy();
        for file in &mut collection.files {
            file.fingerprint = state;
        }
        let plan = collection.plan().unwrap();
        assert_eq!(plan.stability(), state.policy());
        assert!(
            planned(&plan, "a")
                .placements()
                .all(|p| *p.source().fingerprint() == state)
        );
    }

    collection.stability = StabilityPolicy::ContentHash;
    collection.files[1].fingerprint = metadata(8);
    assert_eq!(
        collection.errors(),
        ["Expected content hash fingerprint, observed metadata \
          fingerprint for tags (sample=2) in stream \"a\":\n\n    \
          /data/a-2.dat"]
    );
}

#[test]
fn changed_source_is_reported_with_path_and_both_states() {
    let plan = with_samples(
        Collection::new([array_stream("a", ROWS)]),
        "a",
        &["1"],
    )
    .plan()
    .unwrap();
    let source = planned(&plan, "a")
        .placements()
        .next()
        .unwrap()
        .source();

    assert_eq!(source.require_unchanged(&metadata(8)), Ok(()));
    let error = source
        .require_unchanged(&metadata(9))
        .unwrap_err();
    assert_eq!(
        *error.cause(),
        Cause::Stability(StabilityError::SourceChanged {
            expected: metadata(8),
            observed: metadata(9),
        })
    );
    assert_eq!(
        portable(&error),
        "Source changed after planning: expected 8 bytes modified at 1 ns, \
         observed 9 bytes modified at 1 ns for tags (sample=1) in stream \
         \"a\":\n\n    /data/a-1.dat"
    );
}

#[test]
fn inspection_results_may_arrive_in_any_order_but_none_may_lack() {
    let collection = with_samples(
        Collection::new([array_stream("a", ROWS)]),
        "a",
        &["1", "2", "3"],
    );
    let accepted = collection.accepted().unwrap();
    let results = collection.inspect(accepted.sources());
    let codes = |results: Vec<_>| -> Vec<_> {
        accepted
            .clone()
            .inspected(results)
            .unwrap_err()
            .iter()
            .map(portable)
            .collect()
    };

    let mut reversed = results.clone();
    reversed.reverse();
    assert_eq!(
        accepted.clone().inspected(reversed),
        accepted
            .clone()
            .inspected(results.clone())
    );

    // The second source has no result and the first one has two.
    assert_eq!(
        codes(vec![
            results[2].clone(),
            results[0].clone(),
            results[0].clone(),
        ]),
        [
            "Inspection result without an accepted source for tags \
             (sample=1) in stream \"a\":\n\n    /data/a-1.dat",
            "Source was not inspected for tags (sample=2) in stream \
             \"a\":\n\n    /data/a-2.dat",
        ]
    );
}

#[test]
fn impossible_decoded_sizes_are_refused() {
    let inspect = |payload, size| {
        Inspection::try_new(
            payload,
            ByteCount::new(size),
            Fingerprint::Unchecked,
        )
        .map(drop)
        .map_err(|error| error.code())
    };
    let doubles = |shape: &[u64]| array(shape, DataType::F64);

    assert_eq!(inspect(doubles(&[3, 2]), 48), Ok(()));
    assert_eq!(
        inspect(doubles(&[3, 2]), 47),
        Err("inspection-size-too-small")
    );
    assert_eq!(inspect(doubles(&[0, 9]), 0), Ok(()));
    assert_eq!(
        inspect(doubles(&[u64::MAX]), u64::MAX),
        Err("inspection-size-overflow")
    );
    assert_eq!(inspect(array(&[9], DataType::String), 0), Ok(()));
    assert_eq!(inspect(table(&[("x", DataType::F64)], 9), 0), Ok(()));
}

#[test]
fn duplicates_do_not_hide_rejected_candidates() {
    let collection = with_samples(
        Collection::new([array_stream("a", ROWS)]),
        "a",
        &["1", "01", "x"],
    );

    assert_eq!(
        collection.error_codes(),
        ["tags-duplicate", "tag-invalid-value"]
    );
}

#[test]
fn a_path_that_is_not_text_is_a_rejection() {
    let collection = Collection::new([array_stream("a", ROWS)]);
    let manifest = Manifest::try_new(
        collection.stream_set(),
        collection.roots.clone(),
        [Candidate::rejected(
            stream_name("a"),
            path("a-1.dat"),
            RejectionReason::NotUtf8,
        )],
    )
    .unwrap();

    assert_eq!(
        portable(manifest.rejected()[0].diagnostic()),
        "Path is not valid UTF-8 in stream \"a\":\n\n    /data/a-1.dat"
    );
}

// --- Join --------------------------------------------------------------

#[test]
fn inner_join_keeps_the_intersection_and_returns_the_rest() {
    let collection = Collection::new([inner("a"), inner("b")]);
    let collection = with_samples(collection, "a", &["1", "2", "3"]);
    let plan = with_samples(collection, "b", &["2", "3", "4"]).plan();
    let plan = plan.unwrap();

    assert_eq!(record_order(&plan), ["(sample=2)", "(sample=3)"]);
    let dropped: Vec<_> = plan
        .dropped()
        .iter()
        .map(|record| {
            (
                record.tags().to_string(),
                record.sources().head.1.clone(),
                record.missing_from().head.clone(),
            )
        })
        .collect();
    assert_eq!(
        dropped,
        [
            (
                "(sample=1)".to_owned(),
                path("a-1.dat"),
                stream_name("b")
            ),
            (
                "(sample=4)".to_owned(),
                path("b-4.dat"),
                stream_name("a")
            ),
        ]
    );
    assert_eq!(
        portable(&plan.warnings()[0]),
        "Dropped a record of \"a\" that \"b\" lacks for tags (sample=1):\n\n    \
         /data/a-1.dat"
    );
}

#[test]
fn exact_stream_never_loses_a_record_to_an_inner_one() {
    let streams = [array_stream("exact", ROWS), inner("inner")];
    let collection = Collection::new(streams);
    let more_inner = with_samples(
        with_samples(collection.clone(), "exact", &["1"]),
        "inner",
        &["1", "2"],
    );
    let more_exact = with_samples(
        with_samples(collection, "exact", &["1", "2"]),
        "inner",
        &["1"],
    );

    assert_eq!(
        more_inner
            .plan()
            .unwrap()
            .dropped()
            .len(),
        1
    );
    assert_eq!(
        more_exact.errors(),
        ["Missing tags (sample=2) from stream \"inner\"."]
    );
}

#[test]
fn gap_outside_a_group_keeps_the_record_subset_known() {
    let collection =
        Collection::new([array_stream("a", ROWS), optional("b")]);
    let collection = with_samples(collection, "a", &["1", "2", "3"]);
    let plan = with_samples(collection, "b", &["1", "3", "9"]).plan();
    let plan = plan.unwrap();

    let records: Vec<_> = planned(&plan, "b")
        .placements()
        .map(|p| {
            plan.record(p.record())
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(records, ["(sample=1)", "(sample=3)"]);
    assert_eq!(ranges(&plan, "b"), [(0, 1), (1, 1)]);

    let codes: Vec<_> = plan
        .warnings()
        .iter()
        .map(Diagnostic::code)
        .collect();
    assert_eq!(codes, ["record-dropped", "record-gap"]);
}

#[test]
fn a_dropped_file_is_named_below_its_own_root() {
    let roots = roots(&["/data", "/archive"]);
    let mut collection = with_samples(
        with_samples(
            Collection::new([inner("a"), inner("b")]),
            "a",
            &["1"],
        ),
        "b",
        &["1", "2"],
    );
    // The file that will be dropped is the only one below the second root.
    collection.files[2].path = path_in(&roots, 1, "b-2.dat");
    collection.roots = roots.clone();
    let plan = collection.plan().unwrap();

    let [record] = plan.dropped() else {
        panic!("expected one dropped record: {:?}", plan.dropped())
    };
    let (_, dropped) = &record.sources().head;
    assert_eq!(dropped.full(), path_in(&roots, 1, "b-2.dat").full());
    assert_eq!(
        plan.roots().get(dropped.root().id()),
        Some(dropped.root())
    );
    assert_eq!(
        portable(&plan.warnings()[0]),
        "Dropped a record of \"b\" that \"a\" lacks for tags (sample=2):\n\n    \
         /archive/b-2.dat"
    );
}

#[test]
fn streams_that_cannot_match_are_errors() {
    let disjoint = Collection::new([inner("a"), inner("b")]);
    let disjoint = with_samples(disjoint, "a", &["1"]);
    let disjoint = with_samples(disjoint, "b", &["2"]);
    assert_eq!(
        disjoint.errors(),
        [
            "No record is present in every required stream.",
            "Dropped a record of \"a\" that \"b\" lacks for tags \
             (sample=1):\n\n    /data/a-1.dat",
            "Dropped a record of \"b\" that \"a\" lacks for tags \
             (sample=2):\n\n    /data/b-2.dat",
        ]
    );

    let empty =
        Collection::new([array_stream("a", ROWS), inner("b")]);
    let empty = with_samples(empty, "a", &["1"]);
    assert_eq!(empty.error_codes(), ["stream-empty"]);

    let useless =
        Collection::new([array_stream("a", ROWS), optional("b")]);
    let useless = with_samples(useless, "a", &["1"]);
    let useless = with_samples(useless, "b", &["2"]);
    assert_eq!(
        useless.error_codes(),
        ["stream-never-matches", "record-dropped"]
    );
}

/// The record is known in one file, so its absence needs an explanation.
#[test]
fn a_later_error_does_not_hide_what_matching_left_out() {
    let collection = Collection::new([
        array_stream("a", ROWS),
        inner("b"),
        optional("c"),
    ]);
    let collection = with_samples(collection, "b", &["1", "2"]);
    let collection = with_samples(collection, "c", &["1"]);
    let mut collection = with_samples(collection, "a", &["1", "2"]);
    collection = with_samples(collection, "b", &["3"]);
    collection.explicit_order = Some(vec!["1", "2", "3"]);

    assert_eq!(
        collection.error_codes(),
        ["order-unknown-record", "record-dropped", "record-gap"]
    );
}

#[test]
fn sources_that_differ_only_in_other_tags_are_ambiguous() {
    let stream = StreamDef {
        schema: schema(&[
            ("sample", UNSIGNED),
            ("channel", UNSIGNED),
        ]),
        ..array_stream("a", ROWS)
    };
    let payload = array(&[1], DataType::F64);
    let collection = Collection::new([stream])
        .tagged(
            "a",
            "c2.dat",
            &[("sample", "1"), ("channel", "2")],
            payload.clone(),
            8,
        )
        .tagged(
            "a",
            "c1.dat",
            &[("sample", "1"), ("channel", "1")],
            payload,
            8,
        );

    assert_eq!(
        collection.errors(),
        ["Several sources match one record for tags (sample=1) in \
          stream \"a\":\n\n    /data/c1.dat\n    /data/c2.dat"]
    );
}

#[test]
fn sources_of_an_undefined_stream_are_refused() {
    let collection = with_samples(
        Collection::new([array_stream("a", ROWS)]),
        "b",
        &["1"],
    );

    assert_eq!(collection.error_codes(), ["stream-unknown"]);
}

// --- Ordering ----------------------------------------------------------

#[test]
fn numbers_order_numerically_in_either_direction() {
    let mut collection = with_samples(
        Collection::new([array_stream("a", ROWS)]),
        "a",
        &["10", "2", "1"],
    );
    assert_eq!(
        record_order(&collection.plan().unwrap()),
        ["(sample=1)", "(sample=2)", "(sample=10)"]
    );

    collection.order = vec![(tag("sample"), Direction::Descending)];
    assert_eq!(
        record_order(&collection.plan().unwrap()),
        ["(sample=10)", "(sample=2)", "(sample=1)"]
    );
}

#[test]
fn fields_apply_in_turn_and_ties_use_all_match_tags() {
    let stream = StreamDef {
        schema: schema(&[("run", UNSIGNED), ("shard", UNSIGNED)]),
        ..array_stream("a", ROWS)
    };
    let mut collection = Collection::new([stream]);
    collection.match_tags = vec![tag("run"), tag("shard")];
    for (run, shard) in [("2", "1"), ("1", "2"), ("1", "1")] {
        collection = collection.tagged(
            "a",
            &format!("{run}-{shard}.dat"),
            &[("run", run), ("shard", shard)],
            array(&[1], DataType::F64),
            8,
        );
    }

    collection.order = vec![
        (tag("shard"), Direction::Descending),
        (tag("run"), Direction::Ascending),
    ];
    assert_eq!(
        record_order(&collection.plan().unwrap()),
        ["(run=1, shard=2)", "(run=1, shard=1)", "(run=2, shard=1)"]
    );

    collection.order = vec![(tag("run"), Direction::Descending)];
    assert_eq!(
        record_order(&collection.plan().unwrap()),
        ["(run=2, shard=1)", "(run=1, shard=1)", "(run=1, shard=2)"]
    );
}

#[test]
fn order_fields_must_be_distinct_match_tags() {
    let mut collection = with_samples(
        Collection::new([array_stream("a", ROWS)]),
        "a",
        &["1", "2"],
    );
    collection.order = ["run", "sample", "shard"]
        .map(|name| (tag(name), Direction::Ascending))
        .into();
    assert_eq!(
        collection.errors(),
        [
            "Cannot order by \"run\", which is not one of the match tags.",
            "Cannot order by \"shard\", which is not one of the match tags.",
        ]
    );

    let field = OrderField {
        name: tag("sample"),
        direction: Direction::Ascending,
    };
    assert_eq!(
        TagOrder::try_new(nonempty![field.clone(), field.clone()]),
        Err(OrderingError::RepeatedField {
            name: tag("sample")
        })
    );
}

#[test]
fn explicit_order_is_followed_and_must_name_each_record_once() {
    let mut collection = with_samples(
        Collection::new([array_stream("a", ROWS)]),
        "a",
        &["1", "2", "3"],
    );
    collection.explicit_order = Some(vec!["03", "1", "2"]);
    assert_eq!(
        record_order(&collection.plan().unwrap()),
        ["(sample=3)", "(sample=1)", "(sample=2)"]
    );

    collection.explicit_order = Some(vec!["1", "7"]);
    assert_eq!(
        collection.errors(),
        [
            "The explicit order lists an unknown record for tags \
             (sample=7).",
            "The explicit order does not list a record for tags \
             (sample=2).",
            "The explicit order does not list a record for tags \
             (sample=3).",
        ]
    );

    let streams = collection.stream_set();
    let repeated = nonempty![
        sample(&streams, "1"),
        sample(&streams, "2"),
        sample(&streams, "01"),
    ];
    assert_eq!(
        ExplicitOrder::try_new(repeated),
        Err(OrderingError::RepeatedRecord {
            tags: sample(&streams, "1")
        })
    );
}

// --- Alignment ---------------------------------------------------------

#[test]
fn alignment_counts_samples_along_each_collection_axis() {
    let sideways =
        CollectionOperation::Concatenate { axis: Axis::new(1) };
    let collection = Collection::new([
        array_stream("columns", sideways),
        array_stream("images", STACK),
        array_stream("labels", ROWS),
    ])
    .aligned("examples", &["columns", "images", "labels"]);

    let aligned = collection
        .clone()
        .array("columns", "1", &[9, 1])
        .array("images", "1", &[28, 28])
        .array("labels", "1", &[1]);
    assert!(aligned.plan().is_ok());

    let misaligned = collection
        .array("columns", "1", &[9, 4])
        .array("images", "1", &[28, 28])
        .array("labels", "1", &[4]);
    assert_eq!(
        misaligned.errors(),
        ["Shape mismatch for tags (sample=1):\n\n    \
          columns: [9, 4] (axis 1: 4)\n    \
          images:  [28, 28] (stacked: 1)\n    \
          labels:  [4]\n\n\
          Expected equal sample counts in alignment group \"examples\"."]
    );
}

#[test]
fn alignment_groups_need_two_defined_streams() {
    let group = |members: &[&str]| {
        AlignmentGroup::try_new(
            GroupName::try_new("g").unwrap(),
            members
                .iter()
                .map(|name| stream_name(name)),
        )
    };
    assert!(group(&["a", "b"]).is_ok());
    assert_eq!(
        group(&["a", "a"]),
        Err(AlignmentError::TooFewMembers)
    );

    let undefined = with_samples(
        Collection::new([array_stream("a", ROWS)]),
        "a",
        &["1"],
    )
    .aligned("g", &["a", "z"]);
    assert_eq!(
        undefined.errors(),
        [
            "Aligned stream \"z\" is not defined in alignment group \"g\"."
        ]
    );
}

#[test]
fn a_gap_matters_only_to_groups_that_contain_the_stream() {
    let collection = Collection::new([
        array_stream("a", ROWS),
        array_stream("b", ROWS),
        optional("c"),
    ]);
    let collection = with_samples(collection, "a", &["1", "2"]);
    let collection = with_samples(collection, "b", &["1", "2"]);
    let collection = with_samples(collection, "c", &["1"]);

    let apart = collection
        .clone()
        .aligned("g", &["a", "b"])
        .plan()
        .unwrap();
    let codes: Vec<_> = apart
        .warnings()
        .iter()
        .map(Diagnostic::code)
        .collect();
    assert_eq!(codes, ["record-gap"]);

    let member = collection.aligned("g", &["a", "c"]);
    assert_eq!(member.error_codes(), ["alignment-record-missing"]);
}

#[test]
fn the_order_of_groups_never_changes_the_result() {
    let first = ("first", vec![stream_name("a"), stream_name("b")]);
    let second = ("second", vec![stream_name("a"), stream_name("c")]);
    let with_groups = |groups, rows_of_a| {
        let mut collection = Collection::new(
            ["a", "b", "c"].map(|name| array_stream(name, ROWS)),
        )
        .array("a", "1", &[rows_of_a])
        .array("b", "1", &[1])
        .array("c", "1", &[1]);
        collection.groups = groups;
        collection
    };
    let sorted = vec![first.clone(), second.clone()];
    let reversed = vec![second, first];

    let plan = with_groups(sorted.clone(), 1)
        .plan()
        .unwrap();
    let names: Vec<_> = plan
        .alignment()
        .iter()
        .map(|group| group.name().as_str())
        .collect();
    assert_eq!(names, ["first", "second"]);
    assert_eq!(with_groups(reversed.clone(), 1).plan(), Ok(plan));

    // Both groups are misaligned, so the order of errors is visible too.
    let errors = with_groups(sorted, 2).errors();
    assert_eq!(errors.len(), 2);
    assert_eq!(with_groups(reversed, 2).errors(), errors);
}

#[test]
fn two_groups_with_one_name_are_refused() {
    let collection = Collection::new([
        array_stream("a", ROWS),
        array_stream("b", ROWS),
    ])
    .aligned("g", &["a", "b"])
    .aligned("g", &["b", "a"])
    .array("a", "1", &[1])
    .array("b", "1", &[1]);

    assert_eq!(
        collection.error_codes(),
        ["alignment-duplicate-group"]
    );
}

// --- Outputs, datatypes and destinations -------------------------------

#[test]
fn concatenated_sources_fill_consecutive_ranges() {
    let plan = Collection::new([array_stream("a", ROWS)])
        .array("a", "1", &[100, 64])
        .array("a", "2", &[250, 64])
        .array("a", "3", &[0, 64])
        .array("a", "4", &[75, 64])
        .plan()
        .unwrap();

    assert_eq!(output_shape(&plan, "a"), [425, 64]);
    assert_eq!(
        ranges(&plan, "a"),
        [(0, 100), (100, 250), (350, 0), (350, 75)]
    );
}

#[test]
fn every_incompatible_file_is_named_with_its_shape() {
    let errors = Collection::new([array_stream("a", ROWS)])
        .array("a", "1", &[100, 64])
        .array("a", "2", &[250, 32])
        .array("a", "3", &[75])
        .errors();

    assert_eq!(errors.len(), 2);
    assert_eq!(
        errors[0],
        "Expected shape [100, 64], observed [250, 32] for tags \
         (sample=2) in stream \"a\":\n\n    /data/a-2.dat"
    );
}

#[test]
fn mixed_datatypes_need_a_declared_lossless_target() {
    let files = |collection: Collection| {
        collection
            .file("a", "1", array(&[2], DataType::F32), 8)
            .file("a", "2", array(&[2], DataType::F64), 16)
    };

    let exact = files(Collection::new([array_stream("a", ROWS)]));
    assert_eq!(
        exact.errors(),
        [
            "Expected datatype f32, observed f64 for tags (sample=2) in \
          stream \"a\":\n\n    /data/a-2.dat"
        ]
    );

    let widened = files(Collection::new([converted_stream(
        "a",
        DataType::F64,
    )]))
    .plan()
    .unwrap();
    let casts: Vec<_> = array_output(&widened, "a")
        .batches()
        .iter()
        .flat_map(Batch::contributions)
        .map(|c| match c.part().conversion() {
            Conversion::Unchanged => None,
            Conversion::Lossless(cast) => {
                Some((cast.from(), cast.to()))
            }
        })
        .collect();
    assert_eq!(casts, [Some((DataType::F32, DataType::F64)), None]);
    // One 8-byte file and its 16-byte converted copy.
    assert_eq!(widened.estimated_active_memory(), ByteCount::new(24));

    let narrowed = files(Collection::new([converted_stream(
        "a",
        DataType::F32,
    )]));
    assert_eq!(narrowed.error_codes(), ["datatype-lossy"]);
}

#[test]
fn plan_records_the_layout_of_the_complete_dataset() {
    let layout = |collection: &Collection| {
        let plan = collection.plan().unwrap();
        array_output(&plan, "a")
            .layout()
            .clone()
    };
    let chunk = |dimensions: [u64; 2]| {
        let [rows, columns] =
            dimensions.map(|length| length.try_into().unwrap());
        ChunkShape::new(nonempty![rows, columns])
    };
    let chunked =
        |dimensions| StorageLayout::Chunked(chunk(dimensions));
    let mut collection = Collection::new([array_stream("a", ROWS)])
        .array("a", "1", &[10, 2])
        .array("a", "2", &[6, 2]);

    // 16 rows of two 8-byte values, with 64 bytes per chunk. Rows are
    // divided until a chunk is within the 10 of a source, and once more
    // because they are still the largest dimension.
    assert_eq!(layout(&collection), chunked([4, 2]));

    let StreamOutput::Array { chunking, .. } =
        &mut collection.streams[0].output
    else {
        unreachable!()
    };
    *chunking = Chunking::Shape(chunk([100, 1]));
    assert_eq!(layout(&collection), chunked([16, 1]));

    let empty = Collection::new([array_stream("a", ROWS)]).array(
        "a",
        "1",
        &[0, 2],
    );
    assert_eq!(layout(&empty), StorageLayout::Contiguous);
}

#[test]
fn declared_chunk_shape_of_another_rank_is_refused() {
    let mut stream = array_stream("a", STACK);
    if let StreamOutput::Array { chunking, .. } = &mut stream.output {
        *chunking = Chunking::Shape(ChunkShape::new(nonempty![
            NonZeroU64::MIN
        ]));
    }

    assert_eq!(
        Collection::new([stream])
            .array("a", "1", &[4])
            .errors(),
        [
            "Chunk shape [1] does not have the 2 dimensions of output shape \
          [1, 4] in stream \"a\"."
        ]
    );
}

#[test]
fn an_output_of_more_than_31_dimensions_is_refused() {
    let sources = |rank| {
        Collection::new([array_stream("a", STACK)])
            .array("a", "1", &vec![1; rank])
            .array("a", "2", &vec![1; rank])
    };

    sources(30).plan().unwrap();
    let errors = sources(31);
    assert_eq!(errors.error_codes(), ["output-rank"]);
    let error = &errors.errors()[0];
    assert!(
        error.starts_with("Output shape [2, 1, ")
            && error.ends_with(
                "] has 32 dimensions, but an HDF5 output can have at most 31 in \
          stream \"a\"."
            ),
        "{error}"
    );
}

#[test]
fn chunks_follow_the_longest_source_along_the_collection_axis() {
    let sideways =
        CollectionOperation::Concatenate { axis: Axis::new(1) };
    let plan = Collection::new([array_stream("a", sideways)])
        .array("a", "1", &[4, 1])
        .array("a", "2", &[4, 2])
        .array("a", "3", &[4, 1])
        .plan()
        .unwrap();

    // The dataset has 128 bytes for a target of 64. It is divided along the
    // collection axis, where the longest source has two positions.
    let [rows, columns] =
        [4, 2].map(|length| NonZeroU64::new(length).unwrap());
    assert_eq!(
        array_output(&plan, "a").layout(),
        &StorageLayout::Chunked(ChunkShape::new(nonempty![
            rows, columns
        ]))
    );
}

#[test]
fn compression_is_part_of_the_plan() {
    let deflate = ArrayCompression::Deflate(DeflateLevel::SMALLEST);
    let plan = Collection::new([
        compressed(array_stream("a", ROWS), deflate),
        array_stream("b", ROWS),
    ])
    .array("a", "1", &[1])
    .array("b", "1", &[1])
    .plan()
    .unwrap();

    assert_eq!(array_output(&plan, "a").compression(), deflate);
    assert_eq!(
        array_output(&plan, "b").compression(),
        ArrayCompression::None
    );
}

#[test]
fn tables_append_rows_under_one_schema() {
    let columns = [("id", DataType::U64), ("x", DataType::F32)];
    let collection = Collection::new([table_stream("weather")])
        .file("weather", "1", table(&columns, 3), 40)
        .file("weather", "2", table(&columns, 4), 50);

    let plan = collection.plan().unwrap();
    assert!(matches!(
        planned(&plan, "weather").output(),
        PlannedOutput::Table(table) if table.rows().get() == 7
    ));
    assert_eq!(ranges(&plan, "weather"), [(0, 3), (3, 4)]);
    assert_eq!(plan.estimated_output_size(), ByteCount::new(84));

    let reordered = [columns[1], columns[0]];
    let errors = collection
        .file("weather", "3", table(&reordered, 1), 12)
        .errors();
    assert_eq!(
        errors,
        [
            "Expected columns [id: u64, x: f32], observed [x: f32, id: \
          u64] for tags (sample=3) in stream \"weather\":\n\n    \
          /data/weather-3.dat"
        ]
    );
}

#[test]
fn payload_of_the_wrong_kind_is_refused() {
    let columns = [("x", DataType::F64)];
    let as_array = Collection::new([array_stream("a", ROWS)]).file(
        "a",
        "1",
        table(&columns, 1),
        8,
    );
    let as_table = Collection::new([table_stream("a")]).file(
        "a",
        "1",
        array(&[1], DataType::F64),
        8,
    );

    for collection in [as_array, as_table] {
        assert!(matches!(
            collection
                .plan()
                .unwrap_err()
                .head
                .cause(),
            Cause::Output(OutputError::PayloadKind { .. })
        ));
    }
}

#[test]
fn a_wrong_kind_does_not_hide_problems_of_the_other_files() {
    let collection = Collection::new([array_stream("a", ROWS)])
        .array("a", "1", &[1, 4])
        .array("a", "2", &[1, 5])
        .file("a", "3", table(&[("x", DataType::F64)], 1), 8);

    assert_eq!(
        collection.error_codes(),
        ["output-payload-kind", "shape-incompatible"]
    );
}

#[test]
fn an_array_contribution_carries_the_region_it_fills() {
    let sideways =
        CollectionOperation::Concatenate { axis: Axis::new(1) };
    let regions = |operation| {
        let plan = Collection::new([array_stream("a", operation)])
            .array("a", "1", &[9, 4])
            .array("a", "2", &[9, 4])
            .plan()
            .unwrap();
        array_output(&plan, "a")
            .batches()
            .iter()
            .flat_map(Batch::contributions)
            .map(|contribution| {
                assert_eq!(
                    contribution.part().shape().dimensions(),
                    [9, 4]
                );
                contribution
                    .part()
                    .region()
                    .iter()
                    .map(|r| (r.offset().get(), r.length().get()))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };

    assert_eq!(regions(ROWS), [[(0, 9), (0, 4)], [(9, 9), (0, 4)]]);
    assert_eq!(
        regions(sideways),
        [[(0, 9), (0, 4)], [(0, 9), (4, 4)]]
    );
    assert_eq!(
        regions(STACK),
        [[(0, 1), (0, 9), (0, 4)], [(1, 1), (0, 9), (0, 4)],]
    );
}

#[test]
fn overflowing_sizes_name_the_place_they_occur_in() {
    let columns = [("x", DataType::U8)];
    let rows = Collection::new([table_stream("a")])
        .file("a", "1", table(&columns, u64::MAX), 1)
        .file("a", "2", table(&columns, 1), 1);
    assert_eq!(rows.error_codes(), ["shape-overflow"]);

    let half = 1 << 63;
    let bytes = |collection: Collection, stream, sample| {
        collection.file(
            stream,
            sample,
            array(&[half], DataType::U8),
            half,
        )
    };
    let one_file = bytes(
        Collection::new([converted_stream("a", DataType::F64)]),
        "a",
        "1",
    );
    assert_eq!(
        one_file.errors(),
        [
            "Estimated total size overflows u64 for tags (sample=1) in \
          stream \"a\":\n\n    /data/a-1.dat"
        ]
    );

    let stacked = ["a", "b"].map(|name| array_stream(name, STACK));
    let one_stream = bytes(
        bytes(Collection::new([stacked[0].clone()]), "a", "1"),
        "a",
        "2",
    );
    assert_eq!(
        one_stream.errors(),
        ["Estimated total size overflows u64 in stream \"a\"."]
    );

    let together =
        bytes(bytes(Collection::new(stacked), "a", "1"), "b", "1");
    assert_eq!(
        together.errors(),
        ["Estimated total size overflows u64."]
    );
}

/// The size is computed last, when everything else is known to be right.
#[test]
fn an_overflowing_size_does_not_hide_what_matching_left_out() {
    let half = 1 << 63;
    let collection =
        Collection::new([array_stream("a", STACK), inner("b")]);
    let collection = with_samples(collection, "b", &["1", "2", "3"]);
    let collection = ["1", "2"].into_iter().fold(
        collection,
        |collection, sample| {
            collection.file(
                "a",
                sample,
                array(&[half], DataType::U8),
                half,
            )
        },
    );

    let codes = collection.error_codes();

    assert_eq!(codes.len(), 2, "{codes:?}");
    assert_eq!(codes[1], "record-dropped");
}

// --- Companion tags ----------------------------------------------------

#[test]
fn companion_tags_repeat_over_the_ranges_of_the_output() {
    let plan = Collection::new([companion(array_stream("a", ROWS))])
        .array("a", "101", &[15])
        .array("a", "100", &[20])
        .plan()
        .unwrap();
    let tags = planned(&plan, "a")
        .companion_tags()
        .unwrap();

    let ranges: Vec<_> = tags
        .contributions()
        .map(|(tags, range)| {
            (
                tags.to_string(),
                range.offset().get(),
                range.length().get(),
            )
        })
        .collect();
    assert_eq!(
        ranges,
        [
            ("(sample=100)".to_owned(), 0, 20),
            ("(sample=101)".to_owned(), 20, 15),
        ]
    );
    assert_eq!(tags.length().get(), 35);
    assert_eq!(tags.axis(), Axis::new(0));
    assert_eq!(tags.fields().count(), 1);
}

#[test]
fn stacked_sources_get_one_companion_value_each() {
    let plan = Collection::new([companion(array_stream("a", STACK))])
        .array("a", "1", &[4, 4])
        .array("a", "2", &[4, 4])
        .plan()
        .unwrap();

    let tags = planned(&plan, "a")
        .companion_tags()
        .unwrap();
    assert_eq!(tags.length().get(), 2);
}

#[test]
fn ranges_and_companion_tags_lie_on_the_collection_axis() {
    let sideways =
        CollectionOperation::Concatenate { axis: Axis::new(1) };
    let plan =
        Collection::new([companion(array_stream("a", sideways))])
            .array("a", "1", &[9, 4])
            .array("a", "2", &[9, 3])
            .plan()
            .unwrap();
    let stream = planned(&plan, "a");
    let tags = stream.companion_tags().unwrap();

    assert_eq!(tags.axis(), Axis::new(1));
    assert_eq!(tags.length().get(), 7);
    assert_eq!(ranges(&plan, "a"), [(0, 4), (4, 3)]);
    assert!(
        stream
            .placements()
            .all(|placement| placement.range().axis() == Axis::new(1))
    );
    assert!(
        tags.contributions()
            .all(|(_, range)| range.axis() == Axis::new(1))
    );
}

#[test]
fn companion_buffers_count_towards_the_estimates() {
    let estimate = |stream| {
        let plan = Collection::new([stream])
            .array("a", "1", &[20])
            .array("a", "2", &[15])
            .plan()
            .unwrap();
        (
            planned(&plan, "a")
                .companion_tags()
                .is_some(),
            plan.estimated_output_size().get(),
            plan.estimated_active_memory().get(),
        )
    };

    assert_eq!(
        estimate(array_stream("a", ROWS)),
        (false, 35 * 8, 20 * 8)
    );
    assert_eq!(
        estimate(companion(array_stream("a", ROWS))),
        // The buffer may hold the tags of both files at once, in five
        // forms.
        (true, 35 * 16, 20 * 8 + 5 * 35 * 8)
    );
}

#[test]
fn text_counts_with_its_length_in_the_estimates() {
    const INTEGER: u64 = 8;
    const TEXT_OVERHEAD: u64 = 32;
    let stream = companion(StreamDef {
        schema: schema(&[
            ("sample", UNSIGNED),
            ("side", TagSpec::String),
            ("angle", TagSpec::Decimal { digits: None }),
        ]),
        ..array_stream("a", ROWS)
    });
    let texts = array(&[2], DataType::String);
    let plan = Collection::new([stream])
        .tagged(
            "a",
            "1.dat",
            &[("sample", "1"), ("side", "right"), ("angle", "12.5")],
            texts.clone(),
            100,
        )
        .tagged(
            "a",
            "2.dat",
            &[("sample", "2"), ("side", "up"), ("angle", "7")],
            texts,
            30,
        )
        .plan()
        .unwrap();

    // Text has no fixed width, so the decoded size stands in for it.
    // Each tag beside an array takes the space of its longest value.
    assert_eq!(
        plan.estimated_output_size().get(),
        100 + 30 + 4 * (INTEGER + 5 + 4)
    );
    let long = INTEGER + 2 * TEXT_OVERHEAD + 5 + 4;
    // Texts are copied to a chunk of references. All four positions fit in
    // one chunk and count as the longest row, in five forms.
    assert_eq!(
        plan.estimated_active_memory().get(),
        2 * 100 + 4 * 16 + 5 * 4 * long
    );
}

#[test]
fn long_texts_and_those_beside_tables_count_one_by_one() {
    let estimate = |stream: StreamDef, texts: [&str; 2]| {
        let payload = match stream.output {
            StreamOutput::Array { .. } => array(&[2], DataType::F64),
            StreamOutput::Table { .. } => {
                table(&[("x", DataType::F64)], 2)
            }
        };
        let stream = companion(StreamDef {
            schema: schema(&[
                ("sample", UNSIGNED),
                ("side", TagSpec::String),
            ]),
            ..stream
        });
        [("1", texts[0]), ("2", texts[1])]
            .into_iter()
            .fold(
                Collection::new([stream]),
                |files, (sample, side)| {
                    files.tagged(
                        "a",
                        &format!("{sample}.dat"),
                        &[("sample", sample), ("side", side)],
                        payload.clone(),
                        16,
                    )
                },
            )
            .plan()
            .unwrap()
            .estimated_output_size()
            .get()
    };
    let numbers = 4 * 8 + 4 * 8;
    let (limit, long) = ("x".repeat(256), "x".repeat(257));

    let arrays = || array_stream("a", ROWS);
    assert_eq!(estimate(arrays(), [&limit, "y"]), numbers + 4 * 256);
    assert_eq!(
        estimate(arrays(), [&long, "y"]),
        numbers + 2 * (32 + 257) + 2 * (32 + 1)
    );
    assert_eq!(
        estimate(table_stream("a"), [&limit, "y"]),
        numbers + 2 * (32 + 256) + 2 * (32 + 1)
    );
}

#[test]
fn the_longest_value_of_a_tag_decides_its_encoding() {
    let texts = |sides: [&str; 2]| {
        let stream = companion(StreamDef {
            schema: schema(&[
                ("sample", UNSIGNED),
                ("side", TagSpec::String),
                ("angle", TagSpec::Decimal { digits: None }),
            ]),
            ..array_stream("a", ROWS)
        });
        let plan = [("1", sides[0], "7"), ("2", sides[1], "12.50")]
            .into_iter()
            .fold(
                Collection::new([stream]),
                |files, (sample, side, angle)| {
                    files.tagged(
                        "a",
                        &format!("{sample}.dat"),
                        &[
                            ("sample", sample),
                            ("side", side),
                            ("angle", angle),
                        ],
                        array(&[2], DataType::F64),
                        16,
                    )
                },
            )
            .plan()
            .unwrap();
        let tags = planned(&plan, "a")
            .companion_tags()
            .unwrap();
        ["sample", "side", "angle"]
            .map(|name| tags.text_encoding(&tag(name)))
    };
    let fixed = |bytes| {
        Some(TextEncoding::Fixed(
            FixedTextLength::holding(bytes).unwrap(),
        ))
    };

    // Bytes count, not characters, and decimals in their exact form.
    assert_eq!(
        texts(["up", "\u{3b1}\u{3b2}"]),
        [None, fixed(4), fixed("12.5".len())]
    );
    assert_eq!(
        texts([&"x".repeat(257), "up"]),
        [None, Some(TextEncoding::Variable), fixed(4)]
    );
}

/// Its tags are stored nowhere, so they decide nothing.
#[test]
fn tags_of_a_source_without_rows_do_not_count() {
    let estimates = |empty_side: &str| {
        let stream = companion(StreamDef {
            schema: schema(&[
                ("sample", UNSIGNED),
                ("side", TagSpec::String),
            ]),
            ..array_stream("a", ROWS)
        });
        let plan = [("1", "y", 1000), ("2", empty_side, 0)]
            .into_iter()
            .fold(
                Collection::new([stream]),
                |files, (sample, side, rows)| {
                    files.tagged(
                        "a",
                        &format!("{sample}.dat"),
                        &[("sample", sample), ("side", side)],
                        array(&[rows], DataType::F64),
                        rows * 8,
                    )
                },
            )
            .plan()
            .unwrap();
        (
            planned(&plan, "a")
                .companion_tags()
                .unwrap()
                .text_encoding(&tag("side")),
            plan.estimated_output_size(),
            plan.estimated_active_memory(),
        )
    };

    let one_byte =
        TextEncoding::Fixed(FixedTextLength::holding(1).unwrap());
    let expected = estimates("z");
    assert_eq!(expected.0, Some(one_byte));
    assert_eq!(estimates(&"x".repeat(257)), expected);
}

#[test]
fn an_unfinished_row_group_counts_once_for_a_table() {
    let group = ROW_GROUP_ROWS.get();
    let columns = [("x", DataType::F64), ("n", DataType::I32)];
    let active = |rows: &[u64]| {
        rows.iter()
            .zip(1..)
            .fold(
                Collection::new([table_stream("a")]),
                |files, (rows, sample)| {
                    files.file(
                        "a",
                        &sample.to_string(),
                        table(&columns, *rows),
                        rows * 12,
                    )
                },
            )
            .plan()
            .unwrap()
            .estimated_active_memory()
            .get()
    };

    // The rows of a group count twice, with five bytes per value.
    let buffer = |rows: u64| rows * (2 * 12 + 2 * 5);
    assert_eq!(active(&[10, 20, 5]), 20 * 12 + buffer(35));
    assert_eq!(
        active(&[group - 1, 1]),
        (group - 1) * 12 + buffer(group)
    );
    assert_eq!(
        active(&[3 * group, 1]),
        3 * group * 12 + buffer(group)
    );
}

#[test]
fn a_row_group_with_texts_counts_the_sources_that_share_it() {
    let group = ROW_GROUP_ROWS.get();
    let buffer = |sources: &[(u64, u64)]| {
        let plan = sources
            .iter()
            .zip(1..)
            .fold(
                Collection::new([table_stream("a")]),
                |files, ((rows, size), sample)| {
                    files.file(
                        "a",
                        &sample.to_string(),
                        table(&[("t", DataType::String)], *rows),
                        *size,
                    )
                },
            )
            .plan()
            .unwrap();
        let largest = sources
            .iter()
            .map(|(_, size)| *size)
            .max();
        let rows: u64 = sources
            .iter()
            .map(|(rows, _)| *rows)
            .sum();
        // The texts count twice, with five bytes in each row.
        (plan.estimated_active_memory().get()
            - largest.unwrap()
            - 5 * rows.min(group))
            / 2
    };

    assert_eq!(buffer(&[(1, 100), (1, 20), (1, 3)]), 123);
    // The second source has the last row of a group, the third the first
    // row of the next one.
    assert_eq!(
        buffer(&[(group - 1, 100), (1, 20), (1, 90), (1, 9)]),
        120
    );
    // The second source has rows in both groups, or in three.
    assert_eq!(
        buffer(&[(group - 1, 10), (2, 20), (1, 90), (1, 9)]),
        119
    );
    assert_eq!(
        buffer(&[(group - 1, 10), (group + 2, 20), (1, 90)]),
        110
    );
    // A source without rows is in no group.
    assert_eq!(buffer(&[(0, 50), (group, 60), (0, 70)]), 60);
}

/// The allocator may keep what one stream gave up while the next one is
/// processed, but not more for several.
#[test]
fn the_two_largest_streams_count_together() {
    let plan = Collection::new([
        array_stream("a", ROWS),
        array_stream("b", ROWS),
        array_stream("c", ROWS),
    ])
    .array("a", "1", &[300])
    .array("b", "1", &[20])
    .array("c", "1", &[1000])
    .plan()
    .unwrap();

    assert_eq!(plan.estimated_active_memory().get(), 1300 * 8);
}

#[test]
fn chunk_buffers_count_for_compressed_arrays_and_texts() {
    const CHUNK: u64 = 5 * 8;
    let estimate = |mut stream: StreamDef, datatype, chunk_cache| {
        if let StreamOutput::Array { chunking, .. } =
            &mut stream.output
        {
            *chunking = Chunking::Shape(ChunkShape::new(nonempty![
                NonZeroU64::new(5).unwrap()
            ]));
        }
        Collection {
            chunk_cache: ByteCount::new(chunk_cache),
            ..Collection::new([stream]).file(
                "a",
                "1",
                array(&[10], datatype),
                80,
            )
        }
        .plan()
        .map(|plan| plan.estimated_active_memory().get())
        .map_err(|errors| errors.head.to_string())
    };
    let plain = || array_stream("a", ROWS);
    let small = || {
        compressed(
            plain(),
            ArrayCompression::Deflate(DeflateLevel::FASTEST),
        )
    };
    let number = DataType::F64;

    assert_eq!(estimate(plain(), number, 1000), Ok(80));
    // Two more buffers are for the chunk that is being compressed.
    assert_eq!(
        estimate(small(), number, 1000),
        Ok(80 + 1000 + 2 * CHUNK)
    );
    // The cache holds one chunk, even if that is larger.
    assert_eq!(
        estimate(small(), number, 1),
        Ok(80 + CHUNK + 2 * CHUNK)
    );
    // Texts are copied, and their chunk consists of references.
    assert_eq!(
        estimate(plain(), DataType::String, 1000),
        Ok(2 * 80 + 5 * 16)
    );
    assert_eq!(
        estimate(small(), number, u64::MAX),
        Err("Estimated total size overflows u64 in stream \"a\"."
            .to_owned())
    );
}

#[test]
fn companion_buffers_never_exceed_one_chunk() {
    let chunk = COMPANION_CHUNK_POSITIONS.get();
    let rows = chunk + 10;
    let plan = Collection::new([companion(array_stream("a", ROWS))])
        .array("a", "1", &[rows])
        .plan()
        .unwrap();

    assert_eq!(plan.estimated_output_size().get(), rows * 16);
    assert_eq!(
        plan.estimated_active_memory().get(),
        rows * 8 + 5 * chunk * 8
    );
}

// --- Batches -----------------------------------------------------------

#[test]
fn batches_fill_up_to_whichever_limit_comes_first() {
    let bytes = ByteCount::new(100);
    let collection = |limits| {
        let mut collection =
            Collection::new([array_stream("a", ROWS)]).limits(limits);
        for (index, size) in [60, 40, 1, 1, 100]
            .into_iter()
            .enumerate()
        {
            collection = collection.file(
                "a",
                &index.to_string(),
                array(&[1], DataType::U8),
                size,
            );
        }
        let plan = collection.plan().unwrap();
        batched_files(&plan, "a")
            .iter()
            .map(Vec::len)
            .collect::<Vec<_>>()
    };

    assert_eq!(collection(files_limit(2)), [2, 2, 1]);
    assert_eq!(collection(BatchLimits::Bytes(bytes)), [2, 2, 1]);
    assert_eq!(
        collection(
            BatchLimits::try_new(
                std::num::NonZeroUsize::new(1),
                Some(bytes)
            )
            .unwrap()
        ),
        [1, 1, 1, 1, 1]
    );
    assert_eq!(
        BatchLimits::try_new(None, None),
        Err(BatchError::NoLimit)
    );
}

#[test]
fn estimates_cover_conversions_and_every_stream() {
    let collection = Collection::new([
        converted_stream("a", DataType::F64),
        array_stream("b", ROWS),
    ])
    .limits(files_limit(3))
    .file("a", "1", array(&[2], DataType::F32), 8)
    .file("a", "2", array(&[3], DataType::F32), 12)
    .file("a", "3", array(&[1], DataType::F32), 4)
    .array("b", "1", &[1])
    .array("b", "2", &[1])
    .array("b", "3", &[1]);
    let plan = collection.plan().unwrap();

    assert_eq!(batched_files(&plan, "a").len(), 1);
    // Files are converted one at a time, so only the largest converted
    // copy joins the three loaded files. The memory of the other stream comes on
    // top.
    assert_eq!(
        plan.estimated_active_memory().get(),
        8 + 12 + 4 + 3 * 8 + 3 * 8
    );
    // The output keeps the converted values of `a` and all values of `b`.
    assert_eq!(plan.estimated_output_size().get(), 6 * 8 + 3 * 8);
}

// --- Whole plans -------------------------------------------------------

#[test]
fn independent_problems_are_reported_together() {
    let mut collection = Collection::new([
        array_stream("a", ROWS),
        array_stream("b", ROWS),
    ])
    .array("a", "1", &[1])
    .array("a", "2", &[2, 9])
    .array("b", "1", &[3])
    .array("b", "2", &[2])
    .aligned("g", &["a", "b"])
    .limits(BatchLimits::Bytes(ByteCount::new(30)));
    collection.explicit_order = Some(vec!["1", "2", "3"]);

    assert_eq!(
        collection.error_codes(),
        [
            "order-unknown-record",
            "alignment-count-mismatch",
            "batch-oversized-source",
            "shape-incompatible",
        ]
    );
}

#[test]
fn rejected_candidates_and_failed_matches_are_reported_together() {
    let collection = with_samples(
        Collection::new([
            array_stream("a", ROWS),
            array_stream("b", ROWS),
        ]),
        "a",
        &["1", "x"],
    );

    assert_eq!(
        collection.error_codes(),
        ["tag-invalid-value", "stream-empty"]
    );
}

// --- Diagnostics outside the domain ------------------------------------

/// What code that reads files would report besides the domain's causes.
#[derive(Debug, PartialEq, thiserror::Error)]
#[error("file is truncated")]
struct Truncated;

impl DiagnosticCause for Truncated {
    fn code(&self) -> &'static str {
        "file-truncated"
    }

    fn severity(&self) -> Severity {
        Severity::Error
    }
}

#[test]
fn other_causes_share_the_context_and_text_of_the_domain() {
    let manifest = with_samples(
        Collection::new([array_stream("a", ROWS)]),
        "a",
        &["1"],
    )
    .accepted()
    .unwrap();

    let error: Diagnostic<Truncated> =
        manifest.sources()[0].diagnostic(Truncated);

    assert_eq!(error.code(), "file-truncated");
    assert_eq!(error.severity(), Severity::Error);
    assert_eq!(
        portable(&error),
        "File is truncated for tags (sample=1) in stream \"a\":\n\n    \
         /data/a-1.dat"
    );
}
