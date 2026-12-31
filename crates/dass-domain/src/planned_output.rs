//! The complete output of one stream, for arrays and for tables.
//!
//! Planning checks that every source of a stream fits the declared output,
//! derives what the writer has to create, and places each source in it. An
//! array output holds array contributions only and a table output table
//! contributions only, so a writer never has to handle a mismatch.

use nonempty::NonEmpty;

use super::accumulate::{both, collect_all, try_map_all, zip};
use super::batch::{Batch, BatchError, BatchLimits, plan_batches};
use super::compression::ArrayCompression;
use super::count::{ByteCount, ElementCount};
use super::datatype::{Conversion, DataType, DatatypePolicy};
use super::destination::{
    ArrayPart, Contribution, DestinationRange, Placement, TablePart,
    combine_shapes, consecutive_ranges,
};
use super::diagnostic::Diagnostic;
use super::manifest::InspectedSource;
use super::operation::CollectionOperation;
use super::ordering::RecordPosition;
use super::output_target::{
    DatasetPath, OutputError, StreamOutput, TableName,
};
use super::payload::{Payload, PayloadKind, TableSchema};
use super::shape::Shape;
use super::storage_layout::{Chunking, StorageLayout, plan_layout};

/// The number of rows in each row group of a table, except for the last one.
///
/// A file needs memory for every group until it is finished, so there must
/// not be one for each of many small sources. A group is collected in memory,
/// so it must not be large either. The number is the same for every plan,
/// because the file may not depend on how sources are loaded.
pub const ROW_GROUP_ROWS: ElementCount = ElementCount::new(65_536);

/// The memory of one value of a row group besides the value: its number among
/// the distinct values, and a byte for the bits that say whether it is null.
const VALUE_MARKS: ByteCount = ByteCount::new(4 + 1);

/// The size of a text of variable length in a chunk, which holds only a
/// reference to its characters.
const TEXT_REFERENCE: ByteCount = ByteCount::new(16);

/// What a writer creates for one stream, and what it writes there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedOutput {
    /// One HDF5 dataset.
    Array(PlannedArray),
    /// One Parquet file.
    Table(PlannedTable),
}

/// One HDF5 dataset with all of its contributions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedArray {
    dataset: DatasetPath,
    operation: CollectionOperation,
    shape: Shape,
    datatype: DataType,
    layout: StorageLayout,
    compression: ArrayCompression,
    batches: NonEmpty<Batch<ArrayPart>>,
}

/// One Parquet file with all of its contributions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedTable {
    table: TableName,
    schema: TableSchema,
    rows: ElementCount,
    batches: NonEmpty<Batch<TablePart>>,
}

/// One source of a stream with the position of its record.
type OrderedSource<'a> = (RecordPosition, &'a InspectedSource);

/// The shape, element type, layout and contributions of one dataset.
type PlacedArrays = (
    Shape,
    DataType,
    StorageLayout,
    NonEmpty<Contribution<ArrayPart>>,
);

/// One source known to hold an array.
#[derive(Clone, Copy)]
struct ArraySource<'a> {
    record: RecordPosition,
    source: &'a InspectedSource,
    shape: &'a Shape,
    datatype: DataType,
}

/// One source known to hold a table.
#[derive(Clone, Copy)]
struct TableSource<'a> {
    record: RecordPosition,
    source: &'a InspectedSource,
    schema: &'a TableSchema,
    rows: ElementCount,
}

impl PlannedOutput {
    /// Return the path of the dataset or the name of the table.
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::Array(array) => array.dataset().to_string(),
            Self::Table(table) => table.table().to_string(),
        }
    }

    /// Return how sources are combined.
    #[must_use]
    pub fn operation(&self) -> CollectionOperation {
        match self {
            Self::Array(array) => array.operation,
            Self::Table(_) => CollectionOperation::CONCATENATE_ROWS,
        }
    }

    /// Iterate every source with its place, in output order.
    ///
    /// This is the view for work that does not depend on the kind of
    /// payload, such as provenance.
    pub fn placements(&self) -> impl Iterator<Item = &Placement> {
        let placements: Box<dyn Iterator<Item = &Placement>> =
            match self {
                Self::Array(array) => {
                    Box::new(placements(&array.batches))
                }
                Self::Table(table) => {
                    Box::new(placements(&table.batches))
                }
            };
        placements
    }
}

