//! From pattern text to literals and fields whose tags are all declared.

use std::collections::BTreeSet;
use std::iter::Peekable;

use dass_domain::schema::{TagSchema, TagSpec};
use dass_domain::tags::TagName;
use unicode_normalization::UnicodeNormalization;

use super::super::path_text::BACKSLASH;
use super::PatternError;

/// One part of a pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Token {
    /// Text that a path must contain as it is, in NFC and never empty.
    Literal(String),
    /// A tag and how it is spelled.
    Field {
        /// The tag to capture.
        name: TagName,
        /// Its declaration in the schema.
        spec: TagSpec,
    },
}

/// The parts of a pattern whose fields are exactly the declared tags.
///
/// Two literals are never adjacent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Tokens(Vec<Token>);

/// One part of the text, before fields are looked up in a schema.
enum Part {
    Literal(String),
    Field(TagName),
}

impl Tokens {
    /// Split `text` into tokens and look up every field in `schema`.
    ///
    /// # Errors
    ///
    /// Returns a [`PatternError`] when the text contains a backslash, a brace
    /// has no partner, a field has no valid name, or the fields are not
    /// exactly the tags of `schema`, each once.
    pub(super) fn try_new(
        text: &str,
        schema: &TagSchema,
    ) -> Result<Self, PatternError> {
        let mut seen = BTreeSet::new();
        let mut tokens = Vec::new();
        for part in split(text)? {
            tokens.push(match part {
                Part::Literal(literal) => Token::Literal(literal),
                Part::Field(name) => {
                    if !seen.insert(name.clone()) {
                        return Err(PatternError::RepeatedField {
                            field: name,
                        });
                    }
                    match schema.spec(&name) {
                        Some(spec) => Token::Field {
                            name,
                            spec: spec.clone(),
                        },
                        None => {
                            return Err(
                                PatternError::UndeclaredField {
                                    field: name,
                                },
                            );
                        }
                    }
                }
            });
        }
        match schema
            .iter()
            .find(|(name, _)| !seen.contains(*name))
        {
            Some((name, _)) => Err(PatternError::UnusedDeclaration {
                tag: name.clone(),
            }),
            None => Ok(Self(tokens)),
        }
    }

    /// Iterate the tokens from left to right.
    pub(super) fn iter(&self) -> std::slice::Iter<'_, Token> {
        self.0.iter()
    }
}

/// Split `text` at its fields, resolving doubled braces.
///
/// Literals are brought to NFC, because paths are compared in that form.
fn split(text: &str) -> Result<Vec<Part>, PatternError> {
    let mut parts = Vec::new();
    let mut literal = String::new();
    let mut characters = (1..).zip(text.chars()).peekable();
    while let Some((character, next)) = characters.next() {
        match next {
            BACKSLASH => {
                return Err(PatternError::Backslash { character });
            }
            '{' | '}' if follows(&mut characters, next) => {
                literal.push(next);
            }
            '{' => {
                let name = field_name(&mut characters).ok_or(
                    PatternError::UnclosedField { character },
                )?;
                let name =
                    TagName::try_new(name).map_err(|cause| {
                        PatternError::InvalidFieldName {
                            character,
                            cause,
                        }
                    })?;
                parts.extend(finished(&mut literal));
                parts.push(Part::Field(name));
            }
            '}' => {
                return Err(PatternError::UnopenedField {
                    character,
                });
            }
            _ => literal.push(next),
        }
    }
    parts.extend(finished(&mut literal));
    Ok(parts)
}

/// Consume the next character if it is `expected`, and say whether it was.
fn follows(
    characters: &mut Peekable<impl Iterator<Item = (usize, char)>>,
    expected: char,
) -> bool {
    characters
        .next_if(|(_, next)| *next == expected)
        .is_some()
}

/// Consume the rest of a field, up to and including its closing brace.
///
/// Returns [`None`] when another field is opened or the text ends first.
fn field_name(
    characters: &mut impl Iterator<Item = (usize, char)>,
) -> Option<String> {
    let mut name = String::new();
    for (_, next) in characters {
        match next {
            '}' => return Some(name),
            '{' => return None,
            _ => name.push(next),
        }
    }
    None
}

