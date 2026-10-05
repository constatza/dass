//! Shape and axis domain types for describing one source's dimensions.
//!
//! A [`Shape`] owns its ordered dimensions, while an [`Axis`] identifies one
//! dimension by its zero-based position. They are kept as distinct types so a
//! caller cannot accidentally pass an arbitrary dimension length where a
//! combination operation requires an axis. Concatenation and stacking rules
//! operate only on these values and report incompatibilities as
//! [`ShapeError`]s that carry the expected and observed values.

mod error;

use nonempty::NonEmpty;

pub use error::ShapeError;

/// The ordered, non-semantic dimensions of one source's data.
///
/// A shape such as `[100, 64]` has rank two: its first dimension has length
/// `100` and its second has length `64`. Dimensions are `u64`, matching
/// HDF5's extent type, so they do not change size across platforms. A
/// rank-zero shape (a scalar) is valid. This type only represents
/// dimensions; it does not infer or combine aggregation operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shape(Vec<u64>);

impl Shape {
    /// Construct a shape from its dimensions in their declared order.
    ///
    /// `dimensions` becomes owned by the returned shape, so the shape can
    /// outlive any configuration or adapter buffer that supplied it.
    #[must_use]
    pub fn new(dimensions: Vec<u64>) -> Self {
        Self(dimensions)
    }

    /// Return the number of dimensions in this shape.
    #[must_use]
    pub fn rank(&self) -> usize {
        self.0.len()
    }

    /// Return the length of the dimension at the zero-based index `index`.
    ///
    /// Returns [`None`] when `index` is not a dimension of this shape, rather
    /// than inventing a length or panicking for an ordinary lookup miss.
    #[must_use]
    pub fn dim(&self, index: usize) -> Option<u64> {
        self.0.get(index).copied()
    }
}

/// The zero-based index of a dimension selected by an explicit operation.
///
/// This is intentionally distinct from a dimension length: combination
/// functions accept an `Axis` to make the caller's selection explicit. An
/// axis comes from user configuration before any shape is known, so whether
/// it exists is only decidable against data; combination functions report
/// [`ShapeError::AxisOutOfRange`] rather than the type claiming a proof it
/// cannot have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Axis(usize);

impl Axis {
    /// Select the zero-based dimension at `index` for an explicit operation.
    #[must_use]
    pub fn new(index: usize) -> Self {
        Self(index)
    }
}

/// Produce the shape formed by concatenating `shapes` along `axis`.
///
/// Every input must have the same rank and equal dimensions except at the
/// selected axis. On success, the returned shape preserves those shared
/// dimensions and has the sum of all selected-axis lengths at `axis`. The
/// input is non-empty by type, so there is no "no shapes" case.
///
/// # Errors
///
/// Returns [`ShapeError::AxisOutOfRange`] when `axis` is not an axis of the
/// first shape, [`ShapeError::Incompatible`] (naming the input index) when
/// an input has a different rank or a different non-axis dimension from the
/// first shape, and [`ShapeError::DimensionOverflow`] when the summed axis
/// length exceeds `u64`.
pub fn concat_compatible(
    shapes: &NonEmpty<Shape>,
    axis: Axis,
) -> Result<Shape, ShapeError> {
    let reference = &shapes.head;
    if axis.0 >= reference.rank() {
        return Err(ShapeError::AxisOutOfRange {
            axis,
            rank: reference.rank(),
        });
    }
    for (index, candidate) in shapes.iter().enumerate().skip(1) {
        require_matching(reference, candidate, index, |dimension| {
            dimension == axis.0
        })?;
    }

    let axis_length = shapes
        .iter()
        .filter_map(|shape| shape.dim(axis.0))
        .try_fold(0u64, u64::checked_add)
        .ok_or(ShapeError::DimensionOverflow)?;
    let dimensions = reference
        .0
        .iter()
        .enumerate()
        .map(
            |(index, &length)| {
                if index == axis.0 { axis_length } else { length }
            },
        )
        .collect();
    Ok(Shape::new(dimensions))
}

/// Produce the shape formed by stacking equal input `shapes` on a new
/// leading axis.
///
/// Stacking preserves every existing dimension and prepends the number of
/// inputs as the new leading dimension. It takes no axis: the first
/// version supports only the leading axis, so an unsupported stack axis is
/// not expressible. Inputs must all be equal, because a stack cannot
/// silently choose a padding or reshape policy.
///
/// # Errors
///
/// Returns [`ShapeError::Incompatible`] (naming the input index) when any
/// input differs from the first shape, and [`ShapeError::DimensionOverflow`]
/// when the input count exceeds `u64`.
pub fn stack_compatible(
    shapes: &NonEmpty<Shape>,
) -> Result<Shape, ShapeError> {
    let reference = &shapes.head;
    for (index, candidate) in shapes.iter().enumerate().skip(1) {
        require_matching(reference, candidate, index, |_| false)?;
    }
    let count = u64::try_from(shapes.len())
        .map_err(|_| ShapeError::DimensionOverflow)?;
    let mut dimensions = reference.0.clone();
    dimensions.insert(0, count);
    Ok(Shape::new(dimensions))
}

