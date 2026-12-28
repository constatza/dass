//! Tags stored as data, aligned with the collected output.
//!
//! A user may want each output row to carry the tag values of its file. The
//! companion plan pairs the tags of each source with the range that source
//! already fills. It has no axis or offsets of its own, so it cannot disagree
//! with the primary output. The writer repeats each value over its range, a
//! bounded chunk at a time.

use super::count::{ByteCount, ElementCount};
use super::destination::{DestinationRange, Placement};
use super::schema::TagSchema;
use super::shape::Axis;
use super::tag::{TagKind, TagValue};
use super::tags::{TagName, Tags};

/// The most output positions a writer may expand at once per tag.
///
/// A chunk may span several sources, so many short sources do not need one
/// write call each. The memory estimate relies on this bound. It is large enough that the
/// write calls do not dominate, and keeps an integer column at 512 KiB.
pub const COMPANION_CHUNK_POSITIONS: ElementCount =
    ElementCount::new(65_536);

/// The size of one expanded integer tag value.
const INTEGER_SIZE: ByteCount = ByteCount::new(8);

/// The bookkeeping of one expanded text value besides its characters.
const TEXT_OVERHEAD: ByteCount = ByteCount::new(24);

/// Whether a stream's tags are also written as data.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TagOutput {
    /// Tags are used for matching and provenance only.
    #[default]
    Disabled,
    /// Every declared tag is written with one value per output position.
    Companion,
}

/// The tags of each source beside the output range that source fills.
///
/// This is a view of the planned placements, not a copy, so there is one
/// source of truth for ranges and tags.
#[derive(Debug, Clone)]
pub struct CompanionTagPlan<'a> {
    schema: &'a TagSchema,
    axis: Axis,
    placements: Vec<&'a Placement>,
}

impl<'a> CompanionTagPlan<'a> {
    /// Pair tags with ranges, or return [`None`] when `tag_output` is
    /// disabled.
    pub(super) fn plan(
        tag_output: TagOutput,
        schema: &'a TagSchema,
        axis: Axis,
        placements: impl IntoIterator<Item = &'a Placement>,
    ) -> Option<Self> {
        match tag_output {
            TagOutput::Disabled => None,
            TagOutput::Companion => Some(Self {
                schema,
                axis,
                placements: placements.into_iter().collect(),
            }),
        }
    }

    /// Iterate the tags to write, with the kind of their values.
    pub fn fields(
        &self,
    ) -> impl Iterator<Item = (&'a TagName, TagKind)> {
        self.schema
            .iter()
            .map(|(name, spec)| (name, spec.kind()))
    }

    /// Return the axis of the primary output that the values follow.
    #[must_use]
    pub fn axis(&self) -> Axis {
        self.axis
    }

    /// Return the number of values per tag, equal to the length of the
    /// primary output along [`axis`](Self::axis).
    #[must_use]
    pub fn length(&self) -> ElementCount {
        self.placements
            .last()
            .map_or(ElementCount::ZERO, |last| last.range().end())
    }

    /// Iterate each source's tags and the positions they are repeated over.
    pub fn contributions(
        &self,
    ) -> impl Iterator<Item = (&'a Tags, DestinationRange)> {
        self.placements.iter().map(|placement| {
            (placement.source().tags(), placement.range())
        })
    }

    /// Return the size of all expanded values, or [`None`] on overflow.
    pub(super) fn stored_size(&self) -> Option<ByteCount> {
        self.contributions().try_fold(
            ByteCount::ZERO,
            |total, (tags, range)| {
                total.checked_add(ByteCount::of_elements(
                    range.length(),
                    row_size(tags)?,
                )?)
            },
        )
    }

    /// Return the memory for expanding one chunk of all tags, or [`None`]
    /// on overflow.
    ///
    /// All tags are counted together because a table sidecar is written as
    /// complete rows. Every position counts as the largest row, since a
    /// chunk can consist of any of the sources.
    pub(super) fn buffer_size(&self) -> Option<ByteCount> {
        let largest = self
            .contributions()
            .try_fold(ByteCount::ZERO, |largest, (tags, _)| {
                Some(largest.max(row_size(tags)?))
            })?;
        let positions = self
            .length()
            .min(COMPANION_CHUNK_POSITIONS);
        ByteCount::of_elements(positions, largest)
    }
}

/// Return the size of `tags` for one output position.
fn row_size(tags: &Tags) -> Option<ByteCount> {
    tags.iter()
        .try_fold(ByteCount::ZERO, |total, (_, value)| {
            total.checked_add(value_size(value)?)
        })
}

/// Return the size of one value in its stored form.
fn value_size(value: &TagValue) -> Option<ByteCount> {
    let text = |length: usize| {
        let length = ByteCount::new(u64::try_from(length).ok()?);
        TEXT_OVERHEAD.checked_add(length)
    };
    match value {
        TagValue::Unsigned(_) | TagValue::Signed(_) => {
            Some(INTEGER_SIZE)
        }
        TagValue::Decimal(decimal) => text(decimal.to_string().len()),
        TagValue::Str(value) => text(value.len()),
    }
}
