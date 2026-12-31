//! The declared tag schema: which tag names exist and how
//! each one is typed. The schema is the only way to build a
//! [`Tags`], so every tag set for one schema has exactly the same
//! names and the same value variant per name. Without it, one source could
//! carry `Unsigned(1)` and another `Str("1")` under the same name, and the
//! two would silently never match.

mod error;
mod lexical;

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use nonempty::NonEmpty;

use super::accumulate::collect_all;
use super::match_tags::MatchTags;
use super::tag::{TagKind, TagValue, normalize_tag};
use super::tags::{TagName, Tags};

pub use error::SchemaError;
pub use lexical::{CharacterSet, Extent, LexicalForm};

/// The complete declaration of one named tag.
///
/// This enum is the single source of truth for both a tag's logical
/// kind and the filename spelling constraints needed to capture it. The
/// integer variants use `u64`/`i64` as their eventual runtime values; users
/// configure only the logical `unsigned` or `signed` kind, never a storage
/// width. Decimal values use `rust_decimal`'s exact 96-bit coefficient and
/// normalized scale from 0 through 28. `NonZeroUsize` makes zero-length
/// constraints impossible to express.
///
/// [`lexical_form`](Self::lexical_form) describes the spelling a pattern
/// compiler must capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagSpec {
    /// A non-negative integer, optionally spelled with exactly `digits` ASCII
    /// digits in a filename.
    Unsigned {
        /// Exact filename digit count, or `None` for a variable-length value.
        digits: Option<NonZeroUsize>,
    },
    /// A signed integer, optionally spelled with exactly `digits` ASCII
    /// digits after its optional leading `-` in a filename.
    Signed {
        /// Exact filename digit count, excluding an optional leading `-`.
        digits: Option<NonZeroUsize>,
    },
    /// An exact base-10 decimal with an optional fixed numeral count.
    Decimal {
        /// Exact count of ASCII numeral characters in the complete decimal
        /// spelling, or `None` for variable-length spelling. An optional sign
        /// and decimal point do not count. [`NonZeroUsize`] already enforces
        /// the minimum because fixed-point spelling requires at least one
        /// numeral overall.
        digits: Option<NonZeroUsize>,
    },
    /// NFC-normalized UTF-8 text of at least one character.
    ///
    /// Like every tag it lies within one part of a path, so it cannot
    /// contain `/`. That makes `/` a safe end marker after text, which
    /// otherwise could contain any delimiter.
    String,
}

/// Declared tag names and their complete specifications.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagSchema(BTreeMap<TagName, TagSpec>);

/// A non-empty set of tag names, with their kinds, that identify a record
/// across streams. Obtained from [`TagSchema::match_tag_names`].
///
/// The kind belongs here because two streams match only when they agree on
/// it: `1` read as a number never equals `1` read as text. Comparing the
/// selections of two schemas therefore detects streams that could never
/// match. Digit constraints are absent, since they describe one stream's
/// file names and not the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchTagNames(BTreeMap<TagName, TagKind>);

impl TagSpec {
    /// Return the scalar kind that values of this tag are normalized as.
    #[must_use]
    pub fn kind(&self) -> TagKind {
        match self {
            Self::Unsigned { .. } => TagKind::Unsigned,
            Self::Signed { .. } => TagKind::Signed,
            Self::Decimal { .. } => TagKind::Decimal,
            Self::String => TagKind::String,
        }
    }

    /// Return the spelling of this tag, for finding where a capture ends.
    #[must_use]
    pub fn lexical_form(&self) -> LexicalForm {
        LexicalForm::of(self)
    }

    /// Normalize `raw` and check it against the declared digit count.
    ///
    /// Normalization runs first, so text that is no number at all is
    /// reported as such and not as a wrong digit count.
    fn normalize(
        &self,
        name: &TagName,
        raw: &str,
    ) -> Result<TagValue, SchemaError> {
        let value = normalize_named(name, raw, self.kind())?;
        match self.lexical_form().extent() {
            Extent::Variable => Ok(value),
            Extent::Digits(expected) => {
                let observed = raw
                    .bytes()
                    .filter(u8::is_ascii_digit)
                    .count();
                if observed == expected.get() {
                    Ok(value)
                } else {
                    Err(SchemaError::DigitCount {
                        name: name.clone(),
                        raw: raw.to_owned(),
                        expected,
                        observed,
                    })
                }
            }
        }
    }
}

impl TagSchema {
    /// Build a schema from exactly one complete specification per tag name.
    ///
    /// Repeated declarations are rejected rather than overwritten: a
    /// schema is the source of truth for both normalization and lexical
    /// constraints, so a last-declaration-wins policy would hide invalid
    /// configuration.
    ///
    /// # Errors
    ///
    /// Returns [`SchemaError::DuplicateDeclaration`] when a name is declared
    /// more than once.
    pub fn try_new(
        declarations: impl IntoIterator<Item = (TagName, TagSpec)>,
    ) -> Result<Self, SchemaError> {
        let mut specs = BTreeMap::new();
        for (name, spec) in declarations {
            if specs.contains_key(&name) {
                return Err(SchemaError::DuplicateDeclaration {
                    name,
                });
            }
            specs.insert(name, spec);
        }
        Ok(Self(specs))
    }

