//! Why a command failed, what is said about it and the exit code; pure.

use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::SystemTimeError;

use dass::adapter::{AdapterError, AdapterErrorCategory};
use dass::config::ConfigError;
use dass::discovery::{DiscoveryError, WalkError};
use dass::document::{
    DocumentError, Finding, Level, Location, StagingDocument,
    StagingState,
};
use dass::domain::diagnostic::{Diagnostic, DiagnosticCause};
use dass::orchestration::{ExecutionError, Interruption, PlanError};
use dass::output::{
    ContributionError, DestinationError, ReadError, Remains,
    WriteError,
};
use nonempty::NonEmpty;

/// How the program ends, from the best to the worst.
///
/// When several findings lead to different codes, the worst one counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Exit {
    /// The command did what it was asked for.
    Success,
    /// The sources or the plan break a rule.
    Invalid,
    /// The arguments or the configuration cannot be used.
    Usage,
    /// Reading or writing failed.
    Failed,
}

/// Why a command did not do what it was asked for.
#[derive(Debug)]
pub(super) enum Failure {
    /// The clock is set to a time before 1970.
    Clock(SystemTimeError),
    /// The configuration cannot be read.
    ConfigurationFile { path: PathBuf, cause: io::Error },
    /// The configuration cannot be used.
    Configuration { path: PathBuf, cause: ConfigError },
    /// The place for the output is not free.
    Destination(DestinationError),
    /// The sources are not known.
    Discovery(DiscoveryError),
    /// The sources cannot be collected as configured.
    Plan(PlanError),
    /// The collection was not finished.
    Execution(Box<ExecutionError>),
    /// The directory is no finished collection that is intact.
    Read(Box<ReadError>),
    /// The result of the command has no JSON form.
    Document(DocumentError),
    /// The result of the command cannot be written.
    Result(io::Error),
}

impl From<Exit> for ExitCode {
    fn from(exit: Exit) -> Self {
        Self::from(exit.code())
    }
}

impl Exit {
    /// Return the number the operating system gets.
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Success => 0,
            Self::Invalid => 1,
            Self::Usage => 2,
            Self::Failed => 3,
        }
    }
}

impl Failure {
    /// Return the exit code for this failure.
    pub(super) fn exit(&self) -> Exit {
        match self {
            Self::ConfigurationFile { .. }
            | Self::Configuration { .. } => Exit::Usage,
            Self::Destination(error) => destination(error),
            Self::Discovery(DiscoveryError::Walk(findings)) => {
                worst(findings, walk)
            }
            Self::Discovery(DiscoveryError::Manifest(_))
            | Self::Plan(PlanError::Rules(_))
            | Self::Document(DocumentError::Path(_)) => Exit::Invalid,
            Self::Plan(PlanError::Sources { unreadable, .. }) => {
                worst(unreadable, source)
            }
            Self::Execution(error) => match &**error {
                ExecutionError::NotStarted(
                    WriteError::Destination(error),
                )
                | ExecutionError::Unpublished {
                    cause: WriteError::Destination(error),
                    ..
                }
                | ExecutionError::NotWithdrawn {
                    cause: error, ..
                } => destination(error),
                ExecutionError::Unfinished { cause, .. } => {
                    interruption(cause)
                }
                ExecutionError::NotStarted(_)
                | ExecutionError::Unconfirmed { .. }
                | ExecutionError::Unpublished { .. } => Exit::Failed,
            },
            Self::Read(error) => unreadable(error),
            Self::Document(
                DocumentError::Unwritable { .. }
                | DocumentError::SchemaVersion { .. }
                | DocumentError::Malformed { .. },
            )
            | Self::Clock(_)
            | Self::Result(_) => Exit::Failed,
        }
    }

