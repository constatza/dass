//! One stream's sources, indexed so that ambiguity cannot exist.
//!
//! Two sources in one stream with the same [`Tags`] are
//! ambiguous. [`SourcesByTags`] has a single fallible constructor
//! that rejects them, so holding a value is proof of uniqueness and there is
//! no separate duplicate check to forget.

mod error;

use std::collections::BTreeMap;
use std::fmt::Debug;

use super::tags::Tags;

pub use error::DuplicateTags;

/// One stream's sources, indexed by their complete tag set.
///
/// `S` is whatever describes a source (a path today, an accepted source
/// later). Because the only constructor rejects repeated tag sets, a value of
/// this type is proof that no two sources in the stream are ambiguous;
/// there is no separate duplicate check to forget. Iteration is ordered by
/// map, never by input order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcesByTags<S>(BTreeMap<Tags, S>);

impl<S: Debug + Clone> SourcesByTags<S> {
    /// Index `sources` by tag set.
    ///
    /// # Errors
    ///
    /// Returns [`DuplicateTags`] naming both sources for the
    /// first repeated map encountered in input order.
    pub fn try_from_sources(
        sources: impl IntoIterator<Item = (Tags, S)>,
    ) -> Result<Self, DuplicateTags<S>> {
        let mut indexed = BTreeMap::new();
        for (tags, source) in sources {
            if let Some(first) = indexed.get(&tags) {
                return Err(DuplicateTags {
                    first: S::clone(first),
                    second: source,
                    tags,
                });
            }
            indexed.insert(tags, source);
        }
        Ok(Self(indexed))
    }

    /// Iterate sources in tag-set order.
    pub fn iter(&self) -> impl Iterator<Item = (&Tags, &S)> {
        self.0.iter()
    }

    /// Return the number of sources.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Return whether the stream has no sources.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::domain::schema::{TagSchema, TagSpec};

    fn map(id: &str) -> Tags {
        TagSchema::try_new([(
            "id",
            TagSpec::Unsigned { digits: None },
        )])
        .unwrap()
        .extract([("id", id)])
        .unwrap()
    }

    #[test]
    fn duplicate_maps_are_rejected_naming_both_sources() {
        let sources = [
            (map("1"), PathBuf::from("a/1.csv")),
            (map("2"), PathBuf::from("a/2.csv")),
            (map("01"), PathBuf::from("b/01.csv")),
        ];

        let error =
            SourcesByTags::try_from_sources(sources).unwrap_err();

        assert_eq!(error.first, PathBuf::from("a/1.csv"));
        assert_eq!(error.second, PathBuf::from("b/01.csv"));
    }

    #[test]
    fn distinct_maps_iterate_in_map_order_not_input_order() {
        let sources = [(map("2"), "second"), (map("1"), "first")];

        let indexed =
            SourcesByTags::try_from_sources(sources).unwrap();

        let order: Vec<_> = indexed
            .iter()
            .map(|(_, s)| *s)
            .collect();
        assert_eq!(order, ["first", "second"]);
    }
}
