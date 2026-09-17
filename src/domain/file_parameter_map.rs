//! Normalized file-parameter mappings and duplicate detection over one
//! stream's collection of them. Every accepted source has one
//! [`FileParameterMap`], such as `subject = "s01", session = 2`. Equal maps
//! in different streams are later used to join related sources; equal maps
//! within the same stream are an ambiguous duplicate and must be reported.

use std::collections::BTreeMap;

use crate::domain::diagnostic::DiagnosticCode;

use super::diagnostic::Diagnostic;
use super::file_parameter::FileParameterValue;

/// The configured name of one parameter extracted from a file name or path.
///
/// This is distinct from the parameter's value: `"subject"` is a name, while
/// `"s01"` is a value for that name. Owning the name allows a completed
/// [`FileParameterMap`] to outlive parsing and configuration buffers.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FileParameterName(String);

impl FileParameterName {
    /// Create a file-parameter name from owned or borrowed text.
    ///
    /// The text is converted into an owned [`String`] so the returned name
    /// does not borrow from its caller.
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }
}

impl From<String> for FileParameterName {
    fn from(name: String) -> Self {
        Self::new(name)
    }
}

impl From<&str> for FileParameterName {
    fn from(name: &str) -> Self {
        Self::new(name)
    }
}

/// The normalized parameters extracted from one source file.
///
/// Each entry maps a configured file-parameter name (such as `subject`) to
/// its normalized typed value (such as `"s01"`). This map describes where a
/// source belongs for matching: two files with equal maps have the same
/// complete parameter combination, regardless of declaration order.
///
/// Deliberately a `BTreeMap`, not a `Vec` of pairs or a `HashMap`:
/// iteration is deterministic for free, and equality is independent of the
/// order fields were declared in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FileParameterMap(
    BTreeMap<FileParameterName, FileParameterValue>,
);

impl FileParameterMap {
    /// Construct one source's normalized parameter mapping.
    ///
    /// `parameters` supplies name/value pairs. Names may be borrowed text or
    /// owned [`FileParameterName`]s; all names and values are owned by the
    /// returned map. This constructor does not compare this map to other
    /// sources; use [`detect_duplicate_file_parameter_maps`] for that
    /// per-stream validation.
    pub fn new<I, K>(fields: I) -> Self
    where
        I: IntoIterator<Item = (K, FileParameterValue)>,
        K: Into<FileParameterName>,
    {
        Self(
            fields
                .into_iter()
                .map(|(name, value)| (name.into(), value))
                .collect(),
        )
    }
}

/// Report repeated complete file-parameter mappings within one stream.
///
/// `parameter_maps` contains one normalized map per accepted source in a
/// single stream. The function compares complete maps, not individual
/// parameter names or values: sharing `session = 2` is valid, while sharing
/// all parameters like `subject = "s01"` and `session = 2` is ambiguous. Returns one
/// [`Diagnostic`] per distinct repeated map, listing every source position
/// (index into `parameter_maps`) with that map.
///
/// Equal maps from different streams are expected and are later joined;
/// callers must therefore invoke this validation separately for each stream.
/// No source is silently dropped or merged when a duplicate is found.
pub fn detect_duplicate_file_parameter_maps(
    parameter_maps: &[FileParameterMap],
) -> Vec<Diagnostic> {
    let groups = group_positions_by_value(parameter_maps);

    groups
        .into_iter()
        .filter(|(_k, positions)| positions.len() > 1)
        .map(|(file_parameter_map, positions)| Diagnostic {
            code: DiagnosticCode::DuplicateFileParameterMap,
            message: format!(
                "duplicate file-parameter map {file_parameter_map:?} at positions {positions:?}"
            ),
        })
        .collect()
}

fn group_positions_by_value<T>(
    values: &[T],
) -> BTreeMap<T, Vec<usize>>
where
    T: Ord + Clone,
{
    let indexed = values.iter().enumerate();
    indexed.fold(
        BTreeMap::<T, Vec<usize>>::new(),
        |mut acc, (idx, key)| {
            acc.entry(key.clone())
                .or_default()
                .push(idx);
            acc
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::diagnostic::DiagnosticCode;

    #[test]
    fn single_parameter_maps_with_equal_value_are_equal() {
        let a = FileParameterMap::new([(
            "id",
            FileParameterValue::Unsigned(1),
        )]);
        let b = FileParameterMap::new([(
            "id",
            FileParameterValue::Unsigned(1),
        )]);
        assert_eq!(a, b);
    }

    #[test]
    fn single_parameter_maps_with_different_value_are_not_equal() {
        let a = FileParameterMap::new([(
            "id",
            FileParameterValue::Unsigned(1),
        )]);
        let b = FileParameterMap::new([(
            "id",
            FileParameterValue::Unsigned(2),
        )]);
        assert_ne!(a, b);
    }

    #[test]
    fn multi_parameter_map_equality_is_independent_of_declaration_order()
     {
        let a = FileParameterMap::new([
            ("subject", FileParameterValue::Str("s01".into())),
            ("session", FileParameterValue::Unsigned(2)),
        ]);
        let b = FileParameterMap::new([
            ("session", FileParameterValue::Unsigned(2)),
            ("subject", FileParameterValue::Str("s01".into())),
        ]);
        assert_eq!(a, b);
    }

    #[test]
    fn duplicate_detection_reports_every_conflicting_occurrence() {
        // Duplicates must be reported, never "first wins" — all three
        // occurrences must show up, not just the first collision pair.
        let a = FileParameterMap::new([(
            "id",
            FileParameterValue::Unsigned(1),
        )]);
        let parameter_maps = [a.clone(), a.clone(), a.clone()];

        let diagnostics =
            detect_duplicate_file_parameter_maps(&parameter_maps);

        assert_eq!(diagnostics.len(), 1);
        assert_eq!(
            diagnostics[0].code,
            DiagnosticCode::DuplicateFileParameterMap
        );
        for position in ["0", "1", "2"] {
            assert!(
                diagnostics[0]
                    .message
                    .contains(position),
                "expected all three positions in {:?}",
                diagnostics[0].message
            );
        }
    }

    #[test]
    fn distinct_keys_produce_no_duplicate_diagnostics() {
        let a = FileParameterMap::new([(
            "id",
            FileParameterValue::Unsigned(1),
        )]);
        let b = FileParameterMap::new([(
            "id",
            FileParameterValue::Unsigned(2),
        )]);
        assert!(
            detect_duplicate_file_parameter_maps(&[a, b]).is_empty()
        );
    }
}
