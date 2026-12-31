//! Small plans for the unit tests, made from described files.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::path::PathBuf;

use dass_domain::batch::BatchLimits;
use dass_domain::compression::{ArrayCompression, DeflateLevel};
use dass_domain::count::{ByteCount, ElementCount};
use dass_domain::datatype::{DataType, DatatypePolicy};
use dass_domain::destination::Placement;
use dass_domain::manifest::{Candidate, Inspection, Manifest};
use dass_domain::operation::CollectionOperation;
use dass_domain::ordering::{
    Direction, OrderField, OrderingSpec, TagOrder,
};
use dass_domain::output_target::{
    DatasetPath, StreamOutput, TableName,
};
use dass_domain::payload::{
    Column, Nullability, Payload, TableSchema,
};
use dass_domain::plan::{
    CollectionName, DraftPlan, PlannedStream, ValidatedPlan,
};
use dass_domain::schema::{TagSchema, TagSpec};
use dass_domain::shape::{Axis, Shape};
use dass_domain::source_root::SourceRoots;
use dass_domain::stability::{Fingerprint, ModificationTime};
use dass_domain::storage_layout::Chunking;
use dass_domain::stream::{
    StreamDef, StreamMatching, StreamName, StreamSet,
};
use dass_domain::tag_output::TagOutput;
use dass_domain::tags::{TagName, Tags};
use ndarray::{ArrayD, IxDyn};
use nonempty::nonempty;
use polars::df;

use super::record::{CreationTime, RunFacts};
use crate::payload::{LoadedArray, LoadedPayload, LoadedTable};

/// A size of the chunk cache that is not the usual one.
pub(super) const SMALL_CACHE: ByteCount = ByteCount::new(1 << 20);

/// The fastest compression.
pub(super) const DEFLATE: ArrayCompression =
    ArrayCompression::Deflate(DeflateLevel::FASTEST);

/// Streams with described files, matched and ordered by the tag `sample`.
pub(super) struct Synthetic {
    streams: Vec<StreamDef>,
    files: Vec<DescribedFile>,
    /// The position of the root that contains the files added next.
    root: usize,
    /// The tag `label` of the files added next.
    label: Option<String>,
    fingerprint: Option<Fingerprint>,
}

struct DescribedFile {
    stream: StreamName,
    sample: u32,
    root: usize,
    label: Option<String>,
    payload: Payload,
}

impl Synthetic {
    pub(super) fn new(
        streams: impl IntoIterator<Item = StreamDef>,
    ) -> Self {
        Self {
            streams: streams.into_iter().collect(),
            files: Vec::new(),
            root: 0,
            label: None,
            fingerprint: None,
        }
    }

    /// Put the files that follow into another root, `/data<root>`.
    pub(super) fn root(mut self, root: usize) -> Self {
        self.root = root;
        self
    }

    /// Give the files that follow this label. Their stream has to be
    /// [`labelled`].
    pub(super) fn label(mut self, label: &str) -> Self {
        self.label = Some(label.to_owned());
        self
    }

    /// Add an `f64` array.
    pub(super) fn array(
        self,
        stream: &str,
        sample: u32,
        shape: &[u64],
    ) -> Self {
        self.typed(stream, sample, shape, DataType::F64)
    }

    pub(super) fn typed(
        self,
        stream: &str,
        sample: u32,
        shape: &[u64],
        datatype: DataType,
    ) -> Self {
        let shape = Shape::new(shape.to_vec());
        self.file(stream, sample, Payload::Array { shape, datatype })
    }

    /// Add a table with the columns of [`rows`].
    pub(super) fn table(
        self,
        stream: &str,
        sample: u32,
        rows: u64,
    ) -> Self {
        self.table_of(stream, sample, table_schema(), rows)
    }

    /// Add a table with the columns of `schema`.
    pub(super) fn table_of(
        self,
        stream: &str,
        sample: u32,
        schema: TableSchema,
        rows: u64,
    ) -> Self {
        let payload = Payload::Table {
            schema,
            rows: ElementCount::new(rows),
        };
        self.file(stream, sample, payload)
    }

    /// Give every file this state instead of a size and a time.
    pub(super) fn fingerprint(
        mut self,
        fingerprint: Fingerprint,
    ) -> Self {
        self.fingerprint = Some(fingerprint);
        self
    }

