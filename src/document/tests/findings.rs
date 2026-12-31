//! The two forms of a finding.

use std::path::PathBuf;

use dass_domain::alignment::GroupName;
use dass_domain::datatype::DataType;
use dass_domain::diagnostic::{Cause, Diagnostic, DiagnosticCause};
use dass_domain::manifest::RejectionReason;
use dass_domain::schema::{TagSchema, TagSpec};
use dass_domain::shape::{Shape, ShapeError};
use dass_domain::source_path::SourcePath;
use dass_domain::source_root::SourceRoots;
use dass_domain::stream::StreamName;
use dass_domain::tags::TagName;
use serde_json::json;

use super::super::{
    Finding, Level, Location, StagingDocument, StagingState,
};
use crate::adapter::{AdapterError, Cell, DelimitedError, Excerpt};
use crate::output::{DestinationError, WriteError};

fn located(relative: impl Into<PathBuf>) -> SourcePath {
    SourceRoots::try_new(["/first", "/second"].map(PathBuf::from))
        .unwrap()
        .iter()
        .nth(1)
        .unwrap()
        .locate(relative)
        .unwrap()
}

#[test]
fn a_finding_has_the_same_facts_in_both_forms() {
    let name = |name| TagName::try_new(name).unwrap();
    let tags = TagSchema::try_new([
        (name("dose"), TagSpec::Decimal { digits: None }),
        (name("run"), TagSpec::Unsigned { digits: None }),
        (name("shift"), TagSpec::Signed { digits: None }),
    ])
    .unwrap()
    .extract([
        (name("dose"), "0.50"),
        (name("run"), "017"),
        (name("shift"), "-2"),
    ])
    .unwrap();
    let diagnostic =
        Diagnostic::<Cause>::new(ShapeError::Incompatible {
            input_index: 1,
            expected: Shape::new(vec![2, 3]),
            observed: Shape::new(vec![2, 4]),
        })
        .in_stream(&StreamName::try_new("a").unwrap())
        .for_tags(&tags)
        .at_path(&located("day 1/x.npy"));

    let finding = Finding::of(&diagnostic);

    let text = "Expected shape [2, 3], observed [2, 4] for tags \
                (dose=0.5, run=17, shift=-2) in stream \"a\":\n\n    \
                /second/day 1/x.npy"
        .replace(
            "/second/day 1/x.npy",
            &located("day 1/x.npy").to_string(),
        );
    assert_eq!(
        finding.to_string(),
        format!("error[shape-incompatible]: {text}")
    );
    let json = finding.to_json().unwrap();
    assert_eq!(
        json,
        format!(
            r#"{{"severity":"error","code":"shape-incompatible","collection":null,"stream":"a","group":null,"tags":{{"dose":"0.5","run":"17","shift":"-2"}},"key":null,"paths":[{{"root":"/second","path":"day 1/x.npy"}}],"staging":null,"expected":"[2, 3]","observed":"[2, 4]","message":{},"note":null}}"#,
            serde_json::to_string(&text).unwrap()
        )
    );
    assert_eq!(
        serde_json::from_str::<Finding>(&json).unwrap(),
        finding
    );
}

/// JSON escapes what has a meaning in it, and nothing else is lost.
#[test]
fn unusual_paths_survive_both_forms() {
    let everywhere = [
        "a b.csv",
        "it's.csv",
        "\u{3b1}\u{e9}\u{65e5}.csv",
        "two\nlines.csv",
    ];
    // Windows does not take these for characters of a name.
    let unix_only = cfg!(unix).then_some("say \"x\" \\ y.csv");

    for name in everywhere.into_iter().chain(unix_only) {
        let path = located(name);
        let diagnostic =
            Diagnostic::<Cause>::new(RejectionReason::NotUtf8)
                .at_path(&path);

        let finding = Finding::of(&diagnostic);

        assert_eq!(
            json!(finding.paths),
            json!([{ "root": "/second", "path": name }])
        );
        assert!(
            finding
                .to_string()
                .ends_with(&path.to_string())
        );
        let json = finding.to_json().unwrap();
        assert_eq!(json.lines().count(), 1, "{json}");
        assert_eq!(
            serde_json::from_str::<Finding>(&json).unwrap(),
            finding
        );
    }
}

