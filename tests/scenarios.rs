//! Acceptance scenarios that need real files.

mod common;

use std::fs;
use std::num::NonZeroUsize;

use common::{
    UNSIGNED, by_sample, create, csv_stream, declare, discover_below,
    tag,
};
use dass::discovery::{
    AmbiguousBoundary, DiscoveryError, DiscoveryStreams,
    PatternError, StreamDiscoveryError,
};
use dass::domain::schema::TagSpec;
use tempfile::TempDir;

fn digits(count: usize) -> Option<NonZeroUsize> {
    NonZeroUsize::new(count)
}

/// Create the files in a new directory and return their tags as text.
fn tags_of(
    streams: &DiscoveryStreams,
    files: &[&str],
) -> Vec<String> {
    let root = TempDir::new().unwrap();
    create(root.path(), files);
    let discovery = discover_below(root.path(), streams).unwrap();
    let manifest = discovery.manifest();
    assert_eq!(manifest.rejected(), []);
    manifest
        .sources()
        .iter()
        .map(|source| source.tags().to_string())
        .collect()
}

/// Declare a stream whose pattern has no unique reading.
fn boundary_error(
    tags: &[(&str, TagSpec)],
    pattern: &str,
) -> (usize, AmbiguousBoundary) {
    let errors =
        declare("arrays", tags, "*.npy", pattern).unwrap_err();
    assert_eq!(errors.len(), 1);
    let cause = errors.head.cause();
    let StreamDiscoveryError::Pattern {
        cause: PatternError::AmbiguousBoundary { token, boundary },
        ..
    } = cause
    else {
        panic!("{cause:?}");
    };
    (*token, boundary.clone())
}

#[test]
fn h_normalized_duplicate_reports_both_paths() {
    let root = TempDir::new().unwrap();
    create(root.path(), &["sample01.csv", "sample1.csv"]);

    let error = discover_below(
        root.path(),
        &by_sample([csv_stream("sample")]),
    )
    .unwrap_err();

    assert_eq!(
        error.to_string(),
        format!(
            "Duplicate tags (sample=1) in stream \"sample\":\n\n    \
             {}\n    {}",
            root.path()
                .join("sample01.csv")
                .display(),
            root.path()
                .join("sample1.csv")
                .display(),
        )
    );
    let DiscoveryError::Manifest(errors) = error else {
        panic!("{error:?}");
    };
    assert_eq!(errors.len(), 1);
    assert_eq!(errors.head.code(), "tags-duplicate");
}

#[test]
fn k_creation_order_of_files_changes_nothing() {
    let parent = TempDir::new().unwrap();
    let root = parent.path().join("data");
    let streams =
        by_sample([csv_stream("features"), csv_stream("targets")]);
    let files = [
        "b/features2.csv",
        "a/features10.csv",
        "features1.csv",
        "targets1.csv",
        "a/targets2.csv",
        "c/targets10.csv",
        "c/targets_x.csv",
    ];
    let mut reversed = files;
    reversed.reverse();

    let discover_created = |files: &[&str]| {
        create(&root, files);
        let discovery = discover_below(&root, &streams).unwrap();
        fs::remove_dir_all(&root).unwrap();
        discovery
    };
    let first = discover_created(&files);
    let second = discover_created(&reversed);

    assert_eq!(first, second);
    assert_eq!(first.counts().accepted, 6);
    assert_eq!(first.counts().rejected, 1);
}

#[test]
fn p_end_of_name_bounds_a_variable_integer() {
    let streams = by_sample([declare(
        "arrays",
        &[("sample", UNSIGNED)],
        "*.npy",
        "u{sample}.npy",
    )
    .unwrap()]);

    assert_eq!(
        tags_of(&streams, &["u1.npy", "u10.npy"]),
        ["(sample=1)", "(sample=10)"]
    );
}

#[test]
fn p_digit_counts_bound_neighbouring_numbers() {
    let stream = declare(
        "arrays",
        &[
            ("temperature", TagSpec::Decimal { digits: digits(3) }),
            ("trial", TagSpec::Unsigned { digits: digits(2) }),
        ],
        "*.npy",
        "measurement_{temperature}{trial}.npy",
    )
    .unwrap();
    let streams = DiscoveryStreams::try_new(
        [stream],
        [tag("temperature"), tag("trial")],
    )
    .unwrap();

    assert_eq!(
        tags_of(&streams, &["measurement_0.2910.npy"]),
        ["(temperature=0.29, trial=10)"]
    );
}

#[test]
fn p_two_variable_integers_are_refused() {
    assert_eq!(
        boundary_error(
            &[("first", UNSIGNED), ("second", UNSIGNED)],
            "{first}{second}.npy",
        ),
        (
            2,
            AmbiguousBoundary::TwoVariableFields {
                left: tag("first"),
                right: tag("second"),
            }
        )
    );
}

#[test]
fn p_letter_does_not_bound_text() {
    assert_eq!(
        boundary_error(
            &[("left", TagSpec::String), ("right", TagSpec::String)],
            "u{left}d{right}.npy",
        ),
        (
            3,
            AmbiguousBoundary::LiteralWithinField {
                field: tag("left"),
                literal: "d".to_owned(),
            }
        )
    );
}

#[test]
fn p_digit_counts_do_not_bound_neighbouring_decimals() {
    let decimal = TagSpec::Decimal { digits: digits(1) };

    assert_eq!(
        boundary_error(
            &[("first", decimal.clone()), ("second", decimal)],
            "{first}{second}.npy",
        ),
        (
            2,
            AmbiguousBoundary::SharedCharacter {
                left: tag("first"),
                right: tag("second"),
            }
        )
    );
}
