//! Small constructors shared by the unit tests of several modules.

use crate::schema::{TagSchema, TagSpec};
use crate::tags::{TagName, Tags};

/// An unsigned tag of any length.
pub(crate) const UNSIGNED: TagSpec =
    TagSpec::Unsigned { digits: None };

pub(crate) fn name(text: &str) -> TagName {
    TagName::try_new(text).unwrap()
}

pub(crate) fn schema(declarations: &[(&str, TagSpec)]) -> TagSchema {
    TagSchema::try_new(
        declarations
            .iter()
            .map(|(tag, spec)| (name(tag), spec.clone())),
    )
    .unwrap()
}

pub(crate) fn tags(
    schema: &TagSchema,
    captures: &[(&str, &str)],
) -> Tags {
    schema
        .extract(captured(captures))
        .unwrap()
}

pub(crate) fn captured<'a>(
    captures: &'a [(&'a str, &'a str)],
) -> impl Iterator<Item = (TagName, &'a str)> {
    captures
        .iter()
        .map(|(tag, raw)| (name(tag), *raw))
}
