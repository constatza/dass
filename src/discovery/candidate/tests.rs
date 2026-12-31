use dass_domain::manifest::Manifest;
use dass_domain::source_root::SourceRoots;

use super::super::pattern::PatternError;
use super::super::test_support::{UNSIGNED, stream, tag};
use super::*;

const NO_GLOBS: [&str; 0] = [];

fn features(include: &[&str], exclude: &[&str]) -> StreamDiscovery {
    StreamDiscovery::try_new(
        stream("features", &[("sample", UNSIGNED)]),
        include,
        exclude,
        "f{sample}.csv",
    )
    .unwrap()
}

fn roots() -> SourceRoots {
    SourceRoots::try_new(["/data".into()]).unwrap()
}

fn path(relative: impl Into<std::path::PathBuf>) -> SourcePath {
    roots()
        .iter()
        .next()
        .unwrap()
        .locate(relative)
        .unwrap()
}

fn matched(raw: &str) -> Classification {
    Classification::Matched {
        captures: vec![(tag("sample"), raw.to_owned())],
    }
}

/// Whether `glob` alone selects `relative`.
fn selects(glob: &str, relative: &str) -> bool {
    features(&[glob], &[]).classify(&path(relative))
        != Classification::NotIncluded
}

fn errors(
    include: &[&str],
    exclude: &[&str],
    pattern: &str,
) -> Vec<String> {
    StreamDiscovery::try_new(
        stream("features", &[("sample", UNSIGNED)]),
        include,
        exclude,
        pattern,
    )
    .unwrap_err()
    .iter()
    .map(ToString::to_string)
    .collect()
}

#[test]
fn file_outside_the_include_globs_is_no_candidate() {
    let stream = features(&["*.csv"], &[]);

    assert_eq!(
        stream.classify(&path("f1.npy")),
        Classification::NotIncluded
    );
}

#[test]
fn any_include_glob_is_enough() {
    let stream = features(&["a/*.csv", "b/*.csv"], &[]);

    assert_eq!(stream.classify(&path("a/f1.csv")), matched("1"));
    assert_eq!(stream.classify(&path("b/f02.csv")), matched("02"));
    assert_eq!(
        stream.classify(&path("c/f1.csv")),
        Classification::NotIncluded
    );
}

#[test]
fn exclude_wins_over_include() {
    let stream = features(&["*.csv", "f1.csv"], &["f1.csv"]);

    assert_eq!(
        stream.classify(&path("deep/f1.csv")),
        Classification::Excluded
    );
    assert_eq!(stream.classify(&path("deep/f2.csv")), matched("2"));
}

#[test]
fn selected_file_with_another_name_is_rejected() {
    assert_eq!(
        features(&["*.csv"], &[]).classify(&path("notes.csv")),
        Classification::Rejected(RejectionReason::PatternMismatch {
            pattern: "f{sample}.csv".to_owned()
        })
    );
}

#[test]
fn rejection_names_the_stream_and_the_path() {
    let streams = DiscoveryStreams::try_new(
        [features(&["*.csv"], &[])],
        [tag("sample")],
    )
    .unwrap();
    let manifest = Manifest::try_new(
        streams.set().clone(),
        roots(),
        streams.candidates(&path("run/notes.csv")),
    )
    .unwrap();

    let [rejected] = manifest.rejected() else {
        panic!("{:?}", manifest.rejected());
    };
    assert_eq!(rejected.stream().as_str(), "features");
    assert_eq!(*rejected.path(), path("run/notes.csv"));
}

