//! Tags stored as data, aligned with the collected output.
//!
//! A user may want each output row to carry the tag values of its file. The
//! companion plan pairs the tags of each source with the range that source
//! already fills. It has no axis or offsets of its own, so it cannot disagree
//! with the primary output. The writer repeats each value over its range, a
//! bounded chunk at a time.
//!
//! Beside an array, texts are stored with a fixed length if they are short,
//! because a text of variable length needs a reference of its own for every
//! position. The length follows from the planned tags.

use std::num::NonZeroU16;

use super::count::{ByteCount, ElementCount};
use super::destination::{DestinationRange, Placement};
use super::schema::TagSchema;
use super::shape::Axis;
use super::tag::{TagKind, TagValue};
use super::tags::{TagName, Tags};

/// The most output positions a writer may expand at once per tag.
///
/// A chunk may span several sources, so many short sources do not need one
/// write call each. The memory estimate relies on this bound. It is large
/// enough that the write calls do not dominate, and keeps an integer column
/// at 512 KiB.
pub const COMPANION_CHUNK_POSITIONS: ElementCount =
    ElementCount::new(65_536);

/// The size of one expanded integer tag value.
const INTEGER_SIZE: ByteCount = ByteCount::new(8);

/// The most memory of one expanded text value besides its characters.
///
/// It covers a reference and what an allocation adds to the text, and also
/// a text that is filled up to the next multiple of this size.
const TEXT_OVERHEAD: ByteCount = ByteCount::new(32);

/// The most forms in which an expanded value is in memory at once.
///
/// These are the value of its source with the number of positions, which take
/// two if no value is repeated, the expanded value, and the chunk of the file
/// before and after compression. A table has the numbered distinct values in
/// place of the chunk.
const EXPANDED_COPIES: u64 = 5;

/// The longest text, in bytes, that is stored with a fixed length.
///
/// Every value of a dataset takes the space of its longest one, and a reader
/// needs a type of exactly that length. Long texts are therefore stored with
/// a variable length.
pub const LONGEST_FIXED_TEXT: u16 = 256;

/// Whether a stream's tags are also written as data.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TagOutput {
    /// Tags are used for matching and provenance only.
    #[default]
    Disabled,
    /// Every declared tag is written with one value per output position.
    Companion,
}

/// How a dataset stores the values of a tag that are texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    /// Every value takes the same space, whatever its length is.
    Fixed(FixedTextLength),
    /// Every value takes the space it needs, and a reference to it.
    Variable,
}

/// The space of a text with a fixed length, from 1 to
/// [`LONGEST_FIXED_TEXT`] bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FixedTextLength(NonZeroU16);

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

impl TextEncoding {
    /// Choose the encoding for texts of which the longest has this many
    /// bytes.
    #[must_use]
    pub fn for_longest(bytes: usize) -> Self {
        FixedTextLength::holding(bytes)
            .map_or(Self::Variable, Self::Fixed)
    }
}

impl FixedTextLength {
    /// Return the length that holds a text of this many bytes, or [`None`]
    /// when the text is too long.
    ///
    /// Empty texts take one byte, because no format has a type of length
    /// zero.
    #[must_use]
    pub fn holding(bytes: usize) -> Option<Self> {
        u16::try_from(bytes.max(1))
            .ok()
            .filter(|bytes| *bytes <= LONGEST_FIXED_TEXT)
            .and_then(NonZeroU16::new)
            .map(Self)
    }

    /// Return the number of bytes.
    #[must_use]
    pub fn get(self) -> u16 {
        self.0.get()
    }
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

    /// Iterate the tags and positions of each source that fills any.
    ///
    /// The tags of the others are stored nowhere. They must not decide how
    /// those of the rest are, nor how much memory they need.
    pub fn contributions(
        &self,
    ) -> impl Iterator<Item = (&'a Tags, DestinationRange)> {
        self.placements
            .iter()
            .map(|placement| {
                (placement.source().tags(), placement.range())
            })
            .filter(|(_, range)| range.length() > ElementCount::ZERO)
    }

