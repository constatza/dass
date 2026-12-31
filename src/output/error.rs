//! Failure type shared by all parts of the output.

use std::io;
use std::path::{Path, PathBuf};

use dass_domain::diagnostic::{
    Comparison, DiagnosticCause, Opening, Severity,
};
use nonempty::NonEmpty;

use super::destination::DestinationError;
use super::inventory::Mismatch;
use super::layout::Artifact;
use super::provenance::ProvenanceError;
use super::schedule::ContributionError;
use super::staging::StagingDirectory;

/// Why a collection cannot be written.
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    /// The place for the output is not free.
    #[error(transparent)]
    Destination(#[from] DestinationError),
    /// A supplied source is not the one the plan expects next.
    #[error(transparent)]
    Contribution(#[from] ContributionError),
    /// A text about the run contains a null character. HDF5 ends a text
    /// there, so the rest would be lost.
    ///
    /// This holds for a collection without an HDF5 file too, so that adding
    /// an array stream never makes a configuration invalid.
    #[error(
        "the {fact} contains a null character at byte {offset}, which HDF5 cannot store"
    )]
    RunFact {
        /// What the text is, in words.
        fact: &'static str,
        /// The place of the character in the UTF-8 text, counted from zero.
        offset: usize,
    },
    /// A fact about a source has no stored form.
    #[error(transparent)]
    Provenance(#[from] ProvenanceError),
    /// The description of the collection cannot be rendered.
    #[error("{} cannot be rendered: {reason}", Artifact::Record)]
    Record {
        /// The message of the serializer.
        reason: String,
    },
    /// A file or directory of the output cannot be used.
    #[error("cannot {action} {path:?}: {cause}")]
    File {
        /// What was attempted, as a verb.
        action: &'static str,
        /// The file or directory.
        path: PathBuf,
        /// The failure of the operating system.
        cause: io::Error,
    },
    /// The HDF5 library failed.
    #[error("{}: {object} failed: {reason}", Artifact::Arrays)]
    Hdf5 {
        /// The dataset or group concerned.
        object: String,
        /// The message of the library.
        reason: String,
    },
    /// A text contains a null character. HDF5 ends a text there, so the rest
    /// would be lost.
    #[error(
        "{}: text {index} for {object} contains a null character",
        Artifact::Arrays
    )]
    NullCharacter {
        /// The dataset the text is meant for.
        object: String,
        /// The place of the text among those written together, counted from
        /// zero in C order.
        index: usize,
    },
    /// The Parquet library failed.
    #[error("{artifact} failed: {reason}")]
    Parquet {
        /// The file concerned.
        artifact: Artifact,
        /// The message of the library.
        reason: String,
    },
    /// The finished files are not what the plan describes.
    #[error("output is not as planned:{}", lines(.0))]
    Verification(Box<NonEmpty<Mismatch>>),
}

/// Why an output was not started.
///
/// The cases differ in what is on disk: a directory for building that this
/// run did not create belongs to another run.
#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    /// This run left nothing.
    #[error(transparent)]
    Refused(WriteError),
    /// The destination was taken when the directory for building had just been
    /// created, and that directory could not be removed again. This run wrote
    /// nothing into it, so any content belongs to somebody else.
    #[error("{cause}")]
    NotWithdrawn {
        /// The directory that this run created.
        staging: PathBuf,
        /// Why the output cannot be started.
        cause: DestinationError,
        /// Why the directory cannot be removed.
        obstacle: io::Error,
    },
    /// The directory for building was created and is incomplete.
    #[error("{cause}")]
    Interrupted {
        /// The directory that this run created.
        staging: StagingDirectory,
        /// What stopped the run.
        cause: WriteError,
    },
}

/// Why a verified output did not appear at its destination.
///
/// The two cases differ in what is known about its files. Marking the output
/// as complete changes them, and something else may have done so too.
#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    /// The files could not be marked, or are not as they were verified. They
    /// may be damaged.
    #[error(transparent)]
    Unconfirmed(WriteError),
    /// The files were compared again and are complete, but the directory
    /// could not get its final name.
    #[error(transparent)]
    Unnamed(WriteError),
}

impl WriteError {
    /// Report the failure of an operating system call, with the attempted
    /// action as a verb.
    pub(super) fn file(
        action: &'static str,
        path: &Path,
    ) -> impl FnOnce(io::Error) -> Self {
        move |cause| Self::File {
            action,
            path: path.to_owned(),
            cause,
        }
    }

    /// Report a failure that concerns a dataset or group.
    pub(super) fn hdf5(object: &str, reason: &impl ToString) -> Self {
        Self::Hdf5 {
            object: object.to_owned(),
            reason: reason.to_string(),
        }
    }

