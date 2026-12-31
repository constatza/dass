//! What the HDF5 file should contain, and how it differs.
//!
//! The same description serves twice: the writer creates datasets from it,
//! and verification compares it with what a reader finds. A dataset
//! therefore cannot be created in one way and expected in another.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;
use std::path::PathBuf;

use dass_domain::compression::ArrayCompression;
use dass_domain::datatype::DataType;
use dass_domain::destination::{DestinationRange, Placement};
use dass_domain::plan::{PlannedStream, ValidatedPlan};
use dass_domain::planned_output::{PlannedArray, PlannedOutput};
use dass_domain::shape::Shape;
use dass_domain::storage_layout::StorageLayout;
use dass_domain::stream::StreamName;
use dass_domain::tag::TagKind;
use dass_domain::tag_output::{
    COMPANION_CHUNK_POSITIONS, CompanionTagPlan, FixedTextLength,
    TextEncoding,
};
use dass_domain::tags::TagName;
use hdf5::filters::Filter;
use hdf5::types::{FloatSize, IntSize, TypeDescriptor};

use super::cells::{CellKind, Cells};
use super::digest::ValuesDigest;
use super::layout::{Artifact, companion_dataset, companion_group};
use crate::payload::{TableError, widen};

/// The datasets of a file by their absolute paths.
pub(super) type Inventory = BTreeMap<String, DatasetFacts>;

/// One way in which a finished file is not what was planned.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Mismatch {
    /// A planned dataset does not exist.
    #[error("{} lacks dataset {dataset}", Artifact::Arrays)]
    MissingDataset {
        /// The path of the dataset.
        dataset: String,
    },
    /// The file has a dataset that nobody planned.
    #[error(
        "{} has an unplanned dataset {dataset}",
        Artifact::Arrays
    )]
    UnplannedDataset {
        /// The path of the dataset.
        dataset: String,
    },
    /// A dataset has another shape, type, chunk shape or compression.
    #[error(
        "{}: dataset {dataset} is {observed}, but {expected} is planned",
        Artifact::Arrays
    )]
    Dataset {
        /// The path of the dataset.
        dataset: String,
        /// The planned shape, type, chunks and compression.
        expected: String,
        /// The shape, type, chunks and compression in the file.
        observed: String,
    },
    /// A table has other columns.
    #[error("{artifact}: {cause}")]
    Columns {
        /// The file with the table.
        artifact: Artifact,
        /// The first difference.
        cause: TableError,
    },
    /// A table has another number of rows.
    #[error(
        "{artifact} has {observed} rows, but {expected} are planned"
    )]
    Rows {
        /// The file with the table.
        artifact: Artifact,
        /// The planned number.
        expected: u64,
        /// The number in the file.
        observed: u64,
    },
    /// The list of sources has a gap or an overlap.
    #[error(
        "{}: a source of stream \"{stream}\" starts at position {observed}, but {expected} is planned",
        Artifact::Provenance
    )]
    Start {
        /// The stream of the source.
        stream: String,
        /// The position after the source before it.
        expected: u64,
        /// The position in the list.
        observed: u64,
    },
    /// The values of a source are not at their place.
    #[error(
        "{artifact}: {path} of stream \"{stream}\", at positions {}..{} of axis {}, {damage}",
        range.offset(),
        range.end(),
        range.axis()
    )]
    Contribution {
        /// The file with the values.
        artifact: Artifact,
        /// The stream of the source.
        stream: StreamName,
        /// The path of the source.
        path: String,
        /// The positions that the source fills.
        range: DestinationRange,
        /// What is wrong with the values.
        damage: Damage,
    },
    /// Values that follow from the plan, such as the tags of each position,
    /// are not at their place.
    #[error(
        "{artifact}: {object}, at positions {}..{}, {damage}",
        positions.start,
        positions.end
    )]
    Block {
        /// The file with the values.
        artifact: Artifact,
        /// The dataset with the values, or what the rows are about.
        object: String,
        /// The positions or rows of the values.
        positions: Range<u64>,
        /// What is wrong with the values.
        damage: Damage,
    },
    /// The directory lacks a file.
    #[error("{path:?} is missing")]
    MissingFile {
        /// The path below the directory of the collection.
        path: PathBuf,
    },
    /// The directory has a file or folder that nobody planned.
    #[error("{path:?} is not part of the collection")]
    UnplannedFile {
        /// The path below the directory of the collection.
        path: PathBuf,
    },
    /// Something else changed a file after it was compared with the plan.
    #[error("{path:?} was changed after it was verified")]
    ChangedFile {
        /// The path below the directory of the collection.
        path: PathBuf,
    },
    /// A description, such as the collection record, is not the one of the
    /// plan.
    #[error("{artifact}: values of {object} are not as planned")]
    Values {
        /// The file with the values.
        artifact: Artifact,
        /// The dataset or group with the values, or what they describe.
        object: String,
    },
}

