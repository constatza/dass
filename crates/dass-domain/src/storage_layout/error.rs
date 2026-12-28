//! Failure type for choosing the layout of a dataset.

use super::super::count::ByteCount;
use super::super::datatype::DataType;
use super::super::shape::Shape;
use super::ChunkShape;

/// Why a declared chunk shape does not suit its dataset.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StorageLayoutError {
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
            Self::Rank { .. } => "chunk-rank",
            Self::ChunkTooLarge { .. } => "chunk-too-large",
        }
    }
}
