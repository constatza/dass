//! From directories to a list of sources with valid tags.
//!
//! Discovery lists the files below the source roots, selects those that are
//! meant for a stream, reads their tags from their paths and has the domain
//! judge the result. No file is opened.
//!
//! Only the walk touches the file system. Selecting files and reading tags
//! are pure functions of a path, so the same path always gets the same
//! answer.

mod candidate;
mod error;
mod explanation;
mod overlap;
mod path_text;
mod pattern;
#[cfg(test)]
mod test_support;
mod walker;

use std::path::PathBuf;

use dass_domain::diagnostic::Diagnostic;
use dass_domain::manifest::{AcceptedSource, Manifest};
use nonempty::NonEmpty;

pub use candidate::{
    Classification, DiscoveryStreams, StreamDiscovery,
    StreamDiscoveryError, UnmatchableGlob,
};
pub use error::DiscoveryError;
pub use explanation::{
    ExplainedTag, PathExplanation, PathVerdict, SearchResult, explain,
};
pub use pattern::{AmbiguousBoundary, PatternError};
pub use walker::{
    HiddenFiles, RootSpec, SkippedEntries, SymbolicLinks,
    TraversalDepth, WalkError, WalkPolicy,
};

/// The sources of a collection and how much was looked at to find them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    manifest: Manifest<AcceptedSource>,
    found: usize,
    skipped: SkippedEntries,
}

/// How many files a discovery looked at and what became of them.
///
/// A file that no stream selects is only counted as found, and one that
/// several streams use is accepted or rejected once for each of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiscoveryCounts {
    /// Files below the source roots.
    pub found: usize,
    /// Sources with valid tags.
    pub accepted: usize,
    /// Files meant for a stream that provide no valid tags for it.
    pub rejected: usize,
    /// Symbolic links that were not followed.
    pub skipped_links: usize,
    /// Entries that are neither files, directories nor links, such as pipes.
    pub skipped_special: usize,
}

impl Discovery {
    /// Return the accepted sources and the rejected candidates.
    #[must_use]
    pub fn manifest(&self) -> &Manifest<AcceptedSource> {
        &self.manifest
    }

    /// Take the manifest out, to have its sources inspected.
    #[must_use]
    pub fn into_manifest(self) -> Manifest<AcceptedSource> {
        self.manifest
    }

    /// Return the entries that were left out because of their kind.
    #[must_use]
    pub fn skipped(&self) -> &SkippedEntries {
        &self.skipped
    }

    /// Return how many files were found and what became of them.
    #[must_use]
    pub fn counts(&self) -> DiscoveryCounts {
        DiscoveryCounts {
            found: self.found,
            accepted: self.manifest.sources().len(),
            rejected: self.manifest.rejected().len(),
            skipped_links: self.skipped.links.len(),
            skipped_special: self.skipped.special.len(),
        }
    }
}

/// Find the sources of all `streams` below `roots`.
///
/// `outputs` are the paths that the collection writes to, including
/// temporary ones. Nothing below them is a source.
///
/// Rejected candidates are part of the manifest, so that they can be listed
/// together. They still prevent a plan.
///
/// # Errors
///
/// - [`DiscoveryError::Walk`] when a root is not usable or some entry cannot
///   be read, with every such failure.
/// - [`DiscoveryError::Manifest`] when several files of one stream have the
///   same tags, with every such group and all rejected candidates.
pub fn discover(
    roots: &NonEmpty<RootSpec>,
    streams: &DiscoveryStreams,
    outputs: &[PathBuf],
) -> Result<Discovery, DiscoveryError> {
    let walked = walker::walk(roots, outputs).map_err(|errors| {
        DiscoveryError::Walk(errors.map(Diagnostic::new))
    })?;
    let candidates = walked
        .files
        .iter()
        .flat_map(|path| streams.candidates(path));
    let manifest = Manifest::try_new(
        streams.set().clone(),
        walked.roots,
        candidates,
    )
    .map_err(DiscoveryError::Manifest)?;
    Ok(Discovery {
        manifest,
        found: walked.files.len(),
        skipped: walked.skipped,
    })
}