    /// Iterate the declared names and specifications in name order.
    pub fn iter(&self) -> impl Iterator<Item = (&TagName, &TagSpec)> {
        self.0.iter()
    }

    /// Return the specification declared for `name`, if any.
    #[must_use]
    pub fn spec(&self, name: &TagName) -> Option<&TagSpec> {
        self.0.get(name)
    }

    /// Normalize raw `captures` (name, captured text) into a
    /// [`Tags`].
    ///
    /// # Errors
    ///
    /// Returns a [`SchemaError`] when a capture is undeclared or repeated,
    /// a declared tag is missing, a digit constraint is violated, or a value
    /// does not normalize as its declared specification. The error names the
    /// tag.
    pub fn extract<V: AsRef<str>>(
        &self,
        captures: impl IntoIterator<Item = (TagName, V)>,
    ) -> Result<Tags, SchemaError> {
        normalize_captures(&self.0, captures, |name, spec, raw| {
            spec.normalize(name, raw)
        })
    }

    /// Select the tags that match files across streams.
    ///
    /// # Errors
    ///
    /// Returns [`SchemaError::NoMatchTagNames`] for an empty selection and
    /// one [`SchemaError::UndeclaredTag`] per name not in the schema.
    pub fn match_tag_names<'a>(
        &self,
        names: impl IntoIterator<Item = &'a TagName>,
    ) -> Result<MatchTagNames, NonEmpty<SchemaError>> {
        let selected: BTreeMap<_, _> =
            collect_all(names.into_iter().map(|name| {
                match self.spec(name) {
                    Some(spec) => Ok((name.clone(), spec.kind())),
                    None => Err(SchemaError::UndeclaredTag {
                        name: name.clone(),
                    }),
                }
            }))?;
        if selected.is_empty() {
            return Err(NonEmpty::new(SchemaError::NoMatchTagNames));
        }
        Ok(MatchTagNames(selected))
    }
}

impl MatchTagNames {
    /// Iterate the selected names in sorted order.
    pub fn names(&self) -> impl Iterator<Item = &TagName> {
        self.0.keys()
    }

    /// Iterate the selected names and their kinds in sorted order.
    pub fn iter(&self) -> impl Iterator<Item = (&TagName, TagKind)> {
        self.0
            .iter()
            .map(|(name, kind)| (name, *kind))
    }

    /// Return whether `name` is one of the match tags.
    #[must_use]
    pub fn contains(&self, name: &TagName) -> bool {
        self.0.contains_key(name)
    }

    /// Normalize raw text for every match tag into one record's
    /// [`MatchTags`].
    ///
    /// This is how a record named outside a file name, such as in an
    /// explicit order, becomes comparable with records read from files.
    ///
    /// # Errors
    ///
    /// Returns a [`SchemaError`] when an entry is not a match tag, is
    /// repeated or missing, or does not normalize as its declared kind.
    pub fn normalize<V: AsRef<str>>(
        &self,
        entries: impl IntoIterator<Item = (TagName, V)>,
    ) -> Result<MatchTags, SchemaError> {
        normalize_captures(&self.0, entries, |name, kind, raw| {
            normalize_named(name, raw, *kind)
        })
        .map(MatchTags::from_validated)
    }
}

/// Normalize one raw text, naming the tag in the error.
fn normalize_named(
    name: &TagName,
    raw: &str,
    kind: TagKind,
) -> Result<TagValue, SchemaError> {
    normalize_tag(raw, kind).map_err(|cause| {
        SchemaError::InvalidValue {
            name: name.clone(),
            cause,
        }
    })
}

/// Turn `captures` into exactly one value per name in `declared`.
///
/// `normalize` interprets the text under the declaration found for its name.
fn normalize_captures<D, V: AsRef<str>>(
    declared: &BTreeMap<TagName, D>,
    captures: impl IntoIterator<Item = (TagName, V)>,
    normalize: impl Fn(
        &TagName,
        &D,
        &str,
    ) -> Result<TagValue, SchemaError>,
) -> Result<Tags, SchemaError> {
    let mut values = BTreeMap::new();
    for (name, raw) in captures {
        let Some(declaration) = declared.get(&name) else {
            return Err(SchemaError::UndeclaredTag { name });
        };
        if values.contains_key(&name) {
            return Err(SchemaError::DuplicateCapture { name });
        }
        let value = normalize(&name, declaration, raw.as_ref())?;
        values.insert(name, value);
    }
    match declared
        .keys()
        .find(|name| !values.contains_key(name))
    {
        Some(name) => {
            Err(SchemaError::MissingTag { name: name.clone() })
        }
        None => Ok(Tags::from_validated(values)),
    }
}

#[cfg(test)]
mod tests {
    use nonempty::nonempty;

