//! Which source fills which part of the output.
//!
//! The plan already holds these facts. They are listed here once, as
//! columns with one row per source, and rendered twice: `arrays.h5` indexes
//! the sources of its own datasets, and one Parquet file lists the sources of
//! every stream. The index leaves out what the HDF5 file shows anyway.

use std::path::{Path, PathBuf};

use dass_domain::destination::Placement;
use dass_domain::payload::Payload;
use dass_domain::plan::{PlannedStream, ValidatedPlan};
use dass_domain::planned_output::PlannedOutput;
use dass_domain::shape::Shape;
use dass_domain::stability::{Fingerprint, ModificationTime};
use dass_domain::stream::StreamName;
use dass_domain::tag::TagValue;
use dass_domain::tags::{TagName, Tags};
use serde_json::{Map, Value, json};

use super::cells::{CellKind, Cells};
use super::inventory::KnownDataset;
use super::layout::{
    companion_location, primary_artifact, source_index, tag_index,
};
use crate::document;
use crate::payload::widen;

/// The facts about a source, in the order of the table's columns.
///
/// The facts that depend on the stability policy have no cells when the
/// policy does not ask for them.
const FIELDS: [Field; 17] = [
    Field {
        column: "record",
        kind: CellKind::Unsigned,
        fact: Fact::OfSource {
            index: "records",
            cells: |sources| {
                Some(sources.numbers(|placement| {
                    widen(placement.record().index())
                }))
            },
        },
    },
    Field {
        column: "source_root",
        kind: CellKind::Unsigned,
        fact: Fact::OfSource {
            index: "source_roots",
            cells: |sources| {
                Some(sources.numbers(|placement| {
                    widen(
                        placement
                            .source()
                            .path()
                            .root()
                            .id()
                            .index(),
                    )
                }))
            },
        },
    },
    Field {
        column: "source_file",
        kind: CellKind::Text,
        fact: Fact::OfSource {
            index: "source_files",
            cells: |sources| Some(Cells::text(sources.files.clone())),
        },
    },
    Field {
        column: "source_shape",
        kind: CellKind::Text,
        fact: Fact::OfSource {
            index: "source_shapes",
            cells: |sources| {
                Some(sources.texts(|placement| {
                    placement
                        .source()
                        .payload()
                        .shape()
                        .to_string()
                }))
            },
        },
    },
    Field {
        column: "source_datatype",
        kind: CellKind::Text,
        fact: Fact::OfSource {
            index: "source_datatypes",
            cells: |sources| {
                Some(sources.texts(|placement| {
                    datatype(placement.source().payload())
                }))
            },
        },
    },
    Field {
        column: "source_offset",
        kind: CellKind::Unsigned,
        fact: Fact::OfStream {
            index: None,
            cells: |_, sources| {
                // A source is always collected from its first position.
                Some(Cells::repeated_number(0, sources))
            },
        },
    },
    Field {
        column: "source_length",
        kind: CellKind::Unsigned,
        fact: Fact::OfSource {
            index: "source_lengths",
            cells: |sources| Some(sources.numbers(length)),
        },
    },
    Field {
        column: "output_artifact",
        kind: CellKind::Text,
        fact: Fact::OfStream {
            index: None,
            cells: |stream, sources| {
                let artifact = primary_artifact(stream).to_string();
                Some(Cells::repeated(artifact, sources))
            },
        },
    },
    Field {
        column: "output_object",
        kind: CellKind::Text,
        fact: Fact::OfStream {
            index: Some("output_objects"),
            cells: |stream, sources| {
                let object = stream.output().name();
                Some(Cells::repeated(object, sources))
            },
        },
    },
    Field {
        column: "output_axis",
        kind: CellKind::Unsigned,
        fact: Fact::OfStream {
            index: Some("output_axes"),
            cells: |stream, sources| {
                let axis = stream
                    .output()
                    .operation()
                    .output_axis();
                Some(Cells::repeated_number(
                    widen(axis.index()),
                    sources,
                ))
            },
        },
    },
    Field {
        column: "output_offset",
        kind: CellKind::Unsigned,
        fact: Fact::OfSource {
            index: "output_offsets",
            cells: |sources| {
                Some(sources.numbers(|placement| {
                    placement.range().offset().get()
                }))
            },
        },
    },
    Field {
        column: "output_length",
        kind: CellKind::Unsigned,
        fact: Fact::OfSource {
            index: "output_lengths",
            cells: |sources| Some(sources.numbers(length)),
        },
    },
    Field {
        column: "materialized_tags",
        kind: CellKind::Text,
        fact: Fact::OfStream {
            index: None,
            cells: |stream, sources| {
                companion_location(stream).map(|location| {
                    Cells::repeated(location, sources)
                })
            },
        },
    },
    Field {
        column: "source_size",
        kind: CellKind::Unsigned,
        fact: Fact::OfSource {
            index: "source_sizes",
            cells: |sources| {
                sources
                    .fingerprints(size)
                    .map(Cells::unsigned)
            },
        },
    },
    Field {
        column: "source_modified_seconds",
        kind: CellKind::Signed,
        fact: Fact::OfSource {
            index: "source_modified_seconds",
            cells: |sources| {
                let modified = sources.modified.as_ref()?;
                Some(Cells::signed(
                    modified.iter().map(|time| time.seconds),
                ))
            },
        },
    },
    Field {
        column: "source_modified_nanoseconds",
        kind: CellKind::Unsigned,
        fact: Fact::OfSource {
            index: "source_modified_nanoseconds",
            cells: |sources| {
                let modified = sources.modified.as_ref()?;
                Some(Cells::unsigned(
                    modified
                        .iter()
                        .map(|time| time.nanoseconds),
                ))
            },
        },
    },
    Field {
        column: "source_blake3",
        kind: CellKind::Text,
        fact: Fact::OfSource {
            index: "source_blake3",
            cells: |sources| {
                sources
                    .fingerprints(digest)
                    .map(Cells::text)
            },
        },
    },
];

