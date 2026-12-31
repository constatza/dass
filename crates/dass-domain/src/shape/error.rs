//! Failure type for combining shapes.

use super::super::diagnostic::Comparison;
use super::{Axis, Shape};

/// Why a set of shapes cannot be combined.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ShapeError {
    /// The selected axis does not exist in the input shapes.
    #[error("axis {axis} is out of range for rank {rank}")]
    AxisOutOfRange {
        /// The requested axis.
        axis: Axis,
        /// The rank of the input shapes.
        rank: usize,
    },
    /// An input shape differs from the first (reference) shape where the
    /// operation requires equality.
    ///
    /// The message leaves the index out: the caller that knows which file
    /// the index stands for adds its path and tags, which a user can act on.
    #[error("expected shape {expected}, observed {observed}")]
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

impl ShapeError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::AxisOutOfRange { .. } => "shape-axis-out-of-range",
            Self::Incompatible { .. } => "shape-incompatible",
            Self::DimensionOverflow => "shape-overflow",
        }
    }

    /// Return the position of the input at fault, or [`None`] when the
    /// failure concerns all inputs together.
    #[must_use]
    pub fn input_index(&self) -> Option<usize> {
        match self {
            Self::AxisOutOfRange { .. } => Some(0),
            Self::Incompatible { input_index, .. } => {
                Some(*input_index)
            }
            Self::DimensionOverflow => None,
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::Incompatible {
                expected, observed, ..
            } => Some(Comparison::new(expected, observed)),
            Self::AxisOutOfRange { .. } | Self::DimensionOverflow => {
                None
            }
        }
    }
}