/// Take the literal collected so far, if there is one.
fn finished(literal: &mut String) -> Option<Part> {
    let text = std::mem::take(literal);
    (!text.is_empty()).then(|| Part::Literal(text.nfc().collect()))
}

#[cfg(test)]
mod tests {
    use dass_domain::name::NameError;

    use super::super::super::test_support::{UNSIGNED, schema, tag};
    use super::*;

    fn literal(text: &str) -> Token {
        Token::Literal(text.to_owned())
    }

    fn field(name: &str) -> Token {
        Token::Field {
            name: tag(name),
            spec: UNSIGNED,
        }
    }

    /// Tokenize with every name in `declared` as an unsigned tag.
    fn tokenize(
        text: &str,
        declared: &[&str],
    ) -> Result<Vec<Token>, PatternError> {
        let declared: Vec<_> = declared
            .iter()
            .map(|name| (*name, UNSIGNED))
            .collect();
        Tokens::try_new(text, &schema(&declared))
            .map(|tokens| tokens.0)
    }

    #[test]
    fn text_is_split_into_literals_and_fields() {
        assert_eq!(
            tokenize("run_{run}/{a}{b}.npy", &["a", "b", "run"]),
            Ok(vec![
                literal("run_"),
                field("run"),
                literal("/"),
                field("a"),
                field("b"),
                literal(".npy"),
            ])
        );
    }

    #[test]
    fn doubled_braces_are_literal_braces() {
        assert_eq!(
            tokenize("{{x}}{{{a}}}", &["a"]),
            Ok(vec![literal("{x}{"), field("a"), literal("}")])
        );
    }

    #[test]
    fn brace_without_partner_is_located() {
        for (text, character) in [("a{b", 2), ("{a{b}", 1), ("{", 1)]
        {
            assert_eq!(
                tokenize(text, &["a", "b"]),
                Err(PatternError::UnclosedField { character }),
                "{text}"
            );
        }
        assert_eq!(
            tokenize("é{a}}", &["a"]),
            Err(PatternError::UnopenedField { character: 5 })
        );
    }

    #[test]
    fn backslash_is_refused_on_every_platform() {
        let error = PatternError::Backslash { character: 4 };

        assert_eq!(
            tokenize("run\\{a}.csv", &["a"]),
            Err(error.clone())
        );
        assert_eq!(
            error.to_string(),
            "backslash at character 4; write \"/\" between directories \
             on every platform"
        );
    }

    #[test]
    fn field_needs_a_valid_name() {
        for (text, cause) in [
            ("x{}", NameError::Empty),
            (
                "x{a:03}",
                NameError::UnsafeCharacter {
                    name: "a:03".to_owned(),
                    character: ':',
                },
            ),
        ] {
            assert_eq!(
                tokenize(text, &["a"]),
                Err(PatternError::InvalidFieldName {
                    character: 2,
                    cause,
                })
            );
        }
    }

    #[test]
    fn fields_are_exactly_the_declared_tags() {
        assert_eq!(
            tokenize("{a}-{a}", &["a"]),
            Err(PatternError::RepeatedField { field: tag("a") })
        );
        assert_eq!(
            tokenize("{a}-{b}", &["a"]),
            Err(PatternError::UndeclaredField { field: tag("b") })
        );
        assert_eq!(
            tokenize("{a}", &["a", "b"]),
            Err(PatternError::UnusedDeclaration { tag: tag("b") })
        );
    }

    #[test]
    fn literals_are_composed() {
        assert_eq!(
            tokenize("e\u{301}-{a}", &["a"]),
            Ok(vec![literal("\u{e9}-"), field("a")])
        );
    }

    #[test]
    fn messages_show_how_to_write_a_brace() {
        assert_eq!(
            PatternError::UnclosedField { character: 2 }.to_string(),
            "\"{\" at character 2 is never closed; write \"{{\" for the \
             brace itself"
        );
        assert_eq!(
            PatternError::UnopenedField { character: 2 }.to_string(),
            "\"}\" at character 2 closes no field; write \"}}\" for the \
             brace itself"
        );
    }
}
