//! Element datatypes and the only conversions allowed between them.
//!
//! A datatype never changes by accident. Sources either share one type
//! exactly, or the user names a target and every source type must convert to
//! it without losing a value. [`Conversion`] records the outcome per source,
//! so a plan shows each conversion before anything is written.

mod error;

use std::fmt;

use super::count::ByteCount;

pub use error::DatatypeError;

/// The closed set of element types a source or an output can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DataType {
    /// A truth value.
    Bool,
    /// 8-bit signed integer.
    I8,
    /// 16-bit signed integer.
    I16,
    /// 32-bit signed integer.
    I32,
    /// 64-bit signed integer.
    I64,
    /// 8-bit unsigned integer.
    U8,
    /// 16-bit unsigned integer.
    U16,
    /// 32-bit unsigned integer.
    U32,
    /// 64-bit unsigned integer.
    U64,
    /// IEEE 754 single precision.
    F32,
    /// IEEE 754 double precision.
    F64,
    /// UTF-8 text of any length.
    String,
}

/// Which element type one stream's output has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DatatypePolicy {
    /// All sources share one type, which the output keeps.
    #[default]
    Exact,
    /// Every source converts to this type, which must hold all its values.
    Target(DataType),
}

/// What happens to the values of one source on their way to the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conversion {
    /// Values are stored as they were read.
    Unchanged,
    /// Values are converted without loss.
    Lossless(LosslessCast),
}

/// The value range of a type, reduced to what decides lossless conversion.
#[derive(Debug, Clone, Copy)]
enum NumericRange {
    /// Integers from zero, using this many bits.
    Unsigned(u32),
    /// Integers of both signs, using this many bits besides the sign.
    Signed(u32),
    /// Floating point, exact for integers of up to this many bits.
    Float(u32),
}

/// A pair of different types proven to convert without loss.
///
/// Only [`Conversion::between`] creates one, so a lossy pair cannot reach a
/// writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LosslessCast {
    from: DataType,
    to: DataType,
}

impl DataType {
    /// Every type once.
    pub const ALL: [Self; 12] = [
        Self::Bool,
        Self::I8,
        Self::I16,
        Self::I32,
        Self::I64,
        Self::U8,
        Self::U16,
        Self::U32,
        Self::U64,
        Self::F32,
        Self::F64,
        Self::String,
    ];

    /// Return the size of one element, or [`None`] for text, whose size
    /// depends on the value.
    #[must_use]
    pub fn width(self) -> Option<ByteCount> {
        match self {
            Self::Bool | Self::I8 | Self::U8 => {
                Some(ByteCount::new(1))
            }
            Self::I16 | Self::U16 => Some(ByteCount::new(2)),
            Self::I32 | Self::U32 | Self::F32 => {
                Some(ByteCount::new(4))
            }
            Self::I64 | Self::U64 | Self::F64 => {
                Some(ByteCount::new(8))
            }
            Self::String => None,
        }
    }

    /// Return the numeric range, or [`None`] for truth values and text.
    fn numeric_range(self) -> Option<NumericRange> {
        match self {
            Self::U8 => Some(NumericRange::Unsigned(8)),
            Self::U16 => Some(NumericRange::Unsigned(16)),
            Self::U32 => Some(NumericRange::Unsigned(32)),
            Self::U64 => Some(NumericRange::Unsigned(64)),
            Self::I8 => Some(NumericRange::Signed(7)),
            Self::I16 => Some(NumericRange::Signed(15)),
            Self::I32 => Some(NumericRange::Signed(31)),
            Self::I64 => Some(NumericRange::Signed(63)),
            Self::F32 => {
                Some(NumericRange::Float(f32::MANTISSA_DIGITS))
            }
            Self::F64 => {
                Some(NumericRange::Float(f64::MANTISSA_DIGITS))
            }
            Self::Bool | Self::String => None,
        }
    }
}

impl DatatypePolicy {
    /// Return the output type when the first source has type `first`.
    #[must_use]
    pub fn output_type(self, first: DataType) -> DataType {
        match self {
            Self::Exact => first,
            Self::Target(target) => target,
        }
    }

