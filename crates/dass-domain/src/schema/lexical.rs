//! What text a tag can occupy in a file name.
//!
//! A pattern compiler has to know where one captured tag ends and the next
//! begins. It decides that from the [`LexicalForm`] of each tag alone. The
//! form is derived from the declaration that also drives normalization, so
//! the text a pattern captures and the text a schema accepts cannot drift
//! apart.

use std::num::NonZeroUsize;

use super::super::tag::PATH_SEPARATOR;
use super::TagSpec;

/// ASCII digits.
const DIGITS: &str = "0123456789";

/// The characters of a signed integer.
const INTEGER: &str = "-0123456789";

/// The characters of a decimal number.
const DECIMAL: &str = "+-.0123456789";

/// The characters of a decimal number after its sign.
const FRACTION: &str = ".0123456789";

/// A set of characters that can be compared with another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharacterSet {
    /// Exactly the characters of this text. Empty text is the empty set.
    Listed(&'static str),
    /// Every character that can occur within one part of a path, which is
    /// all of them except `/`.
    PathComponent,
}

/// How much text one capture of a tag can span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extent {
    /// Exactly this many ASCII digits, besides a sign or decimal point.
    Digits(NonZeroUsize),
    /// Any length of at least one character.
    Variable,
}

/// The spelling of one tag, as far as it matters for finding its ends.
///
/// The optional characters show where two neighbouring captures could trade
/// text. With exactly one digit each, two adjacent decimals can split `1.1`
/// as `1` and `.1` or as `1.` and `1`, because `.` is optional at the end of
/// the first and at the start of the second. Two adjacent captures of which
/// at most one has variable extent have a unique boundary exactly when the
/// first one's [`optional_tail`](Self::optional_tail) does not overlap the
/// second one's [`optional_head`](Self::optional_head).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LexicalForm {
    alphabet: CharacterSet,
    extent: Extent,
    optional_head: CharacterSet,
    optional_tail: CharacterSet,
}

impl CharacterSet {
    /// Return whether `character` belongs to the set.
    #[must_use]
    pub fn contains(self, character: char) -> bool {
        match self {
            Self::Listed(characters) => {
                characters.contains(character)
            }
            Self::PathComponent => character != PATH_SEPARATOR,
        }
    }

    /// Return whether some character belongs to both sets.
    #[must_use]
    pub fn overlaps(self, other: Self) -> bool {
        match (self, other) {
            (Self::Listed(characters), set)
            | (set, Self::Listed(characters)) => characters
                .chars()
                .any(|character| set.contains(character)),
            (Self::PathComponent, Self::PathComponent) => true,
        }
    }
}

impl LexicalForm {
    /// Describe every spelling that `spec` accepts.
    pub(super) fn of(spec: &TagSpec) -> Self {
        let (digits, alphabet, optional_head, optional_tail) =
            match spec {
                TagSpec::Unsigned { digits: None } => {
                    (None, DIGITS, DIGITS, DIGITS)
                }
                TagSpec::Unsigned { digits } => {
                    (*digits, DIGITS, "", "")
                }
                TagSpec::Signed { digits: None } => {
                    (None, INTEGER, INTEGER, DIGITS)
                }
                TagSpec::Signed { digits } => {
                    (*digits, INTEGER, "-", "")
                }
                TagSpec::Decimal { digits: None } => {
                    (None, DECIMAL, DECIMAL, FRACTION)
                }
                TagSpec::Decimal { digits } => {
                    (*digits, DECIMAL, "+-.", ".")
                }
                TagSpec::String => {
                    return Self {
                        alphabet: CharacterSet::PathComponent,
                        extent: Extent::Variable,
                        optional_head: CharacterSet::PathComponent,
                        optional_tail: CharacterSet::PathComponent,
                    };
                }
            };
        Self {
            alphabet: CharacterSet::Listed(alphabet),
            extent: digits.map_or(Extent::Variable, Extent::Digits),
            optional_head: CharacterSet::Listed(optional_head),
            optional_tail: CharacterSet::Listed(optional_tail),
        }
    }

    /// Return every character that can occur in a capture.
    ///
    /// A literal that starts with a character outside this set is a safe end
    /// marker for the tag. `/` always is, since no tag spans two parts of a
    /// path.
    #[must_use]
    pub fn alphabet(&self) -> CharacterSet {
        self.alphabet
    }

