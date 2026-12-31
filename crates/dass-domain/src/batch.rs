//! Grouping sources into batches that fit in memory.
//!
//! A batch holds complete files, and only one batch is loaded at a time.
//! Limits apply to the estimated decoded size of the files, which must not be
//! too low. A file that exceeds the byte limit on its own is refused during
//! planning, because no batching can make it fit.
//!
//! [`consecutive_groups`] is the rule by itself. It is public because the
//! files are inspected before there are batches, and only as many at once as
//! fit in memory too.

mod error;

use std::num::NonZeroUsize;

use nonempty::NonEmpty;

use super::count::ByteCount;
use super::destination::Contribution;
use super::diagnostic::Diagnostic;
use super::manifest::InspectedSource;

pub use error::BatchError;

/// How much may be loaded at once. "No limit" cannot be expressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchLimits {
    /// At most this many files.
    Files(NonZeroUsize),
    /// At most this many decoded bytes.
    Bytes(ByteCount),
    /// Both limits at once.
    FilesAndBytes {
        /// The most files per batch.
        files: NonZeroUsize,
        /// The most decoded bytes per batch.
        bytes: ByteCount,
    },
}

/// Sources of one stream that are loaded together, in output order.
///
/// `P` is what writing their kind of payload needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch<P> {
    contributions: NonEmpty<Contribution<P>>,
    decoded_size: ByteCount,
}

impl BatchLimits {
    /// Combine two optional settings.
    ///
    /// # Errors
    ///
    /// Returns [`BatchError::NoLimit`] when both are absent, since memory
    /// use would then grow with the input.
    pub fn try_new(
        files: Option<NonZeroUsize>,
        bytes: Option<ByteCount>,
    ) -> Result<Self, BatchError> {
        match (files, bytes) {
            (Some(files), Some(bytes)) => {
                Ok(Self::FilesAndBytes { files, bytes })
            }
            (Some(files), None) => Ok(Self::Files(files)),
            (None, Some(bytes)) => Ok(Self::Bytes(bytes)),
            (None, None) => Err(BatchError::NoLimit),
        }
    }

    /// Return the most files per batch, if limited.
    #[must_use]
    pub fn files(self) -> Option<NonZeroUsize> {
        match self {
            Self::Files(files)
            | Self::FilesAndBytes { files, .. } => Some(files),
            Self::Bytes(_) => None,
        }
    }

    /// Return the most decoded bytes per batch, if limited.
    #[must_use]
    pub fn bytes(self) -> Option<ByteCount> {
        match self {
            Self::Bytes(bytes)
            | Self::FilesAndBytes { bytes, .. } => Some(bytes),
            Self::Files(_) => None,
        }
    }

    /// Require `source` to fit into a batch of its own.
    ///
    /// # Errors
    ///
    /// Returns [`BatchError::OversizedSource`] with the path, the estimated
    /// size and the limit.
    pub(super) fn admit(
        self,
        source: &InspectedSource,
    ) -> Result<(), Diagnostic> {
        match self.bytes() {
            Some(limit) if source.decoded_size() > limit => {
                Err(source.diagnostic(BatchError::OversizedSource {
                    size: source.decoded_size(),
                    limit,
                }))
            }
            Some(_) | None => Ok(()),
        }
    }

    /// Return the size of a group with `added` bytes more, or [`None`] when
    /// it has no room for them or for another file.
    fn extended_size(
        self,
        files: usize,
        size: ByteCount,
        added: ByteCount,
    ) -> Option<ByteCount> {
        let has_room = self
            .files()
            .is_none_or(|limit| files < limit.get());
        size.checked_add(added).filter(|size| {
            has_room
                && self
                    .bytes()
                    .is_none_or(|limit| *size <= limit)
        })
    }
}

impl<P> Batch<P> {
    /// Return the sources to load together, in output order.
    #[must_use]
    pub fn contributions(&self) -> &NonEmpty<Contribution<P>> {
        &self.contributions
    }

    /// Return the memory all sources of the batch need when loaded.
    #[must_use]
    pub fn decoded_size(&self) -> ByteCount {
        self.decoded_size
    }
}

