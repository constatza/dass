//! A whole plan as a document; pure.

use std::collections::BTreeMap;

use dass_domain::batch::Batch;
use dass_domain::compression::ArrayCompression;
use dass_domain::count::ByteCount;
use dass_domain::ordering::{Direction, OrderingSpec};
use dass_domain::plan::{PlannedStream, ValidatedPlan};
use dass_domain::planned_output::PlannedOutput;
use dass_domain::stability::StabilityPolicy;
use dass_domain::storage_layout::StorageLayout;
use dass_domain::stream::{StreamDef, StreamMatching};
use serde::{Deserialize, Serialize};

use super::error::{DocumentError, PathNotUtf8};
use super::finding::Finding;
use super::parts::{
    ColumnDocument, Operation, SourceLocation, columns, dimensions,
    present, shown, tag_kinds, tag_texts,
};
use super::{SCHEMA_VERSION, from_json, to_json};

/// What a collection will contain and in which steps it is written.
///
/// The state and the tags of each source are in the
/// [`ManifestDocument`](super::ManifestDocument).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanDocument {
    /// The version of this document, always [`SCHEMA_VERSION`].
    pub schema_version: u64,
    /// The name of the collection.
    pub collection: String,
    /// The source roots in their configured order. Characters that are not
    /// valid UTF-8 are shown as U+FFFD; sources refer to a root by its
    /// position.
    pub roots: Vec<String>,
    /// The tags that sources of different streams are matched by.
    pub match_tags: Vec<String>,
    /// The order of the records.
    pub order: OrderingDocument,
    /// How much is loaded at once.
    pub batch_limits: BatchLimitsDocument,
    /// How sources are checked for changes: `none`, `metadata` or `hash`.
    pub source_check: SourceCheck,
    /// The estimated size of all values without compression.
    pub estimated_output_bytes: u64,
    /// The most memory that the sources need while they are collected.
    pub estimated_active_memory_bytes: u64,
    /// The groups of streams whose samples correspond.
    pub alignment: Vec<AlignmentDocument>,
    /// The match tags of each record as texts, in the order of the output.
    /// Their kinds are in the streams.
    pub records: Vec<BTreeMap<String, String>>,
    /// The streams in the order of their names.
    pub streams: Vec<StreamDocument>,
    /// What was left out and should be known.
    pub warnings: Vec<Finding>,
}

/// The order of the records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum OrderingDocument {
    /// Records are sorted by some of their tags.
    Tags {
        /// The tags, the most important one first.
        tags: Vec<OrderKey>,
    },
    /// The configuration lists every record.
    Explicit {},
}

/// One tag that records are sorted by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderKey {
    /// The name of the tag.
    pub tag: String,
    /// The direction.
    pub direction: OrderDirection,
}

/// The direction in which records are sorted.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum OrderDirection {
    /// The smallest value comes first.
    Ascending,
    /// The largest value comes first.
    Descending,
}

/// The limits of one batch. At least one of them is present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchLimitsDocument {
    /// The most files.
    #[serde(deserialize_with = "present")]
    pub files: Option<usize>,
    /// The most bytes of loaded files.
    #[serde(deserialize_with = "present")]
    pub bytes: Option<u64>,
}

/// How sources are checked for changes.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum SourceCheck {
    /// They are not.
    None,
    /// By size and time.
    Metadata,
    /// By their content.
    Hash,
}

/// Streams whose samples correspond.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlignmentDocument {
    /// The name of the group.
    pub name: String,
    /// The names of the streams.
    pub streams: Vec<String>,
}

/// One stream and everything that is written for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamDocument {
    /// The name.
    pub name: String,
    /// What happens to records that not all streams have.
    pub join: Matching,
    /// The declared tags with the kind of their values.
    pub tags: BTreeMap<String, String>,
    /// What is created, or nothing for an optional stream without sources.
    #[serde(deserialize_with = "present")]
    pub output: Option<OutputDocument>,
    /// Whether the tags are written beside the values.
    pub companion_tags: bool,
    /// The batches in the order in which they are loaded.
    pub batches: Vec<BatchDocument>,
}

/// What happens to records that not all streams have.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Matching {
    /// Such a record of this stream is an error.
    Exact,
    /// Such a record is left out.
    Inner,
    /// This stream may lack records.
    Left,
}

/// The dataset or table of a stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum OutputDocument {
    /// A dataset in the HDF5 file.
    Array {
        /// The path of the dataset.
        dataset: String,
        /// How the sources are put together.
        operation: Operation,
        /// The length of each axis.
        shape: Vec<u64>,
        /// The type of the elements.
        datatype: String,
        /// The shape of a chunk, or nothing without chunks.
        #[serde(deserialize_with = "present")]
        chunks: Option<Vec<u64>>,
        /// The deflate level, or nothing without compression.
        #[serde(deserialize_with = "present")]
        deflate: Option<u8>,
    },
    /// A Parquet file.
    Table {
        /// The name of the table.
        table: String,
        /// The number of rows.
        rows: u64,
        /// The columns in their order.
        columns: Vec<ColumnDocument>,
    },
}

/// Sources that are loaded together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchDocument {
    /// The most memory that the loaded files need.
    pub loaded_bytes: u64,
    /// The sources in the order of the output.
    pub sources: Vec<BatchSource>,
}

/// One source of a batch and the positions it fills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchSource {
    /// The file.
    pub source: SourceLocation,
    /// The position of its record in the list of records.
    pub record: usize,
    /// The first position that the source fills.
    pub start: u64,
    /// The position after the last one.
    pub end: u64,
}