/// Why values in a finished file are not the ones that were written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Damage {
    /// The values were read, and they are others.
    #[error("has other values than were written")]
    Different,
    /// The values cannot be read at all.
    #[error("cannot be read: {reason}")]
    Unreadable {
        /// The message of the library.
        reason: String,
    },
}

impl Damage {
    /// Compare the digest of the written values with that of the values
    /// that were `observed`, or with the reason why there are none.
    pub(super) fn between(
        written: ValuesDigest,
        observed: Result<ValuesDigest, String>,
    ) -> Option<Self> {
        match observed {
            Ok(observed) if observed == written => None,
            Ok(_) => Some(Self::Different),
            Err(reason) => Some(Self::Unreadable { reason }),
        }
    }
}

impl Mismatch {
    /// Report the damaged values of the source at `placement`.
    pub(super) fn contribution(
        artifact: Artifact,
        stream: &StreamName,
        placement: &Placement,
        damage: Damage,
    ) -> Self {
        Self::Contribution {
            artifact,
            stream: stream.clone(),
            path: placement.source().path().to_string(),
            range: placement.range(),
            damage,
        }
    }
}

/// The type in which a dataset stores its values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StoredType {
    /// The usual type for values of a type; texts have a variable length.
    Plain(DataType),
    /// Texts that all take the same space.
    FixedText(FixedTextLength),
}

/// Everything about a dataset except its values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DatasetFacts {
    pub(super) shape: Shape,
    pub(super) datatype: TypeDescriptor,
    pub(super) chunks: Option<ChunkFacts>,
}

/// How the chunks of a dataset are stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChunkFacts {
    pub(super) shape: Shape,
    /// What every chunk passes through on its way to the file. A file can
    /// have filters that no plan declares, so this is not the declared
    /// compression.
    pub(super) filters: Vec<Filter>,
}

/// A small dataset whose values are known before anything is written.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct KnownDataset {
    pub(super) path: String,
    pub(super) shape: Shape,
    pub(super) cells: Cells,
}

/// The primary dataset and axis that a group of companions follows.
///
/// They are attributes of the group, so a reader who opens it needs no other
/// part of the file to line up its values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CompanionLink {
    pub(super) group: String,
    pub(super) dataset: String,
    pub(super) axis: u64,
}

impl StoredType {
    /// Return the type for the values of `tag` beside an array.
    pub(super) fn of_companion(
        plan: &CompanionTagPlan<'_>,
        tag: &TagName,
        kind: TagKind,
    ) -> Self {
        match plan.text_encoding(tag) {
            Some(TextEncoding::Fixed(length)) => {
                Self::FixedText(length)
            }
            Some(TextEncoding::Variable) | None => {
                Self::Plain(CellKind::of_tag(kind).datatype())
            }
        }
    }

    /// Return the type as the library describes it.
    pub(super) fn descriptor(self) -> TypeDescriptor {
        match self {
            Self::Plain(datatype) => descriptor(datatype),
            Self::FixedText(length) => {
                TypeDescriptor::FixedUnicode(length.get().into())
            }
        }
    }
}

