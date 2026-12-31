//! Failure types for stages that involve several modules.

use std::fmt;
use std::io;
use std::path::PathBuf;

use dass_domain::diagnostic::{Diagnostic, DiagnosticCause};
use nonempty::NonEmpty;

use crate::adapter::AdapterError;
use crate::output::{
    CreateError, DestinationError, PublishError, Remains, WriteError,
};

/// Why the discovered sources cannot be collected as configured.
#[derive(Debug, thiserror::Error)]
pub enum PlanError {
    /// Sources cannot be read, so nothing is known about their content.
    #[error("{}", texts(.unreadable.iter()).chain(texts(rejected)).collect::<Vec<_>>().join("\n\n"))]
    Sources {
        /// Every source that cannot be read.
        unreadable: NonEmpty<Diagnostic<AdapterError>>,
        /// The files that have no valid tags. They prevent a plan too.
        rejected: Vec<Diagnostic>,
    },
    /// The sources break a rule of the collection.
    #[error("{}", texts(.0.iter()).collect::<Vec<_>>().join("\n\n"))]
    Rules(NonEmpty<Diagnostic>),
}

/// Why a planned output did not appear.
///
/// The variants tell what this run left on disk. A caller cannot find that
/// out by looking, since a directory there may belong to another run. It is
/// compared with the one this run created at the time of the failure.
#[derive(Debug, thiserror::Error)]
pub enum ExecutionError {
    /// The output cannot be started. This run left nothing.
    #[error(transparent)]
    NotStarted(WriteError),
    /// The output cannot be started, because its place was taken in the last
    /// moment. The directory for building had been created by then and could
    /// not be removed again. This run wrote nothing into it.
    #[error("{cause}")]
    NotWithdrawn {
        /// The directory that this run created. Any content belongs to
        /// somebody else.
        staging: PathBuf,
        /// Why the output cannot be started.
        cause: DestinationError,
        /// Why the directory cannot be removed.
        obstacle: io::Error,
    },
    /// The run stopped before the output was known to be as planned.
    #[error("{cause}")]
    Unfinished {
        /// The directory of this run with an incomplete output.
        staging: Remains,
        /// What stopped the run.
        cause: Interruption,
    },
    /// The output was as planned, but its files changed or could not be
    /// marked as complete afterwards. They may be damaged.
    #[error("{cause}")]
    Unconfirmed {
        /// The directory of this run.
        staging: Remains,
        /// The change or the failure.
        cause: WriteError,
    },
    /// The output is as planned, but it could not get its final name.
    #[error("{cause}")]
    Unpublished {
        /// The directory of this run with all of the output.
        staging: Remains,
        /// What prevented the last step.
        cause: WriteError,
    },
}

/// What stopped a run after it had started to write.
#[derive(Debug, thiserror::Error)]
pub enum Interruption {
    /// The output as a whole cannot be written, or is not as planned.
    #[error(transparent)]
    Output(WriteError),
    /// The values of a source cannot be loaded.
    #[error(transparent)]
    Load(#[from] Diagnostic<AdapterError>),
    /// The values of a source cannot be written.
    #[error(transparent)]
    Write(Diagnostic<WriteError>),
}

impl ExecutionError {
    /// Say what a start that failed left on disk.
    pub(super) fn of_start(error: CreateError) -> Self {
        match error {
            CreateError::Refused(cause) => Self::NotStarted(cause),
            CreateError::NotWithdrawn {
                staging,
                cause,
                obstacle,
            } => Self::NotWithdrawn {
                staging,
                cause,
                obstacle,
            },
            CreateError::Interrupted { staging, cause } => {
                Self::Unfinished {
                    staging: staging.remains(),
                    cause: Interruption::Output(cause),
                }
            }
        }
    }

    /// Say what is known about the files in `staging` when a verified output
    /// did not appear.
    pub(super) fn of_publication(
        staging: Remains,
        error: PublishError,
    ) -> Self {
        match error {
            PublishError::Unconfirmed(cause) => {
                Self::Unconfirmed { staging, cause }
            }
            PublishError::Unnamed(cause) => {
                Self::Unpublished { staging, cause }
            }
        }
    }
}

fn texts<'d, C: DiagnosticCause + fmt::Debug + 'd>(
    findings: impl IntoIterator<Item = &'d Diagnostic<C>>,
) -> impl Iterator<Item = String> {
    findings
        .into_iter()
        .map(ToString::to_string)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::output::StagingDirectory;

    fn taken() -> DestinationError {
        DestinationError::Exists {
            path: PathBuf::from("out"),
        }
    }

    fn cause() -> WriteError {
        taken().into()
    }

    #[test]
    fn a_start_that_was_refused_left_nothing() {
        let error = CreateError::Refused(cause());

        assert!(matches!(
            ExecutionError::of_start(error),
            ExecutionError::NotStarted(_)
        ));
    }

    #[test]
    fn a_start_that_was_interrupted_names_its_directory() {
        let place = TempDir::new().unwrap();
        let path = place.path().join("x");
        let error = CreateError::Interrupted {
            staging: StagingDirectory::create(&path).unwrap(),
            cause: cause(),
        };

        assert!(matches!(
            ExecutionError::of_start(error),
            ExecutionError::Unfinished {
                staging: Remains::Own(named),
                ..
            } if named == path
        ));
    }

    #[test]
    fn a_directory_nothing_was_written_to_is_not_called_unfinished() {
        let error = CreateError::NotWithdrawn {
            staging: PathBuf::from("x"),
            cause: taken(),
            obstacle: io::ErrorKind::DirectoryNotEmpty.into(),
        };

        assert!(matches!(
            ExecutionError::of_start(error),
            ExecutionError::NotWithdrawn { staging, .. }
                if staging == *"x"
        ));
    }

    /// Only the last step may fail without a doubt about the files.
    #[test]
    fn files_that_changed_are_not_called_as_planned() {
        let staging = || Remains::Own(PathBuf::from("x"));

        assert!(matches!(
            ExecutionError::of_publication(
                staging(),
                PublishError::Unconfirmed(cause())
            ),
            ExecutionError::Unconfirmed { .. }
        ));
        assert!(matches!(
            ExecutionError::of_publication(
                staging(),
                PublishError::Unnamed(cause())
            ),
            ExecutionError::Unpublished { .. }
        ));
    }
}
