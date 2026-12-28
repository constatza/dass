//! Shape and axis domain types for describing one source's dimensions.
//!
//! A [`Shape`] owns its ordered dimensions, while an [`Axis`] identifies one
//! dimension by its zero-based position. They are kept as distinct types so a
//! caller cannot accidentally pass an arbitrary dimension length where a
//! combination operation requires an axis. Shapes that cannot be combined are
//! reported as [`ShapeError`]s that carry the expected and observed values.

mod error;

use std::fmt;

use super::count::ElementCount;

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

    /// Return the dimensions in their declared order.
    #[must_use]
    pub fn dimensions(&self) -> &[u64] {
        &self.0
    }

    /// Return the number of elements, or [`None`] when it exceeds `u64`.
    ///
    /// A scalar has one element. An empty dimension makes the whole array
    /// empty, even when the other dimensions alone would overflow.
    #[must_use]
    pub fn element_count(&self) -> Option<ElementCount> {
        if self.0.contains(&0) {
            return Some(ElementCount::ZERO);
        }
        self.0
            .iter()
            .try_fold(1u64, |count, &length| {
                count.checked_mul(length)
            })
            .map(ElementCount::new)
    }

    /// Return whether `other` has the same dimensions, not looking at the
    /// lengths along `free`.
    pub(super) fn agrees_with(
        &self,
        other: &Self,
        free: Option<Axis>,
    ) -> bool {
        let free = free.map(Axis::index);
        self.rank() == other.rank()
            && self
                .0
                .iter()
                .zip(&other.0)
                .enumerate()
                .all(|(index, (a, b))| Some(index) == free || a == b)
    }
}

/// Write the dimensions as `[100, 64]`.
impl fmt::Display for Shape {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:?}", self.0)
    }
}

/// The zero-based index of a dimension selected by an explicit operation.
///
/// This is intentionally distinct from a dimension length: an
/// operation carries an `Axis` to make the caller's selection explicit. An
/// axis comes from user configuration before any shape is known, so whether
/// it exists is only decidable against data; planning reports
/// [`ShapeError::AxisOutOfRange`] rather than the type claiming a proof it
/// cannot have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Axis(usize);

impl Axis {
    /// Select the zero-based dimension at `index` for an explicit operation.
    #[must_use]
    pub const fn new(index: usize) -> Self {
        Self(index)
    }

    /// Return the zero-based dimension index.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0
    }
}

impl fmt::Display for Axis {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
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
    fn element_count_is_the_checked_product_of_dimensions() {
        for (dimensions, expected) in [
            (vec![100, 64], Some(6400)),
            (vec![], Some(1)),
            (vec![u64::MAX, 2], None),
            (vec![u64::MAX, 2, 0], Some(0)),
        ] {
            assert_eq!(
                Shape::new(dimensions).element_count(),
                expected.map(ElementCount::new)
            );
        }
    }

    #[test]
    fn errors_print_shapes_as_plain_lists() {
        let error = ShapeError::Incompatible {
            input_index: 1,
            expected: Shape::new(vec![100, 64]),
            observed: Shape::new(vec![]),
        };

        assert_eq!(
            error.to_string(),
            "expected shape [100, 64], observed []"
        );
    }
}
