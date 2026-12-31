//! Which streams a found file belongs to, decided from its path alone.
//!
//! This happens in two steps. The globs of a stream say which files are
//! meant for it, and its tag pattern then has to describe each of them. A
//! file that passes the first step but not the second is reported and never
//! skipped, since it is more likely misnamed than unwanted.

mod error;
mod glob;

use dass_domain::diagnostic::Diagnostic;
use dass_domain::manifest::{Candidate, RejectionReason};
use dass_domain::source_path::SourcePath;
use dass_domain::stream::{StreamDef, StreamSet, StreamSetError};
use dass_domain::tags::TagName;
use nonempty::NonEmpty;

use super::path_text::PathText;
use super::pattern::CompiledPattern;

use glob::PathGlob;

pub use error::StreamDiscoveryError;
pub use glob::UnmatchableGlob;

/// What one path means for one stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Classification {
    /// No include glob selects the path.
    NotIncluded,
    /// An include glob selects the path, but an exclude glob removes it.
    Excluded,
    /// The path is meant for the stream but provides no tags.
    Rejected(RejectionReason),
    /// The path has the declared form.
    Matched {
        /// The raw text of every tag, not normalized yet.
        captures: Vec<(TagName, String)>,
    },
}

/// A stream with the rules that find its files.
///
/// It holds the stream definition because the pattern is proved for the tags
/// declared there and would mean something else under another schema.
#[derive(Debug, Clone)]
pub struct StreamDiscovery {
    definition: StreamDef,
    files: FileRule,
    pattern: CompiledPattern,
}

/// All streams of a collection, each with the rules that find its files.
///
/// The [`StreamSet`] is built from the same definitions, so there is no
/// stream without rules and no rule without a stream.
#[derive(Debug, Clone)]
pub struct DiscoveryStreams {
    set: StreamSet,
    streams: Vec<StreamDiscovery>,
}

/// The globs that decide which files are meant for a stream.
#[derive(Debug, Clone)]
struct FileRule {
    include: NonEmpty<PathGlob>,
    exclude: Vec<PathGlob>,
}

impl StreamDiscovery {
    /// Find the files of the stream `definition` by globs and a pattern.
    ///
    /// - `include` and `exclude` are globs. A file is meant for the stream
    ///   when some include glob and no exclude glob matches it.
    /// - `pattern` contains every declared tag as a field, such as
    ///   `run_{run}/u{sample}.npy`. Write `{{` and `}}` for literal braces.
    ///
    /// All of them use `/` between directories on every platform and
    /// distinguish upper and lower case. Without a `/` they describe the
    /// file name in any directory, with one the whole path below the source
    /// root.
    ///
    /// In a glob, `*` stays within one directory and `**` spans several. `?`
    /// and `[...]` stand for one ASCII character only; use `*` for others. A
    /// special character stands for itself in brackets, as in `[*]`. Braces
    /// contain alternatives, which may be empty: `*{,_raw}.csv` selects
    /// `a.csv` and `a_raw.csv`.
    ///
    /// Globs describe files and never directories. `archive` selects files
    /// with that name; write `archive/**` for all files below a directory.
    /// A glob with a part that no file can match, such as `archive/` or
    /// `./*.csv`, is refused: an exclude glob without effect would let files
    /// in unnoticed. This applies to every alternative in braces.
    ///
    /// Neither may contain a `\`. It would separate directories on Windows
    /// only, and elsewhere no file would match without any sign of why.
    ///
    /// # Errors
    ///
    /// Returns a [`StreamDiscoveryError`] for every invalid glob, for a
    /// missing include glob and for an invalid pattern. Each names the
    /// stream.
    pub fn try_new(
        definition: StreamDef,
        include: impl IntoIterator<Item = impl AsRef<str>>,
        exclude: impl IntoIterator<Item = impl AsRef<str>>,
        pattern: &str,
    ) -> Result<Self, NonEmpty<Diagnostic<StreamDiscoveryError>>>
    {
        let files = FileRule::try_new(include, exclude);
        let pattern =
            CompiledPattern::try_new(pattern, &definition.schema)
                .map_err(|cause| StreamDiscoveryError::Pattern {
                    pattern: pattern.to_owned(),
                    cause,
                });
        let errors = match (files, pattern) {
            (Ok(files), Ok(pattern)) => {
                return Ok(Self {
                    definition,
                    files,
                    pattern,
                });
            }
            (Ok(_), Err(error)) => NonEmpty::new(error),
            (Err(errors), Ok(_)) => errors,
            (Err(mut errors), Err(error)) => {
                errors.push(error);
                errors
            }
        };
        Err(errors.map(|error| {
            Diagnostic::new(error).in_stream(&definition.name)
        }))
    }

