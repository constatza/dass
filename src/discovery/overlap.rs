//! Which directories share files, decided from resolved paths alone.
//!
//! A file below two source roots would be collected twice, and one in the
//! output would make a dataset feed on itself. The walker resolves all links
//! first. After that, comparing the parts of the paths is enough, so nothing
//! here needs a file system.

use std::path::{Path, PathBuf};

use dass_domain::source_root::SourceRoot;
use nonempty::NonEmpty;

use super::walker::WalkError;

/// A source root and the directory it stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ResolvedRoot<'a> {
    /// The root as it was configured.
    pub(super) root: &'a SourceRoot,
    /// Its absolute path without links.
    pub(super) directory: PathBuf,
}

/// Require that no file lies below two `roots`, and no root in an output.
///
/// `outputs` are resolved paths as well.
///
/// # Errors
///
/// Returns [`WalkError::OverlappingRoots`] for every pair of roots of which
/// one is or contains the other, and [`WalkError::RootInsideOutput`] for
/// every root that is or lies in an output.
pub(super) fn require_disjoint(
    roots: &[ResolvedRoot<'_>],
    outputs: &[PathBuf],
) -> Result<(), NonEmpty<WalkError>> {
    let mut errors = Vec::new();
    for (index, first) in roots.iter().enumerate() {
        for second in roots
            .iter()
            .skip(index.saturating_add(1))
        {
            if first
                .directory
                .starts_with(&second.directory)
                || second
                    .directory
                    .starts_with(&first.directory)
            {
                errors.push(WalkError::OverlappingRoots {
                    first: first.root.path().to_owned(),
                    second: second.root.path().to_owned(),
                });
            }
        }
        if let Some(output) = containing(outputs, &first.directory) {
            errors.push(WalkError::RootInsideOutput {
                root: first.root.path().to_owned(),
                output: output.clone(),
            });
        }
    }
    NonEmpty::from_vec(errors).map_or(Ok(()), Err)
}

/// Return the entry of `outputs` that is or contains `path`.
pub(super) fn containing<'a>(
    outputs: &'a [PathBuf],
    path: &Path,
) -> Option<&'a PathBuf> {
    outputs
        .iter()
        .find(|output| path.starts_with(output))
}

/// Return the root other than `own` whose directory contains `path`.
///
/// There is at most one, since the directories of `roots` are disjoint.
pub(super) fn other_root<'a>(
    roots: &[ResolvedRoot<'a>],
    own: &SourceRoot,
    path: &Path,
) -> Option<&'a SourceRoot> {
    roots
        .iter()
        .find(|other| {
            other.root != own && path.starts_with(&other.directory)
        })
        .map(|other| other.root)
}

#[cfg(test)]
mod tests {
    use dass_domain::source_root::SourceRoots;

    use super::*;

    /// Roots that are configured as `/0`, `/1` and so on.
    fn configured(count: usize) -> SourceRoots {
        SourceRoots::try_new(
            (0..count).map(|index| format!("/{index}").into()),
        )
        .unwrap()
    }

    fn resolved<'a>(
        roots: &'a SourceRoots,
        directories: &[&str],
    ) -> Vec<ResolvedRoot<'a>> {
        roots
            .iter()
            .zip(directories)
            .map(|(root, directory)| ResolvedRoot {
                root,
                directory: directory.into(),
            })
            .collect()
    }

    /// Describe every overlap of `directories` with each other and with
    /// `outputs`.
    fn overlaps(
        directories: &[&str],
        outputs: &[&str],
    ) -> Vec<String> {
        let roots = configured(directories.len());
        let outputs: Vec<_> = outputs
            .iter()
            .map(PathBuf::from)
            .collect();
        match require_disjoint(
            &resolved(&roots, directories),
            &outputs,
        ) {
            Ok(()) => Vec::new(),
            Err(errors) => errors
                .iter()
                .map(ToString::to_string)
                .collect(),
        }
    }

    fn same(first: &str, second: &str) -> String {
        format!(
            "source roots {first:?} and {second:?} are the same \
             directory or contain each other"
        )
    }

    #[test]
    fn separate_directories_are_accepted() {
        assert_eq!(
            overlaps(&["/a", "/ab", "/b/a"], &["/a/out", "/abc"]),
            Vec::<String>::new()
        );
    }

    #[test]
    fn equal_and_nested_directories_overlap_in_either_order() {
        for pair in [["/a", "/a"], ["/a", "/a/b"], ["/a/b", "/a"]] {
            assert_eq!(overlaps(&pair, &[]), [same("/0", "/1")]);
        }
    }

    #[test]
    fn every_overlap_is_reported() {
        assert_eq!(
            overlaps(
                &["/a", "/a/b", "/c", "/a/b/d"],
                &["/c", "/a/b"]
            ),
            [
                same("/0", "/1"),
                same("/0", "/3"),
                same("/1", "/3"),
                "source root \"/1\" is inside the output \"/a/b\""
                    .to_owned(),
                "source root \"/2\" is inside the output \"/c\""
                    .to_owned(),
                "source root \"/3\" is inside the output \"/a/b\""
                    .to_owned(),
            ]
        );
    }

    #[test]
    fn output_contains_itself_and_everything_below() {
        let outputs = ["/x", "/out"].map(PathBuf::from);
        let found = |path| containing(&outputs, Path::new(path));

        assert_eq!(found("/out"), Some(&outputs[1]));
        assert_eq!(found("/out/deep/a.csv"), Some(&outputs[1]));
        assert_eq!(found("/output/a.csv"), None);
        assert_eq!(found("/"), None);
    }

    #[test]
    fn only_another_root_is_foreign() {
        let configured = configured(2);
        let [own, other] =
            [0, 1].map(|index| configured.iter().nth(index).unwrap());
        let roots = resolved(&configured, &["/a", "/b"]);
        let found = |path| other_root(&roots, own, Path::new(path));

        assert_eq!(found("/b/deep/1.csv"), Some(other));
        assert_eq!(found("/a/1.csv"), None);
        assert_eq!(found("/elsewhere/1.csv"), None);
    }
}
