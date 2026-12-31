//! Failure type for text that does not have its declared form.

use std::fmt;

use dass_domain::datatype::DataType;
use dass_domain::diagnostic::Comparison;
use dass_domain::payload::DuplicateColumn;

use crate::adapter::{AdapterErrorCategory, Excerpt};
use crate::payload::TableError;

/// Why the content of a delimited text file cannot be loaded.
///
/// Lines are physical lines counted from one, as text editors show them. A
/// record that spans several lines is reported with its first one. Positions
/// in a record are counted from one too.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DelimitedError {
    /// The bytes are no UTF-8 text.
    #[error("line {line}: text is not valid UTF-8")]
    NotUtf8 {
        /// The line of the first invalid byte.
        line: u64,
    },
    /// Two byte-order marks start the text, as after joining files or
    /// adding the mark twice. The second one would become a part of the
    /// first field, where no editor shows it.
    #[error("line 1: text starts with more than one byte-order mark")]
    RepeatedByteOrderMark,
    /// The file has neither a header nor a record. A file that was cut off
    /// looks the same, so this never counts as a table without rows.
    #[error("file is empty or holds only comments")]
    Empty,
    /// A line between or after the records is empty. Skipping it could hide
    /// a missing value and shift every later row.
    #[error("line {line}: line is blank")]
    BlankLine {
        /// The empty line.
        line: u64,
    },
    /// A carriage return stands alone outside a quoted field. The parser
    /// would end the record there, although editors show one line.
    #[error(
        "line {line}: carriage return without a line feed; line ends must be LF or CRLF"
    )]
    LoneCarriageReturn {
        /// The line that contains it.
        line: u64,
    },
    /// A quoted field has no closing quote, or text follows it.
    #[error(
        "line {line}: quotes of field {position} are not closed directly before a delimiter or line end"
    )]
    Quoting {
        /// The first line of the record.
        line: u64,
        /// The place of the field in the record.
        position: usize,
    },
    /// The parser gave up for a reason that no other variant covers.
    #[error("line {line}: record cannot be parsed: {reason}")]
    Parser {
        /// The first line of the record.
        line: u64,
        /// The message of the parser.
        reason: String,
    },
    /// The header has more or fewer names than declared.
    #[error(
        "line {line}: header has {observed} names, expected {expected}"
    )]
    HeaderLength {
        /// The line of the header.
        line: u64,
        /// The number of declared columns.
        expected: usize,
        /// The number of names in the header.
        observed: usize,
    },
    /// The header has another name than declared at one position.
    #[error(
        "line {line}: header has {observed} at position {position}, expected {expected:?}"
    )]
    HeaderName {
        /// The line of the header.
        line: u64,
        /// The place of the name in the header.
        position: usize,
        /// The declared name.
        expected: String,
        /// The name in the file.
        observed: Excerpt,
    },
    /// The header, which supplies the names, repeats one.
    #[error("line {line}: header is unusable: {cause}")]
    RepeatedName {
        /// The line of the header.
        line: u64,
        /// The repeated name.
        cause: DuplicateColumn,
    },
    /// The header, which supplies the names, lacks a selected one.
    #[error(
        "line {line}: header does not contain selected column {name:?}"
    )]
    UnknownColumn {
        /// The line of the header.
        line: u64,
        /// The selected name.
        name: String,
    },
    /// A record has more or fewer fields than the file has columns.
    #[error(
        "line {line}: record has {observed} fields, expected {expected}"
    )]
    FieldCount {
        /// The first line of the record.
        line: u64,
        /// The number of columns.
        expected: usize,
        /// The number of fields.
        observed: usize,
    },
    /// A column that must be complete has no value.
    #[error("{cell} is a missing value, but the column requires {expected}", cell = .0, expected = .0.expected)]
    MissingValue(Cell),
    /// A text is no value of the column's type.
    #[error("{cell} is not a valid {expected}", cell = .0, expected = .0.expected)]
    InvalidValue(Cell),
    /// A number lies outside the range of the column's type.
    #[error("{cell} is outside the range of {expected}", cell = .0, expected = .0.expected)]
    OutOfRange(Cell),
    /// A text is longer than a column can hold.
    #[error(
        "line {line}, column {column:?}: text is longer than {limit} bytes"
    )]
    TextTooLong {
        /// The first line of the record.
        line: u64,
        /// The name of the column.
        column: String,
        /// The largest length.
        limit: usize,
    },
    /// The file has more rows than one table can hold.
    #[error("line {line}: file has more than {limit} rows")]
    TooManyRows {
        /// The first line of the first surplus record.
        line: u64,
        /// The largest number of rows.
        limit: usize,
    },
    /// The values do not make up the declared table.
    #[error(transparent)]
    Table(#[from] TableError),
}

