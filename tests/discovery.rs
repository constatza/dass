//! The whole discovery stage on real files.

mod common;

use std::path::PathBuf;

use common::{
    UNSIGNED, by_sample, create, csv_stream, declare, discover_below,
    stream_name, tag,
};
use dass::discovery::{
    DiscoveryCounts, DiscoveryError, DiscoveryStreams, RootSpec,
    SkippedEntries, WalkPolicy, discover,
};
use dass::domain::diagnostic::Diagnostic;
use dass::domain::manifest::{Candidate, Manifest};
use dass::domain::schema::TagSpec;
use dass::domain::source_root::SourceRoots;
use nonempty::NonEmpty;
use tempfile::TempDir;

/// Two roots with files of two streams that share a directory layout.
struct TwoRoots {
    first: TempDir,
    second: TempDir,
    streams: DiscoveryStreams,
}

impl TwoRoots {
    fn new() -> Self {
        let stream = |name: &str| {
            declare(
                name,
                &[("subject", TagSpec::String), ("run", UNSIGNED)],
                &format!("**/{name}.csv"),
                &format!("{{subject}}/run_{{run}}/{name}.csv"),
            )
            .unwrap()
        };
        let roots = Self {
            first: TempDir::new().unwrap(),
            second: TempDir::new().unwrap(),
            streams: DiscoveryStreams::try_new(
                [stream("features"), stream("targets")],
                [tag("subject"), tag("run")],
            )
            .unwrap(),
        };
        create(
            roots.first.path(),
            &[
                "anna/run_01/features.csv",
                "anna/run_01/targets.csv",
                "readme.txt",
            ],
        );
        create(
            roots.second.path(),
            &["bob/run_2/targets.csv", "bob/run_2/features.csv"],
        );
        roots
    }

    fn paths(&self) -> [PathBuf; 2] {
        [&self.first, &self.second].map(|root| root.path().to_owned())
    }

    fn specs(&self) -> NonEmpty<RootSpec> {
        NonEmpty::collect(self.paths().map(|path| RootSpec {
            path,
            policy: WalkPolicy::default(),
        }))
        .unwrap()
    }
}

#[test]
fn real_files_give_the_manifest_of_equal_synthetic_candidates() {
    let collection = TwoRoots::new();
    let roots = SourceRoots::try_new(collection.paths()).unwrap();
    let candidates = [
        ("features", 0, "anna", "01"),
        ("targets", 0, "anna", "01"),
        ("features", 1, "bob", "2"),
        ("targets", 1, "bob", "2"),
    ]
    .map(|(stream, root, subject, run)| {
        let relative = format!("{subject}/run_{run}/{stream}.csv");
        let root = roots.iter().nth(root).unwrap();
        Candidate::matched(
            stream_name(stream),
            root.locate(relative).unwrap(),
            [(tag("subject"), subject), (tag("run"), run)],
        )
    });
    let synthetic = Manifest::try_new(
        collection.streams.set().clone(),
        roots.clone(),
        candidates,
    )
    .unwrap();

    let discovery =
        discover(&collection.specs(), &collection.streams, &[])
            .unwrap();

    assert_eq!(*discovery.manifest(), synthetic);
    assert_eq!(
        discovery.counts(),
        DiscoveryCounts {
            found: 5,
            accepted: 4,
            rejected: 0,
            skipped_links: 0,
            skipped_special: 0,
        }
    );
    assert_eq!(*discovery.skipped(), SkippedEntries::default());
    assert_eq!(discovery.into_manifest(), synthetic);
}

#[test]
fn every_rejection_is_kept_with_its_reason() {
    let root = TempDir::new().unwrap();
    create(
        root.path(),
        &[
            "f1.csv",
            "f99999999999999999999.csv",
            "final.csv",
            "sub/f-2.csv",
            "other.csv",
        ],
    );

    let discovery =
        discover_below(root.path(), &by_sample([csv_stream("f")]))
            .unwrap();

    let rejected: Vec<_> = discovery
        .manifest()
        .rejected()
        .iter()
        .map(|candidate| {
            (
                candidate.path().relative().to_owned(),
                candidate.reason().code(),
            )
        })
        .collect();
    assert_eq!(
        rejected,
        [
            ("f99999999999999999999.csv", "tag-invalid-value"),
            ("final.csv", "candidate-pattern-mismatch"),
            ("sub/f-2.csv", "candidate-pattern-mismatch"),
        ]
        .map(|(path, code)| (PathBuf::from(path), code))
    );
    let counts = discovery.counts();
    assert_eq!(counts.found, 5);
    assert_eq!((counts.accepted, counts.rejected), (1, 3));
}

