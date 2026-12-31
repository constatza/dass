//! The declared form of a delimited text file.
//!
//! Nothing is guessed from a file: not the delimiter, not the column types,
//! and not whether the first line is a header. A guess could differ between
//! two files of one stream.

mod error;

use std::collections::{BTreeMap, BTreeSet};

use dass_domain::datatype::DataType;
use dass_domain::payload::{Column, Nullability, TableSchema};
use nonempty::NonEmpty;

pub use error::DelimitedSpecError;

/// The character that encloses a field which contains special characters.
pub(super) const QUOTE: char = '"';

/// The character between two fields of a record.
///
/// Only CSV has a usual one, [`Delimiter::COMMA`]. There is no default value,
/// so that a text file of another kind cannot be declared without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Delimiter(u8);

/// The character that marks a whole line as a comment.
///
/// It counts only as the first character of a line. Elsewhere it is data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommentPrefix(u8);

/// Whether the first record of a file holds the column names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Header {
    /// It does, and the names must be the declared ones in the same order.
    Present,
    /// It is a record like any other.
    Absent,
}

/// Which columns a file has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileColumns {
    /// Every column is declared with its own type.
    Declared {
        /// All columns of the file in their order there, including those
        /// that are not selected.
        schema: TableSchema,
        /// Whether the file repeats the names.
        header: Header,
    },
    /// The header of the file supplies the names, and all columns have one
    /// type. This suits files with many similar columns.
    ///
    /// The first record becomes the names whatever it contains, since
    /// numbers are legitimate names. A file without a header would lose its
    /// first row this way, so it needs [`Self::Declared`].
    Uniform {
        /// The type of every column.
        datatype: DataType,
        /// Whether values may be missing, in every column.
        nullability: Nullability,
    },
}

/// Which columns of a file are loaded, and in which order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Selection {
    /// All columns in the order of the file.
    #[default]
    All,
    /// Only the columns with these names, in this order.
    Named(NonEmpty<String>),
}

/// The parts of a [`DelimitedSpec`] before they are checked together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelimitedOptions {
    /// The character between two fields.
    pub delimiter: Delimiter,
    /// The character that starts a comment line, if there are comments.
    pub comment: Option<CommentPrefix>,
    /// The columns of the file.
    pub columns: FileColumns,
    /// The columns to load.
    pub selection: Selection,
    /// The texts that stand for a missing value besides the empty field.
    pub null_tokens: BTreeSet<String>,
}

/// A declaration of delimited text without contradictions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelimitedSpec(DelimitedOptions);

/// A column to load from one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SelectedColumn {
    /// The index of the column in each record of the file.
    pub(super) index: usize,
    /// The declaration of the column.
    pub(super) column: Column,
}

impl Delimiter {
    /// The usual delimiter of CSV.
    pub const COMMA: Self = Self(b',');

    /// Use `character` between fields.
    ///
    /// # Errors
    ///
    /// Returns [`DelimitedSpecError::UnusableCharacter`] for a quote, a line
    /// end or a character outside ASCII.
    pub fn try_new(
        character: char,
    ) -> Result<Self, DelimitedSpecError> {
        structural_byte(character).map(Self)
    }

    /// Return the character as a byte.
    #[must_use]
    pub fn byte(self) -> u8 {
        self.0
    }
}

impl CommentPrefix {
    /// Treat lines that start with `character` as comments.
    ///
    /// # Errors
    ///
    /// Returns [`DelimitedSpecError::UnusableCharacter`] for a quote, a line
    /// end or a character outside ASCII.
    pub fn try_new(
        character: char,
    ) -> Result<Self, DelimitedSpecError> {
        structural_byte(character).map(Self)
    }

    /// Return the character as a byte.
    #[must_use]
    pub fn byte(self) -> u8 {
        self.0
    }
}

impl FileColumns {
    /// Return whether the first record of a file holds the column names.
    #[must_use]
    pub fn header(&self) -> Header {
        match self {
            Self::Declared { header, .. } => *header,
            Self::Uniform { .. } => Header::Present,
        }
    }
}

impl DelimitedSpec {
    /// Check the parts of a declaration against each other.
    ///
    /// # Errors
    ///
    /// Returns [`DelimitedSpecError::AmbiguousCharacter`] when delimiter and
    /// comment prefix are equal, [`DelimitedSpecError::RepeatedColumn`] when
    /// a column is selected twice, and
    /// [`DelimitedSpecError::UnknownColumn`] when a selected column is not
    /// declared. If the header supplies the names, only a file can show
    /// whether a selected column exists.
    pub fn try_new(
        options: DelimitedOptions,
    ) -> Result<Self, DelimitedSpecError> {
        let delimiter = options.delimiter.byte();
        if options.comment.map(CommentPrefix::byte) == Some(delimiter)
        {
            return Err(DelimitedSpecError::AmbiguousCharacter {
                character: char::from(delimiter),
            });
        }
        if let Selection::Named(names) = &options.selection {
            let mut seen = BTreeSet::new();
            if let Some(name) = names
                .iter()
                .find(|name| !seen.insert(*name))
            {
                return Err(DelimitedSpecError::RepeatedColumn {
                    name: name.clone(),
                });
            }
        }
        let spec = Self(options);
        if let FileColumns::Declared { schema, .. } = spec.columns()
            && let Err(name) = spec.select(schema)
        {
            return Err(DelimitedSpecError::UnknownColumn { name });
        }
        Ok(spec)
    }

    /// Return the character between two fields.
    #[must_use]
    pub fn delimiter(&self) -> Delimiter {
        self.0.delimiter
    }

