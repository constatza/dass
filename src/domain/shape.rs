//! Shape and axis domain types for describing one source's dimensions.
//!
//! A [`Shape`] owns its ordered dimensions, while an [`Axis`] identifies one
//! dimension by its zero-based position. They are kept as distinct types so a
//! caller cannot accidentally pass an arbitrary dimension length where a
//! combination operation requires an axis. Concatenation and stacking rules
//! operate only on these values and report incompatibilities as diagnostics.

use crate::domain::diagnostic::DiagnosticCode::{
    NoInputShapes, ShapeMismatch,
};

use super::diagnostic::Diagnostic;

/// The ordered, non-semantic dimensions of one source's data.
///
/// A shape such as `[100, 64]` has rank two: its first dimension has length
/// `100` and its second has length `64`. This type only represents dimensions;
/// it does not infer or combine aggregation operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shape(Vec<usize>);

impl Shape {
    /// Construct a shape from its dimensions in their declared order.
    ///
    /// `dimensions` becomes owned by the returned shape, so the shape can
    /// outlive any configuration or adapter buffer that supplied it.
    pub fn new(dimensions: Vec<usize>) -> Self {
        Self(dimensions)
    }

    /// Return the number of dimensions in this shape.
    pub fn rank(&self) -> usize {
        self.0.len()
    }

    /// Return the length of the dimension at the zero-based index `index`.
    ///
    /// Returns [`None`] when `index` is not a dimension of this shape, rather
    /// than inventing a length or panicking for an ordinary lookup miss.
    pub fn dim(&self, index: usize) -> Option<usize> {
        self.0.get(index).copied()
    }
}

/// The zero-based index of a dimension selected by an explicit operation.
///
/// This is intentionally distinct from `usize`: future shape-combination
/// functions accept an `Axis` to make the caller's selection explicit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Axis(usize);

impl Axis {
    /// Select the zero-based dimension at `index` for an explicit operation.
    ///
    /// This constructor records an axis selection without validating it
    /// against a particular shape; compatibility functions do that only once
    /// both the operation and its input shapes are available.
    pub fn new(index: usize) -> Self {
        Self(index)
    }
}

/// Produce the shape formed by concatenating `shapes` along `axis`.
///
/// Every input must have the same rank and equal dimensions except at the
/// selected axis. On success, the returned shape preserves those shared
/// dimensions and has the sum of all selected-axis lengths at `axis`.
///
/// # Errors
///
/// Returns a [`Diagnostic`] when no input shapes are supplied, `axis` is not
/// an axis of the input shapes, or an input has a different rank or a
/// different non-axis dimension from the first shape.
pub fn concat_compatible(
    shapes: &[Shape],
    axis: Axis,
) -> Result<Shape, Diagnostic> {
    let reference_shape = require_first_as_reference_shape(shapes)?;

    if axis.0 >= reference_shape.rank() {
        return Err(Diagnostic {
            code: ShapeMismatch,
            message: format!(
                "cannot concatenate along axis {} for shape with rank {}",
                axis.0,
                reference_shape.rank(),
            ),
        });
    }

    for (input_shape_index, candidate_shape) in
        shapes.iter().enumerate().skip(1)
    {
        validate_shape_candidate(
            reference_shape,
            candidate_shape,
            input_shape_index,
            |dimension_index, expected, observed| {
                dimension_index != axis.0 && expected != observed
            },
        )?;
    }

    let axis_length = shapes
        .iter()
        .map(|shape| shape.0[axis.0])
        .sum();
    let mut dimensions = reference_shape.0.clone();
    dimensions[axis.0] = axis_length;
    Ok(Shape::new(dimensions))
}

