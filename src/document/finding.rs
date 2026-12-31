//! One warning or error in the form that is shown; pure.
//!
//! The text for people and the JSON for programs are two renderings of the
//! same value, so they cannot disagree.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use dass_domain::diagnostic::{
    Comparison, Diagnostic, DiagnosticCause, Severity,
};
use serde::{Deserialize, Serialize};

use super::parts::{Location, present, shown, tag_texts};

/// How serious a finding is.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// The command goes on.
    Warning,
    /// The command cannot do what it was asked for.
    Error,
}

/// What became of the directory in which a failed run built its output.
///
/// The first three are the directory of this run. They differ in what a
/// program may do with it.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum StagingState {
    /// It has a part of the output and can be removed, if nothing else was
    /// put into it.
    Unfinished,
    /// It has everything, but some of that may have been damaged after it
    /// was verified. It must not be used.
    Unconfirmed,
    /// It is the verified collection, which only lacks its final name.
    Verified,
    /// It is not there any more, or belongs to somebody else.
    Lost,
    /// It cannot be examined now.
    Unknown,
    /// The run wrote nothing into it, but could not remove it.
    NotWithdrawn,
}

/// The directory in which a failed run built its output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StagingDocument {
    /// What became of it.
    pub state: StagingState,
    /// The path. Characters that are not valid UTF-8 are shown as U+FFFD.
    pub path: String,
}

/// One warning or error.
///
/// The JSON form always has all entries. Those that do not apply are `null`,
/// or an empty list for the paths.
///
/// Only the message is complete. `expected`, `observed` and `paths` can be
/// empty although the message has such values, because not every cause gives
/// them one by one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    /// How serious it is.
    pub severity: Level,
    /// What is wrong, as a name that never changes.
    pub code: String,
    /// The collection concerned. It is absent until the configuration is
    /// known.
    #[serde(deserialize_with = "present")]
    pub collection: Option<String>,
    /// The stream concerned.
    #[serde(deserialize_with = "present")]
    pub stream: Option<String>,
    /// The alignment group concerned.
    #[serde(deserialize_with = "present")]
    pub group: Option<String>,
    /// The normalized tags of the record or source concerned, as texts.
    #[serde(deserialize_with = "present")]
    pub tags: Option<BTreeMap<String, String>>,
    /// The key of the configuration that is wrong. It is absent when no
    /// single key is.
    #[serde(deserialize_with = "present")]
    pub key: Option<String>,
    /// The files and directories concerned.
    pub paths: Vec<Location>,
    /// The directory that a failed run created. It is no part of the cause,
    /// so it is not among the paths.
    #[serde(deserialize_with = "present")]
    pub staging: Option<StagingDocument>,
    /// What was expected, if the finding is a difference of two values.
    #[serde(deserialize_with = "present")]
    pub expected: Option<String>,
    /// What was found instead.
    #[serde(deserialize_with = "present")]
    pub observed: Option<String>,
    /// The complete message for people.
    pub message: String,
    /// What else has to be known, such as what a failed run left behind.
    #[serde(deserialize_with = "present")]
    pub note: Option<String>,
}

impl StagingDocument {
    /// Name the directory at `path`.
    #[must_use]
    pub fn new(state: StagingState, path: &Path) -> Self {
        Self {
            state,
            path: shown(path),
        }
    }
}

impl From<Severity> for Level {
    fn from(severity: Severity) -> Self {
        match severity {
            Severity::Warning => Self::Warning,
            Severity::Error => Self::Error,
        }
    }
}

impl Finding {
    /// Report something that has no typed cause.
    #[must_use]
    pub fn new(
        severity: Level,
        code: &str,
        message: impl fmt::Display,
    ) -> Self {
        Self {
            severity,
            code: code.to_owned(),
            collection: None,
            stream: None,
            group: None,
            tags: None,
            key: None,
            paths: Vec::new(),
            staging: None,
            expected: None,
            observed: None,
            message: message.to_string(),
            note: None,
        }
    }

    /// Report a cause that concerns no stream or source.
    #[must_use]
    pub fn of_cause(cause: &impl DiagnosticCause) -> Self {
        let (expected, observed) = cause
            .comparison()
            .map(|Comparison { expected, observed }| {
                (expected, observed)
            })
            .unzip();
        let sources = cause
            .paths()
            .into_iter()
            .map(Location::of_source);
        let others = cause
            .system_paths()
            .into_iter()
            .map(Location::of_system);
        Self {
            paths: sources.chain(others).collect(),
            expected,
            observed,
            ..Self::new(cause.severity().into(), cause.code(), cause)
        }
    }

    /// Report a diagnostic with the place it knows.
    #[must_use]
    pub fn of<C: DiagnosticCause>(
        diagnostic: &Diagnostic<C>,
    ) -> Self {
        let others = diagnostic
            .cause()
            .system_paths()
            .into_iter()
            .map(Location::of_system);
        Self {
            stream: diagnostic
                .stream()
                .map(ToString::to_string),
            group: diagnostic
                .group()
                .map(ToString::to_string),
            tags: diagnostic.tags().map(tag_texts),
            paths: diagnostic
                .paths()
                .map(Location::of_source)
                .chain(others)
                .collect(),
            message: diagnostic.to_string(),
            ..Self::of_cause(diagnostic.cause())
        }
    }

    /// Render the finding as one line of JSON without the line end.
    ///
    /// # Errors
    ///
    /// Returns the error of the JSON library, which has no reason to fail
    /// for texts and numbers.
    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }
}

impl fmt::Display for Level {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Warning => "warning",
            Self::Error => "error",
        })
    }
}

/// Write the message behind its severity and code, then the note.
impl fmt::Display for Finding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            severity,
            code,
            message,
            ..
        } = self;
        write!(formatter, "{severity}[{code}]: {message}")?;
        match &self.note {
            Some(note) => write!(formatter, "\n\nnote: {note}"),
            None => Ok(()),
        }
    }
}