impl PlanDocument {
    /// Describe `plan`.
    ///
    /// # Errors
    ///
    /// Returns [`PathNotUtf8`] for a source whose path is no text.
    pub fn of(plan: &ValidatedPlan) -> Result<Self, PathNotUtf8> {
        let limits = plan.batch_limits();
        Ok(Self {
            schema_version: SCHEMA_VERSION,
            collection: plan.collection().to_string(),
            roots: root_names(plan),
            match_tags: plan
                .streams()
                .match_tag_names()
                .names()
                .map(ToString::to_string)
                .collect(),
            order: plan.ordering().into(),
            batch_limits: BatchLimitsDocument {
                files: limits.files().map(Into::into),
                bytes: limits.bytes().map(ByteCount::get),
            },
            source_check: plan.stability().into(),
            estimated_output_bytes: plan
                .estimated_output_size()
                .get(),
            estimated_active_memory_bytes: plan
                .estimated_active_memory()
                .get(),
            alignment: plan
                .alignment()
                .iter()
                .map(|group| AlignmentDocument {
                    name: group.name().to_string(),
                    streams: group
                        .members()
                        .iter()
                        .map(ToString::to_string)
                        .collect(),
                })
                .collect(),
            records: plan
                .records()
                .iter()
                .map(|record| tag_texts(record.as_tags()))
                .collect(),
            streams: plan
                .streams()
                .iter()
                .map(|definition| {
                    StreamDocument::of(
                        definition,
                        plan.planned_stream(&definition.name),
                    )
                })
                .collect::<Result<_, _>>()?,
            warnings: plan
                .warnings()
                .iter()
                .map(|warning| Finding {
                    collection: Some(plan.collection().to_string()),
                    ..Finding::of(warning)
                })
                .collect(),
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

impl StreamDocument {
    fn of(
        definition: &StreamDef,
        planned: Option<&PlannedStream>,
    ) -> Result<Self, PathNotUtf8> {
        let batches = match planned.map(PlannedStream::output) {
            None => Vec::new(),
            Some(PlannedOutput::Array(array)) => {
                batches(array.batches())?
            }
            Some(PlannedOutput::Table(table)) => {
                batches(table.batches())?
            }
        };
        Ok(Self {
            name: definition.name.to_string(),
            join: definition.matching.into(),
            tags: tag_kinds(definition),
            output: planned.map(|stream| stream.output().into()),
            companion_tags: planned.is_some_and(|stream| {
                stream.companion_tags().is_some()
            }),
            batches,
        })
    }
}

impl From<&PlannedOutput> for OutputDocument {
    fn from(output: &PlannedOutput) -> Self {
        match output {
            PlannedOutput::Array(array) => Self::Array {
                dataset: array.dataset().to_string(),
                operation: array.operation().into(),
                shape: dimensions(array.shape()),
                datatype: array.datatype().to_string(),
                chunks: match array.layout() {
                    StorageLayout::Contiguous => None,
                    StorageLayout::Chunked(chunk) => Some(
                        chunk
                            .dimensions()
                            .iter()
                            .map(|length| length.get())
                            .collect(),
                    ),
                },
                deflate: match array.compression() {
                    ArrayCompression::None => None,
                    ArrayCompression::Deflate(level) => {
                        Some(level.get())
                    }
                },
            },
            PlannedOutput::Table(table) => Self::Table {
                table: table.table().to_string(),
                rows: table.rows().get(),
                columns: columns(table.schema()),
            },
        }
    }
}

impl From<&OrderingSpec> for OrderingDocument {
    fn from(ordering: &OrderingSpec) -> Self {
        match ordering {
            OrderingSpec::ByTags(order) => Self::Tags {
                tags: order
                    .fields()
                    .iter()
                    .map(|field| OrderKey {
                        tag: field.name.to_string(),
                        direction: match field.direction {
                            Direction::Ascending => {
                                OrderDirection::Ascending
                            }
                            Direction::Descending => {
                                OrderDirection::Descending
                            }
                        },
                    })
                    .collect(),
            },
            OrderingSpec::Explicit(_) => Self::Explicit {},
        }
    }
}

impl From<StabilityPolicy> for SourceCheck {
    fn from(policy: StabilityPolicy) -> Self {
        match policy {
            StabilityPolicy::Unchecked => Self::None,
            StabilityPolicy::Metadata => Self::Metadata,
            StabilityPolicy::ContentHash => Self::Hash,
        }
    }
}

impl From<StreamMatching> for Matching {
    fn from(matching: StreamMatching) -> Self {
        match matching {
            StreamMatching::RequiredExact => Self::Exact,
            StreamMatching::RequiredInner => Self::Inner,
            StreamMatching::OptionalLeft => Self::Left,
        }
    }
}

/// List the source roots by position.
pub(super) fn root_names(plan: &ValidatedPlan) -> Vec<String> {
    plan.roots()
        .iter()
        .map(|root| shown(root.path()))
        .collect()
}

fn batches<'b, P: 'b>(
    batches: impl IntoIterator<Item = &'b Batch<P>>,
) -> Result<Vec<BatchDocument>, PathNotUtf8> {
    batches
        .into_iter()
        .map(|batch| {
            Ok(BatchDocument {
                loaded_bytes: batch.decoded_size().get(),
                sources: batch
                    .contributions()
                    .iter()
                    .map(|contribution| {
                        let placement = contribution.placement();
                        let range = placement.range();
                        Ok(BatchSource {
                            source: SourceLocation::of(
                                placement.source().path(),
                            )?,
                            record: placement.record().index(),
                            start: range.offset().get(),
                            end: range.end().get(),
                        })
                    })
                    .collect::<Result<_, _>>()?,
            })
        })
        .collect()
}