#[test]
fn rejections_are_reported_beside_duplicates() {
    let root = TempDir::new().unwrap();
    create(root.path(), &["f1.csv", "f01.csv", "final.csv"]);

    let error =
        discover_below(root.path(), &by_sample([csv_stream("f")]))
            .unwrap_err();

    let DiscoveryError::Manifest(errors) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(
        errors
            .iter()
            .map(Diagnostic::code)
            .collect::<Vec<_>>(),
        ["tags-duplicate", "candidate-pattern-mismatch"]
    );
    let [first, second] =
        [&errors.head, errors.last()].map(ToString::to_string);
    assert_eq!(error.to_string(), format!("{first}\n\n{second}"));
}

#[test]
fn unusable_root_stops_discovery() {
    let directory = TempDir::new().unwrap();
    let missing = directory.path().join("missing");

    let error =
        discover_below(&missing, &by_sample([csv_stream("f")]))
            .unwrap_err();

    let DiscoveryError::Walk(errors) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(errors.head.code(), "root-unavailable");
    assert!(
        error.to_string().starts_with(&format!(
            "Source root {missing:?} is not available: "
        )),
        "{error}"
    );
}

#[test]
fn own_output_is_never_a_source() {
    let root = TempDir::new().unwrap();
    create(root.path(), &["f1.csv", "result/tables/f1.csv"]);
    let spec = RootSpec {
        path: root.path().to_owned(),
        policy: WalkPolicy::default(),
    };

    let discovery = discover(
        &NonEmpty::new(spec),
        &by_sample([csv_stream("f")]),
        &[root.path().join("result")],
    )
    .unwrap();

    assert_eq!(discovery.counts().found, 1);
}

/// Making a link needs special rights on Windows.
#[cfg(unix)]
#[test]
fn skipped_entries_keep_their_paths() {
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;

    use dass::domain::source_path::SourcePath;

    let root = TempDir::new().unwrap();
    create(root.path(), &["f1.csv", "sub/f2.csv"]);
    for link in ["f4.csv", "sub/f3.csv"] {
        symlink("f1.csv", root.path().join(link)).unwrap();
    }
    let _listener =
        UnixListener::bind(root.path().join("socket")).unwrap();

    let discovery =
        discover_below(root.path(), &by_sample([csv_stream("f")]))
            .unwrap();

    let full = |paths: &[SourcePath]| -> Vec<_> {
        paths
            .iter()
            .map(SourcePath::full)
            .collect()
    };
    let skipped = discovery.skipped();
    assert_eq!(
        full(&skipped.links),
        ["f4.csv", "sub/f3.csv"].map(|link| root.path().join(link))
    );
    assert_eq!(full(&skipped.special), [root.path().join("socket")]);
    let counts = discovery.counts();
    assert_eq!(counts.found, 2);
    assert_eq!(counts.skipped_links, 2);
    assert_eq!(counts.skipped_special, 1);
}

/// Only Linux file systems store names that are not valid Unicode.
#[cfg(target_os = "linux")]
#[test]
fn name_that_is_not_unicode_is_rejected() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    use dass::domain::manifest::RejectionReason;

    let root = TempDir::new().unwrap();
    let name = OsStr::from_bytes(b"f\xff.csv");
    std::fs::write(root.path().join(name), "").unwrap();

    let discovery =
        discover_below(root.path(), &by_sample([csv_stream("f")]))
            .unwrap();

    let [rejected] = discovery.manifest().rejected() else {
        panic!("{:?}", discovery.manifest());
    };
    assert_eq!(*rejected.reason(), RejectionReason::NotUtf8);
    assert_eq!(rejected.path().relative(), name);
}
