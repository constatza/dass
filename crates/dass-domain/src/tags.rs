//! Normalized tag mappings.
//! Every accepted source has one [`Tags`], such as
//! `subject = "s01", session = 2`, obtained through a
//! [`TagSchema`](super::schema::TagSchema). Equal maps in
//! different streams are later used to join related sources; equal maps
//! within one stream are ambiguous (see `sources.rs`).

use std::collections::BTreeMap;
use std::fmt;

use super::tag::TagValue;

validated_name! {
    /// The configured name of one tag extracted from a file name or path.
    ///
    /// This is distinct from the tag's value: `"subject"` is a name, while
    /// `"s01"` is a value for that name. Owning the name allows a completed
    /// [`Tags`] to outlive parsing and configuration buffers. Names become
    /// HDF5 dataset names and Parquet columns, so only names safe as a path
    /// component can be constructed.
    TagName
}

/// The normalized tags extracted from one source file.
///
/// Each entry maps a configured tag name (such as `subject`) to
/// its normalized typed value (such as `"s01"`). This map describes where a
/// source belongs for matching: two files with equal maps have the same
/// complete tag combination, regardless of declaration order.
///
/// Deliberately a `BTreeMap`, not a `Vec` of pairs or a `HashMap`:
/// iteration is deterministic for free, and equality is independent of the
/// order fields were declared in. Maps are only constructed by
/// [`TagSchema::extract`](super::schema::TagSchema::extract),
/// so every tag set for one schema has the same names and the same value
/// variant per name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Tags(BTreeMap<TagName, TagValue>);

impl Tags {
    /// Wrap already-validated name/value pairs. Only the schema, which has
    /// checked names and value types, may call this.
    pub(super) fn from_validated(
        tags: BTreeMap<TagName, TagValue>,
    ) -> Self {
        Self(tags)
    }

    /// Return the normalized value for `name`, if this map has one.
    #[must_use]
    pub fn get(&self, name: &TagName) -> Option<&TagValue> {
        self.0.get(name)
    }

    /// Iterate names and values in name order.
    pub fn iter(
        &self,
    ) -> impl Iterator<Item = (&TagName, &TagValue)> {
        self.0.iter()
    }
}

/// Write the tags as `(run=2, shard=9)`, the form used in diagnostics.
impl fmt::Display for Tags {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("(")?;
        for (index, (name, value)) in self.0.iter().enumerate() {
            let separator = if index == 0 { "" } else { ", " };
            write!(formatter, "{separator}{name}={value}")?;
        }
        formatter.write_str(")")
    }
}

#[cfg(test)]
mod tests {
    use crate::schema::TagSpec::String;
    use crate::test_support::{UNSIGNED, schema, tags};

    #[test]
    fn maps_are_equal_regardless_of_capture_order() {
        let schema =
            schema(&[("subject", String), ("session", UNSIGNED)]);
        let a =
            tags(&schema, &[("subject", "s01"), ("session", "2")]);
        let b =
            tags(&schema, &[("session", "2"), ("subject", "s01")]);

        assert_eq!(a, b);
    }

    #[test]
    fn zero_padded_numeric_captures_give_equal_maps() {
        let schema =
            schema(&[("subject", String), ("session", UNSIGNED)]);
        let a =
            tags(&schema, &[("subject", "s01"), ("session", "02")]);
        let b =
            tags(&schema, &[("subject", "s01"), ("session", "2")]);

        assert_eq!(a, b);
    }

    #[test]
    fn tags_print_as_a_parenthesized_list_in_name_order() {
        let schema =
            schema(&[("shard", UNSIGNED), ("run", UNSIGNED)]);

        assert_eq!(
            tags(&schema, &[("shard", "09"), ("run", "2")])
                .to_string(),
            "(run=2, shard=9)"
        );
    }
}
