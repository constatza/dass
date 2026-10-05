//! Normalized tag mappings.
//! Every accepted source has one [`Tags`], such as
//! `subject = "s01", session = 2`, obtained through a
//! [`TagSchema`](super::schema::TagSchema). Equal maps in
//! different streams are later used to join related sources; equal maps
//! within one stream are ambiguous (see `sources.rs`).

use std::collections::BTreeMap;

use super::tag::TagValue;

/// The configured name of one tag extracted from a file name or path.
///
/// This is distinct from the tag's value: `"subject"` is a name, while
/// `"s01"` is a value for that name. Owning the name allows a completed
/// [`Tags`] to outlive parsing and configuration buffers.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TagName(String);

impl TagName {
    /// Create a tag name from owned or borrowed text.
    ///
    /// The text is converted into an owned [`String`] so the returned name
    /// does not borrow from its caller.
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }
}

impl From<String> for TagName {
    fn from(name: String) -> Self {
        Self::new(name)
    }
}

impl From<&str> for TagName {
    fn from(name: &str) -> Self {
        Self::new(name)
    }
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
    #[allow(
        dead_code,
        reason = "CP2 extract is scaffolded with todo!() and will call this constructor"
    )]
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
}

#[cfg(test)]
mod tests {
    use crate::domain::schema::TagSchema;
    use crate::domain::schema::TagSpec::{String, Unsigned};

    fn schema() -> TagSchema {
        TagSchema::try_new([
            ("subject", String),
            ("session", Unsigned { digits: None }),
        ])
        .unwrap()
    }

    #[test]
    fn maps_are_equal_regardless_of_capture_order() {
        let a = schema()
            .extract([("subject", "s01"), ("session", "2")])
            .unwrap();
        let b = schema()
            .extract([("session", "2"), ("subject", "s01")])
            .unwrap();

        assert_eq!(a, b);
    }

    #[test]
    fn zero_padded_numeric_captures_give_equal_maps() {
        let a = schema()
            .extract([("subject", "s01"), ("session", "02")])
            .unwrap();
        let b = schema()
            .extract([("subject", "s01"), ("session", "2")])
            .unwrap();

        assert_eq!(a, b);
    }
}
