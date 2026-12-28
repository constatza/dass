//! Failures and tolerated omissions of matching streams.
//!
//! The variants carry only what the match itself reveals. The stream and
//! the record's tags are part of the surrounding diagnostic.

use nonempty::NonEmpty;

use super::super::source_path::SourcePath;
use super::super::stream::StreamName;

/// Why streams cannot be matched under their declared policies.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JoinError {
    /// A required stream lacks a record that an exact stream has.
    #[error("missing tags")]
    MissingRecord,
    /// Several sources of one stream have equal match tags, so it is
    /// unclear which one belongs to the record.
    #[error("several sources match one record")]
    AmbiguousRecord {
        /// Every source of the record, two or more.
        paths: NonEmpty<SourcePath>,
    },
    /// A required stream has no source at all.
    #[error("no accepted sources")]
    EmptyStream,
    /// No record is present in all required streams.
    #[error("no record is present in every required stream")]
    NoRecords,
    /// An optional stream has sources, but none for a kept record.
    #[error("no source matches a record of the required streams")]
    NeverMatches,
}

/// What matching left out where the declared policy allows it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JoinNotice {
    /// A record was dropped because a required stream lacks it.
    #[error(
        "dropped a record of {} that {} lacks",
        quoted(sources.iter().map(|(stream, _)| stream)),
        quoted(missing_from)
    )]
    RecordDropped {
        /// The files left out with the record, with their streams.
        sources: NonEmpty<(StreamName, SourcePath)>,
        /// The required streams without the record.
        missing_from: NonEmpty<StreamName>,
    },
    /// An optional stream has no source for a kept record.
    #[error("missing tags")]
    RecordGap,
    /// An optional stream has no source at all.
    #[error("no accepted sources")]
    StreamAbsent,
}

impl JoinError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::MissingRecord => "record-missing",
            Self::AmbiguousRecord { .. } => "record-ambiguous",
            Self::EmptyStream => "stream-empty",
            Self::NoRecords => "records-none",
            Self::NeverMatches => "stream-never-matches",
        }
    }
}

impl JoinNotice {
    /// Return the stable identifier of this notice for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::RecordDropped { .. } => "record-dropped",
            Self::RecordGap => "record-gap",
            Self::StreamAbsent => "stream-absent",
        }
    }
}

/// Write stream names as `"a", "b"`.
fn quoted<'a>(
    names: impl IntoIterator<Item = &'a StreamName>,
) -> String {
    names
        .into_iter()
        .map(|name| format!("\"{name}\""))
        .collect::<Vec<_>>()
        .join(", ")
}
