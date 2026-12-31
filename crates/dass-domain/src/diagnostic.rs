//! One reportable finding: what went wrong, and where.
//!
//! Each module describes its own failures as a typed error. The stage that
//! hits one knows the stream, tags and file involved, and adds them here.
//! [`Diagnostic`] keeps both parts as data for programs and renders them as
//! text for people.
//!
//! Code that performs I/O has failures of its own, such as an unreadable
//! file. It describes them with its own type, implements [`DiagnosticCause`]
//! for it and uses the same context and text form.

use std::fmt;
use std::path::Path;

use super::alignment::{AlignmentError, GroupName};
use super::batch::BatchError;
use super::datatype::DatatypeError;
use super::join::{JoinError, JoinNotice};
use super::manifest::{ManifestError, RejectionReason};
use super::ordering::OrderingError;
use super::output_target::OutputError;
use super::shape::ShapeError;
use super::source_path::SourcePath;
use super::source_root::SourceRootError;
use super::stability::StabilityError;
use super::storage_layout::StorageLayoutError;
use super::stream::StreamName;
use super::tags::Tags;

/// What a [`Diagnostic`] needs to know about the reason behind it.
///
/// The message of the cause is a sentence without a capital letter or a
/// full stop. The place is added to it, and [`Opening`] tells whether the
/// first letter may be raised.
pub trait DiagnosticCause: std::error::Error {
    /// Return the stable identifier of this cause for machine readers.
    ///
    /// Texts may be reworded; codes do not change.
    fn code(&self) -> &'static str;

    /// Return what was expected and what was found instead, if the cause is
    /// a difference between two values.
    ///
    /// The message contains both already. This is for programs, which should
    /// not have to take a sentence apart.
    fn comparison(&self) -> Option<Comparison> {
        None
    }

    /// Return lines to print after the place, such as a comparison.
    fn details(&self) -> Option<String> {
        None
    }

    /// Return how the message starts.
    fn opening(&self) -> Opening {
        Opening::default()
    }

    /// Return the files the cause itself names.
    fn paths(&self) -> Vec<&SourcePath> {
        Vec::new()
    }

    /// Return the words that join the message to its place.
    fn phrasing(&self) -> Phrasing {
        Phrasing::default()
    }

    /// Return how a finding with this cause affects planning.
    fn severity(&self) -> Severity;

    /// Return the paths the cause itself names that are not below a source
    /// root, such as a root or the output.
    fn system_paths(&self) -> Vec<&Path> {
        Vec::new()
    }
}

/// What a rule asks for and what was found instead, in words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    /// What the rule asks for.
    pub expected: String,
    /// What was found.
    pub observed: String,
}

