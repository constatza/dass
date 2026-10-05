//! The tags that identify a record across streams.
//!
//! Streams need not share every tag (a per-stream `channel`, say);
//! sources in different streams are the same logical record exactly when
//! they agree on the declared match tag names. [`MatchTags`] is that
//! projection of a [`Tags`].

use std::collections::BTreeMap;

use super::schema::{MatchTagNames, SchemaError};
use super::tag::TagValue;
use super::tags::{TagName, Tags};

/// The subset of a source's tags that identifies it across
/// streams (for example `subject` and `session`, but not a per-stream
/// `channel`). Two sources in different streams are the same logical record
/// exactly when their `MatchTags` are equal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MatchTags(BTreeMap<TagName, TagValue>);

/// Project `map` onto the tags used to match files across streams.
///
/// # Errors
///
/// Returns [`SchemaError::MissingTag`] when a match tag name is not
/// present in `map`, which happens only if `fields` was validated against
/// a different schema than the one that built `map`.
pub fn project(
    map: &Tags,
    fields: &MatchTagNames,
) -> Result<MatchTags, SchemaError> {
    fields
        .names()
        .map(|name| {
            map.get(name)
                .map(|value| (name.clone(), value.clone()))
                .ok_or_else(|| SchemaError::MissingTag {
                    name: name.clone(),
                })
        })
        .collect::<Result<BTreeMap<_, _>, _>>()
        .map(MatchTags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::schema::TagSchema;
    use crate::domain::schema::TagSpec::{String, Unsigned};

    fn schema() -> TagSchema {
        TagSchema::try_new([
            ("subject", String),
            ("session", Unsigned { digits: None }),
            ("channel", Unsigned { digits: None }),
        ])
        .unwrap()
    }

    fn map(subject: &str, session: &str, channel: &str) -> Tags {
        schema()
            .extract([
                ("subject", subject),
                ("session", session),
                ("channel", channel),
            ])
            .unwrap()
    }

    #[test]
    fn projection_ignores_tags_outside_the_match_tag_names() {
        let fields = schema()
            .match_tag_names(["subject", "session"])
            .unwrap();

        assert_eq!(
            project(&map("s01", "2", "1"), &fields),
            project(&map("s01", "2", "9"), &fields)
        );
        assert_ne!(
            project(&map("s01", "2", "1"), &fields),
            project(&map("s01", "3", "1"), &fields)
        );
    }
}
