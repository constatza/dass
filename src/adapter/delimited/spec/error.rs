//! Failure type for declaring the form of delimited text.

use crate::adapter::AdapterErrorCategory;

/// Why a declaration of delimited text cannot be used for any file.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DelimitedSpecError {
    /// A delimiter or comment prefix cannot be told from the text itself.
    #[error(
        "{character:?} cannot be a delimiter or comment prefix; use one ASCII character other than a quote or a line end"
    )]
    UnusableCharacter {
        /// The declared character.
        character: char,
    },
    /// A line could be read as a comment and as a record.
    #[error(
        "{character:?} is declared both as delimiter and as comment prefix"
    )]
    AmbiguousCharacter {
        /// The character that is declared twice.
        character: char,
    },
    /// A column is selected that is not declared.
    #[error("selected column {name:?} is not declared")]
    UnknownColumn {
        /// The selected name.
        name: String,
    },
    /// A column is selected more than once.
    #[error("column {name:?} is selected more than once")]
    RepeatedColumn {
        /// The selected name.
        name: String,
    },
}

impl DelimitedSpecError {
    /// Return which kind of failure this is.
    #[must_use]
    pub fn category(&self) -> AdapterErrorCategory {
        AdapterErrorCategory::InvalidConfiguration
    }

    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnusableCharacter { .. } => {
                "format-character-unusable"
            }
            Self::AmbiguousCharacter { .. } => {
                "format-character-ambiguous"
            }
            Self::UnknownColumn { .. } => "format-column-unknown",
            Self::RepeatedColumn { .. } => "format-column-repeated",
        }
    }
}
