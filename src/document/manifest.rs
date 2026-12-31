//! The list of all sources with their places as a document; pure.

use std::collections::BTreeMap;

use dass_domain::destination::Placement;
use dass_domain::plan::{PlannedStream, ValidatedPlan};
use serde::{Deserialize, Serialize};

use super::error::{DocumentError, PathNotUtf8};
use super::parts::{
    FingerprintDocument, PayloadDocument, SourceLocation, tag_kinds,
};
use super::plan::root_names;
use super::{SCHEMA_VERSION, from_json, to_json};

/// Every source of a collection and where its values go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestDocument {
    /// The version of this document, always [`SCHEMA_VERSION`].
    pub schema_version: u64,
    /// The name of the collection.
    pub collection: String,
    /// The source roots in their configured order. Characters that are not
    /// valid UTF-8 are shown as U+FFFD; sources refer to a root by its
    /// position.
    pub roots: Vec<String>,
    /// For each stream, its declared tags with the kind of their values. The
    /// decimal 0.5 and the string `0.5` differ only there.
    pub tag_kinds: BTreeMap<String, BTreeMap<String, String>>,
    /// The sources by the name of their stream, then in the order of the
    /// output.
    pub sources: Vec<ManifestEntry>,
}

/// One source, what is known about it, and where its values go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestEntry {
    /// The stream of the source.
    pub stream: String,
    /// The file.
    pub source: SourceLocation,
    /// All tags of the file.
    pub tags: BTreeMap<String, SourceTag>,
    /// What the file contains.
    pub content: PayloadDocument,
    /// The state of the file when the plan was made.
    pub fingerprint: FingerprintDocument,
    /// The path of the dataset or the name of the table with the values.
    pub output: String,
    /// The position of the record in the order of the output.
    pub record: usize,
    /// The axis of the output along which the sources follow each other.
    pub axis: usize,
    /// The first position that the source fills.
    pub start: u64,
    /// The position after the last one.
    pub end: u64,
}

/// One tag of a source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceTag {
    /// The text in the path, such as `017`.
    pub raw: String,
    /// The normalized value that matches the source to others, such as `17`.
    /// Its kind is in [`ManifestDocument::tag_kinds`].
    pub value: String,
}

impl ManifestDocument {
    /// List the sources of `plan`.
    ///
    /// # Errors
    ///
    /// Returns [`PathNotUtf8`] for a source whose path is no text.
    pub fn of(plan: &ValidatedPlan) -> Result<Self, PathNotUtf8> {
        Ok(Self {
            schema_version: SCHEMA_VERSION,
            collection: plan.collection().to_string(),
            roots: root_names(plan),
            tag_kinds: plan
                .streams()
                .iter()
                .map(|definition| {
                    (
                        definition.name.to_string(),
                        tag_kinds(definition),
                    )
                })
                .collect(),
            sources: plan
                .planned()
                .iter()
                .flat_map(|stream| {
                    stream
                        .placements()
                        .map(move |placement| {
                            ManifestEntry::of(stream, placement)
                        })
                })
                .collect::<Result<_, _>>()?,
        })
    }

    /// Render the document. Equal documents give equal texts.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::Unwritable`] when the JSON library fails.
    pub fn to_json(&self) -> Result<String, DocumentError> {
        to_json(self)
    }

    /// Read a document again.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::SchemaVersion`] for another version, and
    /// [`DocumentError::Malformed`] when an entry is missing, unknown or
    /// wrong.
    pub fn from_json(text: &str) -> Result<Self, DocumentError> {
        from_json(text, SCHEMA_VERSION)
    }
}

impl ManifestEntry {
    fn of(
        stream: &PlannedStream,
        placement: &Placement,
    ) -> Result<Self, PathNotUtf8> {
        let source = placement.source();
        let range = placement.range();
        Ok(Self {
            stream: source.stream().to_string(),
            source: SourceLocation::of(source.path())?,
            tags: source
                .raw_tags()
                .map(|(name, raw, value)| {
                    let tag = SourceTag {
                        raw: raw.to_owned(),
                        value: value.to_string(),
                    };
                    (name.to_string(), tag)
                })
                .collect(),
            content: source.payload().into(),
            fingerprint: source.fingerprint().into(),
            output: stream.output().name(),
            record: placement.record().index(),
            axis: range.axis().index(),
            start: range.offset().get(),
            end: range.end().get(),
        })
    }
}
