//! Scalar tag types and the normalization that turns a raw,
//! captured string (e.g. a substring pulled from a filename) into a typed,
//! comparable tag value. Normalization is what lets `"01"` and `"1"`
//! be recognized as the same unsigned tag value while still treating
//! them as distinct strings when the tag is declared as text.

mod error;

use unicode_normalization::UnicodeNormalization;

pub use error::TagError;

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
/// `coefficient * 10^-scale` is the represented value. Construction and
/// numeric ordering are deliberately left for CP1: `scale` must be at most
/// 18 and trailing decimal zeroes must be removed, so `0.291` and `0.2910`
/// are equal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecimalValue {
    coefficient: i64,
    scale: u8,
}

impl PartialOrd for DecimalValue {
    fn partial_cmp(
        &self,
        other: &Self,
    ) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for DecimalValue {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let _ = (self, other);
        todo!(
            "CP1: compare bounded decimal coefficients at a common scale"
        )
    }
}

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
/// text. Full reasoning: `docs/decisions/0001-tag-value-enum-layout.md`.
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

/// Normalize raw text extracted for one tag according to its
/// scalar kind.
///
/// `raw` is the untyped text captured from a filename or directory segment,
/// and `kind` is the schema's scalar interpretation. Numeric
/// types accept ASCII digits with an optional leading `-` (signed only);
/// a leading `+` is rejected because it would make `"+1"` and `"1"`
/// collide. Leading zeros are dropped, so `"01"` equals `"1"`. Text values
/// are compared after Unicode NFC normalization, so the same name typed
/// with composed or decomposed characters (macOS vs. Linux filenames)
/// yields one tag value; case is preserved.
///
/// # Errors
///
/// Returns [`TagError::InvalidNumber`] when numeric text cannot
/// be parsed as the requested scalar kind.
///
/// There is no `TagKind::Float`: floating-point-looking
/// text is deliberately never parsed as a number here, so `"0.1"`, `"0.10"`,
/// and `"1e-1"` fall through to `TagKind::String` and stay
/// distinct on purpose.
pub fn normalize_tag(
    raw: &str,
    kind: TagKind,
) -> Result<TagValue, TagError> {
    match kind {
        TagKind::Unsigned => {
            parse_numeric_tag(raw, kind, TagValue::Unsigned)
        }
        TagKind::Signed => {
            parse_numeric_tag(raw, kind, TagValue::Signed)
        }
        TagKind::Decimal => {
            todo!(
                "CP1: parse a bounded exact decimal into DecimalValue"
            )
        }
        TagKind::String => Ok(TagValue::Str(raw.nfc().collect())),
    }
}

/// Parse one raw tag as a numeric type, rejecting a leading `+`.
///
/// `ctor` selects the matching [`TagValue`] variant after
/// parsing; `kind` is reported in the error on failure.
fn parse_numeric_tag<T: std::str::FromStr>(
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
    // operates on an already-extracted tag value (what a Phase 2 pattern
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
        // normalize() must report an error, never panic, on bad input.
        assert!(normalize_tag("abc", TagKind::Signed).is_err());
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
    fn leading_plus_is_rejected_for_numeric_types() {
        for kind in [TagKind::Unsigned, TagKind::Signed] {
            assert_eq!(
                normalize_tag("+1", kind),
                Err(TagError::InvalidNumber {
                    raw: "+1".to_owned(),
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
    fn text_case_is_preserved() {
        assert_ne!(
            normalize_tag("S01", TagKind::String),
            normalize_tag("s01", TagKind::String)
        );
    }
}