const NANOSECONDS_PER_SECOND: i128 = 1_000_000_000;

/// Why a fact about a source cannot be recorded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProvenanceError {
    /// The path of a source is no text. The file names of accepted sources
    /// always are, so this concerns a path that did not come from discovery.
    #[error("path {path:?} is not valid UTF-8")]
    PathNotUtf8 {
        /// The path below its source root.
        path: PathBuf,
    },
    /// The modification time does not fit into 64 bits of seconds.
    #[error("modification time of {path:?} is out of range")]
    TimeOutOfRange {
        /// The path below its source root.
        path: PathBuf,
    },
    /// A source has no value for a tag of its stream, or one of another
    /// kind.
    #[error(
        "a source of stream \"{stream}\" has no value of the declared kind for tag \"{tag}\""
    )]
    TagNotAsDeclared {
        /// The stream of the source.
        stream: StreamName,
        /// The declared tag.
        tag: TagName,
    },
}

/// One fact about each source of a stream.
struct Field {
    /// The name of the Parquet column.
    column: &'static str,
    kind: CellKind,
    fact: Fact,
}

/// Where the values of a fact come from, and what the HDF5 index says.
///
/// The Parquet file has a row for each source of any stream, so it repeats
/// what all sources of a stream have in common. The index does not.
enum Fact {
    /// Each source has its own value.
    OfSource {
        /// The group with a list of values for each stream.
        index: &'static str,
        cells: fn(&Sources<'_>) -> Option<Cells>,
    },
    /// All sources of a stream have the same value.
    OfStream {
        /// The group with a single value for each stream, or [`None`] for a
        /// fact that the HDF5 file shows anyway.
        index: Option<&'static str>,
        /// Repeats the value for this number of sources.
        cells: fn(&PlannedStream, u64) -> Option<Cells>,
    },
}

/// A moment as whole seconds and the rest, neither of which can overflow a
/// column for any time a file system stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Moment {
    seconds: i64,
    nanoseconds: u64,
}

/// The sources of one stream, with the facts that may be invalid.
struct Sources<'p> {
    stream: &'p PlannedStream,
    placements: Vec<&'p Placement>,
    files: Vec<String>,
    modified: Option<Vec<Moment>>,
}

/// One column of the provenance table for the rows of one stream.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ProvenanceColumn {
    pub(super) name: &'static str,
    pub(super) kind: CellKind,
    /// The values, or [`None`] when the fact is not known for this stream.
    pub(super) cells: Option<Cells>,
}

/// Everything recorded about the sources of one stream.
#[derive(Debug, Clone)]
pub(super) struct StreamProvenance {
    pub(super) stream: StreamName,
    /// The number of sources.
    pub(super) length: u64,
    /// The rows of the table that covers all streams.
    pub(super) columns: Vec<ProvenanceColumn>,
    /// The datasets for the HDF5 file; empty for a table stream.
    pub(super) index: Vec<KnownDataset>,
}