/// Require `candidate` to equal `reference` in rank and in every dimension
/// for which `is_free` is false.
///
/// `is_free` receives a dimension index and returns true when that
/// dimension may differ (the concatenation axis). One check serves both
/// combination rules so their mismatch reporting cannot diverge.
fn require_matching(
    reference: &Shape,
    candidate: &Shape,
    input_index: usize,
    is_free: impl Fn(usize) -> bool,
) -> Result<(), ShapeError> {
    let matches = candidate.rank() == reference.rank()
        && reference
            .0
            .iter()
            .zip(&candidate.0)
            .enumerate()
            .all(|(dimension, (expected, observed))| {
                is_free(dimension) || expected == observed
            });
    if matches {
        Ok(())
    } else {
        Err(ShapeError::Incompatible {
            input_index,
            expected: reference.clone(),
            observed: candidate.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shapes(dimensions: &[&[u64]]) -> NonEmpty<Shape> {
        NonEmpty::from_vec(
            dimensions
                .iter()
                .map(|d| Shape::new(d.to_vec()))
                .collect(),
        )
        .unwrap()
    }

    #[test]
    fn shape_exposes_its_rank_and_dimensions() {
        let shape = Shape::new(vec![100, 64]);

        assert_eq!(shape.rank(), 2);
        assert_eq!(shape.dim(0), Some(100));
        assert_eq!(shape.dim(1), Some(64));
        assert_eq!(shape.dim(2), None);
    }

    #[test]
    fn equal_dimension_sequences_produce_equal_shapes() {
        assert_eq!(
            Shape::new(vec![10, 20]),
            Shape::new(vec![10, 20])
        );
        assert_ne!(
            Shape::new(vec![10, 20]),
            Shape::new(vec![20, 10])
        );
    }

    #[test]
    fn concatenation_sums_the_selected_axis() {
        let inputs = shapes(&[&[100, 64], &[250, 64], &[75, 64]]);

        assert_eq!(
            concat_compatible(&inputs, Axis::new(0)),
            Ok(Shape::new(vec![425, 64]))
        );
    }

    #[test]
    fn concatenation_rejects_mismatched_non_axis_dimensions() {
        let inputs = shapes(&[&[100, 64], &[250, 32]]);

        assert_eq!(
            concat_compatible(&inputs, Axis::new(0)),
            Err(ShapeError::Incompatible {
                input_index: 1,
                expected: Shape::new(vec![100, 64]),
                observed: Shape::new(vec![250, 32]),
            })
        );
    }

    #[test]
    fn concatenation_rejects_a_rank_mismatch() {
        let inputs = shapes(&[&[100, 64], &[100]]);

        assert!(matches!(
            concat_compatible(&inputs, Axis::new(0)),
            Err(ShapeError::Incompatible { input_index: 1, .. })
        ));
    }

    #[test]
    fn concatenation_rejects_an_axis_beyond_the_rank() {
        let inputs = shapes(&[&[100, 64]]);

        assert_eq!(
            concat_compatible(&inputs, Axis::new(2)),
            Err(ShapeError::AxisOutOfRange {
                axis: Axis::new(2),
                rank: 2
            })
        );
    }

    #[test]
    fn concatenation_reports_axis_length_overflow() {
        let inputs = shapes(&[&[u64::MAX], &[1]]);

        assert_eq!(
            concat_compatible(&inputs, Axis::new(0)),
            Err(ShapeError::DimensionOverflow)
        );
    }

    #[test]
    fn stacking_prepends_the_number_of_equal_input_shapes() {
        let inputs = shapes(&[&[10, 20], &[10, 20]]);

        assert_eq!(
            stack_compatible(&inputs),
            Ok(Shape::new(vec![2, 10, 20]))
        );
    }

    #[test]
    fn stacking_scalars_gives_a_vector() {
        let inputs = shapes(&[&[], &[], &[]]);

        assert_eq!(
            stack_compatible(&inputs),
            Ok(Shape::new(vec![3]))
        );
    }

    #[test]
    fn stacking_rejects_unequal_shapes() {
        let inputs = shapes(&[&[10, 20], &[10, 21]]);

        assert_eq!(
            stack_compatible(&inputs),
            Err(ShapeError::Incompatible {
                input_index: 1,
                expected: Shape::new(vec![10, 20]),
                observed: Shape::new(vec![10, 21]),
            })
        );
    }
}
