//! Reasons for not compiling a tag pattern.

use std::fmt;

use dass_domain::name::NameError;
use dass_domain::tags::TagName;

/// Why a tag pattern cannot be used with the tags declared for its stream.
///
/// A `character` is a position in the pattern text, counted from one. The
/// pattern itself is not repeated here, since whoever compiles it has it.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum PatternError {
    /// A backslash separates directories on one platform only, and no file
    /// would match on the others without any sign of why.
    #[error(
        "backslash at character {character}; write \"/\" between directories on every platform"
    )]
    Backslash {
        /// Where the backslash is.
        character: usize,
    },
    /// A field is opened and never closed.
    #[error(
        "\"{{\" at character {character} is never closed; write \"{{{{\" for the brace itself"
    )]
    UnclosedField {
        /// Where the field is opened.
        character: usize,
    },
    /// A brace closes a field that was never opened.
    #[error(
        "\"}}\" at character {character} closes no field; write \"}}}}\" for the brace itself"
    )]
    UnopenedField {
        /// Where the brace is.
        character: usize,
    },
    /// The text between two braces is no tag name.
    #[error("field at character {character}: {cause}")]
    InvalidFieldName {
        /// Where the field is opened.
        character: usize,
        /// The rule that the name breaks.
        cause: NameError,
    },
    /// One tag would be captured twice, perhaps with two values.
    #[error("field \"{field}\" occurs more than once")]
    RepeatedField {
        /// The repeated field.
        field: TagName,
    },
    /// Without a declaration the field has no type.
    #[error("field \"{field}\" is not a declared tag")]
    UndeclaredField {
        /// The field without a declaration.
        field: TagName,
    },
    /// Without a field the tag could never get a value.
    #[error("declared tag \"{tag}\" is not a field of the pattern")]
    UnusedDeclaration {
        /// The tag without a field.
        tag: TagName,
    },
    /// Some path could be split into tags in more than one way.
    #[error("ambiguous boundary at token {token}: {boundary}")]
    AmbiguousBoundary {
        /// Position of the token that does not mark a boundary, counted from
        /// one. Every field and every text between fields is one token.
        token: usize,
        /// The parts of the pattern that cannot be told apart.
        boundary: AmbiguousBoundary,
    },
    /// The matcher for the pattern would be unreasonably large.
    ///
    /// Only an absurd digit count or pattern length leads here.
    #[error("pattern is too complex to be compiled: {cause}")]
    TooComplex {
        /// The limit that was exceeded.
        cause: regex::Error,
    },
}

/// The place where a pattern does not say which field owns a character.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AmbiguousBoundary {
    /// Two fields without a literal between them both have any length, so
    /// `123` could be `1` and `23` or `12` and `3`.
    TwoVariableFields {
        /// The field further left.
        left: TagName,
        /// The field further right.
        right: TagName,
    },
    /// A sign, a decimal point or text can end one field or begin the next,
    /// so `1.1` could be `1` and `.1` or `1.` and `1`.
    SharedCharacter {
        /// The field that may end with the character.
        left: TagName,
        /// The field that may begin with it.
        right: TagName,
    },
    /// The literal after a field can also be part of the field, so it does
    /// not mark where the field ends.
    LiteralWithinField {
        /// The field that can contain the start of the literal.
        field: TagName,
        /// The literal.
        literal: String,
    },
}

impl PatternError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Backslash { .. } => "pattern-backslash",
            Self::UnclosedField { .. } => "pattern-field-unclosed",
            Self::UnopenedField { .. } => "pattern-field-unopened",
            Self::InvalidFieldName { .. } => {
                "pattern-field-name-invalid"
            }
            Self::RepeatedField { .. } => "pattern-field-repeated",
            Self::UndeclaredField { .. } => {
                "pattern-field-undeclared"
            }
            Self::UnusedDeclaration { .. } => "pattern-tag-unused",
            Self::AmbiguousBoundary { .. } => {
                "pattern-ambiguous-boundary"
            }
            Self::TooComplex { .. } => "pattern-too-complex",
        }
    }
}

impl fmt::Display for AmbiguousBoundary {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TwoVariableFields { left, right } => write!(
                formatter,
                "fields \"{left}\" and \"{right}\" both have variable \
                 length and no separator between them; declare the digits \
                 of one of them or separate them"
            ),
            Self::SharedCharacter { left, right } => write!(
                formatter,
                "a character between fields \"{left}\" and \"{right}\" \
                 could belong to either; separate them"
            ),
            Self::LiteralWithinField { field, literal } => write!(
                formatter,
                "text {literal:?} could also be part of field \"{field}\", \
                 so it does not mark the end of the field"
            ),
        }
    }
}