impl ProvenanceError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::PathNotUtf8 { .. } => "provenance-path-not-utf8",
            Self::TimeOutOfRange { .. } => {
                "provenance-time-out-of-range"
            }
            Self::TagNotAsDeclared { .. } => {
                "provenance-tag-not-as-declared"
            }
        }
    }
}

impl<'p> Sources<'p> {
    /// Collect the sources of `stream` and check what cannot be recorded
    /// for every possible file.
    fn of(
        stream: &'p PlannedStream,
    ) -> Result<Self, ProvenanceError> {
        let placements: Vec<_> = stream.placements().collect();
        let files = placements
            .iter()
            .map(|placement| {
                portable(placement.source().path().relative())
            })
            .collect::<Result<_, _>>()?;
        let modified = placements
            .iter()
            .filter_map(|placement| {
                let time =
                    modification(placement.source().fingerprint())?;
                Some(Moment::try_new(time).ok_or_else(|| {
                    ProvenanceError::TimeOutOfRange {
                        path: placement
                            .source()
                            .path()
                            .relative()
                            .to_owned(),
                    }
                }))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            stream,
            files,
            // The policy is that of the whole plan, so either all sources
            // have a time or none has.
            modified: (modified.len() == placements.len())
                .then_some(modified),
            placements,
        })
    }

    fn length(&self) -> u64 {
        widen(self.placements.len())
    }

    fn numbers(&self, fact: fn(&Placement) -> u64) -> Cells {
        Cells::unsigned(
            self.placements
                .iter()
                .map(|placement| fact(placement)),
        )
    }

    fn texts(&self, fact: fn(&Placement) -> String) -> Cells {
        Cells::text(
            self.placements
                .iter()
                .map(|placement| fact(placement)),
        )
    }

    /// Return one part of the recorded state of each source, or [`None`]
    /// when the states do not have this part.
    fn fingerprints<T>(
        &self,
        part: fn(&Fingerprint) -> Option<T>,
    ) -> Option<Vec<T>> {
        self.placements
            .iter()
            .map(|placement| part(placement.source().fingerprint()))
            .collect()
    }

    /// Return the value of every declared tag for each source.
    fn tags(
        &self,
    ) -> Result<Vec<(&'p TagName, Cells)>, ProvenanceError> {
        let definition = self.stream.definition();
        definition
            .schema
            .iter()
            .map(|(tag, spec)| {
                let values =
                    self.placements.iter().map(|placement| {
                        (placement.source().tags().get(tag), 1)
                    });
                Cells::of_tag(spec.kind(), values)
                    .map(|cells| (tag, cells))
                    .ok_or_else(|| {
                        ProvenanceError::TagNotAsDeclared {
                            stream: definition.name.clone(),
                            tag: tag.clone(),
                        }
                    })
            })
            .collect()
    }
}

impl Field {
    /// Return the column of the table for the rows of one stream.
    fn column(&self, sources: &Sources<'_>) -> ProvenanceColumn {
        ProvenanceColumn {
            name: self.column,
            kind: self.kind,
            cells: match self.fact {
                Fact::OfSource { cells, .. } => cells(sources),
                Fact::OfStream { cells, .. } => {
                    cells(sources.stream, sources.length())
                }
            },
        }
    }

    /// Return the dataset of the HDF5 index about one stream, if it has one.
    fn dataset(&self, sources: &Sources<'_>) -> Option<KnownDataset> {
        let stream = &sources.stream.definition().name;
        match self.fact {
            Fact::OfSource { index, cells } => Some(list(
                source_index(index, stream),
                cells(sources)?,
            )),
            Fact::OfStream { index, cells } => Some(KnownDataset {
                path: source_index(index?, stream),
                shape: Shape::new(Vec::new()),
                cells: cells(sources.stream, 1)?,
            }),
        }
    }
}

impl Moment {
    /// Split a time, or return [`None`] when the seconds do not fit.
    fn try_new(time: ModificationTime) -> Option<Self> {
        let nanoseconds = time.unix_nanoseconds();
        Some(Self {
            seconds: i64::try_from(
                nanoseconds.div_euclid(NANOSECONDS_PER_SECOND),
            )
            .ok()?,
            nanoseconds: u64::try_from(
                nanoseconds.rem_euclid(NANOSECONDS_PER_SECOND),
            )
            .ok()?,
        })
    }
}

