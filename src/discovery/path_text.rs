//! Paths as text, in the one form that patterns and globs are compared with.

use std::path::Path;

use unicode_normalization::UnicodeNormalization;

/// Separates the parts of a path in patterns and globs on every platform.
pub(super) const SEPARATOR: char = '/';

/// Separates directories on Windows and means something else everywhere
/// else. Patterns and globs refuse it, so that a configuration never selects
/// other files on another platform.
pub(super) const BACKSLASH: char = '\\';

/// A path below a source root, as text.
///
/// Its parts are separated by `/` on every platform, and it is in NFC because
/// macOS can return decomposed names. It is only for comparing; the original
/// path is still needed to open the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PathText {
    /// The path as it is.
    Exact(String),
    /// A path that is no valid Unicode, with replacement characters. It can
    /// be compared with a glob but provides no tags.
    Lossy(String),
}

/// How much of a path a pattern or glob describes.
///
/// One rule serves both, so that they are read alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MatchScope {
    /// The file name, in any directory.
    FileName,
    /// The whole path below the source root.
    RelativePath,
}

impl PathText {
    /// Write `relative` in the comparable form.
    pub(super) fn new(relative: &Path) -> Self {
        let joined = |parts: Vec<&str>| -> String {
            parts
                .join(&SEPARATOR.to_string())
                .nfc()
                .collect()
        };
        let exact: Option<Vec<_>> = relative
            .iter()
            .map(|part| part.to_str())
            .collect();
        if let Some(parts) = exact {
            return Self::Exact(joined(parts));
        }
        let lossy: Vec<_> = relative
            .iter()
            .map(|part| part.to_string_lossy())
            .collect();
        Self::Lossy(joined(
            lossy
                .iter()
                .map(AsRef::as_ref)
                .collect(),
        ))
    }

    /// Return the text for comparing with globs.
    pub(super) fn readable(&self) -> &str {
        match self {
            Self::Exact(text) | Self::Lossy(text) => text,
        }
    }
}

impl MatchScope {
    /// Return what `text`, a pattern or a glob, describes.
    ///
    /// Without a `/` it is about file names, with one about whole paths.
    pub(super) fn of(text: &str) -> Self {
        if text.contains(SEPARATOR) {
            Self::RelativePath
        } else {
            Self::FileName
        }
    }

    /// Return the part of `path` to compare.
    pub(super) fn select(self, path: &str) -> &str {
        match self {
            Self::RelativePath => path,
            Self::FileName => path
                .rsplit_once(SEPARATOR)
                .map_or(path, |(_, name)| name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_are_joined_by_slashes_on_every_platform() {
        let path: std::path::PathBuf =
            ["run_1", "a.csv"].iter().collect();

        assert_eq!(
            PathText::new(&path),
            PathText::Exact("run_1/a.csv".to_owned())
        );
    }

    #[test]
    fn decomposed_names_are_composed() {
        assert_eq!(
            PathText::new(Path::new("e\u{301}.csv")),
            PathText::Exact("\u{e9}.csv".to_owned())
        );
    }

    #[cfg(unix)]
    #[test]
    fn name_that_is_not_unicode_stays_comparable() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let path =
            Path::new("run").join(OsStr::from_bytes(b"\xff.csv"));

        assert_eq!(
            PathText::new(&path),
            PathText::Lossy("run/\u{fffd}.csv".to_owned())
        );
    }

    #[test]
    fn a_separator_widens_the_scope_from_the_name_to_the_path() {
        let selected = |text| MatchScope::of(text).select("b/c.csv");

        assert_eq!(selected("*.csv"), "c.csv");
        assert_eq!(selected("b/*.csv"), "b/c.csv");
        assert_eq!(MatchScope::FileName.select("c.csv"), "c.csv");
    }
}
