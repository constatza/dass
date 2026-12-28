//! Failure type for validating a configured name.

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
    /// The name denotes a device on Windows, not a file.
    #[error("name {name:?} is a reserved device name on Windows")]
    ReservedDeviceName {
        /// The rejected name.
        name: String,
    },
}
