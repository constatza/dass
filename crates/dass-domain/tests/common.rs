//! Builder that turns short descriptions of synthetic files into a plan.
//!
//! Every value passes through the public domain constructors, so tests
//! exercise the same path as real files, from raw captured text onwards.

#![cfg(test)]
#![allow(
    dead_code,
    reason = "each test crate uses a subset of these test-only helpers"
)]

// The same file as in the tests of the program, so that both agree on what a
// path looks like.
#[path = "../../../tests/common/portable.rs"]
mod portable;

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use dass_domain::alignment::{AlignmentGroup, GroupName};
use dass_domain::batch::{Batch, BatchLimits};
use dass_domain::compression::ArrayCompression;
use dass_domain::count::{ByteCount, ElementCount};
use dass_domain::datatype::{DataType, DatatypePolicy};
use dass_domain::diagnostic::Diagnostic;
use dass_domain::manifest::{
    AcceptedSource, Candidate, InspectedSource, Inspection, Manifest,
    RejectionReason,
};
use dass_domain::match_tags::MatchTags;
use dass_domain::operation::CollectionOperation;
use dass_domain::ordering::{
    Direction, ExplicitOrder, OrderField, OrderingSpec, TagOrder,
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
use dass_domain::planned_output::{PlannedArray, PlannedOutput};
use dass_domain::schema::{TagSchema, TagSpec};
use dass_domain::shape::Shape;
use dass_domain::source_path::SourcePath;
use dass_domain::source_root::SourceRoots;
use dass_domain::stability::{
    Fingerprint, ModificationTime, StabilityPolicy,
};
use dass_domain::storage_layout::Chunking;
use dass_domain::stream::{
    StreamDef, StreamMatching, StreamName, StreamSet,
};
use dass_domain::tag_output::TagOutput;
use dass_domain::tags::TagName;
use nonempty::NonEmpty;
pub(crate) use portable::portable;

/// An unsigned tag of any length.
pub(crate) const UNSIGNED: TagSpec =
    TagSpec::Unsigned { digits: None };

/// Row-wise concatenation.
pub(crate) const ROWS: CollectionOperation =
    CollectionOperation::CONCATENATE_ROWS;

/// Chunks of at most eight `f64` values, small enough to be divided.
pub(crate) const CHUNKING: Chunking =
    Chunking::TargetSize(ByteCount::new(64));

/// One synthetic file with its raw captured tags and metadata.
#[derive(Debug, Clone)]
pub(crate) struct SyntheticFile {
    pub(crate) stream: StreamName,
    pub(crate) path: SourcePath,
    pub(crate) captures: Vec<(TagName, String)>,
    pub(crate) payload: Payload,
    pub(crate) decoded_size: ByteCount,
    pub(crate) fingerprint: Fingerprint,
}

/// Streams, files and settings that together make one draft plan.
///
/// Fields are public so that a test can change exactly what it is about.
#[derive(Debug, Clone)]
pub(crate) struct Collection {
    pub(crate) streams: Vec<StreamDef>,
    pub(crate) match_tags: Vec<TagName>,
    pub(crate) files: Vec<SyntheticFile>,
    pub(crate) mismatched: Vec<(StreamName, SourcePath)>,
    pub(crate) groups: Vec<(&'static str, Vec<StreamName>)>,
    pub(crate) order: Vec<(TagName, Direction)>,
    pub(crate) explicit_order: Option<Vec<&'static str>>,
    pub(crate) limits: BatchLimits,
    pub(crate) roots: SourceRoots,
    pub(crate) stability: StabilityPolicy,
    pub(crate) chunk_cache: ByteCount,
}

pub(crate) fn tag(name: &str) -> TagName {
    TagName::try_new(name).unwrap()
}

pub(crate) fn stream_name(name: &str) -> StreamName {
    StreamName::try_new(name).unwrap()
}

pub(crate) fn roots(paths: &[&str]) -> SourceRoots {
    SourceRoots::try_new(paths.iter().map(Into::into)).unwrap()
}

/// The file `relative` below the only root of a default collection.
pub(crate) fn path(relative: &str) -> SourcePath {
    path_in(&roots(&["/data"]), 0, relative)
}

/// The file `relative` below the root at `index` of `roots`.
pub(crate) fn path_in(
    roots: &SourceRoots,
    index: usize,
    relative: &str,
) -> SourcePath {
    roots
        .iter()
        .nth(index)
        .unwrap()
        .locate(relative)
        .unwrap()
}

/// The state of a file of `size` bytes, always modified at one moment.
pub(crate) fn metadata(size: u64) -> Fingerprint {
    Fingerprint::Metadata {
        length: ByteCount::new(size),
        modified: ModificationTime::from_unix_nanoseconds(1),
    }
}

pub(crate) fn schema(declarations: &[(&str, TagSpec)]) -> TagSchema {
    TagSchema::try_new(
        declarations
            .iter()
            .map(|(name, spec)| (tag(name), spec.clone())),
    )
    .unwrap()
}

/// A required, exact stream with an unsigned `sample` tag, stored as an
/// array in `/data/<name>`.
pub(crate) fn array_stream(
    name: &str,
    operation: CollectionOperation,
) -> StreamDef {
    StreamDef {
        name: stream_name(name),
        schema: schema(&[("sample", UNSIGNED)]),
        matching: StreamMatching::default(),
        output: StreamOutput::Array {
            dataset: DatasetPath::try_new(&format!("/data/{name}"))
                .unwrap(),
            operation,
            datatype: DatatypePolicy::Exact,
            chunking: CHUNKING,
            compression: ArrayCompression::None,
        },
        tag_output: TagOutput::Disabled,
    }
}

/// Like [`array_stream`] by rows, but converted to `target`.
pub(crate) fn converted_stream(
    name: &str,
    target: DataType,
) -> StreamDef {
    StreamDef {
        output: StreamOutput::Array {
            dataset: DatasetPath::try_new("/data/typed").unwrap(),
            operation: ROWS,
            datatype: DatatypePolicy::Target(target),
            chunking: CHUNKING,
            compression: ArrayCompression::None,
        },
        ..array_stream(name, ROWS)
    }
}

/// Like [`array_stream`], but stored as the Parquet table `<name>`.
pub(crate) fn table_stream(name: &str) -> StreamDef {
    StreamDef {
        output: StreamOutput::Table {
            table: TableName::try_new(name).unwrap(),
        },
        ..array_stream(name, ROWS)
    }
}

pub(crate) fn matching(
    stream: StreamDef,
    matching: StreamMatching,
) -> StreamDef {
    StreamDef { matching, ..stream }
}

pub(crate) fn array(shape: &[u64], datatype: DataType) -> Payload {
    Payload::Array {
        shape: Shape::new(shape.to_vec()),
        datatype,
    }
}

pub(crate) fn table(
    columns: &[(&str, DataType)],
    rows: u64,
) -> Payload {
    let columns = columns
        .iter()
        .map(|(name, datatype)| Column {
            name: (*name).to_owned(),
            datatype: *datatype,
            nullability: Nullability::Required,
        });
    Payload::Table {
        schema: TableSchema::try_new(
            NonEmpty::collect(columns).unwrap(),
        )
        .unwrap(),
        rows: ElementCount::new(rows),
    }
}

pub(crate) fn files_limit(files: usize) -> BatchLimits {
    BatchLimits::Files(NonZeroUsize::new(files).unwrap())
}

impl Collection {
    /// Match `streams` by `sample`, ordered ascending, one file per batch.
    pub(crate) fn new(
        streams: impl IntoIterator<Item = StreamDef>,
    ) -> Self {
        Self {
            streams: streams.into_iter().collect(),
            match_tags: vec![tag("sample")],
            files: Vec::new(),
            mismatched: Vec::new(),
            groups: Vec::new(),
            order: vec![(tag("sample"), Direction::Ascending)],
            explicit_order: None,
            limits: files_limit(1),
            roots: roots(&["/data"]),
            stability: StabilityPolicy::default(),
            chunk_cache: ByteCount::ZERO,
        }
    }

    /// Add `<stream>-<sample>.dat` holding `payload` of `size` bytes.
    pub(crate) fn file(
        self,
        stream: &str,
        sample: &str,
        payload: Payload,
        size: u64,
    ) -> Self {
        let file = format!("{stream}-{sample}.dat");
        self.tagged(
            stream,
            &file,
            &[("sample", sample)],
            payload,
            size,
        )
    }

    /// Add an `f64` array file of the given shape.
    pub(crate) fn array(
        self,
        stream: &str,
        sample: &str,
        shape: &[u64],
    ) -> Self {
        let size = shape
            .iter()
            .product::<u64>()
            .strict_mul(8);
        self.file(stream, sample, array(shape, DataType::F64), size)
    }

    /// Add a file with an explicit path and tags.
    pub(crate) fn tagged(
        mut self,
        stream: &str,
        file: &str,
        captures: &[(&str, &str)],
        payload: Payload,
        size: u64,
    ) -> Self {
        self.files.push(SyntheticFile {
            stream: stream_name(stream),
            path: path(file),
            captures: captures
                .iter()
                .map(|(name, raw)| (tag(name), (*raw).to_owned()))
                .collect(),
            payload,
            decoded_size: ByteCount::new(size),
            fingerprint: metadata(size),
        });
        self
    }

    pub(crate) fn aligned(
        mut self,
        group: &'static str,
        members: &[&str],
    ) -> Self {
        let members = members
            .iter()
            .map(|name| stream_name(name))
            .collect();
        self.groups.push((group, members));
        self
    }

    pub(crate) fn limits(mut self, limits: BatchLimits) -> Self {
        self.limits = limits;
        self
    }

    pub(crate) fn stream_set(&self) -> StreamSet {
        StreamSet::try_new(
            self.streams.clone(),
            self.match_tags.clone(),
        )
        .unwrap()
    }

    /// What discovery reports about the files, in their listed order.
    pub(crate) fn candidates(&self) -> Vec<Candidate> {
        let matched = self.files.iter().map(|file| {
            Candidate::matched(
                file.stream.clone(),
                file.path.clone(),
                file.captures.clone(),
            )
        });
        let mismatched =
            self.mismatched
                .iter()
                .map(|(name, path)| {
                    Candidate::rejected(
                        name.clone(),
                        path.clone(),
                        RejectionReason::PatternMismatch {
                            pattern: format!("{name}-{{sample}}.dat"),
                        },
                    )
                });
        matched.chain(mismatched).collect()
    }

    pub(crate) fn accepted(
        &self,
    ) -> Result<Manifest<AcceptedSource>, NonEmpty<Diagnostic>> {
        Manifest::try_new(
            self.stream_set(),
            self.roots.clone(),
            self.candidates(),
        )
    }

    /// Attach to each of `sources` the metadata of the file that it was
    /// accepted from.
    pub(crate) fn inspect(
        &self,
        sources: &[AcceptedSource],
    ) -> Vec<InspectedSource> {
        // A search through the list for every source would take longer than
        // planning them. The first of equal files counts, so it comes last.
        let files: BTreeMap<_, _> = self
            .files
            .iter()
            .rev()
            .map(|file| ((&file.stream, &file.path), file))
            .collect();
        sources
            .iter()
            .map(|source| {
                let file = files[&(source.stream(), source.path())];
                let inspection = Inspection::try_new(
                    file.payload.clone(),
                    file.decoded_size,
                    file.fingerprint,
                )
                .unwrap();
                source.clone().inspected(inspection)
            })
            .collect()
    }

    /// Accept, reject and inspect the files as a shell would.
    pub(crate) fn draft(
        &self,
    ) -> Result<DraftPlan, NonEmpty<Diagnostic>> {
        let accepted = self.accepted()?;
        let inspected = self.inspect(accepted.sources());
        let manifest = accepted.inspected(inspected)?;
        let streams = manifest.streams().clone();
        Ok(DraftPlan {
            collection: CollectionName::try_new("example").unwrap(),
            alignment: self
                .groups
                .iter()
                .map(|(name, members)| {
                    AlignmentGroup::try_new(
                        GroupName::try_new(*name).unwrap(),
                        members.clone(),
                    )
                    .unwrap()
                })
                .collect(),
            ordering: self.ordering(&streams),
            batch_limits: self.limits,
            stability: self.stability,
            chunk_cache: self.chunk_cache,
            manifest,
        })
    }

    pub(crate) fn plan(
        &self,
    ) -> Result<ValidatedPlan, NonEmpty<Diagnostic>> {
        self.draft()?.validate()
    }

    /// Plan and return the errors as text.
    pub(crate) fn errors(&self) -> Vec<String> {
        self.plan()
            .unwrap_err()
            .iter()
            .map(portable)
            .collect()
    }

    /// Plan and return the stable codes of the errors.
    pub(crate) fn error_codes(&self) -> Vec<&'static str> {
        self.plan()
            .unwrap_err()
            .iter()
            .map(Diagnostic::code)
            .collect()
    }

    fn ordering(&self, streams: &StreamSet) -> OrderingSpec {
        if let Some(samples) = &self.explicit_order {
            let records = NonEmpty::collect(
                samples
                    .iter()
                    .map(|raw| sample(streams, raw)),
            )
            .unwrap();
            return OrderingSpec::Explicit(
                ExplicitOrder::try_new(records).unwrap(),
            );
        }
        let fields =
            NonEmpty::collect(self.order.iter().cloned().map(
                |(name, direction)| OrderField { name, direction },
            ))
            .unwrap();
        OrderingSpec::ByTags(TagOrder::try_new(fields).unwrap())
    }
}

/// The match tags of the record `sample=<raw>`.
pub(crate) fn sample(streams: &StreamSet, raw: &str) -> MatchTags {
    streams
        .match_tag_names()
        .normalize([(tag("sample"), raw)])
        .unwrap()
}

pub(crate) fn planned<'a>(
    plan: &'a ValidatedPlan,
    stream: &str,
) -> &'a PlannedStream {
    plan.planned_stream(&stream_name(stream))
        .unwrap()
}