impl PlannedArray {
    /// Return the dataset to create.
    #[must_use]
    pub fn dataset(&self) -> &DatasetPath {
        &self.dataset
    }

    /// Return how sources are combined.
    #[must_use]
    pub fn operation(&self) -> CollectionOperation {
        self.operation
    }

    /// Return the complete shape of the dataset.
    #[must_use]
    pub fn shape(&self) -> &Shape {
        &self.shape
    }

    /// Return the element type of the dataset.
    #[must_use]
    pub fn datatype(&self) -> DataType {
        self.datatype
    }

    /// Return how the values are arranged in the file.
    #[must_use]
    pub fn layout(&self) -> &StorageLayout {
        &self.layout
    }

    /// Return how the chunks of the dataset, and those of the tags beside
    /// it, are compressed.
    #[must_use]
    pub fn compression(&self) -> ArrayCompression {
        self.compression
    }

    /// Return the batches to load one after the other.
    #[must_use]
    pub fn batches(&self) -> &NonEmpty<Batch<ArrayPart>> {
        &self.batches
    }

    /// Return the memory for chunks while they are filled and written, or
    /// [`None`] on overflow.
    ///
    /// Numbers without compression go directly into the file. For compressed
    /// chunks the writer has `chunk_cache`, which a larger chunk exceeds, and
    /// two more buffers for the chunk that is being compressed. Texts are
    /// written as chunks of references in any case.
    pub(super) fn chunk_buffers(
        &self,
        chunk_cache: ByteCount,
    ) -> Option<ByteCount> {
        let StorageLayout::Chunked(chunk) = &self.layout else {
            return Some(ByteCount::ZERO);
        };
        let chunk = chunk.size(
            self.datatype
                .width()
                .unwrap_or(TEXT_REFERENCE),
        )?;
        match self.compression {
            ArrayCompression::None => {
                Some(match self.datatype.width() {
                    Some(_) => ByteCount::ZERO,
                    None => chunk,
                })
            }
            ArrayCompression::Deflate(_) => chunk
                .checked_mul(2)?
                .checked_add(chunk_cache.max(chunk)),
        }
    }
}

impl PlannedTable {
    /// Return the table to create.
    #[must_use]
    pub fn table(&self) -> &TableName {
        &self.table
    }

    /// Return the columns, equal to those of every source.
    #[must_use]
    pub fn schema(&self) -> &TableSchema {
        &self.schema
    }

    /// Return the total number of rows.
    #[must_use]
    pub fn rows(&self) -> ElementCount {
        self.rows
    }

    /// Return the batches to load one after the other.
    #[must_use]
    pub fn batches(&self) -> &NonEmpty<Batch<TablePart>> {
        &self.batches
    }

    /// Return the memory for the largest row group while it is filled and
    /// written, or [`None`] on overflow.
    ///
    /// The Parquet library numbers the distinct values of every column and
    /// keeps all of them until the group is written. In the worst case these
    /// are the values once more, with a number in every row.
    pub(super) fn row_group_size(&self) -> Option<ByteCount> {
        let rows = self.rows.min(ROW_GROUP_ROWS);
        let values = match self.schema.row_width() {
            Some(width) => ByteCount::of_elements(rows, width),
            None => largest_shared_size(placements(&self.batches)),
        }?;
        let columns =
            u64::try_from(self.schema.columns().len()).ok()?;
        let marks = ByteCount::of_elements(rows, VALUE_MARKS)?
            .checked_mul(columns)?;
        values
            .checked_mul(2)?
            .checked_add(marks)
    }
}

impl<'a> ArraySource<'a> {
    /// View a source as an array, or report that it holds a table.
    fn of(
        (record, source): OrderedSource<'a>,
    ) -> Result<Self, Diagnostic> {
        match source.payload() {
            Payload::Array { shape, datatype } => Ok(Self {
                record,
                source,
                shape,
                datatype: *datatype,
            }),
            Payload::Table { .. } => {
                Err(source.diagnostic(OutputError::PayloadKind {
                    expected: PayloadKind::Array,
                    observed: PayloadKind::Table,
                }))
            }
        }
    }

    /// Describe how this source is written to a dataset of type `to`.
    fn contribute(
        &self,
        operation: CollectionOperation,
        to: DataType,
        range: DestinationRange,
        conversion: Conversion,
    ) -> Result<Contribution<ArrayPart>, Diagnostic> {
        let size = stored_size(
            self.shape.element_count(),
            to.width(),
            self.source,
        )?;
        Ok(Contribution::new(
            Placement::new(
                self.record,
                self.source.clone(),
                range,
                size,
            ),
            ArrayPart::new(
                self.shape.clone(),
                operation,
                range,
                conversion,
            ),
        ))
    }
}