#[test]
fn one_file_can_feed_several_streams() {
    let shared = |name| {
        StreamDiscovery::try_new(
            stream(name, &[("sample", UNSIGNED)]),
            ["*.h5"],
            NO_GLOBS,
            "{sample}.h5",
        )
        .unwrap()
    };
    let streams = DiscoveryStreams::try_new(
        [shared("features"), shared("targets")],
        [tag("sample")],
    )
    .unwrap();
    let file = path("1.h5");

    let expected = streams
        .iter()
        .map(|stream| {
            Candidate::matched(
                stream.definition().name.clone(),
                file.clone(),
                [(tag("sample"), "1")],
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(streams.candidates(&file), expected);
    assert_eq!(expected.len(), 2);
}

#[cfg(unix)]
#[test]
fn name_that_is_not_unicode_is_rejected_only_if_selected() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let file = path(OsStr::from_bytes(b"f\xff.csv"));

    assert_eq!(
        features(&["*.csv"], &[]).classify(&file),
        Classification::Rejected(RejectionReason::NotUtf8)
    );
    assert_eq!(
        features(&["*.npy"], &[]).classify(&file),
        Classification::NotIncluded
    );
    assert_eq!(
        features(&["*.csv"], &["f*"]).classify(&file),
        Classification::Excluded
    );
}

#[test]
fn glob_describes_the_name_or_with_a_separator_the_path() {
    assert!(selects("*.csv", "f1.csv"));
    assert!(selects("*.csv", "a/b/f1.csv"));
    assert!(selects("a/*.csv", "a/f1.csv"));
    assert!(!selects("a/*.csv", "f1.csv"));
    assert!(!selects("a/*.csv", "a/b/f1.csv"));
    assert!(!selects("a/*.csv", "x/a/f1.csv"));
    assert!(selects("a/**/*.csv", "a/b/c/f1.csv"));
    assert!(selects("runs/f1.csv", "runs/f1.csv"));
}

#[test]
fn empty_alternative_selects_the_name_without_it() {
    assert!(selects("*{,_raw}.csv", "f1.csv"));
    assert!(selects("*{,_raw}.csv", "f1_raw.csv"));
    assert!(selects("f1.csv{,.gz}", "f1.csv"));

    let stream = features(&["*.csv"], &["f1{,_raw}.csv"]);
    for name in ["f1.csv", "f1_raw.csv"] {
        assert_eq!(
            stream.classify(&path(name)),
            Classification::Excluded
        );
    }
}

#[test]
fn directory_is_selected_by_its_content_and_not_by_its_name() {
    assert!(!selects("archive", "archive/f1.csv"));
    assert!(selects("archive", "old/archive"));
    assert!(selects("archive/**", "archive/old/f1.csv"));
    assert!(!selects("archive/**", "archive"));
}

/// An exclude glob that matches nothing would let files in unnoticed.
#[test]
fn glob_that_matches_no_file_is_refused() {
    let part = |glob: &str, cause: &str| {
        format!(
            "Glob {glob:?} has a part that matches no file: {cause} in \
             stream \"features\"."
        )
    };

    assert_eq!(
        errors(
            &["", "/a"],
            &["archive/", "[\u{e9}]"],
            "f{sample}.csv"
        ),
        [
            part("", "it is empty"),
            part(
                "/a",
                "it begins with \"/\", but paths are relative to their \
                 source root"
            ),
            part(
                "archive/",
                "it ends with \"/\"; add \"**\" to select all files \
                 below the directory, as in \"archive/**\""
            ),
            part(
                "[\u{e9}]",
                "brackets stand for one ASCII character and cannot \
                 contain '\u{e9}'; write alternatives in braces, as in \
                 \"{\u{e4},\u{f6}}\""
            ),
        ]
    );
}

#[test]
fn glob_that_is_too_large_is_an_error() {
    let glob = "?".repeat(300_000);

    let failures = StreamDiscovery::try_new(
        stream("features", &[("sample", UNSIGNED)]),
        [&glob],
        NO_GLOBS,
        "f{sample}.csv",
    )
    .unwrap_err();

    assert_eq!(failures.len(), 1);
    assert_eq!(failures.head.code(), "glob-invalid");
    let StreamDiscoveryError::InvalidGlob { glob: named, cause } =
        failures.head.cause()
    else {
        panic!("{:?}", failures.head.code());
    };
    assert_eq!(*named, glob);
    assert_eq!(
        cause.to_string(),
        "it is too large; split it into several globs"
    );
}

#[test]
fn globs_are_case_sensitive() {
    assert!(!selects("*.csv", "f1.CSV"));
}

#[test]
fn backslash_in_a_glob_is_refused_on_every_platform() {
    assert_eq!(
        errors(&["a\\*.csv"], &["b\\c.csv"], "f{sample}.csv"),
        [
            "Glob \"a\\\\*.csv\" contains a backslash; write \"/\" between \
             directories and \"[*]\" for a literal \"*\" in stream \
             \"features\".",
            "Glob \"b\\\\c.csv\" contains a backslash; write \"/\" between \
             directories and \"[*]\" for a literal \"*\" in stream \
             \"features\".",
        ]
    );
}

#[test]
fn bracket_makes_a_wildcard_literal() {
    assert!(selects("a[*].csv", "a*.csv"));
    assert!(!selects("a[*].csv", "ab.csv"));
}

#[test]
fn globs_are_compared_in_composed_form() {
    assert!(selects("e\u{301}*", "\u{e9}1.csv"));
    assert!(selects("\u{e9}*", "e\u{301}1.csv"));
}

/// The glob library compares bytes. This records the limit that the
/// documentation of [`StreamDiscovery::try_new`] states.
#[test]
fn question_mark_stands_for_one_ascii_character() {
    assert!(selects("?1.csv", "f1.csv"));
    assert!(!selects("?1.csv", "\u{e9}1.csv"));
    assert!(selects("*1.csv", "\u{e9}1.csv"));
}

#[test]
fn every_problem_of_a_stream_is_reported() {
    assert_eq!(
        errors(&["[a"], &["{b"], "f.csv"),
        [
            "Glob \"[a\" is invalid: unclosed character class; missing \
             ']' in stream \"features\".",
            "Glob \"{b\" is invalid: unclosed alternate group; missing \
             '}' (maybe escape '{' with '[{]'?) in stream \"features\".",
            "Pattern \"f.csv\": declared tag \"sample\" is not a field \
             of the pattern in stream \"features\".",
        ]
    );
}

#[test]
fn stream_without_include_glob_is_refused() {
    assert_eq!(
        errors(&[], &["*.csv"], "f{sample}.csv"),
        ["At least one include glob is required in stream \
             \"features\"."]
    );
}

#[test]
fn pattern_failure_keeps_its_code_and_cause() {
    let failures = StreamDiscovery::try_new(
        stream("features", &[("sample", UNSIGNED)]),
        ["*"],
        NO_GLOBS,
        "{sample",
    )
    .unwrap_err();

    assert_eq!(failures.len(), 1);
    assert_eq!(failures.head.code(), "pattern-field-unclosed");
    assert_eq!(
        *failures.head.cause(),
        StreamDiscoveryError::Pattern {
            pattern: "{sample".to_owned(),
            cause: PatternError::UnclosedField { character: 1 },
        }
    );
}
