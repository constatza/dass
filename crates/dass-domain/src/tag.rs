//! Scalar tag types and the normalization that turns a raw,
//! captured string (e.g. a substring pulled from a filename) into a typed,
//! comparable tag value. Normalization is what lets `"01"` and `"1"`
//! be recognized as the same unsigned tag value while still treating
//! them as distinct strings when the tag is declared as text.

mod error;

use std::fmt;

use rust_decimal::Decimal;
use unicode_normalization::UnicodeNormalization;

pub use error::TagError;

/// The character that separates the parts of a path.
pub(super) const PATH_SEPARATOR: char = '/';

/// The scalar interpretation used by tag normalization.
///
/// [`TagSpec`](super::schema::TagSpec) owns user-facing configuration and
/// lexical constraints. This enum contains only the closed set of semantic
/// scalar kinds that its implementation will dispatch to. There is
/// deliberately no `Float` variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagKind {
    /// Non-negative integer digits, parsed as `u64`.
    Unsigned,
    /// Integer digits with an optional leading `-`, parsed as `i64`.
    Signed,
    /// Exact base-10 decimal parsed into a bounded [`DecimalValue`].
    Decimal,
    /// Text kept as-is after NFC normalization.
    String,
}

/// An exact, bounded base-10 value normalized from a decimal tag spelling.
///
/// The private representation uses [`Decimal`]'s 96-bit coefficient and
/// scale from 0 through 28. Trailing fractional zeroes are removed at the
/// parsing boundary, so `0.291` and `0.2910` have one canonical value.
/// Keeping the field private prevents the dependency's broader input syntax
/// from bypassing [`normalize_tag`]. A future output adapter can add an
/// explicit lossy `f64` conversion on this wrapper without changing the exact
/// representation used for matching and ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct DecimalValue(Decimal);

/// One normalized value extracted for a named tag, ready to be
/// compared when deciding whether sources describe the same tag set.
/// Distinct variants for unsigned/signed/decimal/text
/// mean `1u64` and `"1"` are never accidentally treated as equal.
///
/// This mixes fixed-size, `Copy` variants (`Unsigned`, `Signed`) with a
/// heap-allocated, non-`Copy` one (`Str`), so every value pays the size of
/// the largest variant. That's deliberate, not an oversight: tags
/// are per-file metadata, not bulk data, so the cost is negligible,
/// and the `Str` variant is unavoidable since some tags are genuinely
/// text.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum TagValue {
    /// A normalized non-negative integer.
    Unsigned(u64),
    /// A normalized signed integer.
    Signed(i64),
    /// An exact bounded decimal.
    Decimal(DecimalValue),
    /// NFC-normalized text.
    Str(String),
}

impl fmt::Display for TagKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Unsigned => "unsigned",
            Self::Signed => "signed",
            Self::Decimal => "decimal",
            Self::String => "string",
        })
    }
}

/// Write the canonical exact spelling, such as `0.291` for `0.2910`.
///
/// Equal values always print the same text, so this is also the lossless
/// text form for storage.
impl fmt::Display for DecimalValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// Write the normalized value without its type.
impl fmt::Display for TagValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsigned(value) => value.fmt(formatter),
            Self::Signed(value) => value.fmt(formatter),
            Self::Decimal(value) => value.fmt(formatter),
            Self::Str(value) => value.fmt(formatter),
        }
    }
}

/// Normalize raw text extracted for one tag according to its
/// scalar kind.
///
/// `raw` is the untyped text captured from a filename or directory segment,
/// and `kind` is the schema's scalar interpretation. Integers accept ASCII
/// digits and signed integers may have a leading `-`; integer `+` is rejected.
/// Fixed-point decimals accept an optional sign and digits before or after an
/// optional decimal point, with at least one digit overall. Leading integer
/// and trailing fractional zeroes are removed. Text values are compared after
/// Unicode NFC normalization, so the same name typed with composed or
/// decomposed characters (macOS vs. Linux filenames) yields one tag value;
/// case is preserved.
///
/// Text must have at least one character and no path separator. A tag lies
/// within one part of a path, so no file name could ever provide such a
/// value. Numbers refuse both by themselves.
///
/// # Errors
///
/// Returns [`TagError::InvalidNumber`] when numeric text cannot
/// be parsed as the requested scalar kind, and [`TagError::InvalidText`] for
/// empty text or text with `/`.
///
/// There is no `TagKind::Float`: decimal declarations use exact base-10
/// values, while the same text under `TagKind::String` remains text. Exponent
/// notation such as `"1e-1"` is not part of the decimal grammar.
pub fn normalize_tag(
    raw: &str,
    kind: TagKind,
) -> Result<TagValue, TagError> {
    match kind {
        TagKind::Unsigned => {
            parse_integer_tag(raw, kind, TagValue::Unsigned)
        }
        TagKind::Signed => {
            parse_integer_tag(raw, kind, TagValue::Signed)
        }
        TagKind::Decimal => parse_decimal_tag(raw),
        TagKind::String => parse_text_tag(raw),
    }
}