/// Split `items` into consecutive groups that stay within `limits`.
///
/// Each group takes as many of the following items as the limits allow, and
/// is returned with the sum of their sizes. The order of the items stays. An
/// item that is larger than the byte limit gets a group of its own, since
/// only its owner can tell whether it has to be refused.
#[must_use]
pub fn consecutive_groups<T>(
    items: NonEmpty<T>,
    limits: BatchLimits,
    size_of: impl Fn(&T) -> ByteCount,
) -> NonEmpty<(NonEmpty<T>, ByteCount)> {
    let first = size_of(&items.head);
    let mut groups =
        NonEmpty::new((NonEmpty::new(items.head), first));
    for item in items.tail {
        let added = size_of(&item);
        let (group, size) = groups.last_mut();
        match limits.extended_size(group.len(), *size, added) {
            Some(extended) => {
                group.push(item);
                *size = extended;
            }
            None => groups.push((NonEmpty::new(item), added)),
        }
    }
    groups
}

/// Split one stream's `contributions` into consecutive batches.
///
/// The result depends only on the output order and the limits. Whether each
/// source fits at all is decided by [`BatchLimits::admit`], before anything
/// is placed.
pub(super) fn plan_batches<P>(
    contributions: NonEmpty<Contribution<P>>,
    limits: BatchLimits,
) -> NonEmpty<Batch<P>> {
    consecutive_groups(contributions, limits, |contribution| {
        contribution
            .placement()
            .source()
            .decoded_size()
    })
    .map(|(contributions, decoded_size)| Batch {
        contributions,
        decoded_size,
    })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use proptest::prelude::*;

    use super::*;

    fn files(count: usize) -> NonZeroUsize {
        NonZeroUsize::new(count).unwrap()
    }

    /// Group items that are their own sizes.
    fn groups(
        sizes: &[u64],
        limits: BatchLimits,
    ) -> Vec<(Vec<u64>, u64)> {
        consecutive_groups(
            NonEmpty::from_slice(sizes).unwrap(),
            limits,
            |size| ByteCount::new(*size),
        )
        .into_iter()
        .map(|(group, size)| (group.into(), size.get()))
        .collect()
    }

    #[test]
    fn a_group_takes_what_fits() {
        let limits = BatchLimits::FilesAndBytes {
            files: files(3),
            bytes: ByteCount::new(10),
        };

        assert_eq!(
            groups(&[4, 6, 1, 1, 1, 1, 10], limits),
            [
                (vec![4, 6], 10),
                (vec![1, 1, 1], 3),
                (vec![1], 1),
                (vec![10], 10)
            ]
        );
    }

    #[test]
    fn an_item_above_the_limit_is_alone() {
        let limits = BatchLimits::Bytes(ByteCount::new(10));

        assert_eq!(
            groups(&[1, 11, 0, u64::MAX, u64::MAX, 2], limits),
            [
                (vec![1], 1),
                (vec![11], 11),
                (vec![0], 0),
                (vec![u64::MAX], u64::MAX),
                (vec![u64::MAX], u64::MAX),
                (vec![2], 2)
            ]
        );
    }

    /// The size of an item can take long to find.
    #[test]
    fn every_size_is_asked_for_once() {
        let asked = RefCell::new(Vec::new());

        let groups = consecutive_groups(
            NonEmpty::from_slice(&[4_u64, 7, 3, 11]).unwrap(),
            BatchLimits::Bytes(ByteCount::new(10)),
            |size| {
                asked.borrow_mut().push(*size);
                ByteCount::new(*size)
            },
        );

        assert_eq!(groups.len(), 3);
        assert_eq!(asked.into_inner(), [4, 7, 3, 11]);
    }

    /// Without a byte limit the sum must still be a number.
    #[test]
    fn a_sum_that_no_number_can_hold_starts_a_group() {
        assert_eq!(
            groups(&[u64::MAX, 1], BatchLimits::Files(files(9))),
            [(vec![u64::MAX], u64::MAX), (vec![1], 1)]
        );
    }

    proptest! {
        #[test]
        fn groups_keep_the_order_and_the_limits(
            sizes in prop::collection::vec(0_u64..200, 1..40),
            most in 1_usize..6,
            limit in 1_u64..300,
        ) {
            let limits = BatchLimits::FilesAndBytes {
                files: files(most),
                bytes: ByteCount::new(limit),
            };

            let groups = groups(&sizes, limits);

            for (group, size) in &groups {
                prop_assert_eq!(group.iter().sum::<u64>(), *size);
                prop_assert!(group.len() <= most);
                prop_assert!(*size <= limit || group.len() == 1);
            }
            // The first item of a group did not fit into the one before.
            for pair in groups.windows(2) {
                let [(group, size), (next, _)] = pair else {
                    unreachable!()
                };
                prop_assert!(
                    group.len() == most || size.strict_add(next[0]) > limit
                );
            }
            let all: Vec<_> = groups
                .into_iter()
                .flat_map(|(group, _)| group)
                .collect();
            prop_assert_eq!(all, sizes);
        }
    }
}
