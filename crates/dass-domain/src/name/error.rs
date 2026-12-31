//! Failure type for validating a configured name.

use super::super::diagnostic::Comparison;

/// Why a text cannot be used as a name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    /// The name has no characters.
    #[error("a name must not be empty")]
    Empty,
    /// The name contains a character that is unsafe in a path component.
    #[error(
        "name {name:?} contains {character:?}; use ASCII letters, digits, '_' and '-'"
    )]
    UnsafeCharacter {
        /// The rejected name.
        name: String,
        /// The first offending character.
        character: char,
    },
    /// A file with the name could not be created.
    #[error(
        "name has {observed} characters; use at most {limit}, so that file names made from it are legal"
    )]
    TooLong {
        /// The number of characters.
        observed: usize,
        /// The largest legal number.
        limit: usize,
    },
    /// The name denotes a device on Windows, not a file.
    #[error("name {name:?} is a reserved device name on Windows")]
    ReservedDeviceName {
        /// The rejected name.
        name: String,
    },
}

impl NameError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Empty => "name-empty",
            Self::UnsafeCharacter { .. } => "name-unsafe-character",
            Self::TooLong { .. } => "name-too-long",
            Self::ReservedDeviceName { .. } => "name-reserved",
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::TooLong { observed, limit } => {
                Some(Comparison::at_most(
                    format_args!("{limit} characters"),
                    format_args!("{observed} characters"),
                ))
            }
            Self::Empty
            | Self::UnsafeCharacter { .. }
            | Self::ReservedDeviceName { .. } => None,
        }
    }
}