    /// Return how much text a capture spans.
    #[must_use]
    pub fn extent(&self) -> Extent {
        self.extent
    }

    /// Return the characters that can be added before some valid capture
    /// and leave it valid.
    #[must_use]
    pub fn optional_head(&self) -> CharacterSet {
        self.optional_head
    }

    /// Return the characters that can be added after some valid capture and
    /// leave it valid.
    #[must_use]
    pub fn optional_tail(&self) -> CharacterSet {
        self.optional_tail
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{captured, schema};

    /// One character of every kind that some tag treats differently.
    const PROBES: &str = "1-+.a/";

    /// Long enough for each optional character beside one digit.
    const LONGEST: usize = 4;

    fn specs() -> Vec<TagSpec> {
        let mut specs = vec![TagSpec::String];
        for digits in [None, NonZeroUsize::new(1)] {
            specs.push(TagSpec::Unsigned { digits });
            specs.push(TagSpec::Signed { digits });
            specs.push(TagSpec::Decimal { digits });
        }
        specs
    }

    /// Every text of one to [`LONGEST`] probe characters.
    fn texts() -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        let mut longest = vec![String::new()];
        for _ in 0..LONGEST {
            longest = longest
                .iter()
                .flat_map(|text| {
                    PROBES
                        .chars()
                        .map(move |next| format!("{text}{next}"))
                })
                .collect();
            all.extend(longest.iter().cloned());
        }
        all
    }

    fn accepts(spec: &TagSpec, raw: &str) -> bool {
        schema(&[("tag", spec.clone())])
            .extract(captured(&[("tag", raw)]))
            .is_ok()
    }

    #[test]
    fn described_characters_are_those_that_extraction_accepts() {
        let texts = texts();
        for spec in specs() {
            let form = spec.lexical_form();
            let valid: Vec<_> = texts
                .iter()
                .filter(|text| accepts(&spec, text))
                .collect();
            for probe in PROBES.chars() {
                assert_eq!(
                    form.alphabet().contains(probe),
                    valid
                        .iter()
                        .any(|text| text.contains(probe)),
                    "{probe} in {spec:?}"
                );
                assert_eq!(
                    form.optional_head().contains(probe),
                    valid.iter().any(|text| {
                        accepts(&spec, &format!("{probe}{text}"))
                    }),
                    "{probe} before {spec:?}"
                );
                assert_eq!(
                    form.optional_tail().contains(probe),
                    valid.iter().any(|text| {
                        accepts(&spec, &format!("{text}{probe}"))
                    }),
                    "{probe} after {spec:?}"
                );
            }
        }
    }

    #[test]
    fn overlapping_optional_ends_are_exactly_the_ambiguous_pairs() {
        let texts = texts();
        let splits = |left: &TagSpec, right: &TagSpec, text: &str| {
            (1..text.len())
                .filter(|&middle| {
                    let (head, tail) = text.split_at(middle);
                    accepts(left, head) && accepts(right, tail)
                })
                .count()
        };

        for left in specs() {
            for right in specs() {
                let (first, second) =
                    (left.lexical_form(), right.lexical_form());
                if first.extent() == Extent::Variable
                    && second.extent() == Extent::Variable
                {
                    continue;
                }
                assert_eq!(
                    first
                        .optional_tail()
                        .overlaps(second.optional_head()),
                    texts.iter().any(|text| {
                        splits(&left, &right, text) > 1
                    }),
                    "{left:?} before {right:?}"
                );
            }
        }
    }

    #[test]
    fn extent_separates_fixed_numbers_from_variable_fields() {
        let two = NonZeroUsize::new(2).unwrap();
        let extent = |spec: TagSpec| spec.lexical_form().extent();

        assert_eq!(
            extent(TagSpec::Decimal { digits: Some(two) }),
            Extent::Digits(two)
        );
        assert_eq!(
            extent(TagSpec::Unsigned { digits: None }),
            Extent::Variable
        );
        assert_eq!(extent(TagSpec::String), Extent::Variable);
    }

    #[test]
    fn only_ascii_digits_are_digits() {
        let form = TagSpec::Unsigned { digits: None }.lexical_form();

        assert!(form.alphabet().contains('0'));
        assert!(!form.alphabet().contains('１'));
    }
}
