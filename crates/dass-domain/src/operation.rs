//! The collection operation a user explicitly declares for one stream.
//!
//! Sources are never combined by inference: equal shapes do not imply
//! concatenation or stacking, so the only way to obtain a
//! [`CollectionOperation`] is for the caller to name one. Both variants
//! combine several sources into one output shape. Copy and key-aligned
//! storage are deferred; if they return, they belong in their own type rather
//! than widening this one.

use std::fmt;

use super::count::ElementCount;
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

impl CollectionOperation {
    /// Row-wise concatenation, the only operation defined for tables.
    pub const CONCATENATE_ROWS: Self =
        Self::Concatenate { axis: Axis::new(0) };

    /// Return the output axis along which sources follow each other.
    ///
    /// For stacking this is the new leading axis.
    #[must_use]
    pub fn output_axis(self) -> Axis {
        match self {
            Self::Concatenate { axis } => axis,
            Self::Stack => Axis::new(0),
        }
    }
}

impl fmt::Display for CollectionOperation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Concatenate { axis } => {
                write!(formatter, "concatenate along axis {axis}")
            }
            Self::Stack => formatter.write_str("stack"),
        }
    }
}

/// Return how many output positions one source fills along the output axis.
///
/// A concatenated source contributes its length on the selected axis; a
/// stacked source always contributes one position. The same number decides
/// destination offsets and whether aligned streams agree on a record.
///
/// # Errors
///
/// Returns [`ShapeError::AxisOutOfRange`] when the source has no such axis.
pub(super) fn contribution_length(
    shape: &Shape,
    operation: CollectionOperation,
) -> Result<ElementCount, ShapeError> {
    match operation {
        CollectionOperation::Concatenate { axis } => shape
            .dim(axis.index())
            .map(ElementCount::new)
            .ok_or_else(|| ShapeError::AxisOutOfRange {
                axis,
                rank: shape.rank(),
            }),
        CollectionOperation::Stack => Ok(ElementCount::new(1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contribution_is_the_axis_length_or_one_when_stacked() {
        let shape = Shape::new(vec![10, 20]);

        assert_eq!(
            contribution_length(
                &shape,
                CollectionOperation::Concatenate {
                    axis: Axis::new(1)
                }
            ),
            Ok(ElementCount::new(20))
        );
        assert_eq!(
            contribution_length(&shape, CollectionOperation::Stack),
            Ok(ElementCount::new(1))
        );
    }
}