    pub(super) fn plan(&self) -> ValidatedPlan {
        let last = self
            .files
            .iter()
            .map(|file| file.root)
            .max();
        let roots = SourceRoots::try_new(
            (0..=last.unwrap_or(0))
                .map(|root| format!("/data{root}").into()),
        )
        .unwrap();
        let sample = TagName::try_new("sample").unwrap();
        let label = TagName::try_new("label").unwrap();
        let candidates: Vec<_> = self
            .files
            .iter()
            .map(|file| {
                let root = roots.iter().nth(file.root).unwrap();
                Candidate::matched(
                    file.stream.clone(),
                    root.locate(file.name()).unwrap(),
                    file.label
                        .iter()
                        .map(|text| (label.clone(), text.clone()))
                        .chain([(
                            sample.clone(),
                            file.sample.to_string(),
                        )]),
                )
            })
            .collect();
        let streams = StreamSet::try_new(
            self.streams.clone(),
            [sample.clone()],
        )
        .unwrap();
        let accepted =
            Manifest::try_new(streams, roots.clone(), candidates)
                .unwrap();
        // The first of files with equal names counts, so it comes last.
        let files: BTreeMap<_, _> = self
            .files
            .iter()
            .rev()
            .map(|file| (PathBuf::from(file.name()), file))
            .collect();
        let inspected: Vec<_> = accepted
            .sources()
            .iter()
            .map(|source| {
                let file = files[source.path().relative()];
                source
                    .clone()
                    .inspected(self.inspection(&file.payload))
            })
            .collect();
        let manifest = accepted.inspected(inspected).unwrap();
        let ordering = OrderingSpec::ByTags(
            TagOrder::try_new(nonempty![OrderField {
                name: sample,
                direction: Direction::Ascending,
            }])
            .unwrap(),
        );
        DraftPlan {
            collection: CollectionName::try_new("example").unwrap(),
            alignment: Vec::new(),
            ordering,
            batch_limits: BatchLimits::Files(
                NonZeroUsize::new(2).unwrap(),
            ),
            stability: self.state(0).policy(),
            chunk_cache: SMALL_CACHE,
            manifest,
        }
        .validate()
        .unwrap()
    }

    fn file(
        mut self,
        stream: &str,
        sample: u32,
        payload: Payload,
    ) -> Self {
        self.files.push(DescribedFile {
            stream: stream_name(stream),
            sample,
            root: self.root,
            label: self.label.clone(),
            payload,
        });
        self
    }

    fn inspection(&self, payload: &Payload) -> Inspection {
        let size = match payload {
            Payload::Array { shape, datatype } => {
                let count = shape.element_count().unwrap().get();
                count.strict_mul(
                    datatype
                        .width()
                        .map_or(24, ByteCount::get),
                )
            }
            Payload::Table { rows, .. } => rows.get().strict_mul(100),
        };
        Inspection::try_new(
            payload.clone(),
            ByteCount::new(size),
            self.state(size),
        )
        .unwrap()
    }

    /// The state of a file, modified just before 1970 unless set otherwise.
    fn state(&self, size: u64) -> Fingerprint {
        self.fingerprint
            .unwrap_or(Fingerprint::Metadata {
                length: ByteCount::new(size),
                modified: ModificationTime::from_unix_nanoseconds(-1),
            })
    }
}

impl DescribedFile {
    /// The path below the root.
    fn name(&self) -> String {
        format!("in/{}{}", self.stream, self.sample)
    }
}

pub(super) fn stream_name(name: &str) -> StreamName {
    StreamName::try_new(name).unwrap()
}

/// Collect arrays by rows.
pub(super) fn array_stream(name: &str) -> StreamDef {
    dataset_stream(
        name,
        CollectionOperation::CONCATENATE_ROWS,
        DatatypePolicy::Exact,
    )
}

pub(super) fn stacked_stream(name: &str) -> StreamDef {
    dataset_stream(
        name,
        CollectionOperation::Stack,
        DatatypePolicy::Exact,
    )
}

/// Collect arrays along their second axis.
pub(super) fn columns_stream(name: &str) -> StreamDef {
    dataset_stream(
        name,
        CollectionOperation::Concatenate { axis: Axis::new(1) },
        DatatypePolicy::Exact,
    )
}

