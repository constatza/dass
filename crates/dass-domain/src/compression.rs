//! How the values of array datasets are compressed.

/// The compression of the chunks of one array dataset.
///
/// Compression changes the size of the file only, never a value. A dataset
/// without chunks is stored as it is, whatever is declared.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ArrayCompression {
    /// Values are stored as they are.
    #[default]
    None,
    /// The method every HDF5 installation can read.
    Deflate(DeflateLevel),
}

/// How much time deflate spends to make chunks smaller, from 1 to 9.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct DeflateLevel(u8);

/// A number is no level of deflate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "deflate level {level} is not between {} and {}",
    DeflateLevel::FASTEST.0,
    DeflateLevel::SMALLEST.0
)]
pub struct InvalidDeflateLevel {
    /// The refused number.
    pub level: u8,
}

impl InvalidDeflateLevel {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        "deflate-level-invalid"
    }
}

impl DeflateLevel {
    /// The level with the least effort.
    pub const FASTEST: Self = Self(1);

    /// The level with the smallest result.
    pub const SMALLEST: Self = Self(9);

    /// Accept a level from 1 to 9.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidDeflateLevel`] for any other number. That includes
    /// zero, which would not compress; [`ArrayCompression::None`] says so.
    pub fn try_new(level: u8) -> Result<Self, InvalidDeflateLevel> {
        if (Self::FASTEST.0..=Self::SMALLEST.0).contains(&level) {
            Ok(Self(level))
        } else {
            Err(InvalidDeflateLevel { level })
        }
    }

    /// Return the level as a number.
    #[must_use]
    pub fn get(self) -> u8 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_levels_that_compress_are_accepted() {
        for level in [1, 9] {
            assert_eq!(
                DeflateLevel::try_new(level).map(DeflateLevel::get),
                Ok(level)
            );
        }
        for level in [0, 10] {
            assert_eq!(
                DeflateLevel::try_new(level),
                Err(InvalidDeflateLevel { level })
            );
        }
        assert_eq!(
            InvalidDeflateLevel { level: 0 }.to_string(),
            "deflate level 0 is not between 1 and 9"
        );
    }
}
