//! Which part of the output each source fills.
//!
//! Ranges come from adding up the lengths of the sources in output order.
//! Each one starts where the previous one ended, so overlaps and gaps cannot
//! occur and need no check. The combined shape comes from the same sum, so
//! the output is exactly as long as its sources together.

use nonempty::NonEmpty;

use super::accumulate::collect_all;
use super::count::{ByteCount, ElementCount};
use super::datatype::Conversion;
use super::manifest::InspectedSource;
use super::operation::{CollectionOperation, contribution_length};
use super::ordering::RecordPosition;
use super::shape::{Axis, Shape, ShapeError};

/// The output positions one source fills along one output axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DestinationRange {
    axis: Axis,
    start: ElementCount,
    end: ElementCount,
}

/// One source with its place in the output, whatever it contains.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    record: RecordPosition,
    source: InspectedSource,
    range: DestinationRange,
    stored_size: ByteCount,
}

/// One placed source with the facts that writing its kind of payload needs.
///
/// `P` is [`ArrayPart`] or [`TablePart`]. An output has contributions of one
/// kind only, so a writer never meets a payload it cannot store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contribution<P> {
    placement: Placement,
    part: P,
}

/// How one array source is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrayPart {
    shape: Shape,
    region: Vec<DestinationRange>,
    conversion: Conversion,
}

/// How one table source is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TablePart {
    rows: ElementCount,
}

impl DestinationRange {
    /// Cover an axis of this `length` completely.
    fn whole(axis: usize, length: u64) -> Self {
        Self {
            axis: Axis::new(axis),
            start: ElementCount::ZERO,
            end: ElementCount::new(length),
        }
    }

    /// Return the output axis the range lies on.
    #[must_use]
    pub fn axis(&self) -> Axis {
        self.axis
    }

    /// Return the first position.
    #[must_use]
    pub fn offset(&self) -> ElementCount {
        self.start
    }

    /// Return the position after the last one.
    #[must_use]
    pub fn end(&self) -> ElementCount {
        self.end
    }

    /// Return the number of positions, which is zero for an empty source.
    #[must_use]
    pub fn length(&self) -> ElementCount {
        ElementCount::new(
            self.end
                .get()
                .saturating_sub(self.start.get()),
        )
    }
}

impl Placement {
    /// Place `source` at `range`, where it takes up `stored_size`.
    pub(super) fn new(
        record: RecordPosition,
        source: InspectedSource,
        range: DestinationRange,
        stored_size: ByteCount,
    ) -> Self {
        Self {
            record,
            source,
            range,
            stored_size,
        }
    }

    /// Return the position of the source's record in the output order.
    ///
    /// Streams that lack some records skip those positions, so this and not
    /// the index of the contribution relates streams to each other.
    #[must_use]
    pub fn record(&self) -> RecordPosition {
        self.record
    }

    /// Return the source file.
    #[must_use]
    pub fn source(&self) -> &InspectedSource {
        &self.source
    }

    /// Return the positions the source fills along the collection axis.
    #[must_use]
    pub fn range(&self) -> DestinationRange {
        self.range
    }

    /// Return the size of the source's values in the output.
    pub(super) fn stored_size(&self) -> ByteCount {
        self.stored_size
    }
}

impl<P> Contribution<P> {
    /// Add the facts that writing `placement` needs.
    pub(super) fn new(placement: Placement, part: P) -> Self {
        Self { placement, part }
    }

    /// Return the source with its record and range.
    #[must_use]
    pub fn placement(&self) -> &Placement {
        &self.placement
    }

    /// Return what is specific to this kind of payload.
    #[must_use]
    pub fn part(&self) -> &P {
        &self.part
    }
}

impl ArrayPart {
    /// Describe an array of `shape` that fills `range` under `operation`.
    pub(super) fn new(
        shape: Shape,
        operation: CollectionOperation,
        range: DestinationRange,
        conversion: Conversion,
    ) -> Self {
        Self {
            region: write_region(&shape, operation, range),
            shape,
            conversion,
        }
    }

    /// Return the shape of the array in its file.
    #[must_use]
    pub fn shape(&self) -> &Shape {
        &self.shape
    }