pub(super) fn converted_stream(
    name: &str,
    target: DataType,
) -> StreamDef {
    dataset_stream(
        name,
        CollectionOperation::CONCATENATE_ROWS,
        DatatypePolicy::Target(target),
    )
}

pub(super) fn table_stream(name: &str) -> StreamDef {
    StreamDef {
        output: StreamOutput::Table {
            table: TableName::try_new(name).unwrap(),
        },
        ..array_stream(name)
    }
}

pub(super) fn with_companion(stream: StreamDef) -> StreamDef {
    StreamDef {
        tag_output: TagOutput::Companion,
        ..stream
    }
}

/// Give `stream` the text tag `label` beside `sample`.
pub(super) fn labelled(stream: StreamDef) -> StreamDef {
    let name = |name| TagName::try_new(name).unwrap();
    StreamDef {
        schema: TagSchema::try_new([
            (name("sample"), TagSpec::Unsigned { digits: None }),
            (name("label"), TagSpec::String),
        ])
        .unwrap(),
        ..stream
    }
}

/// Let `stream` lack samples, and drop those that only it has.
pub(super) fn optional(stream: StreamDef) -> StreamDef {
    StreamDef {
        matching: StreamMatching::OptionalLeft,
        ..stream
    }
}

/// Compress the array of `stream` in this way.
pub(super) fn compressed(
    mut stream: StreamDef,
    declared: ArrayCompression,
) -> StreamDef {
    if let StreamOutput::Array { compression, .. } =
        &mut stream.output
    {
        *compression = declared;
    }
    stream
}

/// Every place of `plan`, in the order in which it is written.
pub(super) fn placements(plan: &ValidatedPlan) -> Vec<&Placement> {
    plan.planned()
        .iter()
        .flat_map(PlannedStream::placements)
        .collect()
}

/// The tags of the file of one sample.
pub(super) fn sample_tags(sample: u32) -> Tags {
    let tag = TagName::try_new("sample").unwrap();
    sample_schema()
        .extract([(tag, sample.to_string())])
        .unwrap()
}

pub(super) fn run_facts() -> RunFacts {
    RunFacts {
        tool_version: "1.2.3".to_owned(),
        created: CreationTime::from_unix_seconds(1_700_000_000),
        configuration: "name = \"example\"\n".to_owned(),
    }
}

/// An `f64` array of zeros.
pub(super) fn numbers(shape: &[usize]) -> LoadedPayload {
    LoadedPayload::Array(LoadedArray::F64(
        ArrayD::zeros(IxDyn(shape)).into(),
    ))
}

/// A table with this many rows, all without a note.
pub(super) fn rows(count: usize) -> LoadedPayload {
    LoadedPayload::Table(noted(&vec![(0.5, None); count]))
}

/// A table with these values of `x` and `note`.
pub(super) fn noted(rows: &[(f64, Option<&str>)]) -> LoadedTable {
    let (x, note): (Vec<_>, Vec<_>) = rows.iter().copied().unzip();
    let frame = df!("x" => x, "note" => note).unwrap();
    LoadedTable::try_new(table_schema(), frame).unwrap()
}

/// Collect arrays into `/data/<name>`, in chunks of 32 bytes without
/// compression.
pub(super) fn dataset_stream(
    name: &str,
    operation: CollectionOperation,
    datatype: DatatypePolicy,
) -> StreamDef {
    StreamDef {
        name: stream_name(name),
        schema: sample_schema(),
        matching: StreamMatching::default(),
        output: StreamOutput::Array {
            dataset: DatasetPath::try_new(&format!("/data/{name}"))
                .unwrap(),
            operation,
            datatype,
            chunking: Chunking::TargetSize(ByteCount::new(32)),
            compression: ArrayCompression::None,
        },
        tag_output: TagOutput::Disabled,
    }
}

fn sample_schema() -> TagSchema {
    let tag = TagName::try_new("sample").unwrap();
    TagSchema::try_new([(tag, TagSpec::Unsigned { digits: None })])
        .unwrap()
}

/// `x: f64, note: string?`
pub(super) fn table_schema() -> TableSchema {
    let column = |name: &str, datatype, nullability| Column {
        name: name.to_owned(),
        datatype,
        nullability,
    };
    TableSchema::try_new(nonempty![
        column("x", DataType::F64, Nullability::Required),
        column("note", DataType::String, Nullability::Nullable),
    ])
    .unwrap()
}