    /// Return what the user is told, in an order that does not change.
    pub(super) fn findings(&self) -> Vec<Finding> {
        match self {
            Self::Clock(cause) => vec![Finding::new(
                Level::Error,
                "clock",
                format_args!(
                    "the clock is {} seconds before 1970",
                    cause.duration().as_secs()
                ),
            )],
            Self::ConfigurationFile { path, cause } => {
                vec![Finding {
                    paths: vec![Location::of_system(path)],
                    ..Finding::new(
                        Level::Error,
                        "configuration-unreadable",
                        format_args!(
                            "cannot read {}: {cause}",
                            path.display()
                        ),
                    )
                }]
            }
            Self::Configuration { path, cause } => {
                configuration(path, cause)
            }
            Self::Destination(cause) => {
                vec![Finding::of_cause(cause)]
            }
            Self::Discovery(DiscoveryError::Walk(findings)) => {
                findings
                    .iter()
                    .map(Finding::of)
                    .collect()
            }
            Self::Discovery(DiscoveryError::Manifest(findings))
            | Self::Plan(PlanError::Rules(findings)) => findings
                .iter()
                .map(Finding::of)
                .collect(),
            Self::Plan(PlanError::Sources {
                unreadable,
                rejected,
            }) => unreadable
                .iter()
                .map(Finding::of)
                .chain(rejected.iter().map(Finding::of))
                .collect(),
            Self::Execution(error) => vec![execution(error)],
            Self::Read(cause) => vec![Finding::of_cause(&**cause)],
            Self::Document(cause) => vec![Finding::of_cause(cause)],
            Self::Result(cause) => vec![Finding::new(
                Level::Error,
                "result",
                format_args!(
                    "the command succeeded, but its result cannot be written: {cause}"
                ),
            )],
        }
    }
}

/// Report every problem of the configuration in the file at `path`.
fn configuration(path: &Path, error: &ConfigError) -> Vec<Finding> {
    let located = |key: Option<&str>,
                   finding: Finding,
                   message: &str| Finding {
        key: key.map(str::to_owned),
        paths: vec![Location::of_system(path)],
        message: format!("in {}:\n\n{message}", path.display()),
        ..finding
    };
    match error {
        ConfigError::Structure { place, .. } => {
            let finding = Finding::new(
                Level::Error,
                ConfigError::STRUCTURE,
                "",
            );
            vec![located(place.key(), finding, &error.to_string())]
        }
        ConfigError::Values(problems) => problems
            .iter()
            .map(|problem| {
                located(
                    Some(&problem.key),
                    Finding::of_cause(&*problem.cause),
                    &problem.to_string(),
                )
            })
            .collect(),
    }
}

/// Say what stopped a run, and what became of the files it wrote.
///
/// A directory is only mentioned when this run created it. Only an output
/// that was compared to the end is called verified, and nobody is told to
/// remove one that may be, or a directory of somebody else. Another program
/// can have put its files into the directory of this run at any time, so the
/// advice to remove it always has that condition.
fn execution(failure: &ExecutionError) -> Finding {
    let (finding, outcome, staging, own, advice) = match failure {
        ExecutionError::NotStarted(cause) => {
            return Finding::of_cause(cause);
        }
        ExecutionError::NotWithdrawn {
            staging,
            cause,
            obstacle,
        } => {
            let reason = if obstacle.kind()
                == io::ErrorKind::DirectoryNotEmpty
            {
                "it contains files of another program".to_owned()
            } else {
                format!("it cannot be removed: {obstacle}")
            };
            return left_behind(
                Finding::of_cause(cause),
                StagingState::NotWithdrawn,
                staging,
                format!(
                    "no collection was made; this run created {} and wrote nothing into it; {reason}",
                    staging.display()
                ),
            );
        }
        ExecutionError::Unfinished { staging, cause } => (
            match cause {
                Interruption::Output(cause) => {
                    Finding::of_cause(cause)
                }
                Interruption::Load(finding) => Finding::of(finding),
                Interruption::Write(finding) => Finding::of(finding),
            },
            "no collection was made",
            staging,
            StagingState::Unfinished,
            "contains what this run wrote; if nothing else is in it, it can be removed",
        ),
        ExecutionError::Unconfirmed { staging, cause } => (
            Finding::of_cause(cause),
            "no collection was made",
            staging,
            StagingState::Unconfirmed,
            "contains what this run wrote, which may be damaged and must not be used",
        ),
        ExecutionError::Unpublished { staging, cause } => (
            Finding::of_cause(cause),
            "the collection was written and verified, but it did not get its final name",
            staging,
            StagingState::Verified,
            "contains it",
        ),
    };
    let (state, path, place) = match staging {
        Remains::Own(path) => {
            (own, path, format!("{} {advice}", path.display()))
        }
        Remains::Lost(path) => (
            StagingState::Lost,
            path,
            format!(
                "this run wrote to {}, but its files are not there any more",
                path.display()
            ),
        ),
        Remains::Unknown(path) => (
            StagingState::Unknown,
            path,
            format!(
                "this run wrote to {}, which cannot be examined now",
                path.display()
            ),
        ),
    };
    left_behind(finding, state, path, format!("{outcome}; {place}"))
}

