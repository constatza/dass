//! Division of repeated tags into blocks of bounded size.
//!
//! A companion column has one value per position of the primary output, so
//! it can be far larger than the tags themselves. It is written block by
//! block. A block may span several sources, because one write for each of
//! many short sources would dominate the run time.

use std::iter;

use dass_domain::count::ElementCount;
use dass_domain::stream::StreamName;
use dass_domain::tag::TagKind;
use dass_domain::tag_output::{
    COMPANION_CHUNK_POSITIONS, CompanionTagPlan,
};
use dass_domain::tags::{TagName, Tags};

use super::cells::Cells;
use super::provenance::ProvenanceError;

/// Consecutive positions that are expanded and written at once.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Block<'a> {
    offset: u64,
    runs: Vec<(&'a Tags, u64)>,
}

impl Block<'_> {
    /// Return the first position.
    pub(super) fn offset(&self) -> u64 {
        self.offset
    }

    /// Return the values of `tag` in this block of the companions of
    /// `stream`.
    ///
    /// # Errors
    ///
    /// Returns [`ProvenanceError::TagNotAsDeclared`] when a source has no
    /// value of this `kind`.
    pub(super) fn cells(
        &self,
        stream: &StreamName,
        tag: &TagName,
        kind: TagKind,
    ) -> Result<Cells, ProvenanceError> {
        let values = self
            .runs
            .iter()
            .map(|(tags, length)| (tags.get(tag), *length));
        Cells::of_tag(kind, values).ok_or_else(|| {
            ProvenanceError::TagNotAsDeclared {
                stream: stream.clone(),
                tag: tag.clone(),
            }
        })
    }
}

/// Divide the companion columns of a stream into blocks.
pub(super) fn blocks<'a>(
    plan: &CompanionTagPlan<'a>,
) -> impl Iterator<Item = Block<'a>> {
    let contributions: Vec<_> = plan
        .contributions()
        .map(|(tags, range)| (tags, range.length().get()))
        .collect();
    divide(contributions, COMPANION_CHUNK_POSITIONS)
}

/// Divide `contributions`, which follow each other without gaps, into blocks
/// of `limit` positions. Only the last one may be shorter.
fn divide<'a>(
    contributions: impl IntoIterator<Item = (&'a Tags, u64)>,
    limit: ElementCount,
) -> impl Iterator<Item = Block<'a>> {
    let mut contributions = contributions
        .into_iter()
        .filter(|(_, length)| *length > 0);
    let mut rest = None;
    let mut offset = 0_u64;
    iter::from_fn(move || {
        let mut room = limit.get();
        let mut runs = Vec::new();
        while room > 0 {
            let Some((tags, length)) = rest
                .take()
                .or_else(|| contributions.next())
            else {
                break;
            };
            let taken = room.min(length);
            runs.push((tags, taken));
            room = room.saturating_sub(taken);
            if taken < length {
                rest = Some((tags, length.saturating_sub(taken)));
            }
        }
        if runs.is_empty() {
            return None;
        }
        let block = Block { offset, runs };
        offset =
            offset.saturating_add(limit.get().saturating_sub(room));
        Some(block)
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::output::test_support::{sample_tags, stream_name};

    /// The blocks as offsets and the lengths taken from each source.
    fn divided(lengths: &[u64], limit: u64) -> Vec<(u64, Vec<u64>)> {
        let tags = sample_tags(1);
        divide(
            lengths
                .iter()
                .map(|length| (&tags, *length)),
            ElementCount::new(limit),
        )
        .map(|block| {
            let lengths = block
                .runs
                .iter()
                .map(|(_, length)| *length)
                .collect();
            (block.offset, lengths)
        })
        .collect()
    }

    #[test]
    fn a_block_spans_sources_and_a_source_spans_blocks() {
        assert_eq!(
            divided(&[2, 0, 1, 5], 4),
            [(0, vec![2, 1, 1]), (4, vec![4])]
        );
        assert_eq!(divided(&[4], 4), [(0, vec![4])]);
        assert_eq!(divided(&[0, 0], 4), []);
        assert_eq!(divided(&[], 4), []);
    }

    #[test]
    fn a_block_repeats_the_tag_of_each_source() {
        let (one, two) = (sample_tags(1), sample_tags(2));
        let tag = TagName::try_new("sample").unwrap();

        let blocks: Vec<_> =
            divide([(&one, 1), (&two, 3)], ElementCount::new(3))
                .map(|block| {
                    block
                        .cells(
                            &stream_name("a"),
                            &tag,
                            TagKind::Unsigned,
                        )
                        .unwrap()
                })
                .collect();

        assert_eq!(
            blocks,
            [Cells::unsigned([1, 2, 2]), Cells::unsigned([2])]
        );
    }

    proptest! {
        #[test]
        fn every_position_is_in_exactly_one_block(
            lengths in prop::collection::vec(0_u64..20, 0..12),
            limit in 1_u64..10,
        ) {
            let total: u64 = lengths.iter().sum();
            let mut next = 0;
            for (offset, runs) in divided(&lengths, limit) {
                prop_assert_eq!(offset, next);
                let length: u64 = runs.iter().sum();
                prop_assert!(length <= limit);
                next = offset.strict_add(length);
                prop_assert!(length == limit || next == total);
            }
            prop_assert_eq!(next, total);
        }
    }
}
