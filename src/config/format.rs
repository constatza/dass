//! From the declared settings of a delimited text to its specification.

use dass_domain::accumulate::both;
use dass_domain::datatype::DataType;
use dass_domain::payload::{Column, Nullability, TableSchema};

use super::convert::{Checked, at, listed, problem};
use super::error::ConfigCause;
use super::raw::{RawColumn, RawDataType, RawDelimited};
use crate::adapter::{
    CommentPrefix, DelimitedOptions, DelimitedSpec, Delimiter,
    FileColumns, Header, Selection,
};

/// Convert the settings of comma-separated values at `key`.
pub(super) fn csv(
    key: &str,
    raw: RawDelimited,
) -> Checked<DelimitedSpec> {
    let delimiter = raw
        .delimiter
        .map_or(Ok(Delimiter::COMMA), |character| {
            declared_delimiter(key, character)
        });
    delimited(key, delimiter, raw)
}

/// Convert the settings of any other delimited text at `key`.
pub(super) fn txt(
    key: &str,
    raw: RawDelimited,
) -> Checked<DelimitedSpec> {
    let delimiter = match raw.delimiter {
        Some(character) => declared_delimiter(key, character),
        None => Err(problem(
            format!("{key}.delimiter"),
            ConfigCause::NoDelimiter,
        )),
    };
    delimited(key, delimiter, raw)
}

pub(super) fn data_type(raw: RawDataType) -> DataType {
    match raw {
        RawDataType::Bool => DataType::Bool,
        RawDataType::I8 => DataType::I8,
        RawDataType::I16 => DataType::I16,
        RawDataType::I32 => DataType::I32,
        RawDataType::I64 => DataType::I64,
        RawDataType::U8 => DataType::U8,
        RawDataType::U16 => DataType::U16,
        RawDataType::U32 => DataType::U32,
        RawDataType::U64 => DataType::U64,
        RawDataType::F32 => DataType::F32,
        RawDataType::F64 => DataType::F64,
        RawDataType::String => DataType::String,
    }
}

fn declared_delimiter(
    key: &str,
    character: char,
) -> Checked<Delimiter> {
    at(format!("{key}.delimiter"), Delimiter::try_new(character))
}

/// Convert everything but the delimiter, whose rule depends on the format.
fn delimited(
    key: &str,
    delimiter: Checked<Delimiter>,
    raw: RawDelimited,
) -> Checked<DelimitedSpec> {
    let comment = raw
        .comment
        .map(|character| {
            at(
                format!("{key}.comment"),
                CommentPrefix::try_new(character),
            )
        })
        .transpose();
    let columns = file_columns(key, &raw);
    let selection = match raw.select {
        None => Ok(Selection::All),
        Some(names) => {
            listed(&format!("{key}.select"), "column", names)
                .map(Selection::Named)
        }
    };
    let ((delimiter, comment), (columns, selection)) =
        both(both(delimiter, comment), both(columns, selection))?;
    at(
        key,
        DelimitedSpec::try_new(DelimitedOptions {
            delimiter,
            comment,
            columns,
            selection,
            null_tokens: raw.nulls,
        }),
    )
}

fn file_columns(
    key: &str,
    raw: &RawDelimited,
) -> Checked<FileColumns> {
    match (&raw.columns, &raw.every_column) {
        (Some(columns), None) => {
            let key = format!("{key}.columns");
            let columns: Vec<_> =
                columns.iter().map(column).collect();
            let columns = listed(&key, "column", columns)?;
            Ok(FileColumns::Declared {
                schema: at(key, TableSchema::try_new(columns))?,
                header: if raw.header {
                    Header::Present
                } else {
                    Header::Absent
                },
            })
        }
        (None, Some(every)) if raw.header => {
            Ok(FileColumns::Uniform {
                datatype: data_type(every.r#type),
                nullability: nullability(every.nullable),
            })
        }
        (None, Some(_)) => Err(problem(
            format!("{key}.header"),
            ConfigCause::HeaderRequired,
        )),
        (None, None) => Err(problem(
            key,
            ConfigCause::Columns { observed: "none" },
        )),
        (Some(_), Some(_)) => Err(problem(
            key,
            ConfigCause::Columns { observed: "both" },
        )),
    }
}

fn column(raw: &RawColumn) -> Column {
    Column {
        name: raw.name.clone(),
        datatype: data_type(raw.r#type),
        nullability: nullability(raw.nullable),
    }
}

fn nullability(nullable: bool) -> Nullability {
    if nullable {
        Nullability::Nullable
    } else {
        Nullability::Required
    }
}