/// Add the directory of a failed run to `finding`: as an entry for programs,
/// and with what is known about it as a `note` for people.
fn left_behind(
    finding: Finding,
    state: StagingState,
    path: &Path,
    note: String,
) -> Finding {
    Finding {
        staging: Some(StagingDocument::new(state, path)),
        note: Some(note),
        ..finding
    }
}

/// Judge what stopped a run in the way planning judges it.
///
/// Some values of a source are read only when they are collected. A wrong
/// one is a fault of the source then too.
fn interruption(cause: &Interruption) -> Exit {
    match cause {
        Interruption::Output(_) => Exit::Failed,
        Interruption::Load(finding) => source(finding.cause()),
        Interruption::Write(finding) => written(finding.cause()),
    }
}

/// Judge why the values of one source could not be written.
fn written(error: &WriteError) -> Exit {
    match error {
        WriteError::NullCharacter { .. }
        | WriteError::Contribution(
            ContributionError::NotAsPlanned { .. }
            | ContributionError::Datatype(_)
            | ContributionError::Columns(_),
        ) => Exit::Invalid,
        WriteError::Contribution(
            ContributionError::Foreign
            | ContributionError::Repeated
            | ContributionError::NotDue { .. }
            | ContributionError::Missing { .. },
        )
        | WriteError::Destination(_)
        | WriteError::RunFact { .. }
        | WriteError::Provenance(_)
        | WriteError::Record { .. }
        | WriteError::File { .. }
        | WriteError::Hdf5 { .. }
        | WriteError::Parquet { .. }
        | WriteError::Verification(_) => Exit::Failed,
    }
}

/// Judge why a directory is not read as a collection.
///
/// A directory that is not there is a wrong argument. A file that a library
/// cannot read is damaged, because the system itself opened it.
fn unreadable(error: &ReadError) -> Exit {
    match error {
        ReadError::Access(WriteError::File { cause, .. })
            if matches!(
                cause.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::NotADirectory
            ) =>
        {
            Exit::Usage
        }
        ReadError::Access(
            WriteError::Hdf5 { .. } | WriteError::Parquet { .. },
        )
        | ReadError::NoRecord { .. }
        | ReadError::Unfinished { .. }
        | ReadError::Record { .. }
        | ReadError::Damaged(_) => Exit::Invalid,
        ReadError::Access(_) => Exit::Failed,
    }
}

fn worst<C: DiagnosticCause>(
    findings: &NonEmpty<Diagnostic<C>>,
    exit: impl Fn(&C) -> Exit,
) -> Exit {
    findings
        .iter()
        .map(|finding| exit(finding.cause()))
        .fold(Exit::Invalid, Exit::max)
}

fn destination(error: &DestinationError) -> Exit {
    match error {
        DestinationError::Exists { .. }
        | DestinationError::Unfinished { .. }
        | DestinationError::NoParent { .. } => Exit::Usage,
        DestinationError::Unknown { .. } => Exit::Failed,
    }
}

/// Roots are part of the configuration; what lies below them is data.
fn walk(error: &WalkError) -> Exit {
    match error {
        WalkError::Roots(_)
        | WalkError::RootUnavailable { .. }
        | WalkError::RootNotDirectory { .. }
        | WalkError::OverlappingRoots { .. }
        | WalkError::RootInsideOutput { .. } => Exit::Usage,
        WalkError::LinkLoop { .. }
        | WalkError::LinkIntoRoot { .. }
        | WalkError::Location(_) => Exit::Invalid,
        WalkError::OutputUnavailable { .. }
        | WalkError::Unreadable { .. } => Exit::Failed,
    }
}

fn source(error: &AdapterError) -> Exit {
    match error.category() {
        AdapterErrorCategory::InvalidConfiguration => Exit::Usage,
        AdapterErrorCategory::InputOutput => Exit::Failed,
        AdapterErrorCategory::UnsupportedFeature
        | AdapterErrorCategory::MalformedFile
        | AdapterErrorCategory::MissingData
        | AdapterErrorCategory::DatatypeMismatch
        | AdapterErrorCategory::ShapeMismatch
        | AdapterErrorCategory::MemoryPolicyViolation => {
            Exit::Invalid
        }
    }
}

#[cfg(test)]
mod tests;