impl<'a> TableSource<'a> {
    /// View a source as a table, or report that it holds an array.
    fn of(
        (record, source): OrderedSource<'a>,
    ) -> Result<Self, Diagnostic> {
        match source.payload() {
            Payload::Table { schema, rows } => Ok(Self {
                record,
                source,
                schema,
                rows: *rows,
            }),
            Payload::Array { .. } => {
                Err(source.diagnostic(OutputError::PayloadKind {
                    expected: PayloadKind::Table,
                    observed: PayloadKind::Array,
                }))
            }
        }
    }

    /// Describe how the rows of this source are appended.
    fn contribute(
        &self,
        range: DestinationRange,
    ) -> Result<Contribution<TablePart>, Diagnostic> {
        let size = stored_size(
            Some(self.rows),
            self.schema.row_width(),
            self.source,
        )?;
        Ok(Contribution::new(
            Placement::new(
                self.record,
                self.source.clone(),
                range,
                size,
            ),
            TablePart::new(self.rows),
        ))
    }
}

/// Iterate the placements of `batches` in output order.
fn placements<P>(
    batches: &NonEmpty<Batch<P>>,
) -> impl Iterator<Item = &Placement> {
    batches
        .iter()
        .flat_map(Batch::contributions)
        .map(Contribution::placement)
}

/// Return the largest total size of the sources that share a row group, or
/// [`None`] on overflow.
///
/// It is a bound for texts, whose sizes are known per source only. All texts
/// of a source can be in the few rows that it has in one group.
fn largest_shared_size<'a>(
    placements: impl Iterator<Item = &'a Placement>,
) -> Option<ByteCount> {
    let mut largest = ByteCount::ZERO;
    let mut current = None;
    let mut shared = ByteCount::ZERO;
    for placement in placements {
        let range = placement.range();
        let size = placement.stored_size();
        let group = |row: u64| row.checked_div(ROW_GROUP_ROWS.get());
        let Some(last_row) = range
            .end()
            .get()
            .checked_sub(1)
            .filter(|last| *last >= range.offset().get())
        else {
            continue;
        };
        let (first, last) =
            (group(range.offset().get()), group(last_row));
        shared = if first == current {
            shared.checked_add(size)?
        } else {
            size
        };
        largest = largest.max(shared);
        if last != first {
            shared = size;
        }
        current = last;
    }
    Some(largest)
}

/// Derive the complete output of a stream from its sources.
///
/// `sources` are matched and in output order. The first one sets the
/// expectation that the others are compared with.
///
/// # Errors
///
/// Returns every source that holds the wrong kind of payload or has an
/// incompatible shape, datatype or table schema, each with its path, an
/// output with too many dimensions, a declared chunk shape that does not suit
/// the output, and sizes beyond `u64`.
pub(super) fn plan_output(
    output: &StreamOutput,
    sources: NonEmpty<OrderedSource<'_>>,
    limits: BatchLimits,
) -> Result<PlannedOutput, NonEmpty<Diagnostic>> {
    match output {
        StreamOutput::Array {
            dataset,
            operation,
            datatype,
            chunking,
            compression,
        } => plan_kind(sources, ArraySource::of, |arrays| {
            let (shape, datatype, layout, contributions) =
                place_arrays(
                    &arrays, *operation, *datatype, chunking,
                )?;
            Ok(PlannedOutput::Array(PlannedArray {
                dataset: dataset.clone(),
                operation: *operation,
                shape,
                datatype,
                layout,
                compression: *compression,
                batches: plan_batches(contributions, limits),
            }))
        }),
        StreamOutput::Table { table } => {
            plan_kind(sources, TableSource::of, |tables| {
                let (rows, contributions) = append_tables(&tables)?;
                Ok(PlannedOutput::Table(PlannedTable {
                    table: table.clone(),
                    schema: tables.head.schema.clone(),
                    rows,
                    batches: plan_batches(contributions, limits),
                }))
            })
        }
    }
}

