//! How much memory it takes to load a dataset.
//!
//! Batches are sized by this number, so it must never be too low. Reading
//! passes through buffers of the library and, for texts and booleans, through
//! a second array.
//!
//! The numbers for the library itself are estimates, chosen generously. The
//! library neither promises nor reports how much memory it takes.

use dass_domain::count::{ByteCount, ElementCount};

use super::stored_type::StoredType;
use super::text::LARGEST_SLICE;
use crate::payload::widen;

/// The memory for the fixed parts of a source file and of an open dataset.
const BASE: u64 = 16 * 1024;

/// The largest buffer in which the library converts elements.
const CONVERSION_BUFFER: u64 = 1024 * 1024;

/// How many copies of a chunk exist while it is decoded: before and after a
/// filter.
const CHUNK_COPIES: u64 = 2;

/// What an allocator adds to a small piece of memory at most.
const ALLOCATION: u64 = 32;

/// What a loaded text needs besides its bytes: the `String`.
const PER_TEXT: u64 = 24 + ALLOCATION;

/// What a text of variable length needs besides its bytes while its slice is
/// read: the pointer to the text of the library.
const PER_TEXT_OF_SLICE: u64 = 8 + ALLOCATION;

/// The most text that the library keeps in its cache, unless a single text
/// is longer.
const TEXT_CACHE: u64 = 32 * 1024 * 1024;

/// How many copies of a text the library makes besides the one it returns:
/// the bytes from the file, their place in the cache, and the buffer of the
/// conversion. One more is added because loading a text of 200 MB took 1100
/// MB when it was measured, all copies together.
const LIBRARY_COPIES: u64 = 4;

/// The lengths of the texts of a dataset, as far as the memory for reading
/// them depends on them. All are zero as long as they are unknown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct TextSize {
    /// The length of all texts together.
    pub(super) total: ByteCount,
    /// The length of the longest text.
    pub(super) longest: ByteCount,
    /// The length of the texts that were in memory at once while they were
    /// read, for the slice with the most text.
    pub(super) slice: ByteCount,
}

impl TextSize {
    /// Add a slice of texts with these lengths, or return [`None`] when no
    /// `u64` can hold the sum.
    pub(super) fn with_slice(
        self,
        lengths: impl Iterator<Item = usize> + Clone,
    ) -> Option<Self> {
        let lengths = lengths.map(widen).map(ByteCount::new);
        let longest = lengths
            .clone()
            .max()
            .unwrap_or_default();
        let slice = ByteCount::checked_sum(lengths)?;
        Some(Self {
            total: self.total.checked_add(slice)?,
            longest: self.longest.max(longest),
            slice: self.slice.max(slice),
        })
    }

    /// Return the most memory that these texts take while they are read.
    fn footprint(self) -> Option<ByteCount> {
        let cached = self
            .total
            .get()
            .min(self.longest.get().max(TEXT_CACHE));
        ByteCount::checked_sum([
            self.total,
            self.slice,
            ByteCount::new(cached.checked_mul(LIBRARY_COPIES)?),
        ])
    }
}

/// Return the most memory that is in use while `count` elements are loaded,
/// or [`None`] when no `u64` can hold it.
///
/// - `chunk` is the size of one decoded chunk; zero without chunks.
/// - `text` matters only for texts of variable length.
pub(super) fn loading_size(
    stored: StoredType,
    count: ElementCount,
    chunk: ByteCount,
    text: TextSize,
) -> Option<ByteCount> {
    let values = ByteCount::of_elements(count, per_element(stored))?;
    let texts = if stored.has_variable_length() {
        let slice = count.get().min(widen(LARGEST_SLICE));
        let pointers = slice.checked_mul(PER_TEXT_OF_SLICE)?;
        text.footprint()?
            .checked_add(ByteCount::new(pointers))?
    } else {
        ByteCount::ZERO
    };
    let buffer = ByteCount::new(values.get().min(CONVERSION_BUFFER));
    ByteCount::checked_sum([
        values,
        texts,
        buffer,
        ByteCount::new(chunk.get().checked_mul(CHUNK_COPIES)?),
        ByteCount::new(BASE),
    ])
}

/// Return the memory for one element with all its copies, but without what
/// depends on the length of a text of variable length.
fn per_element(stored: StoredType) -> ByteCount {
    ByteCount::new(match stored {
        StoredType::I8 | StoredType::U8 => 1,
        // The bytes are checked before they become booleans.
        StoredType::Bool | StoredType::I16 | StoredType::U16 => 2,
        StoredType::I32 | StoredType::U32 | StoredType::F32 => 4,
        StoredType::I64 | StoredType::U64 | StoredType::F64 => 8,
        StoredType::FixedAscii(length)
        | StoredType::FixedUnicode(length) => {
            // As it is stored, and as a text of its own.
            widen(length)
                .saturating_mul(2)
                .saturating_add(PER_TEXT)
        }
        StoredType::VariableAscii | StoredType::VariableUnicode => {
            PER_TEXT
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(stored: StoredType, count: u64) -> Option<u64> {
        loading_size(
            stored,
            ElementCount::new(count),
            ByteCount::new(100),
            TextSize::default()
                .with_slice([4, 6].into_iter())
                .unwrap(),
        )
        .map(ByteCount::get)
    }

    #[test]
    fn every_part_is_counted() {
        let rest = BASE + 200;

        assert_eq!(size(StoredType::F64, 5), Some(rest + 80));
        assert_eq!(size(StoredType::Bool, 5), Some(rest + 20));
        assert_eq!(
            size(StoredType::FixedAscii(6), 1),
            Some(rest + 2 * (2 * 6 + PER_TEXT))
        );
        // The slice is in memory twice, besides the copies of the library.
        assert_eq!(
            size(StoredType::VariableUnicode, 1),
            Some(
                rest + 2 * PER_TEXT
                    + PER_TEXT_OF_SLICE
                    + (2 + LIBRARY_COPIES) * 10
            )
        );
        assert_eq!(
            size(StoredType::I8, 10 * CONVERSION_BUFFER),
            Some(rest + 11 * CONVERSION_BUFFER)
        );
    }

    #[test]
    fn texts_are_counted_by_slices() {
        let first = TextSize::default()
            .with_slice([5, 1].into_iter())
            .unwrap();
        let both = first
            .with_slice([4, 4].into_iter())
            .unwrap();

        assert_eq!(
            both,
            TextSize {
                total: ByteCount::new(14),
                longest: ByteCount::new(5),
                slice: ByteCount::new(8),
            }
        );
    }

    /// The library does not keep all texts at once, but always a whole one.
    #[test]
    fn the_library_caches_only_some_of_much_text() {
        let gib = 1 << 30;
        let footprint = |longest: u64| {
            TextSize {
                total: ByteCount::new(gib),
                longest: ByteCount::new(longest),
                slice: ByteCount::ZERO,
            }
            .footprint()
            .map(|size| size.get() - gib)
        };

        assert_eq!(footprint(1), Some(LIBRARY_COPIES * TEXT_CACHE));
        assert_eq!(
            footprint(gib / 2),
            Some(LIBRARY_COPIES * gib / 2)
        );
    }

    #[test]
    fn an_overflowing_size_is_noticed() {
        assert_eq!(size(StoredType::F64, u64::MAX / 8), None);
        assert_eq!(size(StoredType::F64, u64::MAX), None);
    }
}