/// Normalize text to NFC, refusing what no part of a path can contain.
fn parse_text_tag(raw: &str) -> Result<TagValue, TagError> {
    if raw.is_empty() || raw.contains(PATH_SEPARATOR) {
        return Err(TagError::InvalidText {
            raw: raw.to_owned(),
        });
    }
    Ok(TagValue::Str(raw.nfc().collect()))
}

/// Parse a fixed-point decimal spelling into its exact value.
///
/// Scientific notation is intentionally a separate future lexical form. It
/// can feed the same [`DecimalValue`] without changing decimal equality,
/// ordering, or storage.
fn parse_decimal_tag(raw: &str) -> Result<TagValue, TagError> {
    // Preserve the original text in every decimal parsing error.
    let invalid = || TagError::InvalidNumber {
        raw: raw.to_owned(),
        kind: TagKind::Decimal,
    };

    // Remove one optional sign, remembering only a negative sign because a
    // leading plus does not affect the normalized value.
    let (negative, magnitude) =
        if let Some(magnitude) = raw.strip_prefix('-') {
            (true, magnitude)
        } else if let Some(magnitude) = raw.strip_prefix('+') {
            (false, magnitude)
        } else {
            (false, raw)
        };

    // Separate an optional decimal point; integer-only spellings are valid.
    let (integer, fraction) = match magnitude.split_once('.') {
        Some((integer, fraction)) => (integer, Some(fraction)),
        None => (magnitude, None),
    };

    // Require at least one digit somewhere, allowing `.5` and `1.`.
    let has_digits = !integer.is_empty()
        || fraction.is_some_and(|digits| !digits.is_empty());

    // Restrict the integer part to ASCII digits.
    let integer_is_valid = integer
        .bytes()
        .all(|byte| byte.is_ascii_digit());

    // Restrict an optional fractional part to ASCII digits; this also rejects
    // a second decimal point.
    let fraction_is_valid = fraction.is_none_or(|digits| {
        digits
            .bytes()
            .all(|byte| byte.is_ascii_digit())
    });

    // Reject sign-only, point-only, non-ASCII, and otherwise malformed input.
    if !has_digits || !integer_is_valid || !fraction_is_valid {
        return Err(invalid());
    }

    // Remove leading integer zeroes so they do not consume coefficient space.
    let integer = integer.trim_start_matches('0');

    // Keep one zero when the integer part consisted entirely of zeroes.
    let integer = if integer.is_empty() { "0" } else { integer };

    // Remove insignificant fractional zeroes before enforcing decimal bounds.
    let fraction = fraction
        .unwrap_or_default()
        .trim_end_matches('0');

    // Allocate enough space to rebuild the normalized decimal spelling.
    let mut canonical = String::with_capacity(raw.len());

    // Restore the minus sign after the magnitude has been normalized.
    if negative {
        canonical.push('-');
    }

    // Write the normalized integer part.
    canonical.push_str(integer);

    // Omit the decimal point when no significant fractional digits remain.
    if !fraction.is_empty() {
        canonical.push('.');
        canonical.push_str(fraction);
    }

    // Parse exactly and translate coefficient or scale overflow to TagError.
    let value =
        Decimal::from_str_exact(&canonical).map_err(|_| invalid())?;

    // Store the crate's canonical value for exact equality and ordering.
    Ok(TagValue::Decimal(DecimalValue(value.normalize())))
}

