//! The explicit output order of matched records.
//!
//! Only records that are already matched across streams are ordered, never
//! the files of one stream. An order therefore names records by their match
//! tags:
//!
//! ```
//! use dass_domain::match_tags::MatchTags;
//! use dass_domain::ordering::{ExplicitOrder, OrderingError};
//! use nonempty::NonEmpty;
//!
//! fn listed(
//!     records: NonEmpty<MatchTags>,
//! ) -> Result<ExplicitOrder, OrderingError> {
//!     ExplicitOrder::try_new(records)
//! }
//! ```
//!
//! The same with files does not compile:
//!
//! ```compile_fail
//! use dass_domain::ordering::{ExplicitOrder, OrderingError};
//! use dass_domain::source_path::SourcePath;
//! use nonempty::NonEmpty;
//!
//! fn listed(
//!     records: NonEmpty<SourcePath>,
//! ) -> Result<ExplicitOrder, OrderingError> {
//!     ExplicitOrder::try_new(records)
//! }
//! ```

mod error;

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use nonempty::NonEmpty;

use super::accumulate::{both, collect_all, try_map_all};
use super::diagnostic::Diagnostic;
use super::join::{JoinedRecord, JoinedRecords};
use super::manifest::InspectedSource;
use super::match_tags::MatchTags;
use super::stream::StreamName;
use super::tag::TagValue;
use super::tags::TagName;

pub use error::OrderingError;

/// Whether one order field sorts up or down.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Direction {
    /// Smallest value first.
    #[default]
    Ascending,
    /// Largest value first.
    Descending,
}

/// How joined records are put in output order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrderingSpec {
    /// Sort by tag values. Numbers compare as numbers and text by code
    /// point, never by locale.
    ByTags(TagOrder),
    /// Follow a list that names every joined record once.
    Explicit(ExplicitOrder),
}

/// One match tag to sort by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderField {
    /// The match tag whose value is compared.
    pub name: TagName,
    /// The direction of the comparison.
    pub direction: Direction,
}

/// Distinct match tags to sort by, the most significant first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagOrder(NonEmpty<OrderField>);

/// Distinct records in the order they appear in the output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplicitOrder(NonEmpty<MatchTags>);

/// The zero-based place of a record in the output order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RecordPosition(usize);

/// Proof that every joined record has exactly one output position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OrderedRecords<'a>(NonEmpty<&'a JoinedRecord>);

impl Direction {
    /// Turn an ascending comparison into one in this direction.
    fn apply(self, ordering: Ordering) -> Ordering {
        match self {
            Self::Ascending => ordering,
            Self::Descending => ordering.reverse(),
        }
    }
}

impl TagOrder {
    /// Sort by `fields`.
    ///
    /// Whether they are match tags is decided with the records at hand,
    /// when a plan is validated.
    ///
    /// # Errors
    ///
    /// Returns [`OrderingError::RepeatedField`] for a tag listed twice.
    pub fn try_new(
        fields: NonEmpty<OrderField>,
    ) -> Result<Self, OrderingError> {
        let mut seen = BTreeSet::new();
        for field in &fields {
            if !seen.insert(&field.name) {
                return Err(OrderingError::RepeatedField {
                    name: field.name.clone(),
                });
            }
        }
        Ok(Self(fields))
    }

    /// Return the fields, the most significant first.
    #[must_use]
    pub fn fields(&self) -> &NonEmpty<OrderField> {
        &self.0
    }
}

impl ExplicitOrder {
    /// Use `records` as the output order.
    ///
    /// # Errors
    ///
    /// Returns [`OrderingError::RepeatedRecord`] for a record listed twice,
    /// since it would need two output positions.
    pub fn try_new(
        records: NonEmpty<MatchTags>,
    ) -> Result<Self, OrderingError> {
        let mut seen = BTreeSet::new();
        for record in &records {
            if !seen.insert(record) {
                return Err(OrderingError::RepeatedRecord {
                    tags: record.clone(),
                });
            }
        }
        Ok(Self(records))
    }

    /// Return the listed records in output order.
    #[must_use]
    pub fn records(&self) -> &NonEmpty<MatchTags> {
        &self.0
    }
}

impl RecordPosition {
    /// Return the zero-based index.
    #[must_use]
    pub fn index(self) -> usize {
        self.0
    }
}

impl<'a> OrderedRecords<'a> {
    /// Order records by their full match tags, ascending.
    ///
    /// This needs no declaration and cannot fail, so it can stand in for a
    /// declared order that turned out invalid while further problems are
    /// looked for.
    pub(super) fn by_match_tags(joined: &'a JoinedRecords) -> Self {
        Self(joined.records().as_ref())
    }

    /// Return the records in output order.
    pub(super) fn records(&self) -> &NonEmpty<&'a JoinedRecord> {
        &self.0
    }

    /// Return the sources of `stream` in output order, each with the
    /// position of its record, or [`None`] when the stream has none.
    pub(super) fn sources_of(
        &self,
        stream: &StreamName,
    ) -> Option<NonEmpty<(RecordPosition, &'a InspectedSource)>> {
        NonEmpty::collect(self.0.iter().enumerate().filter_map(
            |(index, record)| {
                record
                    .source(stream)
                    .map(|source| (RecordPosition(index), source))
            },
        ))
    }
}