/// The typed reason behind a [`Diagnostic`] of the domain.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Cause {
    /// A path refers to a source root that the collection does not have.
    #[error(transparent)]
    Root(#[from] SourceRootError),
    /// A discovered path was not accepted as a source.
    #[error(transparent)]
    Rejection(#[from] RejectionReason),
    /// The files found do not make up a consistent list of sources.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// Streams do not match each other.
    #[error(transparent)]
    Join(#[from] JoinError),
    /// Matching left something out that the policy allows to be left out.
    #[error(transparent)]
    JoinNotice(#[from] JoinNotice),
    /// Records cannot be put in the declared order.
    #[error(transparent)]
    Ordering(#[from] OrderingError),
    /// Aligned streams disagree on a record.
    #[error(transparent)]
    Alignment(#[from] AlignmentError),
    /// Shapes cannot be combined.
    #[error(transparent)]
    Shape(#[from] ShapeError),
    /// Values cannot be stored in the output datatype.
    #[error(transparent)]
    Datatype(#[from] DatatypeError),
    /// A source does not fit its destination.
    #[error(transparent)]
    Output(#[from] OutputError),
    /// The declared chunk shape does not suit the output.
    #[error(transparent)]
    Layout(#[from] StorageLayoutError),
    /// A source is not known to be the planned one.
    #[error(transparent)]
    Stability(#[from] StabilityError),
    /// A source does not fit the memory budget.
    #[error(transparent)]
    Batch(#[from] BatchError),
}

/// How a finding affects planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// The finding alone does not prevent a plan, but the user should know.
    Warning,
    /// No plan can be made.
    Error,
}

/// What the first word of a message is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Opening {
    /// An ordinary word, which gets a capital letter in a report.
    #[default]
    Word,
    /// The name of a file or the like. With another first letter it would
    /// name something else, so it is kept as it is.
    Name,
}

/// How a message continues with the tags and the stream it concerns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Phrasing {
    /// "... for tags (run=1) in stream "a"".
    #[default]
    ForTagsIn,
    /// "... (run=1) in stream "a"", for a message that ends in "tags".
    TagsIn,
    /// "... (run=1) from stream "a"", for tags that are missing there.
    TagsFrom,
}

/// Where a finding occurred. Each part is absent when it does not apply.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Context {
    stream: Option<StreamName>,
    tags: Option<Tags>,
    path: Option<SourcePath>,
    group: Option<GroupName>,
}

/// A typed cause with the place it concerns.
///
/// The cause and context are boxed because diagnostics travel in the error
/// side of every stage result, where a large value would make each
/// successful call more expensive too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic<C = Cause> {
    cause: Box<C>,
    context: Box<Context>,
}

impl Comparison {
    /// Compare two values by their texts.
    pub fn new(
        expected: impl fmt::Display,
        observed: impl fmt::Display,
    ) -> Self {
        Self {
            expected: expected.to_string(),
            observed: observed.to_string(),
        }
    }

    /// Compare a value with the largest one that is allowed.
    pub fn at_most(
        limit: impl fmt::Display,
        observed: impl fmt::Display,
    ) -> Self {
        Self::new(format_args!("at most {limit}"), observed)
    }
}

impl Phrasing {
    /// Return the words before the tags and before the stream.
    fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::ForTagsIn => (" for tags", "in"),
            Self::TagsIn => ("", "in"),
            Self::TagsFrom => ("", "from"),
        }
    }
}

impl DiagnosticCause for Cause {
    fn code(&self) -> &'static str {
        match self {
            Self::Root(cause) => cause.code(),
            Self::Rejection(cause) => cause.code(),
            Self::Manifest(cause) => cause.code(),
            Self::Join(cause) => cause.code(),
            Self::JoinNotice(cause) => cause.code(),
            Self::Ordering(cause) => cause.code(),
            Self::Alignment(cause) => cause.code(),
            Self::Shape(cause) => cause.code(),
            Self::Datatype(cause) => cause.code(),
            Self::Output(cause) => cause.code(),
            Self::Layout(cause) => cause.code(),
            Self::Stability(cause) => cause.code(),
            Self::Batch(cause) => cause.code(),
        }
    }

    fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::Rejection(cause) => cause.comparison(),
            Self::Alignment(cause) => cause.comparison(),
            Self::Shape(cause) => cause.comparison(),
            Self::Datatype(cause) => cause.comparison(),
            Self::Output(cause) => cause.comparison(),
            Self::Layout(cause) => cause.comparison(),
            Self::Stability(cause) => cause.comparison(),
            Self::Batch(cause) => cause.comparison(),
            Self::Root(_)
            | Self::Manifest(_)
            | Self::Join(_)
            | Self::JoinNotice(_)
            | Self::Ordering(_) => None,
        }
    }

    fn details(&self) -> Option<String> {
        if let Self::Alignment(AlignmentError::CountMismatch {
            members,
        }) = self
        {
            Some(format!("{members}\nExpected equal sample counts"))
        } else {
            None
        }
    }

    fn paths(&self) -> Vec<&SourcePath> {
        match self {
            Self::Manifest(ManifestError::DuplicateTags {
                paths,
            })
            | Self::Join(JoinError::AmbiguousRecord { paths }) => {
                paths.iter().collect()
            }
            Self::JoinNotice(JoinNotice::RecordDropped {
                sources,
                ..
            }) => sources
                .iter()
                .map(|(_, path)| path)
                .collect(),
            Self::Manifest(_)
            | Self::Join(_)
            | Self::JoinNotice(_)
            | Self::Root(_)
            | Self::Rejection(_)
            | Self::Ordering(_)
            | Self::Alignment(_)
            | Self::Shape(_)
            | Self::Datatype(_)
            | Self::Output(_)
            | Self::Layout(_)
            | Self::Stability(_)
            | Self::Batch(_) => Vec::new(),
        }
    }

    fn phrasing(&self) -> Phrasing {
        match self {
            Self::Manifest(ManifestError::DuplicateTags {
                ..
            }) => Phrasing::TagsIn,
            Self::Join(JoinError::MissingRecord)
            | Self::JoinNotice(JoinNotice::RecordGap)
            | Self::Alignment(AlignmentError::MissingRecord) => {
                Phrasing::TagsFrom
            }
            Self::Manifest(_)
            | Self::Join(_)
            | Self::JoinNotice(_)
            | Self::Alignment(_)
            | Self::Root(_)
            | Self::Rejection(_)
            | Self::Ordering(_)
            | Self::Shape(_)
            | Self::Datatype(_)
            | Self::Output(_)
            | Self::Layout(_)
            | Self::Stability(_)
            | Self::Batch(_) => Phrasing::ForTagsIn,
        }
    }

    fn severity(&self) -> Severity {
        match self {
            Self::JoinNotice(_) => Severity::Warning,
            Self::Root(_)
            | Self::Rejection(_)
            | Self::Manifest(_)
            | Self::Join(_)
            | Self::Ordering(_)
            | Self::Alignment(_)
            | Self::Shape(_)
            | Self::Datatype(_)
            | Self::Output(_)
            | Self::Layout(_)
            | Self::Stability(_)
            | Self::Batch(_) => Severity::Error,
        }
    }

    fn system_paths(&self) -> Vec<&Path> {
        match self {
            Self::Root(cause) => cause.path().into_iter().collect(),
            Self::Rejection(_)
            | Self::Manifest(_)
            | Self::Join(_)
            | Self::JoinNotice(_)
            | Self::Ordering(_)
            | Self::Alignment(_)
            | Self::Shape(_)
            | Self::Datatype(_)
            | Self::Output(_)
            | Self::Layout(_)
            | Self::Stability(_)
            | Self::Batch(_) => Vec::new(),
        }
    }
}

impl<C: DiagnosticCause> Diagnostic<C> {
    /// Report `cause`, whose place is not known yet.
    #[must_use]
    pub fn new(cause: impl Into<C>) -> Self {
        Self {
            cause: Box::new(cause.into()),
            context: Box::default(),
        }
    }

    /// Add the stream concerned.
    #[must_use]
    pub fn in_stream(mut self, stream: &StreamName) -> Self {
        self.context.stream = Some(stream.clone());
        self
    }

    /// Add the tags of the record or source concerned.
    #[must_use]
    pub fn for_tags(mut self, tags: &Tags) -> Self {
        self.context.tags = Some(tags.clone());
        self
    }

    /// Add the file concerned.
    #[must_use]
    pub fn at_path(mut self, path: &SourcePath) -> Self {
        self.context.path = Some(path.clone());
        self
    }

    /// Add the alignment group concerned.
    #[must_use]
    pub fn in_group(mut self, group: &GroupName) -> Self {
        self.context.group = Some(group.clone());
        self
    }

    /// Return how the finding affects planning.
    #[must_use]
    pub fn severity(&self) -> Severity {
        self.cause.severity()
    }

    /// Return the typed cause, with its expected and observed values.
    #[must_use]
    pub fn cause(&self) -> &C {
        &self.cause
    }

    /// Return the stable identifier of the cause.
    #[must_use]
    pub fn code(&self) -> &'static str {
        self.cause.code()
    }

    /// Return the stream concerned, if the finding belongs to one.
    #[must_use]
    pub fn stream(&self) -> Option<&StreamName> {
        self.context.stream.as_ref()
    }

    /// Return the tags concerned, if the finding belongs to one record.
    #[must_use]
    pub fn tags(&self) -> Option<&Tags> {
        self.context.tags.as_ref()
    }

    /// Return the alignment group concerned, if any.
    #[must_use]
    pub fn group(&self) -> Option<&GroupName> {
        self.context.group.as_ref()
    }

    /// Iterate the files concerned.
    pub fn paths(&self) -> impl Iterator<Item = &SourcePath> {
        self.cause
            .paths()
            .into_iter()
            .chain(&self.context.path)
    }
}