impl DatasetFacts {
    /// Describe the dataset that `array` is collected into.
    pub(super) fn of_array(array: &PlannedArray) -> Self {
        let chunks = match array.layout() {
            StorageLayout::Contiguous => None,
            StorageLayout::Chunked(chunk) => Some(ChunkFacts {
                shape: Shape::new(
                    chunk
                        .dimensions()
                        .iter()
                        .map(|length| length.get())
                        .collect(),
                ),
                filters: filters(array.compression()),
            }),
        };
        Self {
            shape: array.shape().clone(),
            datatype: descriptor(array.datatype()),
            chunks,
        }
    }

    /// Describe the dataset with one tag of each position in its `stored`
    /// type, with the `compression` of the array it belongs to.
    ///
    /// Its chunks are the blocks in which it is written, so no chunk is
    /// compressed twice.
    pub(super) fn of_companion(
        plan: &CompanionTagPlan<'_>,
        stored: StoredType,
        compression: ArrayCompression,
    ) -> Self {
        let length = plan.length();
        let chunk = length
            .min(COMPANION_CHUNK_POSITIONS)
            .get();
        Self {
            shape: Shape::new(vec![length.get()]),
            datatype: stored.descriptor(),
            chunks: (chunk > 0).then(|| ChunkFacts {
                shape: Shape::new(vec![chunk]),
                filters: filters(compression),
            }),
        }
    }
}

impl KnownDataset {
    pub(super) fn facts(&self) -> DatasetFacts {
        DatasetFacts {
            shape: self.shape.clone(),
            datatype: descriptor(self.cells.kind().datatype()),
            chunks: None,
        }
    }
}

/// Write the facts as `float64 [3, 2] in chunks of [1, 2]`, followed by
/// ` through [Deflate(1)]` if chunks have filters.
impl fmt::Display for DatasetFacts {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} {}", self.datatype, self.shape)?;
        let Some(chunks) = &self.chunks else {
            return formatter.write_str(" without chunks");
        };
        write!(formatter, " in chunks of {}", chunks.shape)?;
        if chunks.filters.is_empty() {
            return Ok(());
        }
        write!(formatter, " through {:?}", chunks.filters)
    }
}

/// List all datasets of the HDF5 file of `plan`, of which `known` are those
/// with values that follow from the plan.
pub(super) fn planned_inventory<'a>(
    plan: &ValidatedPlan,
    known: impl IntoIterator<Item = &'a KnownDataset>,
) -> Inventory {
    let known = known
        .into_iter()
        .map(|dataset| (dataset.path.clone(), dataset.facts()));
    let mut inventory: Inventory = known.collect();
    for stream in plan.planned() {
        let PlannedOutput::Array(array) = stream.output() else {
            continue;
        };
        inventory.insert(
            array.dataset().to_string(),
            DatasetFacts::of_array(array),
        );
        if let Some(companion) = stream.companion_tags() {
            inventory.extend(companion.fields().map(
                |(tag, kind)| {
                    (
                        companion_dataset(
                            &stream.definition().name,
                            tag,
                        ),
                        DatasetFacts::of_companion(
                            &companion,
                            StoredType::of_companion(
                                &companion, tag, kind,
                            ),
                            array.compression(),
                        ),
                    )
                },
            ));
        }
    }
    inventory
}

/// Return what the group with the companions of `stream` says, if the HDF5
/// file has one.
pub(super) fn companion_link(
    stream: &PlannedStream,
) -> Option<CompanionLink> {
    let PlannedOutput::Array(array) = stream.output() else {
        return None;
    };
    let companion = stream.companion_tags()?;
    Some(CompanionLink {
        group: companion_group(&stream.definition().name),
        dataset: array.dataset().to_string(),
        axis: widen(companion.axis().index()),
    })
}