/// Many programs read a JSON number as a float of 64 bits. These two would
/// become the same record there.
#[test]
fn large_whole_numbers_are_exact_for_every_reader() {
    let tags = ["20240101123045123", "20240101123045124"];
    let schema = TagSchema::try_new([(
        TagName::try_new("run").unwrap(),
        TagSpec::Unsigned { digits: None },
    )])
    .unwrap();

    for tag in tags {
        let found = schema
            .extract([(TagName::try_new("run").unwrap(), tag)])
            .unwrap();
        let diagnostic =
            Diagnostic::<Cause>::new(RejectionReason::NotUtf8)
                .for_tags(&found);

        let finding = Finding::of(&diagnostic);

        assert_eq!(json!(finding)["tags"], json!({ "run": tag }));
    }
}

#[test]
fn a_finding_names_its_alignment_group() {
    let group = GroupName::try_new("samples").unwrap();
    let diagnostic =
        Diagnostic::<Cause>::new(RejectionReason::NotUtf8)
            .in_group(&group);

    let finding = Finding::of(&diagnostic);

    assert_eq!(finding.group.as_deref(), Some("samples"));
}

/// The message puts quotes around what is in the file.
#[test]
fn compared_values_have_no_quotes() {
    for (name, observed) in [
        ("idx", "idx".to_owned()),
        ("a\"b", "a\"b".to_owned()),
        (&*"x".repeat(41), "x".repeat(40) + "..."),
    ] {
        let header = DelimitedError::HeaderName {
            line: 1,
            position: 1,
            expected: "id".to_owned(),
            observed: Excerpt::new(name),
        };
        let value = DelimitedError::InvalidValue(Cell {
            line: 1,
            column: "id".to_owned(),
            expected: DataType::F64,
            observed: Excerpt::new(name),
        });
        for (error, expected) in [(header, "id"), (value, "f64")] {
            let finding =
                Finding::of_cause(&AdapterError::from(error));

            assert_eq!(finding.expected.as_deref(), Some(expected));
            assert_eq!(finding.observed.as_ref(), Some(&observed));
        }
    }
}

/// A program decides by this word whether it may remove the directory.
#[test]
fn every_state_of_a_directory_has_its_own_word() {
    let states = [
        StagingState::Unfinished,
        StagingState::Unconfirmed,
        StagingState::Verified,
        StagingState::Lost,
        StagingState::Unknown,
        StagingState::NotWithdrawn,
    ];
    assert_eq!(
        json!(states),
        json!([
            "unfinished",
            "unconfirmed",
            "verified",
            "lost",
            "unknown",
            "not-withdrawn"
        ])
    );
}

/// Every entry is written, so a missing one is a damaged document.
#[test]
fn a_finding_without_one_of_its_entries_is_refused() {
    let complete = json!(Finding {
        paths: vec![Location::of_system("/out".as_ref())],
        staging: Some(StagingDocument::new(
            StagingState::Verified,
            "/out".as_ref()
        )),
        ..Finding::new(Level::Error, "x", "x")
    });
    for part in ["", "/paths/0", "/staging"] {
        let entries = complete.pointer(part).unwrap();
        for name in entries.as_object().unwrap().keys() {
            let mut reduced = complete.clone();
            reduced
                .pointer_mut(part)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove(name);

            let error = serde_json::from_value::<Finding>(reduced)
                .unwrap_err();

            assert_eq!(
                error.to_string(),
                format!("missing field `{name}`")
            );
        }
    }
}

#[test]
fn paths_that_are_no_sources_are_named_without_a_root() {
    let error = WriteError::from(DestinationError::Exists {
        path: "/out".into(),
    });

    let finding = Finding::of_cause(&error);

    assert_eq!(finding.code, error.code());
    assert_eq!(
        json!(finding.paths),
        json!([{ "root": null, "path": "/out" }])
    );
    assert_eq!(
        finding.to_string(),
        "error[output-exists]: output \"/out\" already exists"
    );
}