impl<C: DiagnosticCause> std::error::Error for Diagnostic<C> {}

impl fmt::Display for Severity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Warning => "warning",
            Self::Error => "error",
        })
    }
}

/// Write one sentence naming the place, then the files or values concerned.
///
/// ```text
/// Duplicate tags (sample=17) in stream "features":
///
///     /data/features_017.csv
///     /data/archive/features_17.csv
/// ```
impl<C: DiagnosticCause> fmt::Display for Diagnostic<C> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Context {
            stream,
            tags,
            group,
            ..
        } = &*self.context;
        let (tags_word, stream_word) = self.cause.phrasing().words();

        let message = self.cause.to_string();
        match self.cause.opening() {
            Opening::Word => write_capitalized(formatter, &message)?,
            Opening::Name => formatter.write_str(&message)?,
        }
        if let Some(tags) = tags {
            write!(formatter, "{tags_word} {tags}")?;
        }
        if let Some(stream) = stream {
            write!(formatter, " {stream_word} stream \"{stream}\"")?;
        }

        if let Some(details) = self.cause.details() {
            write!(formatter, ":\n\n{details}")?;
        }
        if let Some(group) = group {
            write!(formatter, " in alignment group \"{group}\"")?;
        }

        let mut paths = self.paths().peekable();
        if paths.peek().is_none() {
            return formatter.write_str(".");
        }
        formatter.write_str(":\n")?;
        paths.try_for_each(|path| write!(formatter, "\n    {path}"))
    }
}

/// Write `sentence` with an upper-case first letter.
///
/// Error types follow the Rust convention of lower-case messages; a report
/// starts sentences with them.
fn write_capitalized(
    formatter: &mut fmt::Formatter<'_>,
    sentence: &str,
) -> fmt::Result {
    let mut characters = sentence.chars();
    match characters.next() {
        Some(first) => {
            write!(
                formatter,
                "{}{}",
                first.to_uppercase(),
                characters.as_str()
            )
        }
        None => Ok(()),
    }
}
