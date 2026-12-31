//! Plans for sources that are described but do not exist.
//!
//! Writing an output needs a plan and loaded values, but no source file.

use std::num::NonZeroUsize;
use std::path::Path;

use dass::domain::batch::BatchLimits;
use dass::domain::compression::{ArrayCompression, DeflateLevel};
use dass::domain::count::ByteCount;
use dass::domain::datatype::DataType;
use dass::domain::destination::Placement;
use dass::domain::manifest::{Candidate, Inspection, Manifest};
use dass::domain::ordering::{
    Direction, OrderField, OrderingSpec, TagOrder,
};
use dass::domain::output_target::{StreamOutput, TableName};
use dass::domain::payload::Payload;
use dass::domain::plan::{
    CollectionName, DraftPlan, PlannedStream, ValidatedPlan,
};
use dass::domain::source_root::SourceRoots;
use dass::domain::stability::{Fingerprint, StabilityPolicy};
use dass::domain::stream::{StreamDef, StreamSet};
use dass::domain::tag_output::TagOutput;
use dass::output::{
    CHUNK_CACHE, Complete, CreateError, CreationTime, Destination,
    OutputInProgress, OutputPaths, PublishError, RunFacts,
    WriteError,
};
use dass::payload::LoadedPayload;
use nonempty::nonempty;

use super::{UNSIGNED, definition, stream_name, tag};

/// An array stream with the tag `sample` in a compressed dataset of its own.
pub(crate) fn array_stream(name: &str) -> StreamDef {
    let mut stream = StreamDef {
        tag_output: TagOutput::Companion,
        ..definition(name, &[("sample", UNSIGNED)])
    };
    if let StreamOutput::Array { compression, .. } =
        &mut stream.output
    {
        *compression =
            ArrayCompression::Deflate(DeflateLevel::FASTEST);
    }
    stream
}

pub(crate) fn table_stream(name: &str) -> StreamDef {
    StreamDef {
        output: StreamOutput::Table {
            table: TableName::try_new(name).unwrap(),
        },
        ..array_stream(name)
    }
}

/// Plan sources that are given as stream, sample and content, in batches of
/// one.
pub(crate) fn plan(
    streams: impl IntoIterator<Item = StreamDef>,
    sources: impl IntoIterator<Item = (&'static str, u32, Payload)>,
) -> ValidatedPlan {
    plan_tagged(streams, &[], sources)
}

/// Plan sources like [`plan`], all of which have these `tags` as well.
pub(crate) fn plan_tagged(
    streams: impl IntoIterator<Item = StreamDef>,
    tags: &[(&str, &str)],
    sources: impl IntoIterator<Item = (&'static str, u32, Payload)>,
) -> ValidatedPlan {
    let roots = SourceRoots::try_new(["/data".into()]).unwrap();
    let root = roots.iter().next().unwrap();
    let mut payloads = Vec::new();
    let candidates: Vec<_> = sources
        .into_iter()
        .map(|(stream, sample, payload)| {
            let path = root
                .locate(format!("{stream}{sample}"))
                .unwrap();
            payloads.push((path.clone(), payload));
            Candidate::matched(
                stream_name(stream),
                path,
                tags.iter()
                    .map(|(name, text)| {
                        (tag(name), (*text).to_owned())
                    })
                    .chain([(tag("sample"), sample.to_string())]),
            )
        })
        .collect();
    let streams =
        StreamSet::try_new(streams, [tag("sample")]).unwrap();
    let accepted =
        Manifest::try_new(streams, roots.clone(), candidates)
            .unwrap();
    payloads.sort_by(|(a, _), (b, _)| a.cmp(b));
    let inspected: Vec<_> = accepted
        .sources()
        .iter()
        .map(|source| {
            let position = payloads
                .binary_search_by(|(path, _)| path.cmp(source.path()))
                .unwrap();
            let payload = payloads[position].1.clone();
            let size = size(&payload);
            let inspection = Inspection::try_new(
                payload,
                size,
                Fingerprint::Unchecked,
            )
            .unwrap();
            source.clone().inspected(inspection)
        })
        .collect();
    let ordering = OrderingSpec::ByTags(
        TagOrder::try_new(nonempty![OrderField {
            name: tag("sample"),
            direction: Direction::Ascending,
        }])
        .unwrap(),
    );
    DraftPlan {
        collection: CollectionName::try_new("described").unwrap(),
        alignment: Vec::new(),
        ordering,
        batch_limits: BatchLimits::Files(NonZeroUsize::MIN),
        stability: StabilityPolicy::Unchecked,
        chunk_cache: CHUNK_CACHE,
        manifest: accepted.inspected(inspected).unwrap(),
    }
    .validate()
    .unwrap()
}

/// The size of the values in memory, with short texts.
fn size(payload: &Payload) -> ByteCount {
    const TEXT: u64 = 48;
    let width = |datatype: DataType| {
        datatype
            .width()
            .map_or(TEXT, ByteCount::get)
    };
    let (count, width) = match payload {
        Payload::Array { shape, datatype } => {
            (shape.element_count().unwrap(), width(*datatype))
        }
        Payload::Table { schema, rows } => {
            let columns = schema.columns().iter();
            (
                *rows,
                columns
                    .map(|column| width(column.datatype))
                    .sum(),
            )
        }
    };
    ByteCount::of_elements(count, ByteCount::new(width)).unwrap()
}

/// Write the values that `load` returns for each source of `plan`.
pub(crate) fn written<'p>(
    plan: &'p ValidatedPlan,
    path: &Path,
    load: impl Fn(&Placement) -> LoadedPayload,
) -> Result<OutputInProgress<'p>, WriteError> {
    let paths = OutputPaths::try_new(path).unwrap();
    let start = OutputInProgress::create(
        plan,
        Destination::try_new(paths)?,
        RunFacts {
            tool_version: "1".to_owned(),
            created: CreationTime::from_unix_seconds(0),
            configuration: String::new(),
        },
    )
    .map_err(|error| match error {
        CreateError::Refused(cause)
        | CreateError::Interrupted { cause, .. } => cause,
        CreateError::NotWithdrawn { cause, .. } => cause.into(),
    })?;
    plan.planned()
        .iter()
        .flat_map(PlannedStream::placements)
        .try_fold(start, |output, placement| {
            output.write(placement, load(placement))
        })
}

/// Write, verify and publish the output of `plan`.
pub(crate) fn collect(
    plan: &ValidatedPlan,
    path: &Path,
    load: impl Fn(&Placement) -> LoadedPayload,
) -> Result<Complete, WriteError> {
    written(plan, path, load)?
        .verify()?
        .publish()
        .map_err(|error| match error {
            PublishError::Unconfirmed(cause)
            | PublishError::Unnamed(cause) => cause,
        })
}
