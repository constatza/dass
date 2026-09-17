//! Scalar file-parameter types and the normalization that turns a raw,
//! captured string (e.g. a substring pulled from a filename) into a typed,
//! comparable parameter value. Normalization is what lets `"01"` and `"1"`
//! be recognized as the same unsigned parameter value while still treating
//! them as distinct strings when the parameter is declared as text.

use super::diagnostic::{Diagnostic, DiagnosticCode};

/// The type configuration declares for one parameter extracted from a file
/// name or path. An unsigned/signed parameter is parsed as a number; a text
/// parameter is kept as-is. There is deliberately no `Float` variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclaredFileParameterType {
    Unsigned,
    Signed,
    Str,
}

/// One normalized value extracted for a named file parameter, ready to be
/// compared when deciding whether sources describe the same parameter set.
/// Distinct variants for unsigned/signed/text
/// mean `1u64` and `"1"` are never accidentally treated as equal.
///
/// This mixes fixed-size, `Copy` variants (`Unsigned`, `Signed`) with a
/// heap-allocated, non-`Copy` one (`Str`), so every value pays the size of
/// the largest variant. That's deliberate, not an oversight: identity
/// fields are per-file metadata, not bulk data, so the cost is negligible,
/// and the `Str` variant is unavoidable since some fields are genuinely
/// text. Full reasoning: `docs/decisions/0001-file-parameter-value-enum-layout.md`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileParameterValue {
    Unsigned(u64),
    Signed(i64),
    Str(String),
}

/// Normalize raw text extracted for one file parameter according to its
/// declared type.
///
/// `raw` is the untyped text captured from a filename or directory segment,
/// and `declared_type` is the configuration's interpretation rule. Returns a
/// typed [`FileParameterValue`] or a [`Diagnostic`] when the text cannot be
/// parsed as the declared numeric type. Text values are retained exactly.
///
/// There is no `DeclaredFileParameterType::Float`: floating-point-looking text is
/// deliberately never parsed as a number here, so `"0.1"`, `"0.10"`, and
/// `"1e-1"` fall through to `DeclaredFileParameterType::Str` and stay distinct on purpose —
/// float parsing would silently collapse values that a scientist may need
/// to tell apart (e.g. differently-rounded measurement labels).
pub fn normalize_file_parameter(
    raw: &str,
    declared_type: DeclaredFileParameterType,
) -> Result<FileParameterValue, Diagnostic> {
    match declared_type {
        DeclaredFileParameterType::Unsigned => {
            parse_numeric_parameter(
                raw,
                FileParameterValue::Unsigned,
                "unsigned integer",
            )
        }
        DeclaredFileParameterType::Signed => parse_numeric_parameter(
            raw,
            FileParameterValue::Signed,
            "signed integer",
        ),
        DeclaredFileParameterType::Str => {
            Ok(FileParameterValue::Str(raw.to_string()))
        }
    }
}

/// Parse one raw parameter value as a numeric type for normalization.
///
/// `ctor` selects the matching [`FileParameterValue`] variant after parsing;
/// `type_name` is included in the diagnostic when parsing fails.
fn parse_numeric_parameter<T>(
    raw: &str,
    ctor: fn(T) -> FileParameterValue,
    type_name: &str,
) -> Result<FileParameterValue, Diagnostic>
where
    T: std::str::FromStr,
{
    raw.parse::<T>()
        .map(ctor)
        .map_err(|_| Diagnostic {
            code: DiagnosticCode::NormalizationFailed,
            message: format!("{raw:?} is not a valid {type_name}"),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Note the inputs are "01"/"1", not "sample01"/"sample1":
    // `normalize_file_parameter`
    // operates on an already-extracted field value (what a Phase 2 pattern
    // match would capture from a filename), never the whole filename.

    #[test]
    fn zero_padded_and_bare_digits_normalize_to_same_unsigned_key() {
        // Numeric normalization strips leading zeros, so "01" and "1" must
        // match as the same identity when the field is declared numeric.
        assert_eq!(
            normalize_file_parameter(
                "01",
                DeclaredFileParameterType::Unsigned
            ),
            normalize_file_parameter(
                "1",
                DeclaredFileParameterType::Unsigned
            )
        );
    }

    #[test]
    fn zero_padded_and_bare_digits_stay_distinct_as_strings() {
        // Same two raw values, but declared as text this time — string
        // normalization must NOT strip the leading zero, so they stay distinct.
        assert_ne!(
            normalize_file_parameter(
                "01",
                DeclaredFileParameterType::Str
            ),
            normalize_file_parameter(
                "1",
                DeclaredFileParameterType::Str
            )
        );
    }

    #[test]
    fn signed_key_rejects_non_numeric_text() {
        // normalize() must report an error, never panic, on bad input.
        assert!(
            normalize_file_parameter(
                "abc",
                DeclaredFileParameterType::Signed
            )
            .is_err()
        );
    }

    #[test]
    fn floating_point_looking_value_is_treated_as_string() {
        // No DeclaredFileParameterType::Float exists, so these all stay distinct as strings
        // rather than being parsed and collapsed as equal floats.
        let a = normalize_file_parameter(
            "0.1",
            DeclaredFileParameterType::Str,
        )
        .unwrap();
        let b = normalize_file_parameter(
            "0.10",
            DeclaredFileParameterType::Str,
        )
        .unwrap();
        let c = normalize_file_parameter(
            "1e-1",
            DeclaredFileParameterType::Str,
        )
        .unwrap();
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_ne!(b, c);
    }
}
