//! The proof that a pattern splits every path in at most one way.
//!
//! The argument runs from left to right. Suppose the start of a run of
//! neighbouring fields is known.
//!
//! - **The end of the run is unique.** The last run ends where the trailing
//!   literal or the path ends. Any other run ends before a literal. Fields
//!   left of the variable one have a fixed number of digits, so they cannot
//!   reach beyond that literal. If neither the variable field nor any field
//!   after it can contain the first character of the literal, the run ends at
//!   the first such character. Without a variable field, the digits of the
//!   whole run are counted, and only the last field could still take the
//!   character.
//! - **The fields within the run are unique.** At most one has variable
//!   length. The others are found by counting digits from both ends, which
//!   leaves only signs and decimal points open. No two neighbours can trade
//!   such a character, because the optional tail of one never overlaps the
//!   optional head of the next.
//!
//! The literal after the run then fixes the start of the next run.

use dass_domain::schema::{Extent, LexicalForm};
use dass_domain::tags::TagName;

use super::token::{Token, Tokens};
use super::{AmbiguousBoundary, PatternError};

/// One field of the current run.
#[derive(Clone, Copy)]
struct Field<'a> {
    name: &'a TagName,
    form: LexicalForm,
}

impl Field<'_> {
    fn is_variable(&self) -> bool {
        match self.form.extent() {
            Extent::Variable => true,
            Extent::Digits(_) => false,
        }
    }
}

/// Require that `tokens` can split any text in at most one way.
///
/// # Errors
///
/// Returns [`PatternError::AmbiguousBoundary`] for the first token from the
/// left at which the proof fails. The rules are conservative: a pattern may
/// be refused although no text with two meanings exists.
pub(super) fn prove_unique(
    tokens: &Tokens,
) -> Result<(), PatternError> {
    let last_field = tokens
        .iter()
        .rposition(|token| matches!(token, Token::Field { .. }));
    let mut run: Vec<Field<'_>> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let doubt = match token {
            Token::Field { name, spec } => {
                let field = Field {
                    name,
                    form: spec.lexical_form(),
                };
                let doubt = between_fields(&run, field);
                run.push(field);
                doubt
            }
            Token::Literal(literal) => {
                let ended = std::mem::take(&mut run);
                // The end of the path marks the end of the last run.
                if Some(index) < last_field {
                    before_literal(&ended, literal)
                } else {
                    None
                }
            }
        };
        if let Some(boundary) = doubt {
            return Err(PatternError::AmbiguousBoundary {
                token: index.saturating_add(1),
                boundary,
            });
        }
    }
    Ok(())
}

/// Find out why `right` cannot directly follow the fields of `run`.
fn between_fields(
    run: &[Field<'_>],
    right: Field<'_>,
) -> Option<AmbiguousBoundary> {
    let variable = run
        .iter()
        .find(|field| field.is_variable());
    if let Some(left) = variable
        && right.is_variable()
    {
        return Some(AmbiguousBoundary::TwoVariableFields {
            left: left.name.clone(),
            right: right.name.clone(),
        });
    }
    let left = run.last()?;
    left.form
        .optional_tail()
        .overlaps(right.form.optional_head())
        .then(|| AmbiguousBoundary::SharedCharacter {
            left: left.name.clone(),
            right: right.name.clone(),
        })
}

/// Find out why `literal` does not mark the end of `run`.
fn before_literal(
    run: &[Field<'_>],
    literal: &str,
) -> Option<AmbiguousBoundary> {
    let first = literal.chars().next()?;
    let uncertain = run
        .iter()
        .position(Field::is_variable)
        .unwrap_or(run.len().saturating_sub(1));
    run.iter()
        .skip(uncertain)
        .find(|field| field.form.alphabet().contains(first))
        .map(|field| AmbiguousBoundary::LiteralWithinField {
            field: field.name.clone(),
            literal: literal.to_owned(),
        })
}