/// List all differences between a planned and an observed file.
pub(super) fn compare(
    planned: &Inventory,
    observed: &Inventory,
) -> Vec<Mismatch> {
    let missing_or_different = planned.iter().filter_map(
        |(dataset, expected)| match observed.get(dataset) {
            None => Some(Mismatch::MissingDataset {
                dataset: dataset.clone(),
            }),
            Some(found) if found != expected => {
                Some(Mismatch::Dataset {
                    dataset: dataset.clone(),
                    expected: expected.to_string(),
                    observed: found.to_string(),
                })
            }
            Some(_) => None,
        },
    );
    let unplanned = observed
        .keys()
        .filter(|dataset| !planned.contains_key(*dataset))
        .map(|dataset| Mismatch::UnplannedDataset {
            dataset: dataset.clone(),
        });
    missing_or_different
        .chain(unplanned)
        .collect()
}

/// Return what is known about a dataset that has to be `length` positions
/// long on `axis`.
///
/// # Errors
///
/// Returns the difference when it does not exist or is longer or shorter.
pub(super) fn require_length<'i>(
    inventory: &'i Inventory,
    dataset: &str,
    axis: u64,
    length: u64,
) -> Result<&'i DatasetFacts, Box<Mismatch>> {
    let facts = inventory.get(dataset).ok_or_else(|| {
        Box::new(Mismatch::MissingDataset {
            dataset: dataset.to_owned(),
        })
    })?;
    let observed = usize::try_from(axis)
        .ok()
        .and_then(|axis| facts.shape.dimensions().get(axis));
    if observed == Some(&length) {
        Ok(facts)
    } else {
        Err(Box::new(Mismatch::Dataset {
            dataset: dataset.to_owned(),
            expected: format!("a length of {length} on axis {axis}"),
            observed: facts.to_string(),
        }))
    }
}

/// Name an HDF5 type like the type of a source, if one is stored that way.
pub(super) fn shown_type(stored: &TypeDescriptor) -> String {
    DataType::ALL
        .into_iter()
        .find(|datatype| descriptor(*datatype) == *stored)
        .map_or_else(
            || stored.to_string(),
            |datatype| datatype.to_string(),
        )
}

/// Return the HDF5 filters that apply `compression`.
fn filters(compression: ArrayCompression) -> Vec<Filter> {
    match compression {
        ArrayCompression::None => Vec::new(),
        ArrayCompression::Deflate(level) => {
            vec![Filter::Deflate(level.get())]
        }
    }
}