    /// Report a failure that concerns a Parquet file.
    pub(super) fn parquet(
        artifact: &Artifact,
        reason: &impl ToString,
    ) -> Self {
        Self::Parquet {
            artifact: artifact.clone(),
            reason: reason.to_string(),
        }
    }
}

impl From<serde_json::Error> for WriteError {
    fn from(error: serde_json::Error) -> Self {
        Self::Record {
            reason: error.to_string(),
        }
    }
}

impl DiagnosticCause for WriteError {
    fn code(&self) -> &'static str {
        match self {
            Self::Destination(cause) => cause.code(),
            Self::Contribution(cause) => cause.code(),
            Self::Provenance(cause) => cause.code(),
            Self::Record { .. } => "output-record",
            Self::File { .. } => "output-file",
            Self::Hdf5 { .. } => "output-hdf5",
            Self::RunFact { .. } => "output-run-fact",
            Self::NullCharacter { .. } => "output-null-character",
            Self::Parquet { .. } => "output-parquet",
            Self::Verification(_) => "output-not-as-planned",
        }
    }

    fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::Contribution(cause) => cause.comparison(),
            Self::Destination(_)
            | Self::RunFact { .. }
            | Self::Provenance(_)
            | Self::Record { .. }
            | Self::File { .. }
            | Self::Hdf5 { .. }
            | Self::NullCharacter { .. }
            | Self::Parquet { .. }
            | Self::Verification(_) => None,
        }
    }

    fn opening(&self) -> Opening {
        match self {
            Self::Record { .. }
            | Self::Hdf5 { .. }
            | Self::NullCharacter { .. }
            | Self::Parquet { .. } => Opening::Name,
            Self::Destination(_)
            | Self::Contribution(_)
            | Self::RunFact { .. }
            | Self::Provenance(_)
            | Self::File { .. }
            | Self::Verification(_) => Opening::Word,
        }
    }

    fn severity(&self) -> Severity {
        Severity::Error
    }

    fn system_paths(&self) -> Vec<&Path> {
        match self {
            Self::Destination(cause) => cause.system_paths(),
            Self::File { path, .. } => vec![path],
            Self::Contribution(_)
            | Self::RunFact { .. }
            | Self::Provenance(_)
            | Self::Record { .. }
            | Self::Hdf5 { .. }
            | Self::NullCharacter { .. }
            | Self::Parquet { .. }
            | Self::Verification(_) => Vec::new(),
        }
    }
}

/// Write each difference as an item of a list.
pub(super) fn lines(mismatches: &NonEmpty<Mismatch>) -> String {
    mismatches
        .iter()
        .fold(String::new(), |mut lines, mismatch| {
            lines.push_str("\n- ");
            lines.push_str(&mismatch.to_string());
            lines
        })
}

#[cfg(test)]
mod tests {
    use dass_domain::diagnostic::Diagnostic;
    use nonempty::nonempty;

    use super::*;

    /// Raising the first letter of a file name would name another file.
    #[test]
    fn a_file_name_at_the_start_of_a_report_stays_as_it_is() {
        let null = WriteError::NullCharacter {
            object: "/data/x".to_owned(),
            index: 2,
        };
        for (error, expected) in [
            (
                WriteError::hdf5("/data/x", &"disk full"),
                "arrays.h5: /data/x failed: disk full.",
            ),
            (
                null,
                "arrays.h5: text 2 for /data/x contains a null character.",
            ),
            (
                WriteError::parquet(
                    &Artifact::Provenance,
                    &"disk full",
                ),
                "index/provenance.parquet failed: disk full.",
            ),
            (
                WriteError::Record {
                    reason: "disk full".to_owned(),
                },
                "collection.json cannot be rendered: disk full.",
            ),
            (
                WriteError::RunFact {
                    fact: "tool version",
                    offset: 1,
                },
                "The tool version contains a null character at byte 1, which HDF5 cannot store.",
            ),
        ] {
            let report = Diagnostic::<WriteError>::new(error);
            assert_eq!(report.to_string(), expected);
        }
    }

    #[test]
    fn every_difference_is_reported() {
        let error = WriteError::Verification(Box::new(nonempty![
            Mismatch::MissingDataset {
                dataset: "/data/x".to_owned()
            },
            Mismatch::Rows {
                artifact: Artifact::Provenance,
                expected: 3,
                observed: 2,
            },
        ]));

        assert_eq!(
            error.to_string(),
            "output is not as planned:\n\
             - arrays.h5 lacks dataset /data/x\n\
             - index/provenance.parquet has 2 rows, but 3 are planned"
        );
    }
}
