//! Counts of array positions and of bytes, kept apart by type.
//!
//! Both are `u64` numbers, and adding a byte budget to a row count would
//! compile silently if both were plain integers. All arithmetic is checked:
//! an overflowing size or offset must stop planning, never wrap around.

use std::fmt;

/// Implement the operations shared by both count types.
macro_rules! count_operations {
    ($count:ident) => {
        impl $count {
            /// The empty count.
            pub const ZERO: Self = Self(0);

            /// Wrap a raw number whose unit the caller knows.
            #[must_use]
            pub const fn new(count: u64) -> Self {
                Self(count)
            }

            /// Return the raw number.
            #[must_use]
            pub const fn get(self) -> u64 {
                self.0
            }

            /// Add two counts, or return [`None`] on overflow.
            #[must_use]
            pub fn checked_add(self, other: Self) -> Option<Self> {
                self.0.checked_add(other.0).map(Self)
            }

            /// Repeat this count, or return [`None`] on overflow.
            #[must_use]
            pub fn checked_mul(self, factor: u64) -> Option<Self> {
                self.0.checked_mul(factor).map(Self)
            }

            /// Add all `counts`, or return [`None`] on overflow.
            pub fn checked_sum(
                counts: impl IntoIterator<Item = Self>,
            ) -> Option<Self> {
                counts
                    .into_iter()
                    .try_fold(Self::ZERO, Self::checked_add)
            }
        }
    };
}

/// A number of positions: rows, or steps along an axis.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord,
)]
pub struct ElementCount(u64);

/// A number of bytes, either measured or conservatively estimated.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord,
)]
pub struct ByteCount(u64);

count_operations!(ElementCount);
count_operations!(ByteCount);

impl ByteCount {
    /// Return the size of `elements` values of `width` bytes each, or
    /// [`None`] on overflow.
    #[must_use]
    pub fn of_elements(
        elements: ElementCount,
        width: Self,
    ) -> Option<Self> {
        elements
            .0
            .checked_mul(width.0)
            .map(Self)
    }
}

impl fmt::Display for ElementCount {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl fmt::Display for ByteCount {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} bytes", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_are_checked() {
        let near_maximum = ByteCount::new(u64::MAX);

        assert_eq!(
            ByteCount::checked_sum([
                ByteCount::new(2),
                ByteCount::new(3)
            ]),
            Some(ByteCount::new(5))
        );
        assert_eq!(near_maximum.checked_add(ByteCount::new(1)), None);
    }

    #[test]
    fn byte_size_of_elements_is_checked() {
        let width = ByteCount::new(8);

        assert_eq!(
            ByteCount::of_elements(ElementCount::new(3), width),
            Some(ByteCount::new(24))
        );
        assert_eq!(
            ByteCount::of_elements(
                ElementCount::new(u64::MAX),
                width
            ),
            None
        );
    }
}
