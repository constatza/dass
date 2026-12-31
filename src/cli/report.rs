//! The results of the commands as text or JSON; pure.

use std::fmt::Write as _;
use std::path::Path;

use dass::document::{DocumentError, PlanDocument, SCHEMA_VERSION};
use dass::domain::batch::Batch;
use dass::domain::compression::ArrayCompression;
use dass::domain::plan::{PlannedStream, ValidatedPlan};
use dass::domain::planned_output::PlannedOutput;
use dass::domain::storage_layout::StorageLayout;
use dass::orchestration::PlannedCollection;
use dass::output::{StoredCollection, StoredContent, StoredStream};
use serde::Serialize;

use super::reporter::Format;

/// What `validate` and `collect` found or made.
#[derive(Debug, Serialize)]
struct Summary {
    schema_version: u64,
    collection: String,
    streams: usize,
    records: usize,
    sources: usize,
    /// The finished collection, or nothing if none was made.
    output: Option<String>,
}

impl Summary {
    fn of(plan: &ValidatedPlan, output: Option<&Path>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            collection: plan.collection().to_string(),
            streams: plan.planned().len(),
            records: plan.records().len(),
            sources: plan
                .planned()
                .iter()
                .map(|stream| stream.placements().count())
                .sum(),
            output: output.map(shown),
        }
    }

    fn totals(&self) -> String {
        format!(
            "streams: {}, records: {}, sources: {}",
            self.streams, self.records, self.sources
        )
    }

    fn to_json(&self) -> Result<String, DocumentError> {
        dass::document::to_json(self)
    }
}

/// What `plan` found: the plan, and what only this run knows.
#[derive(Debug, Serialize)]
struct PlanResult {
    schema_version: u64,
    /// Where `collect` would write to.
    output: String,
    /// The number of files below the source roots, including those that no
    /// stream uses.
    files_found: usize,
    plan: PlanDocument,
}

/// What `inspect` found.
#[derive(Debug, Serialize)]
struct StoredResult {
    schema_version: u64,
    collection: String,
    directory: String,
    tool_version: String,
    /// Seconds since the start of 1970 in UTC.
    creation_time: u64,
    records: u64,
    streams: Vec<StoredStreamResult>,
}

#[derive(Debug, Serialize)]
struct StoredStreamResult {
    name: String,
    sources: usize,
    /// The file below the directory.
    file: String,
    /// The path of the dataset or the name of the table.
    object: String,
    content: ContentResult,
    tags: Option<String>,
}

/// What a dataset or table contains. A Parquet file does not say which
/// columns were declared as complete, so this has no entry for it.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum ContentResult {
    Array {
        shape: Vec<u64>,
        datatype: String,
    },
    Table {
        rows: u64,
        columns: Vec<ColumnResult>,
    },
}

#[derive(Debug, Serialize)]
struct ColumnResult {
    name: String,
    datatype: String,
}

impl StoredResult {
    fn of(collection: &StoredCollection) -> Self {
        let streams = collection.streams().iter();
        Self {
            schema_version: SCHEMA_VERSION,
            collection: collection.name().to_owned(),
            directory: shown(collection.directory()),
            tool_version: collection.tool_version().to_owned(),
            creation_time: collection.created().unix_seconds(),
            records: collection.records(),
            streams: streams
                .map(StoredStreamResult::of)
                .collect(),
        }
    }
}

impl StoredStreamResult {
    fn of(stream: &StoredStream) -> Self {
        Self {
            name: stream.name.clone(),
            sources: stream.sources,
            file: stream.artifact.to_string(),
            object: stream.object.clone(),
            content: match &stream.content {
                StoredContent::Array { shape, datatype } => {
                    ContentResult::Array {
                        shape: shape.dimensions().to_vec(),
                        datatype: datatype.clone(),
                    }
                }
                StoredContent::Table { rows, columns } => {
                    ContentResult::Table {
                        rows: *rows,
                        columns: columns
                            .iter()
                            .map(|column| ColumnResult {
                                name: column.name.clone(),
                                datatype: column.datatype.clone(),
                            })
                            .collect(),
                    }
                }
            },
            tags: stream.tags.clone(),
        }
    }
}

/// Describe the whole plan.
///
/// Equal plans give equal texts.
pub(super) fn plan(
    collection: &PlannedCollection,
    format: Format,
) -> Result<String, DocumentError> {
    match format {
        Format::Text => Ok(plan_text(collection)),
        Format::Json => dass::document::to_json(&PlanResult {
            schema_version: SCHEMA_VERSION,
            output: shown(
                collection
                    .configuration()
                    .output()
                    .path(),
            ),
            files_found: collection.files().found,
            plan: PlanDocument::of(collection.plan())?,
        }),
    }
}