/// Parse one raw tag as an integer, rejecting a leading `+`.
///
/// `ctor` selects the matching [`TagValue`] variant after
/// parsing; `kind` is reported in the error on failure.
fn parse_integer_tag<T: std::str::FromStr>(
    raw: &str,
    kind: TagKind,
    ctor: fn(T) -> TagValue,
) -> Result<TagValue, TagError> {
    let invalid = || TagError::InvalidNumber {
        raw: raw.to_owned(),
        kind,
    };
    if raw.starts_with('+') {
        return Err(invalid());
    }
    raw.parse::<T>()
        .map(ctor)
        .map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Note the inputs are "01"/"1", not "sample01"/"sample1":
    // `normalize_tag`
    // operates on an already-extracted tag value (what a pattern
    // match would capture from a filename), never the whole filename.

    #[test]
    fn zero_padded_and_bare_digits_normalize_to_same_unsigned_tag() {
        // Numeric normalization strips leading zeros, so "01" and "1" must
        // match as the same tag value when the tag is declared numeric.
        assert_eq!(
            normalize_tag("01", TagKind::Unsigned),
            normalize_tag("1", TagKind::Unsigned)
        );
    }

    #[test]
    fn zero_padded_and_bare_digits_stay_distinct_as_strings() {
        // Same two raw values, but declared as text this time — string
        // normalization must NOT strip the leading zero, so they stay distinct.
        assert_ne!(
            normalize_tag("01", TagKind::String),
            normalize_tag("1", TagKind::String)
        );
    }

    #[test]
    fn signed_tag_rejects_non_numeric_text() {
        assert_eq!(
            normalize_tag("abc", TagKind::Signed),
            Err(TagError::InvalidNumber {
                raw: "abc".to_owned(),
                kind: TagKind::Signed,
            })
        );
    }

    #[test]
    fn fixed_width_integer_boundaries_are_accepted() {
        assert_eq!(
            normalize_tag("0", TagKind::Unsigned),
            Ok(TagValue::Unsigned(0))
        );
        assert_eq!(
            normalize_tag(&u64::MAX.to_string(), TagKind::Unsigned),
            Ok(TagValue::Unsigned(u64::MAX))
        );
        for value in [i64::MIN, i64::MAX] {
            assert_eq!(
                normalize_tag(&value.to_string(), TagKind::Signed),
                Ok(TagValue::Signed(value))
            );
        }
    }

    #[test]
    fn fixed_width_integer_overflow_is_rejected() {
        for (raw, kind) in [
            ("18446744073709551616", TagKind::Unsigned),
            ("9223372036854775808", TagKind::Signed),
            ("-9223372036854775809", TagKind::Signed),
        ] {
            assert_eq!(
                normalize_tag(raw, kind),
                Err(TagError::InvalidNumber {
                    raw: raw.to_owned(),
                    kind,
                })
            );
        }
    }

    #[test]
    fn unsigned_tag_rejects_negative_text() {
        assert_eq!(
            normalize_tag("-1", TagKind::Unsigned),
            Err(TagError::InvalidNumber {
                raw: "-1".to_owned(),
                kind: TagKind::Unsigned,
            })
        );
    }

    #[test]
    fn floating_point_looking_value_is_treated_as_string() {
        // No TagKind::Float exists, so these all stay distinct as strings
        // rather than being parsed and collapsed as equal floats.
        let a = normalize_tag("0.1", TagKind::String).unwrap();
        let b = normalize_tag("0.10", TagKind::String).unwrap();
        let c = normalize_tag("1e-1", TagKind::String).unwrap();
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_ne!(b, c);
    }

    #[test]
    fn equivalent_decimal_spellings_normalize_to_same_tag() {
        let a = normalize_tag("0.291", TagKind::Decimal).unwrap();
        let b = normalize_tag("0.2910", TagKind::Decimal).unwrap();
        let c = normalize_tag("0000.2910", TagKind::Decimal).unwrap();
        assert_eq!(a, b);
        assert_eq!(a, c);
    }

    #[test]
    fn negative_decimal_is_normalized_exactly() {
        assert_eq!(
            normalize_tag("-1.2300", TagKind::Decimal),
            normalize_tag("-1.23", TagKind::Decimal)
        );
    }

    #[test]
    fn negative_decimal_zero_normalizes_to_zero() {
        assert_eq!(
            normalize_tag("-0.0", TagKind::Decimal),
            normalize_tag("0.0", TagKind::Decimal)
        );
    }

    #[test]
    fn supported_fixed_decimal_spellings_normalize_to_same_values() {
        for (raw, canonical) in [
            ("+1.23", "1.23"),
            ("1", "1.0"),
            ("+1", "1.0"),
            ("-1", "-1.0"),
            (".1", "0.1"),
            ("-.1", "-0.1"),
            ("+.1", "0.1"),
            ("1.", "1.0"),
            ("+1.", "1.0"),
        ] {
            assert_eq!(
                normalize_tag(raw, TagKind::Decimal),
                normalize_tag(canonical, TagKind::Decimal)
            );
        }
    }

    #[test]
    fn invalid_decimal_syntax_is_rejected() {
        let raw_tags = [
            "", ".", "-", "+", "+.", "1.2.3", "--1.0", "1.-2",
            "1e-1", "1.0e1", "1_0.0", "NaN", "inf", "abc", " 1.0",
            "1.0 ", "１.0",
        ];
        for raw in raw_tags {
            assert_eq!(
                normalize_tag(raw, TagKind::Decimal),
                Err(TagError::InvalidNumber {
                    raw: raw.to_owned(),
                    kind: TagKind::Decimal,
                })
            );
        }
    }

    #[test]
    fn decimal_coefficient_overflow_is_rejected() {
        for raw in [
            "79228162514264337593543950336.0",
            "-79228162514264337593543950336.0",
        ] {
            assert_eq!(
                normalize_tag(raw, TagKind::Decimal),
                Err(TagError::InvalidNumber {
                    raw: raw.to_owned(),
                    kind: TagKind::Decimal,
                })
            );
        }
    }

    #[test]
    fn decimal_representation_boundaries_are_accepted() {
        for raw in [
            "0.0",
            "79228162514264337593543950335.0",
            "-79228162514264337593543950335.0",
            "0.0000000000000000000000000001",
        ] {
            assert!(normalize_tag(raw, TagKind::Decimal).is_ok());
        }
    }

    #[test]
    fn decimal_scale_above_twenty_eight_is_rejected() {
        let raw = "0.00000000000000000000000000001";
        assert_eq!(
            normalize_tag(raw, TagKind::Decimal),
            Err(TagError::InvalidNumber {
                raw: raw.to_owned(),
                kind: TagKind::Decimal,
            })
        );
    }

    #[test]
    fn decimal_scale_is_checked_after_trailing_zero_normalization() {
        assert_eq!(
            normalize_tag(
                "0.10000000000000000000000000000",
                TagKind::Decimal
            ),
            normalize_tag("0.1", TagKind::Decimal)
        );
    }

    #[test]
    fn decimal_ordering_handles_equal_and_same_scale_values() {
        let one_point_two =
            normalize_tag("1.2", TagKind::Decimal).unwrap();
        let equivalent =
            normalize_tag("1.20", TagKind::Decimal).unwrap();
        let one_point_three =
            normalize_tag("1.3", TagKind::Decimal).unwrap();

        assert_eq!(
            one_point_two.cmp(&equivalent),
            std::cmp::Ordering::Equal
        );
        assert!(one_point_two < one_point_three);
    }

    #[test]
    fn decimals_are_ordered_numerically_across_different_scales() {
        for (lesser, greater) in [
            ("1.99", "2.0"),
            ("-2.0", "-1.99"),
            ("-0.1", "0.0"),
            (
                "0.0000000000000000000000000001",
                "79228162514264337593543950335.0",
            ),
        ] {
            let lesser =
                normalize_tag(lesser, TagKind::Decimal).unwrap();
            let greater =
                normalize_tag(greater, TagKind::Decimal).unwrap();
            assert!(lesser < greater);
        }
    }

    #[test]
    fn leading_plus_is_rejected_for_integer_types() {
        for (raw, kind) in
            [("+1", TagKind::Unsigned), ("+1", TagKind::Signed)]
        {
            assert_eq!(
                normalize_tag(raw, kind),
                Err(TagError::InvalidNumber {
                    raw: raw.to_owned(),
                    kind,
                })
            );
        }
    }

    #[test]
    fn numeric_tags_reject_empty_or_whitespace_padded_text() {
        for (raw, kind) in [
            ("", TagKind::Unsigned),
            (" 1", TagKind::Unsigned),
            ("1 ", TagKind::Unsigned),
            ("", TagKind::Signed),
            (" 1", TagKind::Signed),
            ("1 ", TagKind::Signed),
            ("", TagKind::Decimal),
            (" 1.0", TagKind::Decimal),
            ("1.0 ", TagKind::Decimal),
        ] {
            assert_eq!(
                normalize_tag(raw, kind),
                Err(TagError::InvalidNumber {
                    raw: raw.to_owned(),
                    kind,
                })
            );
        }
    }

    #[test]
    fn negative_zero_normalizes_to_signed_zero() {
        assert_eq!(
            normalize_tag("-0", TagKind::Signed),
            Ok(TagValue::Signed(0))
        );
    }

    #[test]
    fn composed_and_decomposed_text_normalize_to_one_string() {
        // "é" as one code point vs. "e" + combining acute accent.
        assert_eq!(
            normalize_tag("café", TagKind::String),
            normalize_tag("cafe\u{301}", TagKind::String)
        );
    }

    #[test]
    fn text_must_be_non_empty_and_within_one_path_component() {
        for raw in ["", "a/b", "/"] {
            assert_eq!(
                normalize_tag(raw, TagKind::String),
                Err(TagError::InvalidText {
                    raw: raw.to_owned()
                })
            );
        }
        assert!(normalize_tag("a.b-c d", TagKind::String).is_ok());
    }

    #[test]
    fn text_case_is_preserved() {
        assert_ne!(
            normalize_tag("S01", TagKind::String),
            normalize_tag("s01", TagKind::String)
        );
    }

    #[test]
    fn equal_decimals_print_one_canonical_text() {
        for (raw, canonical) in [
            ("+0.2910", "0.291"),
            ("-0.0", "0"),
            ("10.", "10"),
            ("-.50", "-0.5"),
        ] {
            let value = normalize_tag(raw, TagKind::Decimal).unwrap();
            assert_eq!(value.to_string(), canonical);
        }
    }
}
