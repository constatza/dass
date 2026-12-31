//! Which files exist below the source roots.
//!
//! This is the only part of discovery that touches the file system. It lists
//! paths and decides nothing about their meaning. The list is sorted, since
//! the order in which a file system returns entries is arbitrary, and it is
//! complete: whatever is left out is either excluded by the [`WalkPolicy`]
//! or listed as skipped, and anything that cannot be read is an error.

mod error;

use std::fs;
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use dass_domain::accumulate::collect_all;
use dass_domain::source_path::SourcePath;
use dass_domain::source_root::{SourceRoot, SourceRoots};
use ignore::{DirEntry, WalkBuilder};
use nonempty::NonEmpty;

use super::overlap::{
    ResolvedRoot, containing, other_root, require_disjoint,
};

pub use error::WalkError;

/// How deep to look for files below a root.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TraversalDepth {
    /// Look into every directory.
    #[default]
    Unlimited,
    /// Look into this many levels of directories. The root itself is the
    /// first level.
    AtMost(NonZeroUsize),
}

/// What to do with hidden files and directories.
///
/// Their names begin with `.`, or on Windows they may have the hidden
/// attribute.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HiddenFiles {
    /// Ignore them. They usually belong to tools and not to the data.
    #[default]
    Skip,
    /// Treat them like all others.
    Include,
}

/// What to do with symbolic links below a root.
///
/// A root that is a link itself is always followed, because it is named
/// explicitly.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SymbolicLinks {
    /// List them as skipped and leave them out.
    #[default]
    Skip,
    /// Use what they point to. A link to nothing or into its own parent
    /// directories is an error, and so is a file that a link takes from
    /// another source root, since that root contains it already.
    Follow,
}

/// Which entries below a root are looked at.
///
/// The settings are independent, so all combinations are valid.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WalkPolicy {
    /// How deep to look.
    pub depth: TraversalDepth,
    /// Whether hidden entries count.
    pub hidden: HiddenFiles,
    /// Whether links are followed.
    pub links: SymbolicLinks,
}

/// One directory to search and how to search it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootSpec {
    /// The directory. It is opened as it is written here.
    pub path: PathBuf,
    /// Which entries below it are looked at.
    pub policy: WalkPolicy,
}

/// Entries that were seen and left out because of their kind.
///
/// Both lists are sorted by root and path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkippedEntries {
    /// Symbolic links that were not followed.
    pub links: Vec<SourcePath>,
    /// Entries that are neither files, directories nor links, such as pipes.
    pub special: Vec<SourcePath>,
}

/// Every file below the source roots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Walked {
    /// The roots, numbered in the configured order.
    pub(super) roots: SourceRoots,
    /// The files, sorted by root and path.
    pub(super) files: Vec<SourcePath>,
    /// What was left out.
    pub(super) skipped: SkippedEntries,
}

/// What one entry of a directory is.
enum Entry {
    File(SourcePath),
    Directory,
    Link(SourcePath),
    Special(SourcePath),
}

impl TraversalDepth {
    /// Look only at the files directly in the root.
    pub const ROOT_ONLY: Self = Self::AtMost(NonZeroUsize::MIN);

    fn limit(self) -> Option<usize> {
        match self {
            Self::Unlimited => None,
            Self::AtMost(levels) => Some(levels.get()),
        }
    }
}

/// List the files below all `roots`.
///
/// Nothing below one of the `outputs` is listed, whatever the policy, so a
/// collection never reads its own result. This includes an output that does
/// not exist yet, but appears during the walk.
///
/// # Errors
///
/// Returns every [`WalkError`] found. Roots are checked first, and only
/// valid roots are walked.
pub(super) fn walk(
    roots: &NonEmpty<RootSpec>,
    outputs: &[PathBuf],
) -> Result<Walked, NonEmpty<WalkError>> {
    let sources = SourceRoots::try_new(
        roots
            .iter()
            .map(|root| root.path.clone()),
    )
    .map_err(|error| NonEmpty::new(error.into()))?;
    let outputs: Vec<_> = collect_all(
        outputs
            .iter()
            .filter_map(|path| resolve_output(path).transpose()),
    )?;
    let resolved: Vec<_> =
        collect_all(sources.iter().map(resolve_root))?;
    require_disjoint(&resolved, &outputs)?;

    let entries: Vec<_> =
        collect_all(resolved.iter().zip(roots).flat_map(
            |(root, spec)| {
                walk_root(root, spec.policy, &resolved, &outputs)
            },
        ))?;
    let mut files = Vec::new();
    let mut skipped = SkippedEntries::default();
    for entry in entries {
        match entry {
            Entry::File(path) => files.push(path),
            Entry::Link(path) => skipped.links.push(path),
            Entry::Special(path) => skipped.special.push(path),
            Entry::Directory => {}
        }
    }
    Ok(Walked {
        roots: sources,
        files,
        skipped,
    })
}

