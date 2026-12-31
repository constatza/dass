//! Dividing a dataset into parts that are read one after the other.

use std::num::NonZeroUsize;
use std::ops::Range;

/// Elements that follow each other in C order and form a box, which is the
/// only kind of part that the library reads efficiently.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Block {
    /// The range along each dimension. A scalar has none.
    pub(super) region: Vec<Range<usize>>,
    /// The number of elements in it.
    pub(super) count: usize,
}

impl Block {
    /// Return the largest block of at most `limit` elements that starts at
    /// the element `offset`, counted from zero in C order.
    ///
    /// The block has at least one element when `offset` is inside an array
    /// of these `dimensions`, whose elements must be countable.
    pub(super) fn starting_at(
        offset: usize,
        dimensions: &[usize],
        limit: NonZeroUsize,
    ) -> Self {
        let mut region = Vec::with_capacity(dimensions.len());
        let mut inside = offset;
        for (axis, length) in dimensions.iter().enumerate() {
            let inner = dimensions
                .iter()
                .skip(axis.saturating_add(1));
            // The number of elements in one step along this axis.
            let step = inner
                .clone()
                .fold(1_usize, |count, length| {
                    count.saturating_mul(*length)
                });
            let start = inside.checked_div(step).unwrap_or(0);
            inside = inside.checked_rem(step).unwrap_or(0);
            let steps = limit
                .get()
                .checked_div(step)
                .unwrap_or(0);
            if inside == 0 && steps > 0 {
                let end = start.saturating_add(steps).min(*length);
                region.push(start..end);
                region.extend(inner.map(|length| 0..*length));
                break;
            }
            region.push(start..start.saturating_add(1));
        }
        let count = region
            .iter()
            .map(ExactSizeIterator::len)
            .fold(1, usize::saturating_mul);
        Self { region, count }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn block(
        offset: usize,
        dimensions: &[usize],
        limit: usize,
    ) -> Block {
        let limit = NonZeroUsize::new(limit).unwrap();
        Block::starting_at(offset, dimensions, limit)
    }

    #[test]
    fn a_block_is_as_large_as_order_and_limit_allow() {
        for (offset, limit, region) in [
            (0, 1000, vec![0..3, 0..4, 0..5]),
            (0, 59, vec![0..2, 0..4, 0..5]),
            (20, 59, vec![1..3, 0..4, 0..5]),
            (0, 19, vec![0..1, 0..3, 0..5]),
            (25, 19, vec![1..2, 1..4, 0..5]),
            (25, 4, vec![1..2, 1..2, 0..4]),
            (29, 1000, vec![1..2, 1..2, 4..5]),
        ] {
            assert_eq!(
                block(offset, &[3, 4, 5], limit).region,
                region,
                "{offset} {limit}"
            );
        }
    }

    #[test]
    fn a_scalar_is_one_block() {
        assert_eq!(
            block(0, &[], 7),
            Block {
                region: vec![],
                count: 1
            }
        );
    }

    /// Return the places of all elements of `block` in C order.
    fn offsets(block: &Block, dimensions: &[usize]) -> Vec<usize> {
        block
            .region
            .iter()
            .zip(dimensions)
            .fold(vec![0], |outer, (range, length)| {
                outer
                    .into_iter()
                    .flat_map(|offset| {
                        range.clone().map(move |index| {
                            offset
                                .saturating_mul(*length)
                                .saturating_add(index)
                        })
                    })
                    .collect()
            })
    }

    proptest! {
        #[test]
        fn blocks_visit_every_element_once_and_in_order(
            dimensions in prop::collection::vec(1_usize..6, 0..5),
            limits in prop::collection::vec(1_usize..40, 1..10),
        ) {
            let total: usize = dimensions.iter().product();
            let mut limits = limits.iter().cycle();
            let mut offset = 0;
            while offset < total {
                let limit = *limits.next().unwrap();
                let block = block(offset, &dimensions, limit);

                prop_assert!((1..=limit).contains(&block.count));
                prop_assert_eq!(
                    offsets(&block, &dimensions),
                    (offset..).take(block.count).collect::<Vec<_>>()
                );
                offset = offset.saturating_add(block.count);
            }
            prop_assert_eq!(offset, total);
        }
    }
}
