//! The configuration file as it is written.
//!
//! These types only decide which keys exist and what kind of value each of
//! them takes. Every table rejects unknown keys, since a misspelled optional
//! key would otherwise be ignored. What a value means is decided when it is
//! converted, so nothing here is used outside the configuration module.
//!
//! Every type says what it expects, since a message would show the name of
//! the type otherwise.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;

use serde::de::{Error, IgnoredAny, Visitor};
use serde::{Deserialize, Deserializer};

/// A whole number, which may still be too small or too large.
///
/// Its own type exists for the message only. That of `i64` would be the name
/// of the type, which looks like a data type of the file.
#[derive(Debug, Clone, Copy)]
pub(super) struct RawNumber(pub(super) i64);

/// Only the version, which decides what the other keys mean.
#[derive(Debug, Deserialize)]
pub(super) struct RawVersion {
    pub(super) schema_version: RawNumber,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawConfiguration {
    /// Read beforehand as [`RawVersion`]; named here to be a known key.
    #[serde(rename = "schema_version")]
    _schema_version: IgnoredAny,
    pub(super) collection: RawCollection,
    #[serde(default)]
    pub(super) discovery: RawDiscovery,
    #[serde(default)]
    pub(super) batch: RawBatch,
    pub(super) order: RawOrder,
    #[serde(default)]
    pub(super) alignment: BTreeMap<String, Vec<String>>,
    pub(super) streams: BTreeMap<String, RawStream>,
}

#[derive(Debug, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "the table [collection] with `name`, `roots`, `output` and `match_tags`"
)]
pub(super) struct RawCollection {
    pub(super) name: String,
    pub(super) roots: Vec<PathBuf>,
    pub(super) output: PathBuf,
    pub(super) match_tags: Vec<String>,
    #[serde(default)]
    pub(super) source_check: RawSourceCheck,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) enum RawSourceCheck {
    None,
    #[default]
    Metadata,
    Hash,
}

#[derive(Debug, Default, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "a table such as { max_depth = 2, hidden = \"include\" }"
)]
pub(super) struct RawDiscovery {
    pub(super) max_depth: Option<RawNumber>,
    #[serde(default)]
    pub(super) hidden: RawHidden,
    #[serde(default)]
    pub(super) links: RawLinks,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) enum RawHidden {
    #[default]
    Skip,
    Include,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) enum RawLinks {
    #[default]
    Skip,
    Follow,
}

#[derive(Debug, Default, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "a table such as { max_files = 16 }"
)]
pub(super) struct RawBatch {
    pub(super) max_files: Option<RawNumber>,
    pub(super) max_bytes: Option<RawNumber>,
}

/// Exactly one of the two is required. An enum would say so as well, but its
/// message for two of them names neither.
#[derive(Debug, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "a table such as { tags = [{ tag = \"sample\" }] }"
)]
pub(super) struct RawOrder {
    pub(super) tags: Option<Vec<RawOrderField>>,
    pub(super) records: Option<Vec<BTreeMap<String, String>>>,
}

#[derive(Debug, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "a table such as { tag = \"sample\", direction = \"descending\" }"
)]
pub(super) struct RawOrderField {
    pub(super) tag: String,
    #[serde(default)]
    pub(super) direction: RawDirection,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) enum RawDirection {
    #[default]
    Ascending,
    Descending,
}

#[derive(Debug, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "a table such as [streams.features], with `include`, `pattern`, `tags`, `format`, `operation` and `output`"
)]
pub(super) struct RawStream {
    pub(super) include: Vec<String>,
    #[serde(default)]
    pub(super) exclude: Vec<String>,
    pub(super) pattern: String,
    pub(super) tags: BTreeMap<String, RawTag>,
    #[serde(default)]
    pub(super) join: RawJoin,
    pub(super) format: RawFormat,
    /// Required, but its absence deserves an explanation.
    pub(super) operation: Option<RawOperation>,
    pub(super) output: RawOutput,
    pub(super) datatype: Option<RawDataType>,
    #[serde(default)]
    pub(super) tag_output: RawTagOutput,
}

#[derive(Debug, Deserialize)]
#[serde(
    untagged,
    expecting = "expected a tag type such as \"unsigned\", or a table such as { type = \"unsigned\", digits = 3 }"
)]
pub(super) enum RawTag {
    Type(String),
    Constrained(RawConstrainedTag),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawConstrainedTag {
    pub(super) r#type: String,
    pub(super) digits: Option<RawNumber>,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) enum RawJoin {
    #[default]
    Exact,
    Inner,
    Left,
}

/// A format with settings is a table, and one without is a name.
#[derive(Debug)]
pub(super) enum RawFormat {
    Npy,
    Settings(RawFormatSettings),
}

/// Exactly one is required, see [`RawOrder`].
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawFormatSettings {
    pub(super) csv: Option<RawDelimited>,
    pub(super) txt: Option<RawDelimited>,
    pub(super) hdf5: Option<RawHdf5Source>,
}

#[derive(Debug, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "a table such as { dataset = \"/x\" }"
)]
pub(super) struct RawHdf5Source {
    pub(super) dataset: String,
}

