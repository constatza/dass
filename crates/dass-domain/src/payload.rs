//! What one source contains, described without its values.
//!
//! A source is either an array or a table. The two are never converted into
//! each other, so each carries only the facts that make sense for it: an
//! array has a shape and one datatype, a table has typed columns and rows.

mod error;

use std::collections::BTreeSet;
use std::fmt;

use nonempty::NonEmpty;

use super::count::{ByteCount, ElementCount};
use super::datatype::DataType;
use super::shape::Shape;

pub use error::DuplicateColumn;

/// Whether a table column may contain missing values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nullability {
    /// Every row has a value.
    Required,
    /// Rows may have no value.
    Nullable,
}

/// The logical content of one source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Payload {
    /// A dense array with one element type.
    Array {
        /// The array dimensions.
        shape: Shape,
        /// The type of every element.
        datatype: DataType,
    },
    /// A table with typed columns.
    Table {
        /// The ordered column declarations.
        schema: TableSchema,
        /// The number of rows.
        rows: ElementCount,
    },
}

/// The two kinds of payload, without their details.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadKind {
    /// See [`Payload::Array`].
    Array,
    /// See [`Payload::Table`].
    Table,
}

/// One named, typed table column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    /// The column name exactly as the source spells it.
    pub name: String,
    /// The type of the column's values.
    pub datatype: DataType,
    /// Whether values may be missing.
    pub nullability: Nullability,
}

/// The ordered columns of a table, with distinct names.
///
/// Two tables can be collected together only when their schemas are equal,
/// including column order, because rows are appended without any mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableSchema(NonEmpty<Column>);

impl Payload {
    /// Return which kind of payload this is.
    #[must_use]
    pub fn kind(&self) -> PayloadKind {
        match self {
            Self::Array { .. } => PayloadKind::Array,
            Self::Table { .. } => PayloadKind::Table,
        }
    }

    /// Return the dimensions; a table is `[rows, columns]`.
    #[must_use]
    pub fn shape(&self) -> Shape {
        match self {
            Self::Array { shape, .. } => shape.clone(),
            Self::Table { schema, rows } => {
                // `usize` is at most 64 bits wide on every supported
                // platform, so the fallback value is never used.
                let columns =
                    u64::try_from(schema.0.len()).unwrap_or(u64::MAX);
                Shape::new(vec![rows.get(), columns])
            }
        }
    }
}

impl TableSchema {
    /// Declare the columns of a table in their storage order.
    ///
    /// # Errors
    ///
    /// Returns [`DuplicateColumn`] for the first repeated name, since a
    /// column could then not be addressed.
    pub fn try_new(
        columns: NonEmpty<Column>,
    ) -> Result<Self, DuplicateColumn> {
        let mut names = BTreeSet::new();
        for column in &columns {
            if !names.insert(column.name.as_str()) {
                return Err(DuplicateColumn {
                    name: column.name.clone(),
                });
            }
        }
        Ok(Self(columns))
    }

    /// Return the columns in storage order.
    #[must_use]
    pub fn columns(&self) -> &NonEmpty<Column> {
        &self.0
    }

    /// Return the size of one row, or [`None`] when a text column makes it
    /// depend on the values.
    pub(super) fn row_width(&self) -> Option<ByteCount> {
        self.0
            .iter()
            .map(|column| column.datatype.width())
            .collect::<Option<Vec<_>>>()
            .and_then(ByteCount::checked_sum)
    }
}

impl fmt::Display for PayloadKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Array => "array",
            Self::Table => "table",
        })
    }
}

/// Write the column as `name: type`, with `?` when it is nullable.
impl fmt::Display for Column {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mark = match self.nullability {
            Nullability::Required => "",
            Nullability::Nullable => "?",
        };
        write!(formatter, "{}: {}{mark}", self.name, self.datatype)
    }
}

/// Write the columns as `[id: u64, note: string?]`.
impl fmt::Display for TableSchema {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "[{}", self.0.head)?;
        for column in self.0.tail() {
            write!(formatter, ", {column}")?;
        }
        formatter.write_str("]")
    }
}

#[cfg(test)]
mod tests {
    use nonempty::nonempty;

    use super::*;

    fn column(name: &str, datatype: DataType) -> Column {
        Column {
            name: name.to_owned(),
            datatype,
            nullability: Nullability::Required,
        }
    }

    #[test]
    fn repeated_column_name_is_rejected() {
        assert_eq!(
            TableSchema::try_new(nonempty![
                column("x", DataType::F64),
                column("x", DataType::I64),
            ]),
            Err(DuplicateColumn {
                name: "x".to_owned()
            })
        );
    }

    #[test]
    fn table_shape_is_rows_by_columns() {
        let schema = TableSchema::try_new(nonempty![
            column("x", DataType::F64),
            column("y", DataType::I32),
        ])
        .unwrap();

        assert_eq!(schema.row_width(), Some(ByteCount::new(12)));
        assert_eq!(schema.to_string(), "[x: f64, y: i32]");
        assert_eq!(
            Payload::Table {
                schema,
                rows: ElementCount::new(7)
            }
            .shape(),
            Shape::new(vec![7, 2])
        );
    }
}
