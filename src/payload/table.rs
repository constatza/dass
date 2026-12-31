//! Tables whose columns are known to match their declaration.

mod error;

use dass_domain::count::ElementCount;
use dass_domain::datatype::DataType;
use dass_domain::payload::{Nullability, TableSchema};
use polars::prelude::{
    DataFrame, DataType as FrameType, Field as FrameField,
    Schema as FrameSchema,
};

use super::widen;

pub use error::TableError;

/// A table that has exactly the columns of its schema.
///
/// The domain plans with a [`TableSchema`] while the values are in a
/// [`DataFrame`]. Comparing the two once, here, means that a writer cannot
/// store values under a wrong name or type.
#[derive(Debug, Clone)]
pub struct LoadedTable {
    schema: TableSchema,
    frame: DataFrame,
}

impl LoadedTable {
    /// Combine a table with the declaration it is meant to satisfy.
    ///
    /// # Errors
    ///
    /// Returns a [`TableError`] for the first column whose name, position or
    /// type differs, that is missing or surplus, or that lacks a value
    /// although the schema requires one in every row.
    pub fn try_new(
        schema: TableSchema,
        frame: DataFrame,
    ) -> Result<Self, TableError> {
        let expected = schema.columns();
        if expected.len() != frame.width() {
            return Err(TableError::ColumnCount {
                expected: expected.len(),
                observed: frame.width(),
            });
        }
        for (expected, observed) in
            expected.iter().zip(frame.columns())
        {
            if expected.name != observed.name().as_str() {
                return Err(TableError::ColumnName {
                    expected: expected.name.clone(),
                    observed: observed.name().to_string(),
                });
            }
            if frame_type(expected.datatype) != *observed.dtype() {
                return Err(TableError::ColumnType {
                    column: expected.name.clone(),
                    expected: expected.datatype,
                    observed: observed.dtype().to_string(),
                });
            }
            if expected.nullability == Nullability::Required
                && observed.null_count() > 0
            {
                return Err(TableError::MissingValues {
                    column: expected.name.clone(),
                    count: observed.null_count(),
                });
            }
        }
        Ok(Self { schema, frame })
    }

    /// Return the columns in storage order.
    #[must_use]
    pub fn schema(&self) -> &TableSchema {
        &self.schema
    }

    /// Return the number of rows.
    #[must_use]
    pub fn rows(&self) -> ElementCount {
        ElementCount::new(widen(self.frame.height()))
    }

    /// Return the values.
    #[must_use]
    pub fn frame(&self) -> &DataFrame {
        &self.frame
    }
}

/// Return the columns of `schema` as Polars describes them.
///
/// Polars has no required columns, so it does not hold whether one is.
pub(crate) fn frame_schema(schema: &TableSchema) -> FrameSchema {
    schema
        .columns()
        .iter()
        .map(|column| {
            FrameField::new(
                column.name.as_str().into(),
                frame_type(column.datatype),
            )
        })
        .collect()
}

/// Return the name and the type of each column of `frame`. A type that no
/// source has keeps the name that Polars gives it.
pub(crate) fn shown_columns(
    frame: &DataFrame,
) -> impl Iterator<Item = (String, String)> {
    frame.columns().iter().map(|column| {
        let known = DataType::ALL
            .into_iter()
            .find(|known| frame_type(*known) == *column.dtype());
        let datatype = known.map_or_else(
            || column.dtype().to_string(),
            |known| known.to_string(),
        );
        (column.name().to_string(), datatype)
    })
}

/// Return the Polars type that stores values of `datatype`.
fn frame_type(datatype: DataType) -> FrameType {
    match datatype {
        DataType::Bool => FrameType::Boolean,
        DataType::I8 => FrameType::Int8,
        DataType::I16 => FrameType::Int16,
        DataType::I32 => FrameType::Int32,
        DataType::I64 => FrameType::Int64,
        DataType::U8 => FrameType::UInt8,
        DataType::U16 => FrameType::UInt16,
        DataType::U32 => FrameType::UInt32,
        DataType::U64 => FrameType::UInt64,
        DataType::F32 => FrameType::Float32,
        DataType::F64 => FrameType::Float64,
        DataType::String => FrameType::String,
    }
}

#[cfg(test)]
mod tests {
    use dass_domain::payload::Column;
    use nonempty::nonempty;
    use polars::df;

    use super::*;

    fn column(
        name: &str,
        datatype: DataType,
        nullability: Nullability,
    ) -> Column {
        Column {
            name: name.to_owned(),
            datatype,
            nullability,
        }
    }

    /// `x: f64, note: string?`
    fn schema() -> TableSchema {
        TableSchema::try_new(nonempty![
            column("x", DataType::F64, Nullability::Required),
            column("note", DataType::String, Nullability::Nullable),
        ])
        .unwrap()
    }

    #[test]
    fn a_matching_table_keeps_schema_and_rows() {
        let frame =
            df!("x" => [1.0, 2.0], "note" => [Some("a"), None])
                .unwrap();

        let table = LoadedTable::try_new(schema(), frame).unwrap();

        assert_eq!(table.schema(), &schema());
        assert_eq!(table.rows(), ElementCount::new(2));
    }

    #[test]
    fn every_difference_from_the_schema_is_refused() {
        let note = [Some("a"), None];
        let refused = |frame: Result<DataFrame, _>| {
            let frame: DataFrame = frame.unwrap();
            LoadedTable::try_new(schema(), frame).unwrap_err()
        };

        assert_eq!(
            refused(df!("x" => [1.0, 2.0])),
            TableError::ColumnCount {
                expected: 2,
                observed: 1
            }
        );
        assert_eq!(
            refused(df!("note" => note, "x" => [1.0, 2.0])),
            TableError::ColumnName {
                expected: "x".to_owned(),
                observed: "note".to_owned(),
            }
        );
        assert_eq!(
            refused(df!("x" => [1_i64, 2], "note" => note)),
            TableError::ColumnType {
                column: "x".to_owned(),
                expected: DataType::F64,
                observed: "i64".to_owned(),
            }
        );
        assert_eq!(
            refused(df!("x" => [Some(1.0), None], "note" => note)),
            TableError::MissingValues {
                column: "x".to_owned(),
                count: 1
            }
        );
    }
}
