//! Reading texts from a dataset.
//!
//! The types of the binding for texts differ in what they hide. All of them
//! convert to `str` without looking at the bytes, and none tells a text that
//! ends from one that goes on after a null character. The bytes are therefore
//! checked here.

use std::num::NonZeroUsize;

use dass_domain::count::ByteCount;
use hdf5::H5Type;
use hdf5::types::{
    FixedAscii, FixedUnicode, VarLenAscii, VarLenUnicode,
};

use super::block::Block;
use super::error::Hdf5Error;
use super::footprint::TextSize;
use super::stored_type::StoredType;
use super::{Checked, require_memory, require_within};
use crate::adapter::error::AdapterError;
use crate::payload::widen;

/// Read `$dataset` with the text type of the binding that has the length
/// `$length`, which it needs as a constant.
///
/// The length has to be exact. When the type in the file is another one, the
/// library converts, and drops all that follows a null character.
macro_rules! read_fixed {
    ($text:ident, $dataset:expr, $length:expr) => {{
        let place = $length.checked_sub(1);
        let row = place.map(|place| place / 16);
        let column = place.map(|place| place % 16);
        read_fixed!(@rows $text, $dataset, row, column,
            0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15)
    }};
    (@rows $text:ident, $dataset:expr, $row:ident, $column:ident,
        $($high:literal)+) => {
        match $row {
            $(Some($high) => read_fixed!(@columns
                $text, $dataset, $column, $high,
                0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15),)+
            _ => Err($dataset.library_error("unsupported length").into()),
        }
    };
    (@columns $text:ident, $dataset:expr, $column:ident, $high:literal,
        $($low:literal)+) => {
        match $column {
            $(Some($low) => $dataset.fixed_texts(
                $text::<{ 16 * $high + $low + 1 }>::as_bytes),)+
            _ => Err($dataset.library_error("unsupported length").into()),
        }
    };
}

/// The most texts of variable length that are read at once.
pub(super) const LARGEST_SLICE: usize = 64 * 1024;

/// How many bytes of text are read at once, unless one text is longer.
const SLICE_BYTES: usize = 1024 * 1024;