/// One field of a file and what it was expected to hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    /// The first line of the record.
    pub line: u64,
    /// The name of the column.
    pub column: String,
    /// The declared type of the column.
    pub expected: DataType,
    /// The text of the field.
    pub observed: Excerpt,
}

impl DelimitedError {
    /// Return which kind of failure this is.
    #[must_use]
    pub fn category(&self) -> AdapterErrorCategory {
        match self {
            Self::NotUtf8 { .. }
            | Self::RepeatedByteOrderMark
            | Self::BlankLine { .. }
            | Self::LoneCarriageReturn { .. }
            | Self::Quoting { .. }
            | Self::Parser { .. }
            | Self::RepeatedName { .. }
            | Self::FieldCount { .. } => {
                AdapterErrorCategory::MalformedFile
            }
            Self::Empty
            | Self::UnknownColumn { .. }
            | Self::MissingValue(_) => {
                AdapterErrorCategory::MissingData
            }
            Self::HeaderLength { .. }
            | Self::HeaderName { .. }
            | Self::Table(_) => AdapterErrorCategory::ShapeMismatch,
            Self::InvalidValue(_) | Self::OutOfRange(_) => {
                AdapterErrorCategory::DatatypeMismatch
            }
            Self::TextTooLong { .. } | Self::TooManyRows { .. } => {
                AdapterErrorCategory::UnsupportedFeature
            }
        }
    }

    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotUtf8 { .. } => "text-not-utf8",
            Self::RepeatedByteOrderMark => {
                "text-repeated-byte-order-mark"
            }
            Self::Empty => "text-empty",
            Self::BlankLine { .. } => "text-blank-line",
            Self::LoneCarriageReturn { .. } => {
                "text-lone-carriage-return"
            }
            Self::Quoting { .. } => "text-quoting",
            Self::Parser { .. } => "text-parser",
            Self::HeaderLength { .. } => "text-header-length",
            Self::HeaderName { .. } => "text-header-name",
            Self::RepeatedName { .. } => "text-header-repeated-name",
            Self::UnknownColumn { .. } => "text-column-unknown",
            Self::FieldCount { .. } => "text-field-count",
            Self::MissingValue(_) => "text-value-missing",
            Self::InvalidValue(_) => "text-value-invalid",
            Self::OutOfRange(_) => "text-value-out-of-range",
            Self::TextTooLong { .. } => "text-value-too-long",
            Self::TooManyRows { .. } => "text-too-many-rows",
            Self::Table(cause) => cause.code(),
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::HeaderLength {
                expected, observed, ..
            }
            | Self::FieldCount {
                expected, observed, ..
            } => Some(Comparison::new(expected, observed)),
            Self::HeaderName {
                expected, observed, ..
            } => Some(Comparison::new(expected, observed.unquoted())),
            Self::MissingValue(cell)
            | Self::InvalidValue(cell)
            | Self::OutOfRange(cell) => Some(Comparison::new(
                cell.expected,
                cell.observed.unquoted(),
            )),
            Self::Table(cause) => cause.comparison(),
            Self::NotUtf8 { .. }
            | Self::RepeatedByteOrderMark
            | Self::Empty
            | Self::BlankLine { .. }
            | Self::LoneCarriageReturn { .. }
            | Self::Quoting { .. }
            | Self::Parser { .. }
            | Self::RepeatedName { .. }
            | Self::UnknownColumn { .. }
            | Self::TextTooLong { .. }
            | Self::TooManyRows { .. } => None,
        }
    }
}

/// Write the place and the text, but not the expected type.
impl fmt::Display for Cell {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "line {}, column {:?}: {}",
            self.line, self.column, self.observed
        )
    }
}