/// Describe the sources of all streams of `plan`, in the order in which they
/// are written.
///
/// # Errors
///
/// Returns a [`ProvenanceError`] for the first source with a fact that has
/// no stored form.
pub(super) fn provenance(
    plan: &ValidatedPlan,
) -> Result<Vec<StreamProvenance>, ProvenanceError> {
    plan.planned()
        .iter()
        .map(of_stream)
        .collect()
}

/// List the columns of the provenance table without rows.
pub(super) fn empty_columns() -> Vec<ProvenanceColumn> {
    let named = |name| ProvenanceColumn {
        name,
        kind: CellKind::Text,
        cells: None,
    };
    [named("stream"), named("tags")]
        .into_iter()
        .chain(
            FIELDS
                .iter()
                .map(|field| ProvenanceColumn {
                    name: field.column,
                    kind: field.kind,
                    cells: None,
                }),
        )
        .collect()
}

/// Write the type of the elements, or the columns of a table.
pub(super) fn datatype(payload: &Payload) -> String {
    match payload {
        Payload::Array { datatype, .. } => datatype.to_string(),
        Payload::Table { schema, .. } => schema.to_string(),
    }
}

fn of_stream(
    stream: &PlannedStream,
) -> Result<StreamProvenance, ProvenanceError> {
    let name = &stream.definition().name;
    let sources = Sources::of(stream)?;
    let tags = sources.tags()?;
    let index = match stream.output() {
        PlannedOutput::Table(_) => Vec::new(),
        PlannedOutput::Array(_) => FIELDS
            .iter()
            .filter_map(|field| field.dataset(&sources))
            .chain(tags.into_iter().map(|(tag, cells)| {
                list(tag_index(name, tag), cells)
            }))
            .collect(),
    };
    let text = |name, cells| ProvenanceColumn {
        name,
        kind: CellKind::Text,
        cells: Some(cells),
    };
    let tags = sources
        .texts(|placement| tags_as_json(placement.source().tags()));
    let columns = [
        text(
            "stream",
            Cells::repeated(name.to_string(), sources.length()),
        ),
        text("tags", tags),
    ]
    .into_iter()
    .chain(
        FIELDS
            .iter()
            .map(|field| field.column(&sources)),
    )
    .collect();
    Ok(StreamProvenance {
        stream: name.clone(),
        length: sources.length(),
        columns,
        index,
    })
}

/// Store one value per source.
fn list(path: String, cells: Cells) -> KnownDataset {
    KnownDataset {
        path,
        shape: Shape::new(vec![cells.length()]),
        cells,
    }
}

/// Write the tags as a JSON object.
///
/// Streams have different tags, so they cannot be columns of one table.
/// Exact decimals are texts, because JSON readers round numbers with a
/// fraction. Whole numbers stay numbers. This form belongs to the stored
/// collection, so it does not follow that of the exported documents.
fn tags_as_json(tags: &Tags) -> String {
    let object: Map<String, Value> = tags
        .iter()
        .map(|(name, value)| {
            let value = match value {
                TagValue::Unsigned(number) => json!(number),
                TagValue::Signed(number) => json!(number),
                TagValue::Decimal(decimal) => {
                    json!(decimal.to_string())
                }
                TagValue::Str(text) => json!(text),
            };
            (name.to_string(), value)
        })
        .collect();
    Value::Object(object).to_string()
}

fn portable(path: &Path) -> Result<String, ProvenanceError> {
    document::portable(path).ok_or_else(|| {
        ProvenanceError::PathNotUtf8 {
            path: path.to_owned(),
        }
    })
}

fn length(placement: &Placement) -> u64 {
    placement.range().length().get()
}

fn size(fingerprint: &Fingerprint) -> Option<u64> {
    match fingerprint {
        Fingerprint::Unchecked => None,
        Fingerprint::Metadata { length, .. }
        | Fingerprint::ContentHash { length, .. } => {
            Some(length.get())
        }
    }
}

fn modification(
    fingerprint: &Fingerprint,
) -> Option<ModificationTime> {
    match fingerprint {
        Fingerprint::Metadata { modified, .. } => Some(*modified),
        Fingerprint::Unchecked | Fingerprint::ContentHash { .. } => {
            None
        }
    }
}