    /// Return how a dataset beside an array stores the values of `tag`, or
    /// [`None`] when they are no texts.
    ///
    /// The longest value that is stored decides, so the encoding is known
    /// before the first one is written.
    #[must_use]
    pub fn text_encoding(
        &self,
        tag: &TagName,
    ) -> Option<TextEncoding> {
        match self.schema.spec(tag)?.kind() {
            TagKind::Unsigned | TagKind::Signed => None,
            TagKind::Decimal | TagKind::String => {
                let longest = self
                    .contributions()
                    .filter_map(|(tags, _)| {
                        text_length(tags.get(tag)?)
                    })
                    .max();
                Some(TextEncoding::for_longest(longest.unwrap_or(0)))
            }
        }
    }

    /// Return the size of the datasets with all values beside an array, or
    /// [`None`] on overflow.
    pub(super) fn dataset_size(&self) -> Option<ByteCount> {
        self.fields()
            .map(|(tag, _)| {
                let width = match self.text_encoding(tag) {
                    None => INTEGER_SIZE,
                    Some(TextEncoding::Fixed(length)) => {
                        ByteCount::new(length.get().into())
                    }
                    Some(TextEncoding::Variable) => {
                        return self.size_of_rows(|tags| {
                            tags.get(tag).map_or(
                                Some(ByteCount::ZERO),
                                value_size,
                            )
                        });
                    }
                };
                ByteCount::of_elements(self.length(), width)
            })
            .try_fold(ByteCount::ZERO, |total, size| {
                total.checked_add(size?)
            })
    }

    /// Return the size of a table with all values beside another table, or
    /// [`None`] on overflow.
    pub(super) fn sidecar_size(&self) -> Option<ByteCount> {
        self.size_of_rows(row_size)
    }

    /// Add up what `size` returns for the tags at each position.
    fn size_of_rows(
        &self,
        size: impl Fn(&Tags) -> Option<ByteCount>,
    ) -> Option<ByteCount> {
        self.contributions().try_fold(
            ByteCount::ZERO,
            |total, (tags, range)| {
                total.checked_add(ByteCount::of_elements(
                    range.length(),
                    size(tags)?,
                )?)
            },
        )
    }

    /// Return the memory for expanding and storing one chunk of all tags, or
    /// [`None`] on overflow.
    ///
    /// All tags are counted together because a table sidecar is written as
    /// complete rows. Every position counts as the largest row, since a
    /// chunk can consist of any of the sources, and with all its
    /// [`EXPANDED_COPIES`].
    pub(super) fn buffer_size(&self) -> Option<ByteCount> {
        let largest = self
            .contributions()
            .try_fold(ByteCount::ZERO, |largest, (tags, _)| {
                Some(largest.max(row_size(tags)?))
            })?;
        let positions = self
            .length()
            .min(COMPANION_CHUNK_POSITIONS);
        ByteCount::of_elements(positions, largest)?
            .checked_mul(EXPANDED_COPIES)
    }
}

/// Return the size of `tags` for one output position.
fn row_size(tags: &Tags) -> Option<ByteCount> {
    tags.iter()
        .try_fold(ByteCount::ZERO, |total, (_, value)| {
            total.checked_add(value_size(value)?)
        })
}

/// Return the size of one expanded value.
fn value_size(value: &TagValue) -> Option<ByteCount> {
    let Some(length) = text_length(value) else {
        return Some(INTEGER_SIZE);
    };
    TEXT_OVERHEAD
        .checked_add(ByteCount::new(u64::try_from(length).ok()?))
}

/// Return the number of bytes of a value that is stored as a text, or
/// [`None`] for a number.
fn text_length(value: &TagValue) -> Option<usize> {
    match value {
        TagValue::Unsigned(_) | TagValue::Signed(_) => None,
        TagValue::Decimal(decimal) => Some(decimal.to_string().len()),
        TagValue::Str(value) => Some(value.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixed_length_is_never_zero_and_never_too_long() {
        let fixed = |bytes| match TextEncoding::for_longest(bytes) {
            TextEncoding::Fixed(length) => Some(length.get()),
            TextEncoding::Variable => None,
        };

        assert_eq!(fixed(0), Some(1));
        assert_eq!(fixed(1), Some(1));
        assert_eq!(fixed(7), Some(7));
        assert_eq!(fixed(256), Some(256));
        assert_eq!(fixed(257), None);
        // More than the number that stores the length can hold.
        assert_eq!(fixed(65_537), None);
    }
}
