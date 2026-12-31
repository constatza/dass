//! The place of a dataset inside a source file.

use std::fmt;

use super::error::SourceDatasetPathError;

/// An absolute path of one dataset inside a source file, for example
/// `/run 7/features`.
///
/// It is not the domain's path of an output dataset. Other programs wrote
/// the sources, so any name that HDF5 allows can occur in them, while the
/// output restricts its names and reserves some groups.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SourceDatasetPath(String);

impl SourceDatasetPath {
    /// Check a path that starts at the root of the file.
    ///
    /// # Errors
    ///
    /// Returns a [`SourceDatasetPathError`] when the path does not start
    /// with `/`, has an empty name, or contains a null character.
    pub fn try_new(
        path: impl Into<String>,
    ) -> Result<Self, SourceDatasetPathError> {
        let path = path.into();
        let Some(relative) = path.strip_prefix('/') else {
            return Err(SourceDatasetPathError::NotAbsolute { path });
        };
        if relative.split('/').any(str::is_empty) {
            return Err(SourceDatasetPathError::EmptyName { path });
        }
        if relative.contains('\0') {
            return Err(SourceDatasetPathError::NullCharacter {
                path,
            });
        }
        Ok(Self(path))
    }

    /// Return the path as it was declared.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Iterate the paths of all groups on the way and finally the path of
    /// the dataset itself.
    pub(super) fn steps(&self) -> impl Iterator<Item = &str> {
        self.0
            .match_indices('/')
            .map(|(index, _)| index)
            .skip(1)
            .chain([self.0.len()])
            .filter_map(|end| self.0.get(..end))
    }
}

impl fmt::Display for SourceDatasetPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::AdapterErrorCategory;

    #[test]
    fn names_of_other_programs_are_accepted() {
        for path in ["/x", "/index/x", "/run 7/\u{3b1}.b"] {
            assert_eq!(
                SourceDatasetPath::try_new(path)
                    .unwrap()
                    .as_str(),
                path
            );
        }
    }

    #[test]
    fn a_path_must_name_a_dataset() {
        for (path, expected) in [
            ("", "must start with '/'"),
            ("x", "must start with '/'"),
            ("/", "has an empty name"),
            ("/a//b", "has an empty name"),
            ("/a/", "has an empty name"),
            ("/a\0", "contains a null character"),
        ] {
            let error = SourceDatasetPath::try_new(path).unwrap_err();

            assert!(error.to_string().ends_with(expected), "{error}");
            assert_eq!(
                error.category(),
                AdapterErrorCategory::InvalidConfiguration
            );
        }
    }

    #[test]
    fn the_steps_lead_to_the_dataset() {
        let path = SourceDatasetPath::try_new("/a/b/c").unwrap();

        assert!(
            path.steps()
                .eq(["/a", "/a/b", "/a/b/c"])
        );
    }
}