    /// Return the block of the output dataset the array fills: one range per
    /// output axis, in axis order.
    ///
    /// A stacked array has one dimension less than this block, whose leading
    /// range has length one. The number and order of values are the same.
    #[must_use]
    pub fn region(&self) -> &[DestinationRange] {
        &self.region
    }

    /// Return what happens to the values.
    #[must_use]
    pub fn conversion(&self) -> Conversion {
        self.conversion
    }
}

impl TablePart {
    /// Describe a table with this many rows.
    pub(super) fn new(rows: ElementCount) -> Self {
        Self { rows }
    }

    /// Return the number of rows to append.
    #[must_use]
    pub fn rows(&self) -> ElementCount {
        self.rows
    }
}

/// Lay `lengths` end to end along `axis`, starting at position zero.
///
/// # Errors
///
/// Returns [`ShapeError::DimensionOverflow`] when a position exceeds `u64`.
pub(super) fn consecutive_ranges(
    axis: Axis,
    lengths: NonEmpty<ElementCount>,
) -> Result<NonEmpty<DestinationRange>, ShapeError> {
    let mut start = ElementCount::ZERO;
    lengths.try_map(|length| {
        let end = start
            .checked_add(length)
            .ok_or(ShapeError::DimensionOverflow)?;
        let range = DestinationRange { axis, start, end };
        start = end;
        Ok(range)
    })
}

/// Return the complete shape of `shapes` combined by `operation`, and the
/// range each of them fills.
///
/// The first shape is the reference. Concatenation needs equal dimensions
/// except along its axis; stacking needs equal shapes, because it cannot
/// silently choose a padding or reshape policy.
///
/// # Errors
///
/// Returns [`ShapeError::AxisOutOfRange`] when the reference lacks the
/// collection axis, one [`ShapeError::Incompatible`] per shape that differs
/// from the reference, or [`ShapeError::DimensionOverflow`] when the combined
/// length exceeds `u64`.
pub(super) fn combine_shapes(
    shapes: &NonEmpty<&Shape>,
    operation: CollectionOperation,
) -> Result<(Shape, NonEmpty<DestinationRange>), NonEmpty<ShapeError>>
{
    let reference = shapes.head;
    let free = match operation {
        CollectionOperation::Concatenate { axis } => Some(axis),
        CollectionOperation::Stack => None,
    };
    let head = contribution_length(reference, operation)
        .map_err(NonEmpty::new)?;
    let tail = collect_all((1..).zip(&shapes.tail).map(
        |(input_index, shape)| {
            if reference.agrees_with(shape, free) {
                contribution_length(shape, operation)
            } else {
                Err(ShapeError::Incompatible {
                    input_index,
                    expected: reference.clone(),
                    observed: (*shape).clone(),
                })
            }
        },
    ))?;
    let axis = operation.output_axis();
    let ranges = consecutive_ranges(axis, NonEmpty { head, tail })
        .map_err(NonEmpty::new)?;

    let whole = DestinationRange {
        axis,
        start: ElementCount::ZERO,
        end: ranges.last().end,
    };
    let dimensions = write_region(reference, operation, whole)
        .iter()
        .map(|range| range.length().get())
        .collect();
    Ok((Shape::new(dimensions), ranges))
}