fn plan_text(collection: &PlannedCollection) -> String {
    let plan = collection.plan();
    let files = collection.files();
    let records: Vec<_> = plan
        .records()
        .iter()
        .enumerate()
        .map(|(position, tags)| format!("  {position}: {tags}\n"))
        .collect();
    let streams: Vec<_> = plan
        .planned()
        .iter()
        .map(stream)
        .collect();
    format!(
        "collection \"{}\" into {}\n\
         files found: {}, sources: {}\n\
         estimated output size: {}\n\
         estimated active memory: {}\n\
         source check: {}\n\
         records left out: {}\n\
         records: {}\n{}\n{}",
        plan.collection(),
        collection
            .configuration()
            .output()
            .path()
            .display(),
        files.found,
        files.accepted,
        plan.estimated_output_size(),
        plan.estimated_active_memory(),
        plan.stability(),
        plan.dropped().len(),
        plan.records().len(),
        records.concat(),
        streams.join("\n"),
    )
}

/// Say that the sources can be collected.
pub(super) fn valid(
    plan: &ValidatedPlan,
    format: Format,
) -> Result<String, DocumentError> {
    let summary = Summary::of(plan, None);
    match format {
        Format::Text => Ok(format!(
            "collection \"{}\" is valid: {}\n",
            summary.collection,
            summary.totals()
        )),
        Format::Json => summary.to_json(),
    }
}

/// Say that the collection at `path` is finished.
pub(super) fn complete(
    plan: &ValidatedPlan,
    path: &Path,
    format: Format,
) -> Result<String, DocumentError> {
    let summary = Summary::of(plan, Some(path));
    match format {
        Format::Text => Ok(format!(
            "collection \"{}\" is complete: {}\n{}\n",
            summary.collection,
            summary.totals(),
            path.display()
        )),
        Format::Json => summary.to_json(),
    }
}

/// Describe a finished collection.
pub(super) fn stored(
    collection: &StoredCollection,
    format: Format,
) -> Result<String, DocumentError> {
    match format {
        Format::Text => Ok(stored_text(collection)),
        Format::Json => {
            dass::document::to_json(&StoredResult::of(collection))
        }
    }
}

fn stored_text(collection: &StoredCollection) -> String {
    let streams: Vec<_> = collection
        .streams()
        .iter()
        .map(|stream| {
            let content = match &stream.content {
                StoredContent::Array { shape, datatype } => format!(
                    "dataset {} in {}: {datatype} {shape}",
                    stream.object, stream.artifact
                ),
                StoredContent::Table { rows, columns } => {
                    let columns: Vec<_> = columns
                        .iter()
                        .map(|column| {
                            format!(
                                "{} {}",
                                column.name, column.datatype
                            )
                        })
                        .collect();
                    format!(
                        "table {}: {rows} rows of ({})",
                        stream.artifact,
                        columns.join(", ")
                    )
                }
            };
            let tags = stream
                .tags
                .as_ref()
                .map_or_else(String::new, |tags| {
                    format!("  tags: {tags}\n")
                });
            format!(
                "stream \"{}\": {} sources\n  {content}\n{tags}",
                stream.name, stream.sources
            )
        })
        .collect();
    format!(
        "collection \"{}\" in {} is complete\n\
         made by: dass {}\n\
         creation time: {} seconds since 1970\n\
         records: {}\n\n{}",
        collection.name(),
        collection.directory().display(),
        collection.tool_version(),
        collection.created().unix_seconds(),
        collection.records(),
        streams.join("\n"),
    )
}

/// Describe one stream: what is created, and what is loaded when.
fn stream(stream: &PlannedStream) -> String {
    let definition = stream.definition();
    let (target, batches) = match stream.output() {
        PlannedOutput::Array(array) => (
            format!(
                "dataset {}: {} {}, {}, {}",
                array.dataset(),
                array.datatype(),
                array.shape(),
                layout(array.layout()),
                compression(array.compression()),
            ),
            batches(array.batches()),
        ),
        PlannedOutput::Table(table) => (
            format!(
                "table {}: {} rows of {}",
                table.table(),
                table.rows(),
                table.schema()
            ),
            batches(table.batches()),
        ),
    };
    let tags = stream
        .companion_tags()
        .map_or("", |_| "  tags are written beside it\n");
    format!(
        "stream \"{}\": {}\n  {target}\n{tags}{batches}",
        definition.name,
        stream.output().operation(),
    )
}

/// List the sources of each batch with the positions they fill.
fn batches<'b, P: 'b>(
    batches: impl IntoIterator<Item = &'b Batch<P>>,
) -> String {
    let mut text = String::new();
    for (index, batch) in batches.into_iter().enumerate() {
        // Writing to a `String` cannot fail.
        writeln!(
            text,
            "  batch {index}, at most {} to load",
            batch.decoded_size()
        )
        .ok();
        for contribution in batch.contributions() {
            let placement = contribution.placement();
            let range = placement.range();
            writeln!(
                text,
                "    record {}, positions {}..{}: {}",
                placement.record().index(),
                range.offset(),
                range.end(),
                placement.source().path(),
            )
            .ok();
        }
    }
    text
}

/// Write a path of this system as text.
fn shown(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn layout(layout: &StorageLayout) -> String {
    match layout {
        StorageLayout::Contiguous => "not chunked".to_owned(),
        StorageLayout::Chunked(shape) => format!("chunks {shape}"),
    }
}

fn compression(compression: ArrayCompression) -> String {
    match compression {
        ArrayCompression::None => "not compressed".to_owned(),
        ArrayCompression::Deflate(level) => {
            format!("deflate {}", level.get())
        }
    }
}