    /// Return the definition of the stream.
    #[must_use]
    pub fn definition(&self) -> &StreamDef {
        &self.definition
    }

    /// Decide what `path` means for this stream.
    #[must_use]
    pub fn classify(&self, path: &SourcePath) -> Classification {
        self.classify_text(&PathText::new(path.relative()))
    }

    /// Decide what a path with this text means for this stream.
    ///
    /// That a path is no valid Unicode only matters once a glob selects it,
    /// since other files need no tags.
    fn classify_text(&self, path: &PathText) -> Classification {
        let readable = path.readable();
        if !matches_any(&self.files.include, readable) {
            return Classification::NotIncluded;
        }
        if matches_any(&self.files.exclude, readable) {
            return Classification::Excluded;
        }
        match path {
            PathText::Lossy(_) => {
                Classification::Rejected(RejectionReason::NotUtf8)
            }
            PathText::Exact(text) => {
                match self.pattern.captures(text) {
                    Some(captures) => {
                        Classification::Matched { captures }
                    }
                    None => Classification::Rejected(
                        RejectionReason::PatternMismatch {
                            pattern: self.pattern.text().to_owned(),
                        },
                    ),
                }
            }
        }
    }

    /// Return `path` as a candidate, unless the globs leave it out.
    fn candidate(
        &self,
        path: &SourcePath,
        text: &PathText,
    ) -> Option<Candidate> {
        let stream = || self.definition.name.clone();
        match self.classify_text(text) {
            Classification::NotIncluded
            | Classification::Excluded => None,
            Classification::Rejected(reason) => Some(
                Candidate::rejected(stream(), path.clone(), reason),
            ),
            Classification::Matched { captures } => Some(
                Candidate::matched(stream(), path.clone(), captures),
            ),
        }
    }
}

impl DiscoveryStreams {
    /// Combine `streams`, matched to each other by `match_tags`.
    ///
    /// # Errors
    ///
    /// Returns every [`StreamSetError`] that [`StreamSet::try_new`] finds in
    /// the definitions.
    pub fn try_new(
        streams: impl IntoIterator<Item = StreamDiscovery>,
        match_tags: impl IntoIterator<Item = TagName>,
    ) -> Result<Self, NonEmpty<StreamSetError>> {
        let streams: Vec<_> = streams.into_iter().collect();
        let definitions = streams
            .iter()
            .map(|stream| stream.definition.clone());
        Ok(Self {
            set: StreamSet::try_new(definitions, match_tags)?,
            streams,
        })
    }

    /// Return the definitions of the streams.
    #[must_use]
    pub fn set(&self) -> &StreamSet {
        &self.set
    }

    /// Iterate the streams with their rules, in the given order.
    pub fn iter(&self) -> impl Iterator<Item = &StreamDiscovery> {
        self.streams.iter()
    }

    /// Return `path` once for every stream it is meant for.
    ///
    /// Several streams can use one file, because they may read different
    /// datasets of it.
    pub(super) fn candidates(
        &self,
        path: &SourcePath,
    ) -> Vec<Candidate> {
        let text = PathText::new(path.relative());
        self.streams
            .iter()
            .filter_map(|stream| stream.candidate(path, &text))
            .collect()
    }
}

impl FileRule {
    /// Compile the globs of one stream.
    ///
    /// # Errors
    ///
    /// Returns an error for every invalid glob, or
    /// [`StreamDiscoveryError::NoInclude`] when there is no include glob.
    fn try_new(
        include: impl IntoIterator<Item = impl AsRef<str>>,
        exclude: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<Self, NonEmpty<StreamDiscoveryError>> {
        let mut errors = Vec::new();
        let include = compile_globs(include, &mut errors);
        let exclude = compile_globs(exclude, &mut errors);
        match (
            NonEmpty::from_vec(errors),
            NonEmpty::from_vec(include),
        ) {
            (Some(errors), _) => Err(errors),
            (None, None) => {
                Err(NonEmpty::new(StreamDiscoveryError::NoInclude))
            }
            (None, Some(include)) => Ok(Self { include, exclude }),
        }
    }
}

/// Compile all `globs`, adding a failure to `errors` for each invalid one.
fn compile_globs(
    globs: impl IntoIterator<Item = impl AsRef<str>>,
    errors: &mut Vec<StreamDiscoveryError>,
) -> Vec<PathGlob> {
    globs
        .into_iter()
        .filter_map(|glob| {
            PathGlob::try_new(glob.as_ref())
                .map_err(|error| errors.push(error))
                .ok()
        })
        .collect()
}

/// Return whether one of `globs` matches `path`.
fn matches_any<'a>(
    globs: impl IntoIterator<Item = &'a PathGlob>,
    path: &str,
) -> bool {
    globs
        .into_iter()
        .any(|glob| glob.matches(path))
}

#[cfg(test)]
mod tests;
