//! The declared tag schema: which tag names exist and how
//! each one is typed. The schema is the only way to build a
//! [`Tags`], so every tag set for one schema has exactly the same
//! names and the same value variant per name. Without it, one source could
//! carry `Unsigned(1)` and another `Str("1")` under the same name, and the
//! two would silently never match.

mod error;

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

use super::tags::{TagName, Tags};

pub use error::SchemaError;

/// The complete declaration of one named tag.
///
/// This enum is the single source of truth for both a tag's logical
/// kind and the filename spelling constraints needed to capture it. The
/// integer variants use `u64`/`i64` as their eventual runtime values; users
/// configure only the logical `unsigned` or `signed` kind, never a storage
/// width. Decimal values will use a bounded `i64` coefficient and normalized
/// decimal scale. `NonZeroUsize` makes zero-length constraints impossible to
/// express.
///
/// CP2 implementation remains deliberately incomplete: validate the lexical
/// constraints before normalization and derive the closed lexical description
/// that the future pattern compiler will consume. Keep regex and filename
/// parsing out of this module.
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
        /// spelling, or `None` for variable-length spelling. The optional
        /// leading `-` and required decimal point do not count. A present
        /// value must be at least two; the CP2 validation implementation must
        /// reject `digits = 1` because a decimal needs a numeral on each side
        /// of its point.
        digits: Option<NonZeroUsize>,
    },
    /// NFC-normalized UTF-8 text with no v1 lexical constraint.
    String,
}

/// Declared tag names and their complete specifications.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagSchema(BTreeMap<TagName, TagSpec>);

impl TagSchema {
    /// Build a schema from exactly one complete specification per tag name.
    ///
    /// Repeated declarations must be rejected rather than overwritten: a
    /// schema is the source of truth for both normalization and lexical
    /// constraints, so a last-declaration-wins policy would hide invalid
    /// configuration.
    ///
    /// # Errors
    ///
    /// Returns [`SchemaError::DuplicateDeclaration`] when a name is declared
    /// more than once.
    pub fn try_new<K: Into<TagName>>(
        declarations: impl IntoIterator<Item = (K, TagSpec)>,
    ) -> Result<Self, SchemaError> {
        let _ = declarations;
        todo!(
            "CP2: construct a TagSchema without overwriting duplicate declarations"
        )
    }

    /// Normalize raw `captures` (name, captured text) into a
    /// [`Tags`].
    ///
    /// # Errors
    ///
    /// Returns a [`SchemaError`] when a capture is undeclared or repeated,
    /// a declared tag is missing, a lexical constraint is violated, or a
    /// value does not normalize as its declared specification. The error names
    /// the tag.
    pub fn extract<K: Into<TagName>, V: AsRef<str>>(
        &self,
        captures: impl IntoIterator<Item = (K, V)>,
    ) -> Result<Tags, SchemaError> {
        let _ = captures;
        todo!(
            "CP2: validate TagSpec lexical constraints, normalize captures, and build Tags"
        )
    }

    /// Select the tags that match files across streams.
    ///
    /// # Errors
    ///
    /// Returns [`SchemaError::NoMatchTagNames`] for an empty selection and
    /// [`SchemaError::UndeclaredTag`] for a name not in the schema.
    pub fn match_tag_names<K: Into<TagName>>(
        &self,
        names: impl IntoIterator<Item = K>,
    ) -> Result<MatchTagNames, SchemaError> {
        let selected = names
            .into_iter()
            .map(Into::into)
            .map(|name: TagName| {
                if self.0.contains_key(&name) {
                    Ok(name)
                } else {
                    Err(SchemaError::UndeclaredTag { name })
                }
            })
            .collect::<Result<BTreeSet<_>, _>>()?;
        if selected.is_empty() {
            return Err(SchemaError::NoMatchTagNames);
        }
        Ok(MatchTagNames(selected))
    }
}

/// A non-empty set of tag names, all declared in one schema, that
/// identify a record across streams. Obtained from
/// [`TagSchema::match_tag_names`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchTagNames(BTreeSet<TagName>);

impl MatchTagNames {
    /// Iterate the selected names in sorted order.
    pub fn names(&self) -> impl Iterator<Item = &TagName> {
        self.0.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TagSpec::{String, Unsigned};

    fn schema() -> TagSchema {
        TagSchema::try_new([
            ("subject", String),
            ("session", Unsigned { digits: None }),
        ])
        .unwrap()
    }

    #[test]
    fn undeclared_capture_is_rejected() {
        assert_eq!(
            schema().extract([("run", "1")]),
            Err(SchemaError::UndeclaredTag { name: "run".into() })
        );
    }

    #[test]
    fn missing_declared_tag_is_rejected() {
        assert_eq!(
            schema().extract([("subject", "s01")]),
            Err(SchemaError::MissingTag {
                name: "session".into()
            })
        );
    }

    #[test]
    fn repeated_capture_is_rejected() {
        assert_eq!(
            schema().extract([
                ("subject", "s01"),
                ("subject", "s02"),
                ("session", "1")
            ]),
            Err(SchemaError::DuplicateCapture {
                name: "subject".into()
            })
        );
    }

    #[test]
    fn value_not_matching_declared_specification_names_the_tag() {
        let error = schema()
            .extract([("subject", "s01"), ("session", "one")])
            .unwrap_err();

        assert!(matches!(
            error,
            SchemaError::InvalidValue { ref name, .. }
                if *name == TagName::from("session")
        ));
    }

    #[test]
    fn match_tag_names_must_be_declared_and_non_empty() {
        assert_eq!(
            schema().match_tag_names(["run"]),
            Err(SchemaError::UndeclaredTag { name: "run".into() })
        );
        assert_eq!(
            schema().match_tag_names(Vec::<&str>::new()),
            Err(SchemaError::NoMatchTagNames)
        );
    }
}
