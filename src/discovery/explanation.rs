//! What discovery makes of a single path, step by step.
//!
//! Every answer comes from the functions that discovery itself calls, so it
//! cannot differ from what a collection does with the file.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use dass_domain::diagnostic::{Cause, Diagnostic};
use dass_domain::manifest::Manifest;
use dass_domain::source_path::SourcePath;
use dass_domain::source_root::SourceRoots;
use dass_domain::stream::StreamName;
use dass_domain::tag::TagValue;
use dass_domain::tags::TagName;
use nonempty::NonEmpty;

use super::candidate::{Classification, DiscoveryStreams};
use super::error::DiscoveryError;
use super::walker::{self, RootSpec, Walked};

/// A way to turn a path into one that starts at the root of the system.
type Resolve = fn(&Path) -> io::Result<PathBuf>;

/// What discovery makes of one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathExplanation {
    /// The path as it is written is not below any source root. If links are
    /// followed, the same file can still be a source under the path of a
    /// link that leads to it.
    Outside,
    /// The path is below a source root.
    Below {
        /// The root and the path from there.
        source: SourcePath,
        /// Whether the search of the root finds a file there.
        search: SearchResult,
        /// What the path means for each stream, in the configured order.
        /// This does not depend on the search.
        streams: Vec<(StreamName, PathVerdict)>,
    },
}

/// What the search of a source root says about one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchResult {
    /// It finds a file there.
    Found,
    /// There is nothing.
    Absent,
    /// There is a directory, and only files are sources.
    Directory,
    /// There is a symbolic link, which is not followed.
    LinkSkipped,
    /// There is something that is neither a file, a directory nor a link.
    SpecialSkipped,
    /// There is something, but the search is not meant to look there: it is
    /// hidden, too deep, behind a link, or part of the output.
    LeftOut,
}

/// What a path means for one stream, up to the first step that it fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathVerdict {
    /// No include glob selects it.
    NotIncluded,
    /// An exclude glob removes it.
    Excluded,
    /// It is meant for the stream, but the pattern or a tag does not fit.
    Rejected(Box<Diagnostic>),
    /// It is a source with these tags.
    Accepted(Vec<ExplainedTag>),
}

/// One tag of a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainedTag {
    /// The name.
    pub name: TagName,
    /// The text in the path.
    pub raw: String,
    /// The value that matches the source to others.
    pub value: TagValue,
}

/// Explain what discovery makes of `path`.
///
/// The other arguments are those of [`discover`](super::discover).
///
/// # Errors
///
/// Returns [`DiscoveryError::Walk`] when a root is not usable or some entry
/// cannot be read.
pub fn explain(
    roots: &NonEmpty<RootSpec>,
    streams: &DiscoveryStreams,
    outputs: &[PathBuf],
    path: &Path,
) -> Result<PathExplanation, DiscoveryError> {
    let walked = walker::walk(roots, outputs).map_err(|errors| {
        DiscoveryError::Walk(errors.map(Diagnostic::new))
    })?;
    match locate(&walked.roots, path) {
        None => Ok(PathExplanation::Outside),
        Some(source) => Ok(PathExplanation::Below {
            search: search(&walked, &source),
            streams: verdicts(streams, &walked.roots, &source)?,
            source,
        }),
    }
}

/// Decide what `path` means for each stream.
fn verdicts(
    streams: &DiscoveryStreams,
    roots: &SourceRoots,
    path: &SourcePath,
) -> Result<Vec<(StreamName, PathVerdict)>, DiscoveryError> {
    let manifest = Manifest::try_new(
        streams.set().clone(),
        roots.clone(),
        streams.candidates(path),
    )
    .map_err(DiscoveryError::Manifest)?;
    Ok(streams
        .iter()
        .map(|stream| {
            let name = &stream.definition().name;
            let rejected = manifest
                .rejected()
                .iter()
                .find(|candidate| candidate.stream() == name);
            let accepted = manifest
                .sources()
                .iter()
                .find(|source| source.stream() == name);
            let verdict = match (stream.classify(path), rejected) {
                (Classification::NotIncluded, _) => {
                    PathVerdict::NotIncluded
                }
                (Classification::Excluded, _) => {
                    PathVerdict::Excluded
                }
                (_, Some(candidate)) => PathVerdict::Rejected(
                    Box::new(candidate.diagnostic()),
                ),
                (Classification::Rejected(reason), None) => {
                    PathVerdict::Rejected(Box::new(
                        Diagnostic::new(Cause::from(reason))
                            .in_stream(name),
                    ))
                }
                (Classification::Matched { captures }, None) => {
                    PathVerdict::Accepted(
                        captures
                            .into_iter()
                            .filter_map(|(name, raw)| {
                                let value = accepted?
                                    .tags()
                                    .get(&name)?
                                    .clone();
                                Some(ExplainedTag {
                                    name,
                                    raw,
                                    value,
                                })
                            })
                            .collect(),
                    )
                }
            };
            (name.clone(), verdict)
        })
        .collect())
}

/// Find the root that contains `path`.
///
/// The path is taken as it is written first. A user can also reach the same
/// place through a link or `..`, so then these are resolved before the last
/// name. The system does this only for what exists, so the rest of a path to
/// a missing directory stays as it is.
fn locate(roots: &SourceRoots, path: &Path) -> Option<SourcePath> {
    let below = |path: PathBuf, resolve: Resolve| {
        roots.iter().find_map(|root| {
            let directory = resolve(root.path()).ok()?;
            let relative = path.strip_prefix(directory).ok()?;
            root.locate(relative).ok()
        })
    };
    let absolute: Resolve = |path| std::path::absolute(path);
    let path = absolute(path).ok()?;
    if let Some(found) = below(path.clone(), absolute) {
        return Some(found);
    }
    let resolved = path
        .ancestors()
        .skip(1)
        .find_map(|existing| {
            let rest = path.strip_prefix(existing).ok()?;
            Some(
                fs::canonicalize(existing)
                    .ok()?
                    .join(rest),
            )
        })?;
    below(resolved, |root| fs::canonicalize(root))
}

/// Say what the search found at `path`.
fn search(walked: &Walked, path: &SourcePath) -> SearchResult {
    if walked.files.contains(path) {
        SearchResult::Found
    } else if walked.skipped.links.contains(path) {
        SearchResult::LinkSkipped
    } else if walked.skipped.special.contains(path) {
        SearchResult::SpecialSkipped
    } else {
        match fs::symlink_metadata(path.full()) {
            Err(_) => SearchResult::Absent,
            Ok(state) if state.is_dir() => SearchResult::Directory,
            Ok(_) => SearchResult::LeftOut,
        }
    }
}
