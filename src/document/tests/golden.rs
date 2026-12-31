//! The exact bytes of the plan and the manifest.
//!
//! The files beside this module are the contract with other programs. They
//! only change together with the version of the documents.

use std::path::PathBuf;

use dass_domain::alignment::{AlignmentGroup, GroupName};
use dass_domain::batch::BatchLimits;
use dass_domain::compression::{ArrayCompression, DeflateLevel};
use dass_domain::count::{ByteCount, ElementCount};
use dass_domain::datatype::{DataType, DatatypePolicy};
use dass_domain::manifest::{Candidate, Inspection, Manifest};
use dass_domain::operation::CollectionOperation;
use dass_domain::ordering::{
    Direction, ExplicitOrder, OrderField, OrderingSpec, TagOrder,
};
use dass_domain::output_target::{
    DatasetPath, StreamOutput, TableName,
};
use dass_domain::payload::{
    Column, Nullability, Payload, TableSchema,
};
use dass_domain::plan::{CollectionName, DraftPlan, ValidatedPlan};
use dass_domain::schema::{TagSchema, TagSpec};
use dass_domain::shape::Shape;
use dass_domain::source_root::SourceRoots;
use dass_domain::stability::{
    ContentDigest, Fingerprint, ModificationTime, StabilityPolicy,
};
use dass_domain::storage_layout::Chunking;
use dass_domain::stream::{
    StreamDef, StreamMatching, StreamName, StreamSet,
};
use dass_domain::tag_output::TagOutput;
use dass_domain::tags::TagName;
use nonempty::nonempty;
use serde_json::{Value, json};

use super::super::{
    DocumentError, FingerprintDocument, ManifestDocument, Matching,
    Operation, PlanDocument, SourceCheck,
};

const PLAN: &str = include_str!("golden/plan.json");
const ALIGNED: &str = include_str!("golden/aligned.json");
const MANIFEST: &str = include_str!("golden/manifest.json");

