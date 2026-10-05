//! The collection operation a user explicitly declares for one stream.
//!
//! Sources are never combined by inference: equal shapes do not imply
//! concatenation or stacking, so the only way to obtain a
//! [`CollectionOperation`] is for the caller to name one. Both variants
//! combine several sources into one output shape, which is why
//! [`combine_shapes`] is total over the enum. Copy and key-aligned storage
//! are deferred; if they return, they belong in their own type rather than
//! widening this one.

use nonempty::NonEmpty;

use super::shape::{Axis, Shape, ShapeError};

/// How the sources of one stream are combined into a single dataset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectionOperation {
    /// Join sources end to end along an existing `axis`.
    Concatenate {
        /// The dimension whose lengths are summed.
        axis: Axis,
    },
    /// Join equal-shaped sources along a new leading axis. The first version
    /// supports only the leading axis, so no axis is carried.
    Stack,
}

/// Compute the shape that combining `shapes` with `operation` produces.
///
/// `shapes` holds one shape per source, already in output order, and is
/// non-empty by type. Concatenation delegates to [`concat_compatible`](super::shape::concat_compatible) and
/// stacking to [`stack_compatible`](super::shape::stack_compatible); this function only chooses between
/// them, so the shape rules stay in one place.
///
/// # Errors
///
/// Returns the [`ShapeError`] of the delegated rule when the shapes are
/// incompatible with the chosen operation.
#[expect(
    clippy::todo,
    unused_variables,
    reason = "CP5 scaffold: remove this attribute and import concat_compatible/stack_compatible when implementing"
)]
pub fn combine_shapes(
    shapes: &NonEmpty<Shape>,
    operation: CollectionOperation,
) -> Result<Shape, ShapeError> {
    todo!("CP5: dispatch on `operation` to the CP4 shape rules")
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
    fn concatenate_combines_shapes_along_the_declared_axis() {
        let inputs = shapes(&[&[100, 64], &[250, 64], &[75, 64]]);

        assert_eq!(
            combine_shapes(
                &inputs,
                CollectionOperation::Concatenate {
                    axis: Axis::new(0)
                }
            ),
            Ok(Shape::new(vec![425, 64]))
        );
    }

    #[test]
    fn stack_combines_equal_shapes_on_a_new_leading_axis() {
        let inputs = shapes(&[&[10, 20], &[10, 20]]);

        assert_eq!(
            combine_shapes(&inputs, CollectionOperation::Stack),
            Ok(Shape::new(vec![2, 10, 20]))
        );
    }

    // Left for you (see the CP5 entry in the Phase 1 plan): an incompatible
    // shape surfaces the delegated `ShapeError` for each operation, and
    // the same equal-shaped inputs give different results under
    // `Concatenate` vs `Stack` (no operation is ever inferred).
}
