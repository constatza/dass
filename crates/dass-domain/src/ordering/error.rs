//! Failure type for defining and applying an output order.

use super::super::match_tags::MatchTags;
use super::super::tags::TagName;

/// Why records cannot be put in the declared order.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OrderingError {
    /// The order names a tag that not every source of a record shares.
    #[error(
        "cannot order by \"{name}\", which is not one of the match tags"
    )]
    NotAMatchTag {
        /// The rejected field.
        name: TagName,
    },
    /// The order names one tag twice.
    #[error("order field \"{name}\" is listed more than once")]
    RepeatedField {
        /// The repeated field.
        name: TagName,
    },
    /// The explicit order names one record twice.
    #[error("the explicit order lists {tags} more than once")]
    RepeatedRecord {
        /// The repeated record.
        tags: MatchTags,
    },
    /// The explicit order names a record that was not joined.
    #[error("the explicit order lists an unknown record")]
    UnknownRecord,
    /// A joined record has no place in the explicit order.
    #[error("the explicit order does not list a record")]
    UnlistedRecord,
}

impl OrderingError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotAMatchTag { .. } => "order-not-a-match-tag",
            Self::RepeatedField { .. } => "order-repeated-field",
            Self::RepeatedRecord { .. } => "order-repeated-record",
            Self::UnknownRecord => "order-unknown-record",
            Self::UnlistedRecord => "order-unlisted-record",
        }
    }
}