/// Produce the shape formed by stacking equal input `shapes` on a new leading axis.
///
/// Stacking preserves every existing dimension and prepends the number of
/// inputs as the new leading dimension. Returns a [`Diagnostic`] when input
/// shapes differ, because a stack cannot silently choose a padding or reshape
/// policy.
///
/// # Errors
///
/// Returns a [`Diagnostic`] when no input shapes are supplied or any input
/// shape differs from the first shape.
pub fn stack_compatible(
    shapes: &[Shape],
) -> Result<Shape, Diagnostic> {
    let reference_shape = require_first_as_reference_shape(shapes)?;
    for (input_shape_index, candidate_shape) in
        shapes.iter().enumerate().skip(1)
    {
        validate_shape_candidate(
            reference_shape,
            candidate_shape,
            input_shape_index,
            |_, expected, observed| expected != observed,
        )?;
    }
    let mut dimensions = reference_shape.0.clone();
    dimensions.insert(0, shapes.len());
    Ok(Shape::new(dimensions))
}

/// Return the first input shape required as a combination reference.
///
/// Concatenation and stacking need at least one input shape to establish the
/// dimensions against which later inputs are checked. Returns a diagnostic
/// instead of allowing either operation to invent an output shape from no
/// sources.
fn require_first_as_reference_shape(
    shapes: &[Shape],
) -> Result<&Shape, Diagnostic> {
    shapes
        .first()
        .ok_or_else(|| Diagnostic {
            code: NoInputShapes,
            message: "cannot combine an empty input of shapes".into(),
        })
}

/// Validate one candidate shape against a reference shape.
///
/// `is_mismatch` receives one dimension index and its two values, and returns
/// true when that pair makes the equal-rank shapes incompatible. This helper
/// owns the shared iteration, rank validation, and full-shape diagnostic.
fn validate_shape_candidate(
    reference_shape: &Shape,
    candidate_shape: &Shape,
    input_shape_index: usize,
    is_mismatch: impl Fn(usize, usize, usize) -> bool,
) -> Result<(), Diagnostic> {
    validate_same_rank(
        reference_shape,
        candidate_shape,
        input_shape_index,
    )?;

    let has_mismatch = reference_shape
        .0
        .iter()
        .zip(candidate_shape.0.iter())
        .enumerate()
        .find(|(dimension_index, (expected, observed))| {
            is_mismatch(*dimension_index, **expected, **observed)
        })
        .is_some();

    if has_mismatch {
        return Err(Diagnostic {
            code: ShapeMismatch,
            message: format!(
                "shape mismatch at input shape index {input_shape_index}: expected {reference_shape:?}, observed {candidate_shape:?}",
            ),
        });
    }

    Ok(())
}

/// Validate that one candidate has the same rank as the reference shape.
///
/// Both concatenation and stacking require equal ranks before they can compare
/// dimensions. `input_shape_index` identifies the failing source within the
/// supplied input slice.
fn validate_same_rank(
    reference_shape: &Shape,
    candidate_shape: &Shape,
    input_shape_index: usize,
) -> Result<(), Diagnostic> {
    if candidate_shape.rank() != reference_shape.rank() {
        return Err(Diagnostic {
            code: ShapeMismatch,
            message: format!(
                "shape mismatch at input shape index {input_shape_index}: expected {reference_shape:?}, observed {candidate_shape:?}",
            ),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let shapes = [
            Shape::new(vec![100, 64]),
            Shape::new(vec![250, 64]),
            Shape::new(vec![75, 64]),
        ];

        assert_eq!(
            concat_compatible(&shapes, Axis::new(0)),
            Ok(Shape::new(vec![425, 64]))
        );
    }

    #[test]
    fn concatenation_rejects_mismatched_non_axis_dimensions() {
        let shapes =
            [Shape::new(vec![100, 64]), Shape::new(vec![250, 32])];

        assert!(concat_compatible(&shapes, Axis::new(0)).is_err());
    }

    #[test]
    fn stacking_prepends_the_number_of_equal_input_shapes() {
        let shapes =
            [Shape::new(vec![10, 20]), Shape::new(vec![10, 20])];

        assert_eq!(
            stack_compatible(&shapes),
            Ok(Shape::new(vec![2, 10, 20]))
        );
    }

    #[test]
    fn stacking_rejects_unequal_shapes() {
        let shapes =
            [Shape::new(vec![10, 20]), Shape::new(vec![10, 21])];

        assert!(stack_compatible(&shapes).is_err());
    }
}