fn digest(fingerprint: &Fingerprint) -> Option<String> {
    match fingerprint {
        Fingerprint::ContentHash { digest, .. } => {
            Some(digest.to_string())
        }
        Fingerprint::Unchecked | Fingerprint::Metadata { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use dass_domain::count::ByteCount;
    use dass_domain::schema::{TagSchema, TagSpec};
    use dass_domain::stability::ContentDigest;

    use super::*;
    use crate::output::test_support::{
        Synthetic, array_stream, stacked_stream, table_stream,
        with_companion,
    };

    /// The known facts about the sources of the stream at `position`.
    fn facts(
        plan: &ValidatedPlan,
        position: usize,
    ) -> BTreeMap<&'static str, Cells> {
        provenance(plan).unwrap()[position]
            .columns
            .iter()
            .filter_map(|column| {
                Some((column.name, column.cells.clone()?))
            })
            .collect()
    }

    fn texts<const N: usize>(texts: [&str; N]) -> Cells {
        Cells::text(texts.map(str::to_owned))
    }

    #[test]
    fn each_source_of_an_array_has_one_row() {
        let plan =
            Synthetic::new([with_companion(array_stream("a"))])
                .array("a", 1, &[3, 2])
                .array("a", 2, &[1, 2])
                .plan();

        let facts = facts(&plan, 0);

        assert_eq!(
            facts,
            BTreeMap::from([
                ("stream", texts(["a", "a"])),
                (
                    "tags",
                    texts([r#"{"sample":1}"#, r#"{"sample":2}"#])
                ),
                ("record", Cells::unsigned([0, 1])),
                ("source_root", Cells::unsigned([0, 0])),
                ("source_file", texts(["in/a1", "in/a2"])),
                ("source_shape", texts(["[3, 2]", "[1, 2]"])),
                ("source_datatype", texts(["f64", "f64"])),
                ("source_offset", Cells::unsigned([0, 0])),
                ("source_length", Cells::unsigned([3, 1])),
                ("output_artifact", texts(["arrays.h5"; 2])),
                ("output_object", texts(["/data/a"; 2])),
                ("output_axis", Cells::unsigned([0, 0])),
                ("output_offset", Cells::unsigned([0, 3])),
                ("output_length", Cells::unsigned([3, 1])),
                (
                    "materialized_tags",
                    texts(["/index/materialized_tags/a"; 2])
                ),
                ("source_size", Cells::unsigned([48, 16])),
                ("source_modified_seconds", Cells::signed([-1, -1])),
                (
                    "source_modified_nanoseconds",
                    Cells::unsigned([999_999_999, 999_999_999])
                ),
            ])
        );
    }

    /// Collections that exist have this form, so it does not change with
    /// that of the documents.
    #[test]
    fn stored_tags_are_numbers_or_texts_by_their_kind() {
        let name = |name| TagName::try_new(name).unwrap();
        let tags = TagSchema::try_new([
            (name("dose"), TagSpec::Decimal { digits: None }),
            (name("run"), TagSpec::Unsigned { digits: None }),
            (name("shift"), TagSpec::Signed { digits: None }),
            (name("site"), TagSpec::String),
        ])
        .unwrap()
        .extract([
            (name("dose"), "0.50"),
            (name("run"), "9007199254740993"),
            (name("shift"), "-2"),
            (name("site"), "7"),
        ])
        .unwrap();

        assert_eq!(
            tags_as_json(&tags),
            r#"{"dose":"0.5","run":9007199254740993,"shift":-2,"site":"7"}"#
        );
    }

    #[test]
    fn a_table_is_described_by_its_columns() {
        let plan =
            Synthetic::new([table_stream("t"), stacked_stream("u")])
                .table("t", 1, 4)
                .array("u", 1, &[])
                .plan();

        let table = facts(&plan, 0);
        let stack = facts(&plan, 1);

        assert_eq!(table["source_shape"], texts(["[4, 2]"]));
        assert_eq!(
            table["source_datatype"],
            texts(["[x: f64, note: string?]"])
        );
        assert_eq!(
            table["output_artifact"],
            texts(["tables/t.parquet"])
        );
        assert_eq!(table["output_object"], texts(["t"]));
        assert!(!table.contains_key("materialized_tags"));
        assert_eq!(stack["source_shape"], texts(["[]"]));
        assert_eq!(stack["output_length"], Cells::unsigned([1]));
    }

    #[test]
    fn only_arrays_are_indexed_in_the_hdf5_file() {
        let plan =
            Synthetic::new([array_stream("a"), table_stream("t")])
                .array("a", 1, &[3])
                .table("t", 1, 4)
                .plan();

        let provenance = provenance(&plan).unwrap();
        let index: BTreeMap<_, _> = provenance[0]
            .index
            .iter()
            .map(|dataset| (dataset.path.as_str(), &dataset.cells))
            .collect();

        assert_eq!(
            index["/index/tags/a/sample"],
            &Cells::unsigned([1])
        );
        assert_eq!(index["/index/source_files/a"], &texts(["in/a1"]));
        assert_eq!(
            index["/index/output_objects/a"],
            &texts(["/data/a"])
        );
        assert_eq!(provenance[1].index, []);
    }

    /// Two sources, so that a value for each of them differs from a single one.
    #[test]
    fn the_index_says_once_what_all_sources_share() {
        let plan =
            Synthetic::new([with_companion(array_stream("a"))])
                .array("a", 1, &[3])
                .array("a", 2, &[1])
                .plan();

        let shapes: BTreeMap<_, _> = provenance(&plan).unwrap()[0]
            .index
            .iter()
            .map(|dataset| {
                (
                    dataset.path.clone(),
                    dataset.shape.dimensions().to_vec(),
                )
            })
            .collect();

        let list = |group| (format!("/index/{group}/a"), vec![2]);
        let single = |group| (format!("/index/{group}/a"), vec![]);
        assert_eq!(
            shapes,
            BTreeMap::from([
                list("records"),
                list("source_roots"),
                list("source_files"),
                list("source_shapes"),
                list("source_datatypes"),
                list("source_lengths"),
                single("output_objects"),
                single("output_axes"),
                list("output_offsets"),
                list("output_lengths"),
                list("source_sizes"),
                list("source_modified_seconds"),
                list("source_modified_nanoseconds"),
                ("/index/tags/a/sample".to_owned(), vec![2]),
            ])
        );
    }

    #[test]
    fn the_policy_decides_what_is_known_about_the_file() {
        let state = |fingerprint| {
            let plan = Synthetic::new([array_stream("a")])
                .array("a", 1, &[1])
                .fingerprint(fingerprint)
                .plan();
            facts(&plan, 0)
                .into_iter()
                .filter(|(name, _)| {
                    [
                        "source_size",
                        "source_modified_seconds",
                        "source_blake3",
                    ]
                    .contains(name)
                })
                .collect::<Vec<_>>()
        };
        let hashed = Fingerprint::ContentHash {
            length: ByteCount::new(9),
            digest: ContentDigest::new([0xab; 32]),
        };

        assert_eq!(state(Fingerprint::Unchecked), []);
        assert_eq!(
            state(hashed),
            [
                ("source_blake3", texts([&"ab".repeat(32)])),
                ("source_size", Cells::unsigned([9])),
            ]
        );
    }

    #[test]
    fn a_time_that_has_no_stored_form_is_refused() {
        let plan = Synthetic::new([array_stream("a")])
            .array("a", 1, &[1])
            .fingerprint(Fingerprint::Metadata {
                length: ByteCount::new(1),
                modified: ModificationTime::from_unix_nanoseconds(
                    i128::MAX,
                ),
            })
            .plan();

        assert_eq!(
            provenance(&plan).unwrap_err(),
            ProvenanceError::TimeOutOfRange {
                path: "in/a1".into()
            }
        );
    }

    #[test]
    fn every_field_has_the_kind_it_declares() {
        let plan = Synthetic::new([
            with_companion(array_stream("a")),
            table_stream("t"),
        ])
        .array("a", 1, &[3])
        .table("t", 1, 4)
        .plan();
        let empty = empty_columns();
        let names: BTreeSet<_> = empty
            .iter()
            .map(|column| column.name)
            .collect();
        assert_eq!(names.len(), empty.len());

        for stream in provenance(&plan).unwrap() {
            assert_eq!(stream.columns.len(), empty.len());
            for (column, empty) in stream.columns.iter().zip(&empty) {
                assert_eq!(
                    (column.name, column.kind),
                    (empty.name, empty.kind)
                );
                if let Some(cells) = &column.cells {
                    assert_eq!(cells.kind(), column.kind);
                    assert_eq!(cells.length(), stream.length);
                }
            }
        }
    }
}
