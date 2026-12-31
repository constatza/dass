//! Division of a source's block of a dataset into parts that are read one at
//! a time.
//!
//! A chunk is decompressed as a whole, so reading a few rows of many chunks
//! again and again would take most of the time. Parts therefore end where
//! chunks end. Many small chunks share a part, because one call of the
//! library for each of them would be slow as well.

use std::ops::Range;

use dass_domain::destination::DestinationRange;
use dass_domain::storage_layout::StorageLayout;

/// The size up to which chunks are joined into one part, which is 8 MiB of
/// 64-bit numbers.
///
/// Only a larger chunk makes a larger part. A part never holds more than its
/// source, which was in memory as a whole when it was written.
const JOINED_ELEMENTS: u64 = 1 << 20;

/// A part of a dataset with one range of positions per axis.
pub(super) type Tile = Vec<Range<u64>>;

/// Divide `region`, the block of one source, along the chunks of `layout`.
///
/// Together the parts have every element of the region once. Their order
/// follows from the region and the layout alone, so whoever goes through the
/// same values part by part finds them in the same order.
pub(super) fn tiles(
    region: &[DestinationRange],
    layout: &StorageLayout,
) -> Vec<Tile> {
    let region: Vec<_> = region
        .iter()
        .map(|range| range.offset().get()..range.end().get())
        .collect();
    let chunk = match layout {
        // Without chunks a part can end anywhere.
        StorageLayout::Contiguous => vec![1; region.len()],
        StorageLayout::Chunked(chunk) => chunk
            .dimensions()
            .iter()
            .map(|length| length.get())
            .collect(),
    };
    divide(&region, &steps(&region, chunk, JOINED_ELEMENTS))
}

/// Lengthen a `chunk` to a multiple of itself that has at most `limit`
/// elements within `region`, unless the chunk already has more.
///
/// The last axis comes first, since its elements lie next to each other.
fn steps(
    region: &[Range<u64>],
    chunk: Vec<u64>,
    limit: u64,
) -> Vec<u64> {
    let mut steps = chunk;
    // A step longer than the region has only the elements of the region.
    let mut count = region
        .iter()
        .zip(&steps)
        .map(|(range, step)| length(range).min(*step))
        .fold(1, u64::saturating_mul);
    for (range, step) in region.iter().zip(&mut steps).rev() {
        let covered = length(range).min(*step);
        let others = count.checked_div(covered).unwrap_or(0);
        let factor = limit
            .checked_div(count)
            .unwrap_or(1)
            .max(1);
        *step = step.saturating_mul(factor);
        count = others.saturating_mul(length(range).min(*step));
    }
    steps
}

/// Cut `region` at the multiples of `steps`, and list the parts in C order.
fn divide(region: &[Range<u64>], steps: &[u64]) -> Vec<Tile> {
    // The other axes of an empty region can be of any length, and cutting
    // them would be in vain.
    if region.iter().any(Range::is_empty) {
        return Vec::new();
    }
    region.iter().zip(steps).fold(
        vec![Tile::new()],
        |tiles, (range, step)| {
            let cuts: Vec<_> = cuts(range.clone(), *step).collect();
            tiles
                .iter()
                .flat_map(|tile| {
                    cuts.iter().map(|cut| {
                        let mut tile = tile.clone();
                        tile.push(cut.clone());
                        tile
                    })
                })
                .collect()
        },
    )
}

/// Cut `range` at the multiples of `step`.
fn cuts(
    range: Range<u64>,
    step: u64,
) -> impl Iterator<Item = Range<u64>> {
    let mut start = range.start;
    std::iter::from_fn(move || {
        if start >= range.end {
            return None;
        }
        // A step of zero would never end, so it counts as no step at all.
        let end = start
            .checked_next_multiple_of(step)
            .map(|next| {
                if next == start {
                    next.saturating_add(step)
                } else {
                    next
                }
            })
            .filter(|end| *end > start)
            .map_or(range.end, |end| end.min(range.end));
        let cut = start..end;
        start = end;
        Some(cut)
    })
}

fn length(range: &Range<u64>) -> u64 {
    range.end.saturating_sub(range.start)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn divided(
        region: &[Range<u64>],
        chunk: &[u64],
        limit: u64,
    ) -> Vec<Tile> {
        divide(region, &steps(region, chunk.to_vec(), limit))
    }

    #[test]
    fn parts_end_where_chunks_end() {
        assert_eq!(
            divided(&[3..9, 0..2], &[4, 2], 1),
            [[3..4, 0..2], [4..8, 0..2], [8..9, 0..2]]
        );
    }

    #[test]
    fn small_chunks_are_joined_along_the_last_axis_first() {
        // Three chunks along the last axis have six elements. Another row
        // of them would exceed the limit.
        assert_eq!(
            divided(&[0..2, 0..7], &[1, 2], 7),
            [[0..1, 0..6], [0..1, 6..7], [1..2, 0..6], [1..2, 6..7]]
        );
        assert_eq!(
            divided(&[0..4, 0..3], &[1, 1], 6),
            [[0..2, 0..3], [2..4, 0..3]]
        );
    }

    #[test]
    fn a_region_without_elements_has_no_parts() {
        assert_eq!(
            divided(&[2..2, 0..3], &[4, 3], 8),
            Vec::<Tile>::new()
        );
    }

    #[test]
    fn a_scalar_is_one_part() {
        assert_eq!(divided(&[], &[], 8), [Tile::new()]);
    }

    proptest! {
        #[test]
        fn every_element_is_in_exactly_one_part(
            axes in prop::collection::vec(
                (0_u64..12, 0_u64..9, 1_u64..6),
                0..4,
            ),
            limit in 1_u64..40,
        ) {
            let region: Vec<_> = axes
                .iter()
                .map(|(start, length, _)| {
                    *start..start.strict_add(*length)
                })
                .collect();
            let chunk: Vec<_> =
                axes.iter().map(|(_, _, chunk)| *chunk).collect();
            let elements = |ranges: &[Range<u64>]| {
                ranges.iter().map(length).product::<u64>()
            };

            let tiles = divided(&region, &chunk, limit);

            let total: u64 =
                tiles.iter().map(|tile| elements(tile)).sum();
            prop_assert_eq!(total, elements(&region));
            let largest_chunk = chunk.iter().product::<u64>();
            for (index, tile) in tiles.iter().enumerate() {
                prop_assert!(
                    elements(tile) <= limit.max(largest_chunk)
                );
                for ((part, whole), chunk) in
                    tile.iter().zip(&region).zip(&chunk)
                {
                    prop_assert!(
                        part.start == whole.start
                            || part.start.is_multiple_of(*chunk)
                    );
                    prop_assert!(
                        part.end == whole.end
                            || part.end.is_multiple_of(*chunk)
                    );
                }
                for other in &tiles[..index] {
                    let apart = tile.iter().zip(other).any(|(a, b)| {
                        a.end <= b.start || b.end <= a.start
                    });
                    prop_assert!(apart);
                }
            }
        }
    }
}
