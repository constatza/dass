//! Failure type for combining shapes.

use super::{Axis, Shape};

/// Why a set of shapes cannot be combined.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ShapeError {
    /// The selected axis does not exist in the input shapes.
    #[error("axis {axis:?} is out of range for rank {rank}")]
    AxisOutOfRange {
        /// The requested axis.
        axis: Axis,
        /// The rank of the input shapes.
        rank: usize,
    },
    /// An input shape differs from the first (reference) shape where the
    /// operation requires equality.
    #[error(
        "input shape {input_index}: expected {expected:?}, observed {observed:?}"
    )]
    Incompatible {
        /// Zero-based position of the offending input.
        input_index: usize,
        /// The first (reference) shape.
        expected: Shape,
        /// The offending input's shape.
        observed: Shape,
    },
    /// A combined dimension does not fit in `u64`.
    #[error("combined dimension overflows u64")]
    DimensionOverflow,
}
