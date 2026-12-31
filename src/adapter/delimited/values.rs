//! Converting the texts of one column into typed values.
//!
//! The standard library decides what a number looks like, with one
//! exception: a number that is too large for a floating-point type becomes
//! infinity there, and one that is too small becomes zero. Either would
//! replace a value by an entirely different one.

use std::num::{IntErrorKind, ParseFloatError, ParseIntError};
use std::str::{FromStr, ParseBoolError};

use dass_domain::datatype::DataType;
use polars::prelude::{
    BooleanChunkedBuilder, ChunkedBuilder, Column as FrameColumn,
    Float32Type, Float64Type, Int8Type, Int16Type, Int32Type,
    Int64Type, IntoColumn, PlSmallStr, PolarsNumericType,
    PrimitiveChunkedBuilder, StringChunkedBuilder, UInt8Type,
    UInt16Type, UInt32Type, UInt64Type,
};

/// Apply one expression to the builder inside any variant.
macro_rules! for_each_type {
    ($values:expr, $builder:ident => $result:expr) => {
        match $values {
            ColumnValues::Bool($builder) => $result,
            ColumnValues::I8($builder) => $result,
            ColumnValues::I16($builder) => $result,
            ColumnValues::I32($builder) => $result,
            ColumnValues::I64($builder) => $result,
            ColumnValues::U8($builder) => $result,
            ColumnValues::U16($builder) => $result,
            ColumnValues::U32($builder) => $result,
            ColumnValues::U64($builder) => $result,
            ColumnValues::F32($builder) => $result,
            ColumnValues::F64($builder) => $result,
            ColumnValues::String($builder) => $result,
        }
    };
}

/// The length in bytes of the longest text that a Polars column can hold.
/// The library would end the program for a longer one.
pub(super) const LONGEST_TEXT: usize = 0xffff_ffff;

/// Why a text is no value of a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ValueError {
    /// It does not have the form of such a value.
    Invalid,
    /// It is a number that the type cannot hold.
    OutOfRange,
    /// It is longer than [`LONGEST_TEXT`].
    TooLong,
}

/// A growing column with one variant per element type.
pub(super) enum ColumnValues {
    Bool(BooleanChunkedBuilder),
    I8(PrimitiveChunkedBuilder<Int8Type>),
    I16(PrimitiveChunkedBuilder<Int16Type>),
    I32(PrimitiveChunkedBuilder<Int32Type>),
    I64(PrimitiveChunkedBuilder<Int64Type>),
    U8(PrimitiveChunkedBuilder<UInt8Type>),
    U16(PrimitiveChunkedBuilder<UInt16Type>),
    U32(PrimitiveChunkedBuilder<UInt32Type>),
    U64(PrimitiveChunkedBuilder<UInt64Type>),
    F32(PrimitiveChunkedBuilder<Float32Type>),
    F64(PrimitiveChunkedBuilder<Float64Type>),
    String(StringChunkedBuilder),
}

impl ColumnValues {
    /// Start a column with room for `capacity` values.
    pub(super) fn new(
        name: &str,
        datatype: DataType,
        capacity: usize,
    ) -> Self {
        fn number<T: PolarsNumericType>(
            name: PlSmallStr,
            capacity: usize,
        ) -> PrimitiveChunkedBuilder<T> {
            PrimitiveChunkedBuilder::new(name, capacity)
        }
        let name = PlSmallStr::from_str(name);
        match datatype {
            DataType::Bool => {
                Self::Bool(BooleanChunkedBuilder::new(name, capacity))
            }
            DataType::I8 => Self::I8(number(name, capacity)),
            DataType::I16 => Self::I16(number(name, capacity)),
            DataType::I32 => Self::I32(number(name, capacity)),
            DataType::I64 => Self::I64(number(name, capacity)),
            DataType::U8 => Self::U8(number(name, capacity)),
            DataType::U16 => Self::U16(number(name, capacity)),
            DataType::U32 => Self::U32(number(name, capacity)),
            DataType::U64 => Self::U64(number(name, capacity)),
            DataType::F32 => Self::F32(number(name, capacity)),
            DataType::F64 => Self::F64(number(name, capacity)),
            DataType::String => Self::String(
                StringChunkedBuilder::new(name, capacity),
            ),
        }
    }

    /// Append a row without a value.
    pub(super) fn push_missing(&mut self) {
        for_each_type!(self, builder => builder.append_null());
    }

