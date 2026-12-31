//! The parts that several documents have in common; pure.

use std::collections::BTreeMap;
use std::path::Path;

use dass_domain::operation::CollectionOperation;
use dass_domain::payload::{Nullability, Payload, TableSchema};
use dass_domain::shape::Shape;
use dass_domain::source_path::SourcePath;
use dass_domain::stability::Fingerprint;
use dass_domain::stream::StreamDef;
use dass_domain::tags::Tags;
use serde::{Deserialize, Deserializer, Serialize};

use super::error::PathNotUtf8;

/// A file or directory in a finding.
///
/// The text shows characters that are not valid UTF-8 as U+FFFD, because a
/// finding about such a name has to name it somehow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Location {
    /// The source root, or nothing for a path that is not below one. It is
    /// the root itself and not its position in a list, because a finding is
    /// read without the plan that has the list.
    #[serde(deserialize_with = "present")]
    pub root: Option<String>,
    /// The path, with `/` and relative to `root` where there is one.
    pub path: String,
}

/// The place of a source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceLocation {
    /// The position of its source root in the list of roots, starting with
    /// 0. Two roots can contain the same relative path.
    pub root: usize,
    /// The path below that root, with `/` on every platform.
    pub path: String,
}

/// How the sources of a stream are put together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Operation {
    /// The axis exists in each source and becomes longer.
    Concatenate {
        /// The axis.
        axis: usize,
    },
    /// Each source becomes one position of a new axis 0.
    Stack {},
}

/// A column of a table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnDocument {
    /// The name.
    pub name: String,
    /// The type of the values.
    pub datatype: String,
    /// Whether values may be missing.
    pub nullable: bool,
}

/// What a source contains.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum PayloadDocument {
    /// One array.
    Array {
        /// The length of each axis.
        shape: Vec<u64>,
        /// The type of the elements.
        datatype: String,
    },
    /// One table.
    Table {
        /// The number of rows.
        rows: u64,
        /// The columns in their order.
        columns: Vec<ColumnDocument>,
    },
}

/// The state of a source when the plan was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum FingerprintDocument {
    /// The state was not recorded.
    None {},
    /// What the file system says.
    Metadata {
        /// The size of the file in bytes.
        bytes: u64,
        /// The time of the last change in nanoseconds since the start of
        /// 1970 in UTC. It is a text, because most JSON readers would round
        /// such a large number.
        modified_ns: String,
    },
    /// What the file contains.
    #[serde(rename = "hash")]
    ContentHash {
        /// The number of bytes that were hashed.
        bytes: u64,
        /// The BLAKE3 digest in hexadecimal digits.
        blake3: String,
    },
}

impl Location {
    /// Name a path below a source root.
    #[must_use]
    pub fn of_source(path: &SourcePath) -> Self {
        let parts: Vec<_> = path
            .relative()
            .iter()
            .map(|part| part.to_string_lossy())
            .collect();
        Self {
            root: Some(shown(path.root().path())),
            path: parts.join("/"),
        }
    }

    /// Name any other path as it is.
    #[must_use]
    pub fn of_system(path: &Path) -> Self {
        Self {
            root: None,
            path: shown(path),
        }
    }
}

impl SourceLocation {
    pub(super) fn of(path: &SourcePath) -> Result<Self, PathNotUtf8> {
        let text =
            portable(path.relative()).ok_or_else(|| PathNotUtf8 {
                path: path.relative().to_owned(),
            })?;
        Ok(Self {
            root: path.root().id().index(),
            path: text,
        })
    }
}

impl From<CollectionOperation> for Operation {
    fn from(operation: CollectionOperation) -> Self {
        match operation {
            CollectionOperation::Concatenate { axis } => {
                Self::Concatenate { axis: axis.index() }
            }
            CollectionOperation::Stack => Self::Stack {},
        }
    }
}

impl From<&Payload> for PayloadDocument {
    fn from(payload: &Payload) -> Self {
        match payload {
            Payload::Array { shape, datatype } => Self::Array {
                shape: dimensions(shape),
                datatype: datatype.to_string(),
            },
            Payload::Table { schema, rows } => Self::Table {
                rows: rows.get(),
                columns: columns(schema),
            },
        }
    }
}

impl From<&Fingerprint> for FingerprintDocument {
    fn from(fingerprint: &Fingerprint) -> Self {
        match fingerprint {
            Fingerprint::Unchecked => Self::None {},
            Fingerprint::Metadata { length, modified } => {
                Self::Metadata {
                    bytes: length.get(),
                    modified_ns: modified
                        .unix_nanoseconds()
                        .to_string(),
                }
            }
            Fingerprint::ContentHash { length, digest } => {
                Self::ContentHash {
                    bytes: length.get(),
                    blake3: digest.to_string(),
                }
            }
        }
    }
}

/// Read an entry that can be `null` but not missing.
///
/// Serde would take a missing one for `null`. A document always has all
/// entries, so one that lacks any was damaged or made by something else.
pub(super) fn present<'de, D, T>(
    deserializer: D,
) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(deserializer)
}

/// Write the values of all tags under their names.
///
/// All of them are texts, whole numbers too. Many programs read a JSON
/// number as a float of 64 bits, which is exact only up to 2^53, and then
/// two time stamps with milliseconds could become the same record.
pub(super) fn tag_texts(tags: &Tags) -> BTreeMap<String, String> {
    tags.iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

/// Write the kinds of the declared tags under their names. They tell a
/// number from a string that looks like it.
pub(super) fn tag_kinds(
    definition: &StreamDef,
) -> BTreeMap<String, String> {
    definition
        .schema
        .iter()
        .map(|(name, spec)| {
            (name.to_string(), spec.kind().to_string())
        })
        .collect()
}

/// Show a path. U+FFFD stands for what is not valid UTF-8.
pub(super) fn shown(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Write a path below a source root with `/` on every platform, so that the
/// same files give the same text.
///
/// Returns [`None`] when the path is not valid UTF-8.
pub(crate) fn portable(path: &Path) -> Option<String> {
    path.iter()
        .map(|part| part.to_str())
        .collect::<Option<Vec<_>>>()
        .map(|parts| parts.join("/"))
}

pub(super) fn dimensions(shape: &Shape) -> Vec<u64> {
    shape.dimensions().to_vec()
}

pub(super) fn columns(schema: &TableSchema) -> Vec<ColumnDocument> {
    schema
        .columns()
        .iter()
        .map(|column| ColumnDocument {
            name: column.name.clone(),
            datatype: column.datatype.to_string(),
            nullable: match column.nullability {
                Nullability::Required => false,
                Nullability::Nullable => true,
            },
        })
        .collect()
}