/// Give every joined record its output position under `order`.
///
/// Records that compare equal in all fields of a [`TagOrder`] are ordered by
/// their full match tags, which are unique, so the order is always total.
///
/// # Errors
///
/// Returns one [`OrderingError::NotAMatchTag`] per field that is not a match
/// tag, and for an explicit order one error per joined record that is not
/// listed and per listed record that was not joined.
pub(super) fn order_records<'a>(
    joined: &'a JoinedRecords,
    order: &OrderingSpec,
) -> Result<OrderedRecords<'a>, NonEmpty<Diagnostic>> {
    match order {
        OrderingSpec::ByTags(order) => sort_by_tags(joined, order),
        OrderingSpec::Explicit(order) => follow(joined, order),
    }
}

/// Sort by the fields of `order`, then by the full match tags.
fn sort_by_tags<'a>(
    joined: &'a JoinedRecords,
    order: &TagOrder,
) -> Result<OrderedRecords<'a>, NonEmpty<Diagnostic>> {
    let keyed = joined
        .records()
        .as_ref()
        .try_map(|record| {
            sort_key(record, order).map(|key| (key, record))
        })
        .map_err(|errors| errors.map(Diagnostic::new))?;
    let sorted = sorted_by(keyed, |(a, first), (b, second)| {
        compare_keys(a, b)
            .then_with(|| first.tags().cmp(second.tags()))
    });
    Ok(OrderedRecords(sorted.map(|(_, record)| record)))
}

/// Collect the values `order` compares, in order of significance.
///
/// Only match tags can be compared, because they are the only tags every
/// source of a record shares.
fn sort_key<'a>(
    record: &'a JoinedRecord,
    order: &TagOrder,
) -> Result<Vec<(Direction, &'a TagValue)>, NonEmpty<OrderingError>> {
    collect_all(order.0.iter().map(|field| {
        record
            .tags()
            .get(&field.name)
            .map(|value| (field.direction, value))
            .ok_or_else(|| OrderingError::NotAMatchTag {
                name: field.name.clone(),
            })
    }))
}

/// Compare two keys built from the same [`TagOrder`].
fn compare_keys(
    a: &[(Direction, &TagValue)],
    b: &[(Direction, &TagValue)],
) -> Ordering {
    a.iter()
        .zip(b)
        .map(|((direction, a), (_, b))| direction.apply(a.cmp(b)))
        .find(|ordering| ordering.is_ne())
        .unwrap_or(Ordering::Equal)
}

/// Arrange the records as listed, requiring list and join to agree.
fn follow<'a>(
    joined: &'a JoinedRecords,
    order: &ExplicitOrder,
) -> Result<OrderedRecords<'a>, NonEmpty<Diagnostic>> {
    let by_tags: BTreeMap<_, _> = joined
        .records()
        .iter()
        .map(|record| (record.tags(), record))
        .collect();
    let arranged = try_map_all(order.0.as_ref(), |tags| {
        by_tags
            .get(tags)
            .copied()
            .ok_or_else(|| {
                Diagnostic::new(OrderingError::UnknownRecord)
                    .for_tags(tags.as_tags())
            })
    });

    let listed: BTreeSet<_> = order.0.iter().collect();
    let all_listed: Result<(), _> =
        collect_all(by_tags.keys().map(|tags| {
            if listed.contains(tags) {
                Ok(())
            } else {
                Err(Diagnostic::new(OrderingError::UnlistedRecord)
                    .for_tags(tags.as_tags()))
            }
        }));
    both(arranged, all_listed)
        .map(|(arranged, ())| OrderedRecords(arranged))
}

/// Sort `items` with `compare`, keeping them non-empty by type.
///
/// Equal items keep their relative order.
fn sorted_by<T>(
    mut items: NonEmpty<T>,
    compare: impl Fn(&T, &T) -> Ordering,
) -> NonEmpty<T> {
    items.tail.sort_by(&compare);
    let smaller = items
        .tail
        .partition_point(|item| compare(item, &items.head).is_lt());
    // When some items are smaller, the smallest becomes the new head and
    // the old head moves behind the remaining smaller ones.
    if let Some(remaining) = smaller.checked_sub(1) {
        let smallest = items.tail.remove(0);
        let head = std::mem::replace(&mut items.head, smallest);
        items.tail.insert(remaining, head);
    }
    items
}

#[cfg(test)]
mod tests {
    use nonempty::nonempty;

    use super::*;

    #[test]
    fn sorting_places_the_head_anywhere_and_is_stable() {
        for (items, expected) in [
            (nonempty![(2, 'a')], nonempty![(2, 'a')]),
            (
                nonempty![(2, 'a'), (1, 'b'), (3, 'c')],
                nonempty![(1, 'b'), (2, 'a'), (3, 'c')],
            ),
            (
                nonempty![(3, 'a'), (1, 'b'), (2, 'c')],
                nonempty![(1, 'b'), (2, 'c'), (3, 'a')],
            ),
            (
                nonempty![(1, 'a'), (1, 'b'), (0, 'c')],
                nonempty![(0, 'c'), (1, 'a'), (1, 'b')],
            ),
        ] {
            assert_eq!(
                sorted_by(items, |a, b| a.0.cmp(&b.0)),
                expected
            );
        }
    }
}