/// The planned records as text, in output order.
pub(crate) fn record_order(plan: &ValidatedPlan) -> Vec<String> {
    plan.records()
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// The file names of one stream, grouped by batch.
pub(crate) fn batched_files(
    plan: &ValidatedPlan,
    stream: &str,
) -> Vec<Vec<String>> {
    match planned(plan, stream).output() {
        PlannedOutput::Array(array) => file_names(array.batches()),
        PlannedOutput::Table(table) => file_names(table.batches()),
    }
}

fn file_names<P>(batches: &NonEmpty<Batch<P>>) -> Vec<Vec<String>> {
    batches
        .iter()
        .map(|batch| {
            batch
                .contributions()
                .iter()
                .map(|contribution| {
                    contribution
                        .placement()
                        .source()
                        .path()
                        .relative()
                        .display()
                        .to_string()
                })
                .collect()
        })
        .collect()
}

/// The `(offset, length)` pairs of one stream, in output order.
pub(crate) fn ranges(
    plan: &ValidatedPlan,
    stream: &str,
) -> Vec<(u64, u64)> {
    planned(plan, stream)
        .placements()
        .map(|placement| {
            let range = placement.range();
            (range.offset().get(), range.length().get())
        })
        .collect()
}

/// The array output of one stream.
pub(crate) fn array_output<'a>(
    plan: &'a ValidatedPlan,
    stream: &str,
) -> &'a PlannedArray {
    match planned(plan, stream).output() {
        PlannedOutput::Array(array) => array,
        PlannedOutput::Table(_) => panic!("{stream} is a table"),
    }
}

/// The shape of one stream's output; a table is `[rows, columns]`.
pub(crate) fn output_shape(
    plan: &ValidatedPlan,
    stream: &str,
) -> Vec<u64> {
    match planned(plan, stream).output() {
        PlannedOutput::Array(array) => {
            array.shape().dimensions().to_vec()
        }
        PlannedOutput::Table(table) => {
            let columns = table.schema().columns().len();
            vec![table.rows().get(), u64::try_from(columns).unwrap()]
        }
    }
}