    use super::*;
    use crate::test_support::{
        UNSIGNED, captured, name, schema as declare, tags,
    };
    use TagSpec::{Decimal, Signed, String, Unsigned};

    fn schema() -> TagSchema {
        declare(&[("subject", String), ("session", UNSIGNED)])
    }

    fn digits(count: usize) -> Option<NonZeroUsize> {
        NonZeroUsize::new(count)
    }

    #[test]
    fn repeated_declaration_is_rejected_not_overwritten() {
        assert_eq!(
            TagSchema::try_new([
                (name("run"), String),
                (name("run"), UNSIGNED),
            ]),
            Err(SchemaError::DuplicateDeclaration {
                name: name("run")
            })
        );
    }

    #[test]
    fn undeclared_capture_is_rejected() {
        assert_eq!(
            schema().extract(captured(&[("run", "1")])),
            Err(SchemaError::UndeclaredTag { name: name("run") })
        );
    }

    #[test]
    fn missing_declared_tag_is_rejected() {
        assert_eq!(
            schema().extract(captured(&[("subject", "s01")])),
            Err(SchemaError::MissingTag {
                name: name("session")
            })
        );
    }

    #[test]
    fn repeated_capture_is_rejected() {
        assert_eq!(
            schema().extract(captured(&[
                ("subject", "s01"),
                ("subject", "s02"),
                ("session", "1")
            ])),
            Err(SchemaError::DuplicateCapture {
                name: name("subject")
            })
        );
    }

    #[test]
    fn value_not_matching_declared_specification_names_the_tag() {
        let error = schema()
            .extract(captured(&[
                ("subject", "s01"),
                ("session", "one"),
            ]))
            .unwrap_err();

        assert_eq!(
            error.to_string(),
            "tag \"session\": \"one\" is not a valid unsigned tag"
        );
    }

    #[test]
    fn numeral_count_must_equal_the_declared_digits() {
        let schema =
            declare(&[("trial", Unsigned { digits: digits(2) })]);

        assert_eq!(
            schema.extract(captured(&[("trial", "007")])),
            Err(SchemaError::DigitCount {
                name: name("trial"),
                raw: "007".to_owned(),
                expected: NonZeroUsize::new(2).unwrap(),
                observed: 3,
            })
        );
        assert!(
            schema
                .extract(captured(&[("trial", "07")]))
                .is_ok()
        );
    }

    #[test]
    fn sign_and_decimal_point_do_not_count_as_digits() {
        for (spec, raw) in [
            (Signed { digits: digits(2) }, "-12"),
            (Signed { digits: digits(2) }, "12"),
            (Decimal { digits: digits(4) }, "+24.15"),
            (Decimal { digits: digits(4) }, "0.291"),
            (Decimal { digits: digits(1) }, ".5"),
            (Decimal { digits: digits(1) }, "1."),
            (Decimal { digits: digits(1) }, "1"),
        ] {
            assert!(
                declare(&[("value", spec)])
                    .extract(captured(&[("value", raw)]))
                    .is_ok(),
                "{raw}"
            );
        }
    }

    #[test]
    fn text_that_is_no_number_is_not_reported_as_a_digit_count() {
        let schema =
            declare(&[("trial", Unsigned { digits: digits(2) })]);

        assert!(matches!(
            schema.extract(captured(&[("trial", "x")])),
            Err(SchemaError::InvalidValue { .. })
        ));
    }

    #[test]
    fn unusable_text_names_the_tag_wherever_it_comes_from() {
        let schema = declare(&[("subject", String)]);
        let names = schema
            .match_tag_names([&name("subject")])
            .unwrap();

        let error = schema
            .extract(captured(&[("subject", "")]))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "tag \"subject\": text \"\" must have at least one character \
             and no '/'"
        );
        assert_eq!(error.code(), "tag-invalid-text");
        assert_eq!(
            names.normalize(captured(&[("subject", "")])),
            Err(error)
        );
    }

    #[test]
    fn match_tag_names_must_be_declared_and_non_empty() {
        let undeclared =
            |tag| SchemaError::UndeclaredTag { name: name(tag) };

        assert_eq!(
            schema().match_tag_names([
                &name("run"),
                &name("session"),
                &name("shard"),
            ]),
            Err(nonempty![undeclared("run"), undeclared("shard")])
        );
        assert_eq!(
            schema().match_tag_names([]),
            Err(nonempty![SchemaError::NoMatchTagNames])
        );
    }

    #[test]
    fn match_tags_from_text_equal_those_projected_from_a_file() {
        let names = schema()
            .match_tag_names([&name("session")])
            .unwrap();
        let from_file =
            tags(&schema(), &[("subject", "a"), ("session", "07")]);

        assert_eq!(
            names.normalize(captured(&[("session", "7")])),
            Ok(MatchTags::project(&from_file, &names))
        );
        assert!(matches!(
            names.normalize(captured(&[("subject", "a")])),
            Err(SchemaError::UndeclaredTag { .. })
        ));
    }
}