    /// Convert `text` and append the value.
    ///
    /// # Errors
    ///
    /// Returns a [`ValueError`] and appends nothing when `text` is no value
    /// of the column's type.
    pub(super) fn push(
        &mut self,
        text: &str,
    ) -> Result<(), ValueError> {
        self.push_within(text, LONGEST_TEXT)
    }

    /// Append a value like [`push`](Self::push), where a text may have at
    /// most `longest` bytes. Tests use a limit that is easy to exceed.
    fn push_within(
        &mut self,
        text: &str,
        longest: usize,
    ) -> Result<(), ValueError> {
        match self {
            Self::Bool(builder) => {
                builder.append_value(parse(text)?);
            }
            Self::I8(builder) => builder.append_value(parse(text)?),
            Self::I16(builder) => builder.append_value(parse(text)?),
            Self::I32(builder) => builder.append_value(parse(text)?),
            Self::I64(builder) => builder.append_value(parse(text)?),
            Self::U8(builder) => builder.append_value(parse(text)?),
            Self::U16(builder) => builder.append_value(parse(text)?),
            Self::U32(builder) => builder.append_value(parse(text)?),
            Self::U64(builder) => builder.append_value(parse(text)?),
            Self::F32(builder) => {
                builder.append_value(parse_float(text)?);
            }
            Self::F64(builder) => {
                builder.append_value(parse_float(text)?);
            }
            Self::String(builder) => {
                check_text_length(text.len(), longest)?;
                builder.append_value(text);
            }
        }
        Ok(())
    }

    /// Return the finished column.
    pub(super) fn finish(self) -> FrameColumn {
        for_each_type!(self, builder => builder.finish().into_column())
    }
}

impl From<ParseIntError> for ValueError {
    fn from(error: ParseIntError) -> Self {
        if matches!(
            error.kind(),
            IntErrorKind::PosOverflow | IntErrorKind::NegOverflow
        ) {
            Self::OutOfRange
        } else {
            Self::Invalid
        }
    }
}

impl From<ParseFloatError> for ValueError {
    fn from(_: ParseFloatError) -> Self {
        Self::Invalid
    }
}

impl From<ParseBoolError> for ValueError {
    fn from(_: ParseBoolError) -> Self {
        Self::Invalid
    }
}

/// Require that a text of `length` bytes is at most `longest` bytes long.
fn check_text_length(
    length: usize,
    longest: usize,
) -> Result<(), ValueError> {
    if length <= longest {
        Ok(())
    } else {
        Err(ValueError::TooLong)
    }
}

/// Convert `text` as the standard library does.
fn parse<T: FromStr>(text: &str) -> Result<T, ValueError>
where
    ValueError: From<T::Err>,
{
    Ok(text.parse()?)
}

/// Convert `text` and refuse a finite number that became infinite, or
/// another number than zero that became zero.
fn parse_float<T>(text: &str) -> Result<T, ValueError>
where
    T: FromStr<Err = ParseFloatError> + Copy + Into<f64>,
{
    let value: T = parse(text)?;
    let wide: f64 = value.into();
    let overflowed = wide.is_infinite() && !spells_infinity(text);
    let underflowed = wide == 0.0 && !spells_zero(text);
    if overflowed || underflowed {
        Err(ValueError::OutOfRange)
    } else {
        Ok(value)
    }
}

/// Return whether `text`, which is a valid number, names infinity.
fn spells_infinity(text: &str) -> bool {
    // No number that is written in digits contains this letter.
    text.contains(['n', 'N'])
}

/// Return whether `text`, which is a valid number, is written as zero.
fn spells_zero(text: &str) -> bool {
    // The digits of the exponent do not matter.
    text.split(['e', 'E'])
        .next()
        .is_none_or(|digits| {
            !digits.contains(|digit| matches!(digit, '1'..='9'))
        })
}

#[cfg(test)]
mod tests {
    use polars::prelude::AnyValue;

    use super::*;

    /// Convert each text and return the first error.
    fn convert(
        datatype: DataType,
        texts: &[&str],
    ) -> Result<FrameColumn, ValueError> {
        let mut values =
            ColumnValues::new("x", datatype, texts.len());
        for text in texts {
            values.push(text)?;
        }
        Ok(values.finish())
    }