    /// Return the character that starts a comment line, if any.
    #[must_use]
    pub fn comment(&self) -> Option<CommentPrefix> {
        self.0.comment
    }

    /// Return the columns of the file.
    #[must_use]
    pub fn columns(&self) -> &FileColumns {
        &self.0.columns
    }

    /// Return the columns to load.
    #[must_use]
    pub fn selection(&self) -> &Selection {
        &self.0.selection
    }

    /// Return the declared texts that stand for a missing value.
    #[must_use]
    pub fn null_tokens(&self) -> &BTreeSet<String> {
        &self.0.null_tokens
    }

    /// Return whether `field` stands for a missing value.
    ///
    /// An empty field does so in every column, also in one of text.
    pub(super) fn is_missing(&self, field: &str) -> bool {
        field.is_empty() || self.0.null_tokens.contains(field)
    }

    /// Find the selected columns among all columns of a file.
    ///
    /// # Errors
    ///
    /// Returns the first selected name that the file does not have.
    pub(super) fn select(
        &self,
        file: &TableSchema,
    ) -> Result<NonEmpty<SelectedColumn>, String> {
        let places: BTreeMap<&str, (usize, &Column)> = file
            .columns()
            .iter()
            .enumerate()
            .map(|(index, column)| {
                (column.name.as_str(), (index, column))
            })
            .collect();
        let names = match &self.0.selection {
            Selection::All => file
                .columns()
                .clone()
                .map(|column| column.name),
            Selection::Named(names) => names.clone(),
        };
        names.try_map(|name| match places.get(name.as_str()) {
            Some(&(index, column)) => Ok(SelectedColumn {
                index,
                column: column.clone(),
            }),
            None => Err(name),
        })
    }
}

/// Return `character` as a byte if it can give structure to a text.
///
/// The parser works on bytes, and quotes and line ends already have a
/// meaning.
fn structural_byte(
    character: char,
) -> Result<u8, DelimitedSpecError> {
    u8::try_from(character)
        .ok()
        .filter(u8::is_ascii)
        .filter(|_| !matches!(character, QUOTE | '\n' | '\r'))
        .ok_or(DelimitedSpecError::UnusableCharacter { character })
}

#[cfg(test)]
mod tests {
    use nonempty::nonempty;

    use super::*;

    fn column(name: &str) -> Column {
        Column {
            name: name.to_owned(),
            datatype: DataType::F64,
            nullability: Nullability::Required,
        }
    }

    /// Comma-separated columns `a` and `b` with a header.
    fn options() -> DelimitedOptions {
        DelimitedOptions {
            delimiter: Delimiter::COMMA,
            comment: None,
            columns: FileColumns::Declared {
                schema: TableSchema::try_new(nonempty![
                    column("a"),
                    column("b")
                ])
                .unwrap(),
                header: Header::Present,
            },
            selection: Selection::All,
            null_tokens: BTreeSet::new(),
        }
    }

    fn named(first: &str, second: &str) -> Selection {
        Selection::Named(nonempty![
            first.to_owned(),
            second.to_owned()
        ])
    }

    #[test]
    fn structure_needs_one_unmistakable_ascii_character() {
        for character in ['"', '\n', '\r', '\u{e9}', '\u{2003}'] {
            let expected =
                DelimitedSpecError::UnusableCharacter { character };

            assert_eq!(
                Delimiter::try_new(character),
                Err(expected.clone())
            );
            assert_eq!(
                CommentPrefix::try_new(character),
                Err(expected)
            );
        }
        for character in [',', ';', '\t', ' ', '|'] {
            assert_eq!(
                Delimiter::try_new(character)
                    .map(|delimiter| char::from(delimiter.byte())),
                Ok(character)
            );
        }
    }

    #[test]
    fn delimiter_and_comment_prefix_must_differ() {
        let declare = |comment| {
            DelimitedSpec::try_new(DelimitedOptions {
                comment: Some(
                    CommentPrefix::try_new(comment).unwrap(),
                ),
                ..options()
            })
            .map(|_| ())
        };

        assert_eq!(
            declare(','),
            Err(DelimitedSpecError::AmbiguousCharacter {
                character: ','
            })
        );
        assert_eq!(declare('#'), Ok(()));
    }

    #[test]
    fn a_selection_names_declared_columns_once() {
        let declare = |selection| {
            DelimitedSpec::try_new(DelimitedOptions {
                selection,
                ..options()
            })
            .map(|_| ())
        };

        assert_eq!(declare(named("b", "a")), Ok(()));
        assert_eq!(
            declare(named("a", "c")),
            Err(DelimitedSpecError::UnknownColumn {
                name: "c".to_owned()
            })
        );
        assert_eq!(
            declare(named("a", "a")),
            Err(DelimitedSpecError::RepeatedColumn {
                name: "a".to_owned()
            })
        );
    }

    #[test]
    fn a_selection_from_a_header_is_open_until_a_file_is_read() {
        let spec = DelimitedSpec::try_new(DelimitedOptions {
            columns: FileColumns::Uniform {
                datatype: DataType::F64,
                nullability: Nullability::Required,
            },
            selection: named("b", "c"),
            ..options()
        })
        .unwrap();
        let file = |names: NonEmpty<&str>| {
            TableSchema::try_new(names.map(column)).unwrap()
        };

        assert_eq!(
            spec.select(&file(nonempty!["a", "b"])),
            Err("c".to_owned())
        );
        assert_eq!(
            spec.select(&file(nonempty!["c", "a", "b"])),
            Ok(nonempty![
                SelectedColumn {
                    index: 2,
                    column: column("b")
                },
                SelectedColumn {
                    index: 0,
                    column: column("c")
                },
            ])
        );
    }
}