/// A file: its stream, root, path, tag texts and content.
type Source = (
    &'static str,
    usize,
    &'static str,
    [&'static str; 2],
    Payload,
);

fn tag(name: &str) -> TagName {
    TagName::try_new(name).unwrap()
}

fn stream(name: &str) -> StreamName {
    StreamName::try_new(name).unwrap()
}

fn array(rows: u64) -> Payload {
    Payload::Array {
        shape: Shape::new(vec![rows, 2]),
        datatype: DataType::F64,
    }
}

fn table(rows: u64) -> Payload {
    let column = |name: &str, datatype, nullability| Column {
        name: name.to_owned(),
        datatype,
        nullability,
    };
    Payload::Table {
        schema: TableSchema::try_new(nonempty![
            column("id", DataType::I64, Nullability::Required),
            column("note", DataType::String, Nullability::Nullable),
        ])
        .unwrap(),
        rows: ElementCount::new(rows),
    }
}

/// Streams with arrays, with a table that lacks a record, and with nothing.
/// Both roots contain the same relative path.
fn sources() -> Vec<Source> {
    vec![
        ("array", 0, "x/run 007.npy", ["007", "1.50"], array(3)),
        (
            "array",
            1,
            "x/run 007.npy",
            ["9007199254740993", "-0.5"],
            array(1),
        ),
        ("table", 0, "\u{3b1} 7.csv", ["7", "1.5"], table(4)),
    ]
}

fn definitions(compression: ArrayCompression) -> StreamSet {
    let define = |name: &str, matching, output| StreamDef {
        name: stream(name),
        schema: TagSchema::try_new([
            (tag("run"), TagSpec::Unsigned { digits: None }),
            (tag("dose"), TagSpec::Decimal { digits: None }),
        ])
        .unwrap(),
        matching,
        output,
        tag_output: TagOutput::Companion,
    };
    let table = |name: &str| StreamOutput::Table {
        table: TableName::try_new(name).unwrap(),
    };
    let array = StreamOutput::Array {
        dataset: DatasetPath::try_new("/data/array").unwrap(),
        operation: CollectionOperation::CONCATENATE_ROWS,
        datatype: DatatypePolicy::Exact,
        chunking: Chunking::TargetSize(ByteCount::new(32)),
        compression,
    };
    StreamSet::try_new(
        [
            define("array", StreamMatching::RequiredExact, array),
            define("table", StreamMatching::OptionalLeft, table("t")),
            define(
                "unused",
                StreamMatching::OptionalLeft,
                table("u"),
            ),
        ],
        [tag("run")],
    )
    .unwrap()
}

fn plan(
    sources: Vec<Source>,
    fingerprint: Fingerprint,
) -> ValidatedPlan {
    draft(definitions(deflated()), sources, fingerprint)
        .validate()
        .unwrap()
}

fn deflated() -> ArrayCompression {
    ArrayCompression::Deflate(DeflateLevel::try_new(4).unwrap())
}

fn draft(
    streams: StreamSet,
    sources: Vec<Source>,
    fingerprint: Fingerprint,
) -> DraftPlan {
    let roots =
        SourceRoots::try_new(["/old", "/new"].map(PathBuf::from))
            .unwrap();
    let mut contents = Vec::new();
    let candidates: Vec<_> = sources
        .into_iter()
        .map(|(name, root, path, [run, dose], payload)| {
            let path = roots
                .iter()
                .nth(root)
                .unwrap()
                .locate(path)
                .unwrap();
            contents.push((path.clone(), payload));
            Candidate::matched(
                stream(name),
                path,
                [(tag("run"), run), (tag("dose"), dose)],
            )
        })
        .collect();
    let manifest =
        Manifest::try_new(streams, roots, candidates).unwrap();
    let inspected: Vec<_> = manifest
        .sources()
        .iter()
        .map(|source| {
            let (_, payload) = contents
                .iter()
                .find(|(path, _)| path == source.path())
                .unwrap();
            source.clone().inspected(
                Inspection::try_new(
                    payload.clone(),
                    ByteCount::new(64),
                    fingerprint,
                )
                .unwrap(),
            )
        })
        .collect();
    DraftPlan {
        collection: CollectionName::try_new("golden").unwrap(),
        alignment: Vec::new(),
        ordering: OrderingSpec::ByTags(
            TagOrder::try_new(nonempty![OrderField {
                name: tag("run"),
                direction: Direction::Descending,
            }])
            .unwrap(),
        ),
        batch_limits: BatchLimits::Bytes(ByteCount::new(100)),
        stability: fingerprint.policy(),
        chunk_cache: ByteCount::new(1024),
        manifest: manifest.inspected(inspected).unwrap(),
    }
}

/// This time is larger than a JSON reader with 64-bit floats can hold.
fn metadata() -> Fingerprint {
    Fingerprint::Metadata {
        length: ByteCount::new(176),
        modified: ModificationTime::from_unix_nanoseconds(
            1_700_000_000_123_456_789,
        ),
    }
}

#[test]
fn documents_are_the_golden_files_whatever_order_sources_come_in() {
    let mut reversed = sources();
    reversed.reverse();
    for sources in [sources(), reversed] {
        let plan = plan(sources, metadata());

        let document = PlanDocument::of(&plan).unwrap();
        assert_eq!(document.to_json().unwrap(), PLAN);
        assert_eq!(PlanDocument::from_json(PLAN).unwrap(), document);

        let document = ManifestDocument::of(&plan).unwrap();
        assert_eq!(document.to_json().unwrap(), MANIFEST);
        assert_eq!(
            ManifestDocument::from_json(MANIFEST).unwrap(),
            document
        );
    }
}

/// The listed order is that of no tag: 8, 7, 9.
#[test]
fn a_plan_shows_aligned_streams_and_a_listed_order() {
    let sources = || {
        vec![
            ("array", 0, "7.npy", ["7", "1"], array(3)),
            ("array", 0, "8.npy", ["8", "1"], array(1)),
            ("array", 0, "9.npy", ["9", "1"], array(2)),
            ("table", 0, "7.csv", ["7", "1"], table(3)),
            ("table", 0, "8.csv", ["8", "1"], table(1)),
            ("table", 0, "9.csv", ["9", "1"], table(2)),
        ]
    };
    let descending = plan(sources(), Fingerprint::Unchecked);
    let record = |position| {
        descending
            .records()
            .get(position)
            .unwrap()
            .clone()
    };
    let listed = nonempty![record(1), record(2), record(0)];
    let plan = DraftPlan {
        alignment: vec![
            AlignmentGroup::try_new(
                GroupName::try_new("samples").unwrap(),
                [stream("table"), stream("array")],
            )
            .unwrap(),
        ],
        ordering: OrderingSpec::Explicit(
            ExplicitOrder::try_new(listed).unwrap(),
        ),
        ..draft(
            definitions(deflated()),
            sources(),
            Fingerprint::Unchecked,
        )
    }
    .validate()
    .unwrap();

    let document = PlanDocument::of(&plan).unwrap();

    assert_eq!(document.to_json().unwrap(), ALIGNED);
    assert_eq!(PlanDocument::from_json(ALIGNED).unwrap(), document);
}

/// The golden files do not contain all of them.
#[test]
fn every_choice_has_a_name_of_its_own() {
    assert_eq!(
        json!(
            [
                StreamMatching::RequiredExact,
                StreamMatching::RequiredInner,
                StreamMatching::OptionalLeft,
            ]
            .map(Matching::from)
        ),
        json!(["exact", "inner", "left"])
    );
    assert_eq!(
        json!(
            [
                StabilityPolicy::Unchecked,
                StabilityPolicy::Metadata,
                StabilityPolicy::ContentHash,
            ]
            .map(SourceCheck::from)
        ),
        json!(["none", "metadata", "hash"])
    );
    assert_eq!(
        json!(
            [
                CollectionOperation::CONCATENATE_ROWS,
                CollectionOperation::Stack,
            ]
            .map(Operation::from)
        ),
        json!([
            { "kind": "concatenate", "axis": 0 },
            { "kind": "stack" },
        ])
    );
}

/// An array without elements has no chunks.
#[test]
fn a_dataset_without_chunks_and_compression_has_null_for_them() {
    let sources = vec![("array", 0, "7.npy", ["7", "1"], array(0))];
    let plan = draft(
        definitions(ArrayCompression::None),
        sources,
        Fingerprint::Unchecked,
    )
    .validate()
    .unwrap();

    let document = json!(PlanDocument::of(&plan).unwrap());

    let output = &document["streams"][0]["output"];
    assert_eq!(output["shape"], json!([0, 2]));
    assert_eq!(output["chunks"], Value::Null);
    assert_eq!(output["deflate"], Value::Null);
}

#[test]
fn the_manifest_tells_how_each_source_is_checked() {
    let digest = Fingerprint::ContentHash {
        length: ByteCount::new(176),
        digest: ContentDigest::new([0xab; 32]),
    };
    for (fingerprint, expected) in [
        (Fingerprint::Unchecked, FingerprintDocument::None {}),
        (
            digest,
            FingerprintDocument::ContentHash {
                bytes: 176,
                blake3: "ab".repeat(32),
            },
        ),
    ] {
        let plan = plan(sources(), fingerprint);
        let manifest = ManifestDocument::of(&plan).unwrap();

        assert!(
            manifest
                .sources
                .iter()
                .all(|source| source.fingerprint == expected)
        );
        let text = manifest.to_json().unwrap();
        assert_eq!(
            ManifestDocument::from_json(&text).unwrap(),
            manifest
        );
        assert_ne!(plan.stability(), StabilityPolicy::Metadata);
    }
}

/// Read `text` as the document that it is a changed copy of.
fn errors(change: impl Fn(&str) -> String) -> [DocumentError; 2] {
    [
        PlanDocument::from_json(&change(PLAN)).unwrap_err(),
        ManifestDocument::from_json(&change(MANIFEST)).unwrap_err(),
    ]
}

#[test]
fn another_version_is_named_even_if_nothing_else_is_understood() {
    let version = "\"schema_version\": 1";
    let changed = "\"later\": {}, \"schema_version\": 2";

    for error in errors(|text| text.replacen(version, changed, 1)) {
        assert_eq!(
            error.to_string(),
            "schema version 2 is not supported; this program reads version 1"
        );
    }
}

#[test]
fn entries_that_nobody_knows_are_refused_at_every_level() {
    for (known, unknown) in [
        ("\"collection\"", "\"extra\": 1, \"collection\""),
        ("\"path\"", "\"extra\": 1, \"path\""),
        ("\"kind\"", "\"extra\": 1, \"kind\""),
    ] {
        for error in errors(|text| text.replacen(known, unknown, 1)) {
            let DocumentError::Malformed { reason } = &error else {
                panic!("{error:?}");
            };
            assert!(
                reason.contains("unknown field `extra`"),
                "{known}: {reason}"
            );
        }
    }
}

#[test]
fn a_missing_version_and_a_broken_text_are_malformed() {
    for change in [
        |_: &str| "{}".to_owned(),
        |text: &str| {
            text.replacen(
                "\"schema_version\": 1",
                "\"schema_version\": \"1\"",
                1,
            )
        },
        |text: &str| text.trim_end_matches("}\n").to_owned(),
    ] {
        for error in errors(change) {
            assert!(
                matches!(error, DocumentError::Malformed { .. }),
                "{error:?}"
            );
        }
    }
}

/// Remove one entry after the other from `document`, and pass each result
/// to `visit` with the place of the entry. Entries whose names are data, such
/// as those of tags, can be absent.
fn without_each_entry(
    document: &mut Value,
    part: &str,
    visit: &mut dyn FnMut(&str, String),
) {
    const NAMED_BY_DATA: [&str; 3] = ["tags", "tag_kinds", "records"];
    let steps: Vec<_> = match document.pointer(part).unwrap() {
        Value::Object(entries) => entries.keys().cloned().collect(),
        Value::Array(items) => (0..items.len())
            .map(|item| item.to_string())
            .collect(),
        Value::Null
        | Value::Bool(_)
        | Value::Number(_)
        | Value::String(_) => return,
    };
    for step in steps {
        let inner = format!("{part}/{step}");
        let parent = document.pointer_mut(part).unwrap();
        if let Some(entries) = parent.as_object_mut() {
            let removed = entries.remove(&step).unwrap();
            visit(&inner, document.to_string());
            document
                .pointer_mut(part)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert(step.clone(), removed);
        }
        if !NAMED_BY_DATA.contains(&step.as_str()) {
            without_each_entry(document, &inner, visit);
        }
    }
}

#[test]
fn a_missing_entry_is_malformed_at_every_level() {
    let mut count = 0_usize;
    for golden in [PLAN, ALIGNED] {
        without_each_entry(
            &mut serde_json::from_str(golden).unwrap(),
            "",
            &mut |entry, text| {
                let error = PlanDocument::from_json(&text);
                assert!(
                    matches!(
                        error,
                        Err(DocumentError::Malformed { .. })
                    ),
                    "{entry}: {error:?}"
                );
                count += 1;
            },
        );
    }
    without_each_entry(
        &mut serde_json::from_str(MANIFEST).unwrap(),
        "",
        &mut |entry, text| {
            let error = ManifestDocument::from_json(&text);
            assert!(
                matches!(error, Err(DocumentError::Malformed { .. })),
                "{entry}: {error:?}"
            );
            count += 1;
        },
    );
    assert!(count > 100, "{count}");
}

/// Text that was replaced by similar characters would name another file.
#[cfg(target_os = "linux")]
#[test]
fn a_source_whose_path_is_no_text_is_refused() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    use dass_domain::source_root::SourceRoot;

    use super::super::SourceLocation;

    let roots =
        SourceRoots::try_new([PathBuf::from("/data")]).unwrap();
    let root: &SourceRoot = roots.iter().next().unwrap();
    let path = root
        .locate(OsStr::from_bytes(b"\xff.npy"))
        .unwrap();

    let error = SourceLocation::of(&path).unwrap_err();

    assert_eq!(error.path, path.relative());
}
