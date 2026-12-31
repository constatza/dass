use std::path::PathBuf;

use dass::adapter::{
    DelimitedError, Hdf5Error, NpyError, SourceDatasetPath,
    SourceFileError,
};
use dass::config::Configuration;
use dass::domain::alignment::AlignmentError;
use dass::domain::datatype::{DataType, DatatypeError};
use dass::domain::diagnostic::Cause;
use dass::domain::payload::Payload;
use dass::domain::shape::Shape;
use dass::domain::source_path::SourcePathError;
use dass::domain::source_root::SourceRootError;
use dass::payload::TableError;
use nonempty::nonempty;
use serde_json::json;

use super::*;

const STAGING: &str = "out.staging";

fn io_error() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn path() -> PathBuf {
    "a".into()
}

fn unreadable() -> AdapterError {
    SourceFileError::Unreadable(io_error()).into()
}

fn malformed() -> AdapterError {
    DelimitedError::RepeatedByteOrderMark.into()
}

fn not_a_dataset() -> AdapterError {
    Hdf5Error::NotADataset {
        dataset: SourceDatasetPath::try_new("/x".to_owned()).unwrap(),
        observed: "a group",
    }
    .into()
}

fn texts(failure: &Failure) -> Vec<String> {
    failure
        .findings()
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// Return the only finding of `failure`.
fn only(failure: &Failure) -> Finding {
    let findings = failure.findings();
    assert_eq!(findings.len(), 1, "{findings:?}");
    findings.into_iter().next().unwrap()
}

/// Return the exit for sources with these errors.
fn sources(errors: NonEmpty<AdapterError>) -> Exit {
    Failure::Plan(PlanError::Sources {
        unreadable: errors.map(Diagnostic::new),
        rejected: Vec::new(),
    })
    .exit()
}

fn walked(errors: NonEmpty<WalkError>) -> Exit {
    Failure::Discovery(DiscoveryError::Walk(
        errors.map(Diagnostic::new),
    ))
    .exit()
}

fn unavailable_root() -> WalkError {
    WalkError::RootUnavailable {
        path: path(),
        cause: io_error(),
    }
}

fn link_loop() -> WalkError {
    WalkError::LinkLoop {
        ancestor: path(),
        link: path(),
    }
}

fn unreadable_directory() -> WalkError {
    WalkError::Unreadable {
        path: path(),
        cause: io_error(),
    }
}

fn unwritable() -> WriteError {
    WriteError::File {
        action: "write",
        path: path(),
        cause: io_error(),
    }
}

fn own() -> Remains {
    Remains::Own(STAGING.into())
}

fn unfinished(cause: Interruption) -> ExecutionError {
    ExecutionError::Unfinished {
        staging: own(),
        cause,
    }
}

fn unconfirmed(cause: WriteError) -> ExecutionError {
    ExecutionError::Unconfirmed {
        staging: own(),
        cause,
    }
}

fn unpublished(cause: WriteError) -> ExecutionError {
    ExecutionError::Unpublished {
        staging: own(),
        cause,
    }
}

fn executed(error: ExecutionError) -> Failure {
    Failure::Execution(Box::new(error))
}

#[test]
fn exits_have_the_documented_numbers() {
    let exits =
        [Exit::Success, Exit::Invalid, Exit::Usage, Exit::Failed];

    assert_eq!(exits.map(Exit::code), [0, 1, 2, 3]);
    assert!(exits.is_sorted());
}

#[test]
fn an_unusable_source_is_judged_by_its_category() {
    for (error, expected) in [
        (not_a_dataset(), Exit::Usage),
        (
            NpyError::HeaderTooNested { limit: 1 }.into(),
            Exit::Invalid,
        ),
        (malformed(), Exit::Invalid),
        (DelimitedError::Empty.into(), Exit::Invalid),
        (
            DelimitedError::HeaderLength {
                line: 1,
                expected: 1,
                observed: 2,
            }
            .into(),
            Exit::Invalid,
        ),
        (AdapterError::SizeOverflow, Exit::Invalid),
        (unreadable(), Exit::Failed),
    ] {
        let text = error.to_string();
        assert_eq!(sources(nonempty![error]), expected, "{text}");
    }
}

#[test]
fn the_worst_source_counts_wherever_it_stands() {
    for (errors, expected) in [
        (nonempty![malformed(), not_a_dataset()], Exit::Usage),
        (nonempty![not_a_dataset(), malformed()], Exit::Usage),
        (
            nonempty![malformed(), unreadable(), not_a_dataset()],
            Exit::Failed,
        ),
    ] {
        assert_eq!(sources(errors), expected);
    }
}

#[test]
fn roots_are_configuration_and_their_content_is_data() {
    for (error, expected) in [
        (
            SourceRootError::RepeatedRoot { path: path() }.into(),
            Exit::Usage,
        ),
        (unavailable_root(), Exit::Usage),
        (WalkError::RootNotDirectory { path: path() }, Exit::Usage),
        (
            WalkError::OverlappingRoots {
                first: path(),
                second: path(),
            },
            Exit::Usage,
        ),
        (
            WalkError::RootInsideOutput {
                root: path(),
                output: path(),
            },
            Exit::Usage,
        ),
        (link_loop(), Exit::Invalid),
        (
            WalkError::LinkIntoRoot {
                path: path(),
                target: path(),
                root: path(),
            },
            Exit::Invalid,
        ),
        (
            SourcePathError {
                root: path(),
                relative: path(),
            }
            .into(),
            Exit::Invalid,
        ),
        (
            WalkError::OutputUnavailable {
                path: path(),
                cause: io_error(),
            },
            Exit::Failed,
        ),
        (unreadable_directory(), Exit::Failed),
    ] {
        let text = error.to_string();
        assert_eq!(walked(nonempty![error]), expected, "{text}");
    }
    for (errors, expected) in [
        (nonempty![link_loop(), unavailable_root()], Exit::Usage),
        (
            nonempty![
                link_loop(),
                unreadable_directory(),
                unavailable_root()
            ],
            Exit::Failed,
        ),
    ] {
        assert_eq!(walked(errors), expected);
    }
}

/// The place can be taken before a run, when it starts and when it ends.
#[test]
fn a_taken_destination_is_a_wrong_configuration_at_any_time() {
    let errors = || {
        [
            DestinationError::Exists { path: path() },
            DestinationError::Unfinished { path: path() },
            DestinationError::NoParent { path: path() },
            DestinationError::Unknown {
                path: path(),
                cause: io_error(),
            },
        ]
    };
    let expected =
        [Exit::Usage, Exit::Usage, Exit::Usage, Exit::Failed];

    assert_eq!(
        errors().map(|error| Failure::Destination(error).exit()),
        expected
    );
    for wrap in [ExecutionError::NotStarted, unpublished] {
        assert_eq!(
            errors().map(|error| executed(wrap(error.into())).exit()),
            expected
        );
    }
}

#[test]
fn every_other_failure_of_a_run_is_no_fault_of_the_plan() {
    for error in [
        ExecutionError::NotStarted(unwritable()),
        unfinished(Interruption::Output(unwritable())),
        unfinished(Interruption::Load(Diagnostic::new(unreadable()))),
        unfinished(Interruption::Write(
            Diagnostic::new(unwritable()),
        )),
        unfinished(Interruption::Write(Diagnostic::new(
            ContributionError::Repeated,
        ))),
        unconfirmed(unwritable()),
        unpublished(unwritable()),
    ] {
        assert_eq!(executed(error).exit(), Exit::Failed);
    }
    assert_eq!(Failure::Result(io_error()).exit(), Exit::Failed);
}

#[test]
fn broken_rules_are_faults_of_the_sources() {
    let findings = || {
        nonempty![Diagnostic::new(Cause::from(
            AlignmentError::TooFewMembers
        ))]
    };

    for failure in [
        Failure::Discovery(DiscoveryError::Manifest(findings())),
        Failure::Plan(PlanError::Rules(findings())),
    ] {
        assert_eq!(failure.exit(), Exit::Invalid);
        assert_eq!(failure.findings().len(), 1);
    }
}

#[test]
fn rejected_files_are_named_beside_unreadable_ones() {
    let failure = Failure::Plan(PlanError::Sources {
        unreadable: nonempty![Diagnostic::new(malformed())],
        rejected: vec![Diagnostic::new(
            AlignmentError::TooFewMembers,
        )],
    });

    assert_eq!(failure.findings().len(), 2);
}

/// Planning gives the same code for the same fault, as far as it sees it.
#[test]
fn a_fault_of_a_source_has_one_code_whenever_it_is_found() {
    for (error, expected) in [
        (malformed(), Exit::Invalid),
        (not_a_dataset(), Exit::Usage),
        (unreadable(), Exit::Failed),
    ] {
        let error =
            unfinished(Interruption::Load(Diagnostic::new(error)));
        assert_eq!(executed(error).exit(), expected);
    }
    let payload = || {
        Box::new(Payload::Array {
            datatype: DataType::F64,
            shape: Shape::new(vec![]),
        })
    };
    let faults: [WriteError; 4] = [
        WriteError::NullCharacter {
            object: "x".to_owned(),
            index: 0,
        },
        ContributionError::NotAsPlanned {
            expected: payload(),
            observed: payload(),
        }
        .into(),
        ContributionError::Datatype(DatatypeError::Lossy {
            from: DataType::F64,
            to: DataType::I8,
        })
        .into(),
        ContributionError::Columns(TableError::ColumnCount {
            expected: 1,
            observed: 2,
        })
        .into(),
    ];
    for cause in faults {
        let error =
            unfinished(Interruption::Write(Diagnostic::new(cause)));
        assert_eq!(executed(error).exit(), Exit::Invalid);
    }
}

#[test]
fn programs_get_the_key_and_the_file_of_a_wrong_configuration() {
    let valid = "\
        schema_version = 1\n\
        streams = {}\n\
        batch = { max_files = 0 }\n\
        order = { tags = [] }\n\
        [collection]\n\
        name = \"x\"\n\
        roots = [\"data\"]\n\
        output = \"out\"\n\
        match_tags = [\"sample\"]\n";
    let problem = |text: &str| {
        let failure = Failure::Configuration {
            path: "collection.toml".into(),
            cause: Configuration::parse(text, Path::new(""))
                .unwrap_err(),
        };
        let finding = failure.findings().swap_remove(0);
        let json: serde_json::Value =
            serde_json::from_str(&finding.to_json().unwrap())
                .unwrap();
        assert_eq!(
            json["paths"],
            json!([{ "root": null, "path": "collection.toml" }])
        );
        (json["code"].clone(), json["key"].clone(), finding.message)
    };

    for (text, code, key, message) in [
        (
            valid.to_owned(),
            "config-number",
            json!("batch.max_files"),
            "in collection.toml:\n\n`batch.max_files`: ",
        ),
        (
            valid.replace("name = \"x\"", "name = 1"),
            "config-structure",
            json!("collection.name"),
            "in collection.toml:\n\n`collection.name`: ",
        ),
        // These two places have no key, but the text names them.
        (
            valid.replace("streams = {}", ""),
            "config-structure",
            json!(null),
            "in collection.toml:\n\n`top level`: ",
        ),
        (
            "[".to_owned(),
            "config-structure",
            json!(null),
            "in collection.toml:\n\n`not a TOML file`: ",
        ),
    ] {
        let observed = problem(&text);
        assert_eq!((&observed.0, &observed.1), (&json!(code), &key));
        assert!(observed.2.starts_with(message), "{}", observed.2);
    }
}

/// What programs learn about the directory without reading the note.
fn staging(state: StagingState) -> StagingDocument {
    StagingDocument {
        state,
        path: STAGING.to_owned(),
    }
}

#[test]
fn a_directory_is_mentioned_only_by_the_run_that_created_it() {
    let not_started =
        only(&executed(ExecutionError::NotStarted(unwritable())));
    assert_eq!(not_started.note, None);
    assert_eq!(not_started.staging, None);

    let refused = Interruption::Load(Diagnostic::new(malformed()));
    for (error, state, expected) in [
        (
            unfinished(refused),
            StagingState::Unfinished,
            "no collection was made; out.staging contains what this run wrote; if nothing else is in it, it can be removed",
        ),
        (
            unconfirmed(unwritable()),
            StagingState::Unconfirmed,
            "no collection was made; out.staging contains what this run wrote, which may be damaged and must not be used",
        ),
        (
            unpublished(unwritable()),
            StagingState::Verified,
            "the collection was written and verified, but it did not get its final name; out.staging contains it",
        ),
    ] {
        let finding = only(&executed(error));
        assert_eq!(finding.severity, Level::Error);
        assert_eq!(finding.note.as_deref(), Some(expected));
        assert_eq!(finding.staging, Some(staging(state)));
        // The paths are those of the cause alone.
        assert!(
            finding
                .paths
                .iter()
                .all(|path| path.path != STAGING)
        );
    }
}

#[test]
fn a_directory_that_may_not_be_ours_is_never_called_removable() {
    type Place = fn(PathBuf) -> Remains;
    let places: [(Place, StagingState, &str); 2] = [
        (
            Remains::Lost,
            StagingState::Lost,
            "; this run wrote to out.staging, but its files are not there any more",
        ),
        (
            Remains::Unknown,
            StagingState::Unknown,
            "; this run wrote to out.staging, which cannot be examined now",
        ),
    ];
    let cause = unwritable;
    for (place, state, expected) in places {
        let directory = || place(STAGING.into());
        for error in [
            ExecutionError::Unfinished {
                staging: directory(),
                cause: Interruption::Output(cause()),
            },
            ExecutionError::Unconfirmed {
                staging: directory(),
                cause: cause(),
            },
            ExecutionError::Unpublished {
                staging: directory(),
                cause: cause(),
            },
        ] {
            let finding = only(&executed(error));
            assert_eq!(finding.staging, Some(staging(state)));
            let note = finding.note.unwrap();
            assert!(note.ends_with(expected), "{note}");
        }
    }
}

/// The run fails like one that finds the taken place earlier, and only says
/// what it could not clean up.
#[test]
fn a_directory_with_foreign_files_only_is_not_called_written() {
    let left = |obstacle: io::ErrorKind| {
        executed(ExecutionError::NotWithdrawn {
            staging: STAGING.into(),
            cause: DestinationError::Exists { path: path() },
            obstacle: obstacle.into(),
        })
    };
    for (obstacle, expected) in [
        (
            io::ErrorKind::DirectoryNotEmpty,
            "it contains files of another program",
        ),
        (
            io::ErrorKind::PermissionDenied,
            "it cannot be removed: permission denied",
        ),
    ] {
        let failure = left(obstacle);

        assert_eq!(failure.exit(), Exit::Usage);
        let finding = only(&failure);
        assert_eq!(finding.code, "output-exists");
        assert_eq!(
            finding.staging,
            Some(staging(StagingState::NotWithdrawn))
        );
        assert_eq!(
            finding.note.unwrap(),
            format!(
                "no collection was made; this run created out.staging and wrote nothing into it; {expected}"
            )
        );
    }
}

#[test]
fn a_clock_before_1970_is_no_fault_of_the_user() {
    let ahead = std::time::UNIX_EPOCH
        .checked_add(std::time::Duration::from_secs(7))
        .unwrap();
    let failure = Failure::Clock(
        std::time::UNIX_EPOCH
            .duration_since(ahead)
            .unwrap_err(),
    );

    assert_eq!(failure.exit(), Exit::Failed);
    assert_eq!(
        texts(&failure),
        ["error[clock]: the clock is 7 seconds before 1970"]
    );
}