/// Resolve links in the path of an output.
///
/// An output that does not exist yet can appear while the roots are walked,
/// since another run may write it. It is therefore known by its name in the
/// resolved parent. Returns [`None`] when there is no parent either.
fn resolve_output(path: &Path) -> Result<Option<PathBuf>, WalkError> {
    let resolve = |path: &Path| match fs::canonicalize(path) {
        Ok(resolved) => Ok(Some(resolved)),
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => {
            Ok(None)
        }
        Err(cause) => Err(cause),
    };
    let unresolved = |cause| WalkError::OutputUnavailable {
        path: path.to_owned(),
        cause,
    };
    if let Some(existing) = resolve(path).map_err(unresolved)? {
        return Ok(Some(existing));
    }
    // The parent of a name alone would be the empty path.
    let path = std::path::absolute(path).map_err(unresolved)?;
    let (Some(parent), Some(name)) =
        (path.parent(), path.file_name())
    else {
        return Ok(None);
    };
    let parent = resolve(parent).map_err(unresolved)?;
    Ok(parent.map(|parent| parent.join(name)))
}

/// Resolve links in the path of a root, which must be a directory.
fn resolve_root(
    root: &SourceRoot,
) -> Result<ResolvedRoot<'_>, WalkError> {
    let unavailable = |cause| WalkError::RootUnavailable {
        path: root.path().to_owned(),
        cause,
    };
    let directory =
        fs::canonicalize(root.path()).map_err(unavailable)?;
    if fs::metadata(&directory)
        .map_err(unavailable)?
        .is_dir()
    {
        Ok(ResolvedRoot { root, directory })
    } else {
        Err(WalkError::RootNotDirectory {
            path: root.path().to_owned(),
        })
    }
}

/// Visit everything below `root`, which is one of `roots`.
///
/// Entries come in the order of their paths, so neither files nor errors
/// depend on the order in which the file system returns them.
fn walk_root<'a>(
    root: &'a ResolvedRoot<'a>,
    policy: WalkPolicy,
    roots: &'a [ResolvedRoot<'a>],
    outputs: &[PathBuf],
) -> impl Iterator<Item = Result<Entry, WalkError>> + 'a {
    let outputs = outputs.to_vec();
    WalkBuilder::new(&root.directory)
        // By default files listed in `.gitignore` and similar files are left
        // out. Data files often are, and they would be missing silently.
        .standard_filters(false)
        .hidden(policy.hidden == HiddenFiles::Skip)
        .follow_links(policy.links == SymbolicLinks::Follow)
        .max_depth(policy.depth.limit())
        .sort_by_file_path(Path::cmp)
        .filter_entry(move |entry| {
            let path = resolve_entry(entry.path(), policy.links);
            containing(&outputs, &path).is_none()
        })
        .build()
        .filter_map(move |entry| match entry {
            Ok(entry) => {
                Some(identify(root, &entry, policy.links, roots))
            }
            Err(error) => {
                let error =
                    WalkError::from_traversal(&root.directory, error);
                let is_skipped = policy.hidden == HiddenFiles::Skip
                    && is_hidden_loop(&error);
                (!is_skipped).then_some(Err(error))
            }
        })
}

/// Return whether `error` is about a hidden link that leads back.
///
/// The library checks for loops before it applies the rule for hidden files,
/// so it also reports links that are to be ignored. It gives no more than
/// the path of the link, so here only the name decides what is hidden.
fn is_hidden_loop(error: &WalkError) -> bool {
    matches!(
        error,
        WalkError::LinkLoop { link, .. }
            if link.file_name().is_some_and(|name| {
                name.as_encoded_bytes().starts_with(b".")
            })
    )
}

/// Return the path of an entry without links.
///
/// Unless links are followed, there are none below a resolved root. An entry
/// that cannot be resolved keeps its path: it is not skipped here, so the
/// walk itself meets the same failure and reports it.
fn resolve_entry(path: &Path, links: SymbolicLinks) -> PathBuf {
    match links {
        SymbolicLinks::Skip => path.to_owned(),
        SymbolicLinks::Follow => {
            fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
        }
    }
}

/// Find out what `entry` is, and locate it below `root`.
fn identify(
    root: &ResolvedRoot<'_>,
    entry: &DirEntry,
    links: SymbolicLinks,
    roots: &[ResolvedRoot<'_>],
) -> Result<Entry, WalkError> {
    let kind = entry.file_type();
    if kind.is_some_and(|kind| kind.is_dir()) {
        return Ok(Entry::Directory);
    }
    let path = entry.path();
    let relative = path
        .strip_prefix(&root.directory)
        .unwrap_or(path);
    let located = root.root.locate(relative)?;
    if kind.is_some_and(|kind| kind.is_symlink()) {
        Ok(Entry::Link(located))
    } else if kind.is_some_and(|kind| kind.is_file()) {
        if links == SymbolicLinks::Follow {
            require_own_file(root, path, &located, roots)?;
        }
        Ok(Entry::File(located))
    } else {
        Ok(Entry::Special(located))
    }
}

/// Require that no link on the way to the file `path` led to another root.
///
/// The other root contains the file too, so it would be collected twice.
fn require_own_file(
    root: &ResolvedRoot<'_>,
    path: &Path,
    located: &SourcePath,
    roots: &[ResolvedRoot<'_>],
) -> Result<(), WalkError> {
    let target = fs::canonicalize(path).map_err(|cause| {
        WalkError::Unreadable {
            path: path.to_owned(),
            cause,
        }
    })?;
    match other_root(roots, root.root, &target) {
        None => Ok(()),
        Some(other) => Err(WalkError::LinkIntoRoot {
            path: located.full(),
            target,
            root: other.path().to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests;
