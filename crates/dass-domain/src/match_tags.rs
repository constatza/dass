//! The tags that identify a record across streams.
//!
//! Streams need not share every tag (a per-stream `channel`, say);
//! sources in different streams are the same logical record exactly when
//! they agree on the declared match tag names. [`MatchTags`] is that
//! projection of a [`Tags`].

use std::collections::BTreeMap;
use std::fmt;

use super::schema::MatchTagNames;
use super::tag::TagValue;
use super::tags::{TagName, Tags};

/// The subset of a source's tags that identifies it across
/// streams (for example `subject` and `session`, but not a per-stream
/// `channel`). Two sources in different streams are the same logical record
/// exactly when their `MatchTags` are equal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MatchTags(Tags);

impl MatchTags {
    /// Wrap tags already restricted to the match tag names.
    pub(super) fn from_validated(tags: Tags) -> Self {
        Self(tags)
    }

    /// Keep the entries of `tags` that are match tags.
    ///
    /// `names` must come from the schema that built `tags`, or from a stream
    /// set that contains it. Every match tag then has a value, so nothing
    /// can be missing from the result.
    pub(super) fn project(
        tags: &Tags,
        names: &MatchTagNames,
    ) -> Self {
        let matching: BTreeMap<_, _> = tags
            .iter()
            .filter(|(name, _)| names.contains(name))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        Self(Tags::from_validated(matching))
    }

    /// Return the normalized value of the match tag `name`, if it is one.
    #[must_use]
    pub fn get(&self, name: &TagName) -> Option<&TagValue> {
        self.0.get(name)
    }

    /// View the match tags as an ordinary tag set.
    #[must_use]
    pub fn as_tags(&self) -> &Tags {
        &self.0
    }
}

impl fmt::Display for MatchTags {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::TagSchema;
    use crate::schema::TagSpec::String;
    use crate::test_support::{UNSIGNED, name, schema, tags};

    fn declared() -> TagSchema {
        schema(&[
            ("subject", String),
            ("session", UNSIGNED),
            ("channel", UNSIGNED),
        ])
    }

    fn map(subject: &str, session: &str, channel: &str) -> Tags {
        tags(
            &declared(),
            &[
                ("subject", subject),
                ("session", session),
                ("channel", channel),
            ],
        )
    }

    #[test]
    fn projection_ignores_tags_outside_the_match_tag_names() {
        let fields = declared()
            .match_tag_names([&name("subject"), &name("session")])
            .unwrap();

        assert_eq!(
            MatchTags::project(&map("s01", "2", "1"), &fields),
            MatchTags::project(&map("s01", "2", "9"), &fields)
        );
        assert_ne!(
            MatchTags::project(&map("s01", "2", "1"), &fields),
            MatchTags::project(&map("s01", "3", "1"), &fields)
        );
    }
}
