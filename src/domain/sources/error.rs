//! Failure type for indexing one stream's sources.

use std::fmt::Debug;

use super::super::tags::Tags;

/// Two sources in one stream carry the same tag set.
///
/// Names both sources (`first` was supplied earlier), never silently
/// keeping one, so the user can decide which file is wrong.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "sources {first:?} and {second:?} have the same tags {tags:?}"
)]
pub struct DuplicateTags<S: Debug> {
    /// The tag set both sources share.
    pub tags: Tags,
    /// The source supplied earlier.
    pub first: S,
    /// The later source that collides with `first`.
    pub second: S,
}
