//! Settings that are one of a few names, or a table instead of a name.
//!
//! Serde can derive such types, but the message for a value of another kind,
//! such as a number, comes from the TOML library then, which does not know
//! the legal names. All of them are read by one visitor here, whose messages
//! always list what is legal.

use std::fmt;
use std::marker::PhantomData;

use serde::de::{Error, MapAccess, Unexpected, Visitor};

/// Declare how types are written: each variant with its name, and after `table`
/// a description of a legal table with the variant for it.
///
/// The names stand here only. A variant that has none is never constructed,
/// which the compiler reports.
macro_rules! choices {
    ($(
        $choice:ident {
            $($name:literal => $variant:ident),+ $(,)?
            $(; table $table:literal => $settings:ident)?
        }
    )+) => {$(
        impl $crate::config::choice::Choice for $choice {
            const NAMES: &'static [&'static str] = &[$($name),+];

            $(
                const TABLE: Option<&'static str> = Some($table);

                fn from_table<'de, A: serde::de::MapAccess<'de>>(
                    table: A,
                ) -> Result<Self, A::Error> {
                    serde::Deserialize::deserialize(
                        serde::de::value::MapAccessDeserializer::new(
                            table,
                        ),
                    )
                    .map(Self::$settings)
                }
            )?

            fn named(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl<'de> serde::Deserialize<'de> for $choice {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> Result<Self, D::Error> {
                deserializer.deserialize_any(
                    $crate::config::choice::ChoiceVisitor::<Self>::new(),
                )
            }
        }
    )+};
}

/// A type whose values are written as one of its names.
pub(super) trait Choice: Sized {
    /// All legal names.
    const NAMES: &'static [&'static str];

    /// What a table has to look like, if one is legal too.
    const TABLE: Option<&'static str> = None;

    /// Read the value from a table.
    ///
    /// # Errors
    ///
    /// Fails when no table is legal or when it has another content.
    fn from_table<'de, A: MapAccess<'de>>(
        _table: A,
    ) -> Result<Self, A::Error> {
        Err(A::Error::invalid_type(
            Unexpected::Map,
            &ChoiceVisitor::<Self>::new(),
        ))
    }

    /// Return the value with this name.
    fn named(name: &str) -> Option<Self>;
}

/// Decides by the kind of the value whether it is a name or a table.
///
/// The table is handed on as it is. If it were copied first, as Serde does
/// for untagged types, an error inside would lose its key.
pub(super) struct ChoiceVisitor<T>(PhantomData<T>);

impl<T> ChoiceVisitor<T> {
    pub(super) const fn new() -> Self {
        Self(PhantomData)
    }
}

impl<'de, T: Choice> Visitor<'de> for ChoiceVisitor<T> {
    type Value = T;

    fn expecting(
        &self,
        formatter: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        let legal: Vec<_> = T::NAMES
            .iter()
            .map(|name| format!("{name:?}"))
            .chain(T::TABLE.map(str::to_owned))
            .collect();
        match &legal[..] {
            [first @ .., last] if !first.is_empty() => {
                write!(formatter, "{} or {last}", first.join(", "))
            }
            all => formatter.write_str(&all.concat()),
        }
    }

    fn visit_str<E: Error>(self, name: &str) -> Result<T, E> {
        T::named(name).ok_or_else(|| {
            E::invalid_value(Unexpected::Str(name), &self)
        })
    }

    fn visit_map<A: MapAccess<'de>>(
        self,
        table: A,
    ) -> Result<T, A::Error> {
        T::from_table(table)
    }
}