#[derive(Debug, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "a table such as { header = true, every_column = { type = \"f64\" } }"
)]
pub(super) struct RawDelimited {
    pub(super) delimiter: Option<char>,
    pub(super) comment: Option<char>,
    pub(super) header: bool,
    pub(super) columns: Option<Vec<RawColumn>>,
    pub(super) every_column: Option<RawColumnType>,
    pub(super) select: Option<Vec<String>>,
    #[serde(default)]
    pub(super) nulls: BTreeSet<String>,
}

#[derive(Debug, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "a table such as { name = \"x\", type = \"f64\" }"
)]
pub(super) struct RawColumn {
    pub(super) name: String,
    pub(super) r#type: RawDataType,
    #[serde(default)]
    pub(super) nullable: bool,
}

#[derive(Debug, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "a table such as { type = \"f64\", nullable = true }"
)]
pub(super) struct RawColumnType {
    pub(super) r#type: RawDataType,
    #[serde(default)]
    pub(super) nullable: bool,
}

#[derive(Debug, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "a table such as { kind = \"concatenate\", axis = 0 }"
)]
pub(super) struct RawOperation {
    pub(super) kind: RawOperationKind,
    pub(super) axis: RawNumber,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum RawOperationKind {
    Concatenate,
    Stack,
}

/// Exactly one is required, see [`RawOrder`].
#[derive(Debug, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "a table such as { parquet = { table = \"x\" } } or { hdf5 = { dataset = \"/x\" } }"
)]
pub(super) struct RawOutput {
    pub(super) hdf5: Option<RawArrayOutput>,
    pub(super) parquet: Option<RawTableOutput>,
}

#[derive(Debug, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "a table such as { dataset = \"/x\" }"
)]
pub(super) struct RawArrayOutput {
    pub(super) dataset: String,
    pub(super) chunk_bytes: Option<RawNumber>,
    pub(super) chunk_shape: Option<Vec<RawNumber>>,
    #[serde(default)]
    pub(super) compression: RawCompression,
}

#[derive(Debug, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "a table such as { table = \"x\" }"
)]
pub(super) struct RawTableOutput {
    pub(super) table: String,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) enum RawCompression {
    #[default]
    None,
    Settings(RawCompressionSettings),
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawCompressionSettings {
    pub(super) deflate: RawNumber,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum RawDataType {
    Bool,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    String,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) enum RawTagOutput {
    #[default]
    Disabled,
    Companion,
}

choices! {
    RawSourceCheck {
        "none" => None,
        "metadata" => Metadata,
        "hash" => Hash,
    }
    RawHidden { "skip" => Skip, "include" => Include }
    RawLinks { "skip" => Skip, "follow" => Follow }
    RawDirection {
        "ascending" => Ascending,
        "descending" => Descending,
    }
    RawJoin {
        "exact" => Exact,
        "inner" => Inner,
        "left" => Left,
    }
    RawFormat {
        "npy" => Npy;
        table "a table with one of `csv`, `txt` and `hdf5`" => Settings
    }
    RawOperationKind {
        "concatenate" => Concatenate,
        "stack" => Stack,
    }
    RawCompression {
        "none" => None;
        table "a table such as { deflate = 4 }" => Settings
    }
    RawDataType {
        "bool" => Bool,
        "i8" => I8,
        "i16" => I16,
        "i32" => I32,
        "i64" => I64,
        "u8" => U8,
        "u16" => U16,
        "u32" => U32,
        "u64" => U64,
        "f32" => F32,
        "f64" => F64,
        "string" => String,
    }
    RawTagOutput { "disabled" => Disabled, "companion" => Companion }
}

struct NumberVisitor;

impl<'de> Deserialize<'de> for RawNumber {
    fn deserialize<D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Self, D::Error> {
        deserializer.deserialize_i64(NumberVisitor)
    }
}

impl Visitor<'_> for NumberVisitor {
    type Value = RawNumber;

    fn expecting(
        &self,
        formatter: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        formatter.write_str("a whole number")
    }

    fn visit_i64<E: Error>(
        self,
        number: i64,
    ) -> Result<RawNumber, E> {
        Ok(RawNumber(number))
    }
}