/// Return the block that an array of `shape` fills in the output.
///
/// The array fills `range` along the collection axis and every other axis
/// completely. Stacking adds the collection axis in front of the others.
fn write_region(
    shape: &Shape,
    operation: CollectionOperation,
    range: DestinationRange,
) -> Vec<DestinationRange> {
    let lengths = shape.dimensions().iter().copied();
    match operation {
        CollectionOperation::Concatenate { axis } => (0..)
            .zip(lengths)
            .map(|(index, length)| {
                if index == axis.index() {
                    range
                } else {
                    DestinationRange::whole(index, length)
                }
            })
            .collect(),
        CollectionOperation::Stack => std::iter::once(range)
            .chain(
                (1..)
                    .zip(lengths)
                    .map(|(index, length)| {
                        DestinationRange::whole(index, length)
                    }),
            )
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use nonempty::nonempty;

    use super::*;

    const STACK: CollectionOperation = CollectionOperation::Stack;

    /// A combined shape and the `(offset, length)` pair of each input.
    type Combined = (Vec<u64>, Vec<(u64, u64)>);

    fn along(axis: usize) -> CollectionOperation {
        CollectionOperation::Concatenate {
            axis: Axis::new(axis),
        }
    }

    /// Combine shapes and return the result with `(offset, length)` pairs.
    fn combine(
        dimensions: &[&[u64]],
        operation: CollectionOperation,
    ) -> Result<Combined, NonEmpty<ShapeError>> {
        let shapes: Vec<_> = dimensions
            .iter()
            .map(|dimensions| Shape::new(dimensions.to_vec()))
            .collect();
        let shapes = NonEmpty::collect(&shapes).unwrap();
        combine_shapes(&shapes, operation).map(|(shape, ranges)| {
            (shape.dimensions().to_vec(), pairs(ranges.iter()))
        })
    }

    fn pairs<'a>(
        ranges: impl IntoIterator<Item = &'a DestinationRange>,
    ) -> Vec<(u64, u64)> {
        ranges
            .into_iter()
            .map(|range| (range.offset().get(), range.length().get()))
            .collect()
    }

    fn incompatible(
        input_index: usize,
        expected: &[u64],
        observed: &[u64],
    ) -> ShapeError {
        ShapeError::Incompatible {
            input_index,
            expected: Shape::new(expected.to_vec()),
            observed: Shape::new(observed.to_vec()),
        }
    }

    #[test]
    fn concatenation_sums_the_selected_axis() {
        assert_eq!(
            combine(&[&[100, 64], &[0, 64], &[75, 64]], along(0)),
            Ok((vec![175, 64], vec![(0, 100), (100, 0), (100, 75)]))
        );
        assert_eq!(
            combine(&[&[9, 1], &[9, 4]], along(1)),
            Ok((vec![9, 5], vec![(0, 1), (1, 4)]))
        );
    }

    #[test]
    fn stacking_adds_a_leading_axis_even_to_scalars() {
        assert_eq!(
            combine(&[&[10, 20], &[10, 20]], STACK),
            Ok((vec![2, 10, 20], vec![(0, 1), (1, 1)]))
        );
        assert_eq!(
            combine(&[&[], &[], &[]], STACK),
            Ok((vec![3], vec![(0, 1), (1, 1), (2, 1)]))
        );
    }

    #[test]
    fn every_shape_that_differs_from_the_first_is_reported() {
        assert_eq!(
            combine(&[&[1, 4], &[2, 5], &[3, 4], &[4]], along(0)),
            Err(nonempty![
                incompatible(1, &[1, 4], &[2, 5]),
                incompatible(3, &[1, 4], &[4]),
            ])
        );
        assert_eq!(
            combine(&[&[10, 20], &[11, 20]], STACK),
            Err(nonempty![incompatible(1, &[10, 20], &[11, 20])])
        );
    }

    #[test]
    fn an_axis_beyond_the_rank_is_reported_once() {
        assert_eq!(
            combine(&[&[10, 20], &[10, 20]], along(2)),
            Err(nonempty![ShapeError::AxisOutOfRange {
                axis: Axis::new(2),
                rank: 2
            }])
        );
    }

    #[test]
    fn a_combined_length_beyond_u64_is_an_error() {
        assert_eq!(
            combine(&[&[u64::MAX], &[1]], along(0)),
            Err(nonempty![ShapeError::DimensionOverflow])
        );
    }

    #[test]
    fn a_region_has_one_range_per_output_axis() {
        let shape = Shape::new(vec![9, 4]);
        for (operation, expected) in [
            (along(0), vec![(5, 9), (0, 4)]),
            (along(1), vec![(0, 9), (5, 4)]),
            (STACK, vec![(5, 1), (0, 9), (0, 4)]),
        ] {
            let length =
                contribution_length(&shape, operation).unwrap();
            let range = DestinationRange {
                axis: operation.output_axis(),
                start: ElementCount::new(5),
                end: ElementCount::new(5)
                    .checked_add(length)
                    .unwrap(),
            };

            let region = write_region(&shape, operation, range);

            assert_eq!(pairs(&region), expected);
            let axes: Vec<_> = region
                .iter()
                .map(|range| range.axis().index())
                .collect();
            assert_eq!(axes, (0..expected.len()).collect::<Vec<_>>());
        }
    }
}