/// View all `sources` as one kind and `plan` them.
///
/// Sources of the wrong kind do not hide problems of the others: those are
/// planned without them, only to find more errors.
fn plan_kind<'a, S, T>(
    sources: NonEmpty<OrderedSource<'a>>,
    view: impl Fn(OrderedSource<'a>) -> Result<S, Diagnostic>,
    plan: impl Fn(NonEmpty<S>) -> Result<T, NonEmpty<Diagnostic>>,
) -> Result<T, NonEmpty<Diagnostic>> {
    let mut errors = match try_map_all(sources.clone(), &view) {
        Ok(all) => return plan(all),
        Err(errors) => errors,
    };
    let fitting = sources
        .into_iter()
        .filter_map(|source| view(source).ok());
    if let Some(Err(more)) = NonEmpty::collect(fitting).map(plan) {
        errors.extend(more);
    }
    Err(errors)
}

/// Combine `arrays` into one dataset.
fn place_arrays(
    arrays: &NonEmpty<ArraySource<'_>>,
    operation: CollectionOperation,
    policy: DatatypePolicy,
    chunking: &Chunking,
) -> Result<PlacedArrays, NonEmpty<Diagnostic>> {
    let datatype = policy.output_type(arrays.head.datatype);
    let conversions = try_map_all(arrays.as_ref(), |array| {
        policy
            .convert(array.datatype, datatype)
            .map_err(|error| array.source.diagnostic(error))
    });
    let (conversions, (shape, ranges)) =
        both(conversions, common_shape(arrays, operation))?;

    let longest = ranges.maximum_by_key(DestinationRange::length);
    let layout = plan_layout(&shape, datatype, chunking, longest)
        .map_err(|error| {
            NonEmpty::new(
                arrays
                    .head
                    .source
                    .stream_diagnostic(error),
            )
        });
    let contributions = try_map_all(
        zip(arrays.as_ref(), zip(ranges, conversions)),
        |(array, (range, conversion))| {
            array.contribute(operation, datatype, range, conversion)
        },
    );
    let (layout, contributions) = both(layout, contributions)?;
    Ok((shape, datatype, layout, contributions))
}

/// Combine the shapes, naming the file behind each mismatch.
fn common_shape(
    arrays: &NonEmpty<ArraySource<'_>>,
    operation: CollectionOperation,
) -> Result<(Shape, NonEmpty<DestinationRange>), NonEmpty<Diagnostic>>
{
    let shapes = arrays.as_ref().map(|array| array.shape);
    combine_shapes(&shapes, operation).map_err(|errors| {
        errors.map(|error| {
            let culprit = error
                .input_index()
                .and_then(|index| arrays.get(index));
            match culprit {
                Some(array) => array.source.diagnostic(error),
                None => arrays
                    .head
                    .source
                    .stream_diagnostic(error),
            }
        })
    })
}

/// Append the rows of all `tables`, which must have equal columns.
fn append_tables(
    tables: &NonEmpty<TableSource<'_>>,
) -> Result<
    (ElementCount, NonEmpty<Contribution<TablePart>>),
    NonEmpty<Diagnostic>,
> {
    let expected = tables.head.schema;
    let schemas: Result<(), _> =
        collect_all(tables.iter().map(|table| {
            if table.schema == expected {
                return Ok(());
            }
            Err(table
                .source
                .diagnostic(OutputError::TableSchema {
                    expected: expected.clone(),
                    observed: table.schema.clone(),
                }))
        }));
    let ranges = consecutive_ranges(
        CollectionOperation::CONCATENATE_ROWS.output_axis(),
        tables.as_ref().map(|table| table.rows),
    )
    .map_err(|error| {
        NonEmpty::new(
            tables
                .head
                .source
                .stream_diagnostic(error),
        )
    });
    let ((), ranges) = both(schemas, ranges)?;
    let rows = ranges.last().end();
    let contributions = try_map_all(
        zip(tables.as_ref(), ranges),
        |(table, range)| table.contribute(range),
    )?;
    Ok((rows, contributions))
}

/// Return the size of the values `source` adds to the output.
///
/// Text has no fixed width, so its decoded size stands in for it. `elements`
/// is [`None`] when their number exceeds `u64`.
fn stored_size(
    elements: Option<ElementCount>,
    width: Option<ByteCount>,
    source: &InspectedSource,
) -> Result<ByteCount, Diagnostic> {
    let Some(width) = width else {
        return Ok(source.decoded_size());
    };
    elements
        .and_then(|elements| ByteCount::of_elements(elements, width))
        .ok_or_else(|| source.diagnostic(BatchError::SizeOverflow))
}
