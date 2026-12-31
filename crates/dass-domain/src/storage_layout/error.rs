//! Failure type for choosing the layout of a dataset.

use super::super::count::ByteCount;
use super::super::datatype::DataType;
use super::super::diagnostic::Comparison;
use super::super::shape::Shape;
use super::ChunkShape;

/// Why HDF5 cannot store a dataset in the declared form.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StorageLayoutError {
    /// The output has more dimensions than a dataset can have.
    #[error(
        "output shape {shape} has {} dimensions, but an HDF5 output can have at most {limit}",
        shape.rank()
    )]
    TooManyDimensions {
        /// The complete output shape.
        shape: Shape,
        /// The most dimensions of an output.
        limit: usize,
    },
    /// The chunk shape does not have one dimension per dataset axis.
    #[error(
        "chunk shape {chunk} does not have the {} dimensions of output shape {shape}",
        shape.rank()
    )]
    Rank {
        /// The complete output shape.
        shape: Shape,
        /// The declared chunk shape.
        chunk: ChunkShape,
    },
    /// One chunk is larger than HDF5 can store.
    #[error(
        "chunk shape {chunk} with datatype {datatype} exceeds the HDF5 limit of {limit}"
    )]
    ChunkTooLarge {
        /// The declared chunk shape, cut to the dataset.
        chunk: ChunkShape,
        /// The type of its elements.
        datatype: DataType,
        /// The most bytes one chunk can have.
        limit: ByteCount,
    },
}

impl StorageLayoutError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::TooManyDimensions { .. } => "output-rank",
            Self::Rank { .. } => "chunk-rank",
            Self::ChunkTooLarge { .. } => "chunk-too-large",
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        Some(match self {
            Self::TooManyDimensions { shape, limit } => {
                Comparison::at_most(
                    format_args!("{limit} dimensions"),
                    shape,
                )
            }
            Self::Rank { shape, chunk } => Comparison::new(
                format_args!("{} dimensions", shape.rank()),
                chunk,
            ),
            Self::ChunkTooLarge {
                chunk,
                datatype,
                limit,
            } => Comparison::at_most(
                limit,
                format_args!("{chunk} of {datatype}"),
            ),
        })
    }
}
