//! Configured names that later become path components.
//!
//! Tag, stream, table, group and collection names all end up inside HDF5
//! paths, file names or Parquet columns. One rule decides which text is safe
//! there, and every name type is built through it, so a value of any of them
//! is proof that it can be used as a single path component on every
//! supported platform.

mod error;

pub use error::NameError;

/// Declare a name type whose only constructor applies [`validate`].
///
/// The types stay distinct, so a stream name cannot be passed where a tag
/// name is expected, while the rule and its accessors exist once.
macro_rules! validated_name {
    ($(#[$documentation:meta])* $name:ident) => {
        $(#[$documentation])*
        #[derive(
            Debug, Clone, PartialEq, Eq, PartialOrd, Ord,
        )]
        pub struct $name(String);

        impl $name {
            /// Accept `name` when it is safe as one path component.
            ///
            /// # Errors
            ///
            /// Returns a [`NameError`](crate::name::NameError) when the
            /// name is empty, is too long, is a reserved device name, or
            /// contains anything but ASCII letters, digits, `_` and `-`.
            pub fn try_new(
                name: impl Into<String>,
            ) -> Result<Self, $crate::name::NameError> {
                $crate::name::validate(name.into()).map(Self)
            }

            /// Return the validated text.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(
                &self,
                formatter: &mut std::fmt::Formatter<'_>,
            ) -> std::fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    };
}

/// The most characters of a name.
///
/// File systems allow 255 bytes for the name of a file. The longest one made
/// from a name is that of a tag sidecar, `<table>.tags.parquet`. Names are
/// ASCII, so each character is one byte.
pub(crate) const LONGEST_NAME: usize = 242;

/// File names Windows reserves for devices, whatever their extension.
///
/// Writing `nul.parquet` on Windows discards the data, so such names are
/// refused on every platform to keep one configuration portable.
const RESERVED_DEVICE_NAMES: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4",
    "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3",
    "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Return `name` unchanged when it is safe as one path component.
///
/// Only ASCII letters, digits, `_` and `-` are allowed. A `.` is refused on
/// purpose: it would admit `.` and `..`, and a table named `x.tags` would
/// collide with the tag sidecar file of a table named `x`.
///
/// # Errors
///
/// Returns a [`NameError`] describing the first rule the text breaks.
pub(crate) fn validate(name: String) -> Result<String, NameError> {
    if name.is_empty() {
        return Err(NameError::Empty);
    }
    let unsafe_character = name.chars().find(|character| {
        !character.is_ascii_alphanumeric()
            && !matches!(character, '_' | '-')
    });
    if let Some(character) = unsafe_character {
        return Err(NameError::UnsafeCharacter { name, character });
    }
    if name.len() > LONGEST_NAME {
        return Err(NameError::TooLong {
            observed: name.len(),
            limit: LONGEST_NAME,
        });
    }
    if RESERVED_DEVICE_NAMES
        .iter()
        .any(|reserved| name.eq_ignore_ascii_case(reserved))
    {
        return Err(NameError::ReservedDeviceName { name });
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_digits_underscore_and_hyphen_are_accepted() {
        for name in ["features", "E1", "var_2", "run-3", "7"] {
            assert_eq!(
                validate(name.to_owned()),
                Ok(name.to_owned())
            );
        }
    }

    #[test]
    fn empty_name_is_rejected() {
        assert_eq!(validate(String::new()), Err(NameError::Empty));
    }

    #[test]
    fn names_unsafe_as_a_path_component_are_rejected() {
        for (name, character) in [
            ("..", '.'),
            ("a/b", '/'),
            ("a\\b", '\\'),
            ("a b", ' '),
            ("x.tags", '.'),
            ("a\0", '\0'),
            ("c:", ':'),
            ("é", 'é'),
        ] {
            assert_eq!(
                validate(name.to_owned()),
                Err(NameError::UnsafeCharacter {
                    name: name.to_owned(),
                    character,
                })
            );
        }
    }

    #[test]
    fn a_name_has_a_largest_length() {
        let longest = "n".repeat(LONGEST_NAME);

        assert_eq!(validate(longest.clone()), Ok(longest.clone()));
        assert_eq!(
            validate(longest + "n"),
            Err(NameError::TooLong {
                observed: 243,
                limit: 242,
            })
        );
    }

    #[test]
    fn windows_device_names_are_rejected_in_any_case() {
        assert_eq!(
            validate("NUL".to_owned()),
            Err(NameError::ReservedDeviceName {
                name: "NUL".to_owned()
            })
        );
    }
}