    fn value(
        datatype: DataType,
        text: &str,
    ) -> Result<AnyValue<'static>, ValueError> {
        convert(datatype, &[text])
            .map(|column| column.get(0).unwrap().into_static())
    }

    #[test]
    fn every_type_holds_its_extreme_values() {
        for (datatype, text, expected) in [
            (DataType::Bool, "true", AnyValue::Boolean(true)),
            (DataType::Bool, "false", AnyValue::Boolean(false)),
            (DataType::I8, "-128", AnyValue::Int8(i8::MIN)),
            (DataType::I16, "-32768", AnyValue::Int16(i16::MIN)),
            (DataType::I32, "-2147483648", AnyValue::Int32(i32::MIN)),
            (
                DataType::I64,
                "-9223372036854775808",
                AnyValue::Int64(i64::MIN),
            ),
            (DataType::U8, "255", AnyValue::UInt8(u8::MAX)),
            (DataType::U16, "65535", AnyValue::UInt16(u16::MAX)),
            (DataType::U32, "4294967295", AnyValue::UInt32(u32::MAX)),
            (
                DataType::U64,
                "18446744073709551615",
                AnyValue::UInt64(u64::MAX),
            ),
            (
                DataType::F32,
                "3.4028235e38",
                AnyValue::Float32(f32::MAX),
            ),
            (DataType::F64, "0.1", AnyValue::Float64(0.1)),
            (
                DataType::F64,
                "-inf",
                AnyValue::Float64(f64::NEG_INFINITY),
            ),
            (
                DataType::F32,
                "Infinity",
                AnyValue::Float32(f32::INFINITY),
            ),
            (
                DataType::String,
                " a ",
                AnyValue::StringOwned(" a ".into()),
            ),
        ] {
            assert_eq!(
                value(datatype, text),
                Ok(expected),
                "{datatype} {text:?}"
            );
        }
    }

    #[test]
    fn not_a_number_is_a_value() {
        assert!(matches!(
            value(DataType::F64, "NaN"),
            Ok(AnyValue::Float64(number)) if number.is_nan()
        ));
    }

    #[test]
    fn numbers_beyond_the_range_are_told_from_other_texts() {
        for (datatype, text) in [
            (DataType::I8, "128"),
            (DataType::I8, "-129"),
            (DataType::U64, "18446744073709551616"),
            (DataType::F32, "1e40"),
            (DataType::F32, "-1e40"),
            (DataType::F64, "1e400"),
            (DataType::F32, "1e-50"),
            (DataType::F64, "-0.001e-400"),
        ] {
            assert_eq!(
                value(datatype, text),
                Err(ValueError::OutOfRange),
                "{datatype} {text:?}"
            );
        }
    }

    #[test]
    fn zero_can_be_written_in_many_ways() {
        for text in ["0", "-0.0", "0e5", ".0E-400"] {
            assert_eq!(
                value(DataType::F64, text),
                Ok(AnyValue::Float64(0.0)),
                "{text:?}"
            );
        }
        // The smallest number above zero is still a number.
        assert_eq!(
            value(DataType::F64, "5e-324"),
            Ok(AnyValue::Float64(f64::from_bits(1)))
        );
    }

    /// Rounded to 64 bits, this text lies exactly between two 32-bit
    /// numbers, and the wrong one would be taken.
    #[test]
    fn short_floats_are_rounded_only_once() {
        let text = "1.0000000596046448";

        assert_eq!(
            value(DataType::F32, text),
            Ok(AnyValue::Float32(f32::from_bits(0x3f80_0001)))
        );
    }

    #[test]
    fn a_text_must_fit_into_a_column() {
        let mut values = ColumnValues::new("x", DataType::String, 0);

        assert_eq!(values.push_within("abc", 3), Ok(()));
        assert_eq!(
            values.push_within("abcd", 3),
            Err(ValueError::TooLong)
        );
        assert_eq!(values.finish().len(), 1);
    }

    #[test]
    fn a_text_must_be_exactly_one_value() {
        for (datatype, text) in [
            (DataType::Bool, "True"),
            (DataType::Bool, "1"),
            (DataType::I32, "1.0"),
            (DataType::I32, " 1"),
            (DataType::I32, "1 "),
            (DataType::U8, "-1"),
            (DataType::U8, ""),
            (DataType::F64, "1,5"),
            (DataType::F64, " "),
            (DataType::F64, "1.5 "),
            (DataType::F64, "abc"),
        ] {
            assert_eq!(
                value(datatype, text),
                Err(ValueError::Invalid),
                "{datatype} {text:?}"
            );
        }
    }

    #[test]
    fn a_missing_value_keeps_its_row() {
        for datatype in
            [DataType::Bool, DataType::I16, DataType::String]
        {
            let mut values = ColumnValues::new("x", datatype, 0);
            values.push_missing();
            let column = values.finish();

            assert_eq!(column.len(), 1);
            assert_eq!(column.null_count(), 1);
            assert_eq!(column.name(), "x");
        }
    }
}