/// Return the HDF5 type that stores values of `datatype`.
fn descriptor(datatype: DataType) -> TypeDescriptor {
    match datatype {
        DataType::Bool => TypeDescriptor::Boolean,
        DataType::I8 => TypeDescriptor::Integer(IntSize::U1),
        DataType::I16 => TypeDescriptor::Integer(IntSize::U2),
        DataType::I32 => TypeDescriptor::Integer(IntSize::U4),
        DataType::I64 => TypeDescriptor::Integer(IntSize::U8),
        DataType::U8 => TypeDescriptor::Unsigned(IntSize::U1),
        DataType::U16 => TypeDescriptor::Unsigned(IntSize::U2),
        DataType::U32 => TypeDescriptor::Unsigned(IntSize::U4),
        DataType::U64 => TypeDescriptor::Unsigned(IntSize::U8),
        DataType::F32 => TypeDescriptor::Float(FloatSize::U4),
        DataType::F64 => TypeDescriptor::Float(FloatSize::U8),
        DataType::String => TypeDescriptor::VarLenUnicode,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::test_support::{
        DEFLATE, Synthetic, array_stream, compressed, table_stream,
        with_companion,
    };

    fn facts(shape: &[u64], chunk: Option<&[u64]>) -> DatasetFacts {
        DatasetFacts {
            shape: Shape::new(shape.to_vec()),
            datatype: descriptor(DataType::F64),
            chunks: chunk.map(|chunk| ChunkFacts {
                shape: Shape::new(chunk.to_vec()),
                filters: Vec::new(),
            }),
        }
    }

    #[test]
    fn every_planned_dataset_is_listed_with_its_layout() {
        let plan = Synthetic::new([
            with_companion(array_stream("a")),
            with_companion(compressed(array_stream("b"), DEFLATE)),
            table_stream("t"),
        ])
        .array("a", 1, &[3, 2])
        .array("a", 2, &[1, 2])
        .array("b", 1, &[3])
        .array("b", 2, &[0])
        .table("t", 1, 3)
        .table("t", 2, 3)
        .plan();
        let known = KnownDataset {
            path: "/meta/x".to_owned(),
            shape: Shape::new(vec![]),
            cells: Cells::unsigned([1]),
        };

        let inventory = planned_inventory(&plan, [&known]);

        let lines: Vec<_> = inventory
            .iter()
            .map(|(path, facts)| format!("{path}: {facts}"))
            .collect();
        assert_eq!(
            lines,
            [
                "/data/a: float64 [4, 2] in chunks of [2, 2]",
                "/data/b: float64 [3] in chunks of [3] through [Deflate(1)]",
                "/index/materialized_tags/a/sample: uint64 [4] in chunks of [4]",
                "/index/materialized_tags/b/sample: uint64 [3] in chunks of [3] through [Deflate(1)]",
                "/meta/x: uint64 [] without chunks",
            ]
        );
    }

    #[test]
    fn a_companion_without_positions_has_no_chunks() {
        let plan =
            Synthetic::new([with_companion(array_stream("a"))])
                .array("a", 1, &[0, 2])
                .plan();
        let companion = plan.planned()[0]
            .companion_tags()
            .unwrap();

        let facts = DatasetFacts::of_companion(
            &companion,
            StoredType::Plain(DataType::U64),
            DEFLATE,
        );

        assert_eq!(facts.to_string(), "uint64 [0] without chunks");
    }

    #[test]
    fn only_arrays_with_companions_have_a_link() {
        let plan = Synthetic::new([
            with_companion(array_stream("a")),
            array_stream("b"),
            with_companion(table_stream("t")),
        ])
        .array("a", 1, &[3])
        .array("b", 1, &[3])
        .table("t", 1, 3)
        .plan();

        let links: Vec<_> = plan
            .planned()
            .iter()
            .filter_map(companion_link)
            .collect();
        assert_eq!(
            links,
            [CompanionLink {
                group: "/index/materialized_tags/a".to_owned(),
                dataset: "/data/a".to_owned(),
                axis: 0,
            }]
        );
    }

    #[test]
    fn every_difference_is_listed() {
        let inventory = |entries: &[(&str, DatasetFacts)]| {
            entries
                .iter()
                .map(|(path, facts)| {
                    ((*path).to_owned(), facts.clone())
                })
                .collect::<Inventory>()
        };
        let planned = inventory(&[
            ("/a", facts(&[2], None)),
            ("/b", facts(&[2], None)),
            ("/c", facts(&[2], Some(&[1]))),
            ("/d", facts(&[2], None)),
        ]);
        let observed = inventory(&[
            ("/a", facts(&[2], None)),
            ("/b", facts(&[3], None)),
            ("/c", facts(&[2], Some(&[2]))),
            ("/e", facts(&[2], None)),
        ]);

        let messages: Vec<_> = compare(&planned, &observed)
            .iter()
            .map(Mismatch::to_string)
            .collect();

        assert_eq!(
            messages,
            [
                "arrays.h5: dataset /b is float64 [3] without chunks, but float64 [2] without chunks is planned",
                "arrays.h5: dataset /c is float64 [2] in chunks of [2], but float64 [2] in chunks of [1] is planned",
                "arrays.h5 lacks dataset /d",
                "arrays.h5 has an unplanned dataset /e",
            ]
        );
        assert_eq!(compare(&planned, &planned), []);
    }
}