    /// Decide how a source of type `from` becomes the output type `to`.
    ///
    /// # Errors
    ///
    /// Returns [`DatatypeError::Mixed`] when the policy is exact and the
    /// types differ, and [`DatatypeError::Lossy`] when a declared target
    /// cannot hold every value of `from`.
    pub fn convert(
        self,
        from: DataType,
        to: DataType,
    ) -> Result<Conversion, DatatypeError> {
        match self {
            Self::Exact if from == to => Ok(Conversion::Unchanged),
            Self::Exact => Err(DatatypeError::Mixed {
                expected: to,
                observed: from,
            }),
            Self::Target(_) => Conversion::between(from, to),
        }
    }
}

impl Conversion {
    /// Return the conversion from `from` to `to` when it keeps every value.
    ///
    /// A conversion is lossless when each source value has one equal value
    /// in the target. Truth values and text therefore only convert to
    /// themselves: no number *equals* `true` or `"1"`, and picking one would
    /// be a guess about meaning.
    ///
    /// # Errors
    ///
    /// Returns [`DatatypeError::Lossy`] when some value could change.
    pub fn between(
        from: DataType,
        to: DataType,
    ) -> Result<Self, DatatypeError> {
        if from == to {
            return Ok(Self::Unchanged);
        }
        let fits = from
            .numeric_range()
            .zip(to.numeric_range())
            .is_some_and(|(from, to)| from.fits_in(to));
        if fits {
            Ok(Self::Lossless(LosslessCast { from, to }))
        } else {
            Err(DatatypeError::Lossy { from, to })
        }
    }
}

impl NumericRange {
    /// Return whether every value of this range exists in `target`.
    fn fits_in(self, target: Self) -> bool {
        match (self, target) {
            (Self::Float(_), Self::Unsigned(_) | Self::Signed(_))
            | (Self::Signed(_), Self::Unsigned(_)) => false,
            (
                Self::Unsigned(bits)
                | Self::Signed(bits)
                | Self::Float(bits),
                Self::Unsigned(available)
                | Self::Signed(available)
                | Self::Float(available),
            ) => bits <= available,
        }
    }
}

impl LosslessCast {
    /// Return the type the source stores.
    #[must_use]
    pub fn from(self) -> DataType {
        self.from
    }

    /// Return the type the output stores.
    #[must_use]
    pub fn to(self) -> DataType {
        self.to
    }
}

impl fmt::Display for DataType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Bool => "bool",
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::String => "string",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DataType::{
        Bool, F32, F64, I8, I16, I32, I64, String, U8, U16, U32, U64,
    };

    const ALL: [DataType; 12] = [
        Bool, I8, I16, I32, I64, U8, U16, U32, U64, F32, F64, String,
    ];

    #[test]
    fn exactly_the_value_preserving_conversions_are_lossless() {
        let targets = |from| -> &[DataType] {
            match from {
                Bool | String | I64 | U64 | F64 => &[],
                I8 => &[I16, I32, I64, F32, F64],
                I16 => &[I32, I64, F32, F64],
                I32 => &[I64, F64],
                U8 => &[I16, I32, I64, U16, U32, U64, F32, F64],
                U16 => &[I32, I64, U32, U64, F32, F64],
                U32 => &[I64, U64, F64],
                F32 => &[F64],
            }
        };

        for from in ALL {
            for to in ALL {
                let expected = if from == to {
                    Ok(Conversion::Unchanged)
                } else if targets(from).contains(&to) {
                    Ok(Conversion::Lossless(LosslessCast {
                        from,
                        to,
                    }))
                } else {
                    Err(DatatypeError::Lossy { from, to })
                };
                assert_eq!(
                    Conversion::between(from, to),
                    expected,
                    "{from} to {to}"
                );
            }
        }
    }

    #[test]
    fn exact_policy_rejects_even_a_lossless_difference() {
        let policy = DatatypePolicy::default();

        assert_eq!(
            policy.convert(F32, policy.output_type(F64)),
            Err(DatatypeError::Mixed {
                expected: F64,
                observed: F32,
            })
        );
    }

    #[test]
    fn target_policy_decides_the_output_type() {
        let policy = DatatypePolicy::Target(F64);

        assert_eq!(policy.output_type(F32), F64);
        assert_eq!(
            policy.convert(F64, F64),
            Ok(Conversion::Unchanged)
        );
        assert_eq!(
            policy.convert(I64, F64),
            Err(DatatypeError::Lossy { from: I64, to: F64 })
        );
    }
}