impl Checked<'_> {
    /// Read ASCII texts that all take `length` bytes.
    pub(super) fn fixed_ascii(
        &self,
        length: usize,
    ) -> Result<Vec<String>, AdapterError> {
        read_fixed!(FixedAscii, self, length)
    }

    /// Read UTF-8 texts that all take `length` bytes.
    pub(super) fn fixed_unicode(
        &self,
        length: usize,
    ) -> Result<Vec<String>, AdapterError> {
        read_fixed!(FixedUnicode, self, length)
    }

    /// Read texts of fixed length, of which `bytes` returns the content
    /// without the null characters at the end.
    fn fixed_texts<T: H5Type>(
        &self,
        bytes: fn(&T) -> &[u8],
    ) -> Result<Vec<String>, AdapterError> {
        self.checked_texts(&mut self.elements()?.iter().map(bytes))
    }

    /// Convert texts of fixed length. This is apart from reading them
    /// because that is compiled once per length.
    fn checked_texts(
        &self,
        texts: &mut dyn Iterator<Item = &[u8]>,
    ) -> Result<Vec<String>, AdapterError> {
        texts
            .enumerate()
            .map(|(index, text)| {
                if text.contains(&0) {
                    return Err(Hdf5Error::NullCharacter {
                        dataset: self.path.clone(),
                        index,
                    }
                    .into());
                }
                self.utf8(index, text)
                    .map(str::to_owned)
            })
            .collect()
    }

    /// Return how much text the dataset has, reading all of it when its type
    /// does not limit the length.
    ///
    /// # Errors
    ///
    /// Returns [`AdapterError::TooMuchMemory`] as soon as it is certain that
    /// loading the texts takes more than `limit`, and an [`Hdf5Error`] when
    /// one of them is invalid.
    pub(super) fn measure_texts(
        &self,
        limit: Option<ByteCount>,
    ) -> Result<TextSize, AdapterError> {
        self.visit_texts(limit, &mut |_| ())
    }

    /// Read texts of variable length, and return how much text they are.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`measure_texts`](Self::measure_texts), and
    /// [`AdapterError::File`] when there is no memory for the texts.
    pub(super) fn variable_texts(
        &self,
        limit: Option<ByteCount>,
    ) -> Result<(Vec<String>, TextSize), AdapterError> {
        require_memory::<String>(self.count)?;
        let mut texts = Vec::with_capacity(self.count);
        let size = self.visit_texts(limit, &mut |text| {
            texts.push(text.to_owned());
        })?;
        Ok((texts, size))
    }

    /// Pass each text of variable length to `visit`.
    fn visit_texts(
        &self,
        limit: Option<ByteCount>,
        visit: &mut dyn FnMut(&str),
    ) -> Result<TextSize, AdapterError> {
        match self.stored {
            StoredType::VariableAscii => self.visit_slices(
                limit,
                |text: &VarLenAscii| {
                    (!text.as_ptr().is_null())
                        .then(|| text.as_bytes())
                },
                visit,
            ),
            StoredType::VariableUnicode => self.visit_slices(
                limit,
                |text: &VarLenUnicode| {
                    (!text.as_ptr().is_null())
                        .then(|| text.as_bytes())
                },
                visit,
            ),
            StoredType::Bool
            | StoredType::I8
            | StoredType::I16
            | StoredType::I32
            | StoredType::I64
            | StoredType::U8
            | StoredType::U16
            | StoredType::U32
            | StoredType::U64
            | StoredType::F32
            | StoredType::F64
            | StoredType::FixedAscii(_)
            | StoredType::FixedUnicode(_) => Ok(TextSize::default()),
        }
    }

    /// Read texts slice by slice, of which `bytes` returns the content or
    /// [`None`] for a missing one.
    ///
    /// The library does not tell how long the texts are before it reads
    /// them. A slice therefore starts with one text and grows as long as the
    /// longest text so far allows it. The limit is checked before the texts
    /// of a slice are copied.
    fn visit_slices<T: H5Type>(
        &self,
        limit: Option<ByteCount>,
        bytes: impl Fn(&T) -> Option<&[u8]>,
        visit: &mut dyn FnMut(&str),
    ) -> Result<TextSize, AdapterError> {
        let mut size = TextSize::default();
        let mut offset = 0_usize;
        let mut slice = NonZeroUsize::MIN;
        while offset < self.count {
            let block =
                Block::starting_at(offset, &self.dimensions, slice);
            let stored = self.block::<T>(&block)?;
            let texts = stored
                .iter()
                .zip(offset..)
                .map(|(text, index)| {
                    let text = bytes(text).ok_or_else(|| {
                        Hdf5Error::MissingText {
                            dataset: self.path.clone(),
                            index,
                        }
                    })?;
                    self.utf8(index, text)
                })
                .collect::<Result<Vec<_>, _>>()?;
            size = size
                .with_slice(texts.iter().map(|text| text.len()))
                .ok_or(AdapterError::SizeOverflow)?;
            require_within(limit, self.loading_size(size)?)?;
            texts.into_iter().for_each(&mut *visit);
            offset = offset.saturating_add(block.count);
            slice = next_slice(slice, size.longest);
        }
        Ok(size)
    }

    fn utf8<'t>(
        &self,
        index: usize,
        text: &'t [u8],
    ) -> Result<&'t str, AdapterError> {
        str::from_utf8(text).map_err(|_| {
            Hdf5Error::NotUtf8 {
                dataset: self.path.clone(),
                index,
            }
            .into()
        })
    }
}

/// Return how many texts to read after a slice of `current` texts, when the
/// longest text so far has `longest` bytes.
fn next_slice(
    current: NonZeroUsize,
    longest: ByteCount,
) -> NonZeroUsize {
    let fitting = widen(SLICE_BYTES)
        .checked_div(longest.get())
        .and_then(|count| usize::try_from(count).ok())
        .unwrap_or(LARGEST_SLICE);
    let count = current
        .get()
        .saturating_mul(2)
        .min(LARGEST_SLICE)
        .min(fitting);
    NonZeroUsize::new(count).unwrap_or(NonZeroUsize::MIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_grow_while_their_texts_are_short() {
        for (current, longest, expected) in [
            (1, 0, 2),
            (1, 10, 2),
            (50_000, 10, LARGEST_SLICE),
            (LARGEST_SLICE, 0, LARGEST_SLICE),
            (1000, SLICE_BYTES / 10, 10),
            (10, SLICE_BYTES + 1, 1),
        ] {
            assert_eq!(
                next_slice(
                    NonZeroUsize::new(current).unwrap(),
                    ByteCount::new(widen(longest))
                )
                .get(),
                expected,
                "{current} {longest}"
            );
        }
    }
}
