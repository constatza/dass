//! Failure type for limiting memory use.

use super::super::count::ByteCount;
use super::super::diagnostic::Comparison;

/// Why sources cannot be loaded within the memory limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BatchError {
    /// Neither a file nor a byte limit was given.
    #[error(
        "a batch needs a maximum number of files, of bytes, or both"
    )]
    NoLimit,
    /// One file alone exceeds the byte limit.
    #[error(
        "estimated size of {size} exceeds the batch limit of {limit}"
    )]
    OversizedSource {
        /// The estimated decoded size of the file.
        size: ByteCount,
        /// The configured limit.
        limit: ByteCount,
    },
    /// A total size does not fit in `u64`.
    #[error("estimated total size overflows u64")]
    SizeOverflow,
}

impl BatchError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::NoLimit => "batch-no-limit",
            Self::OversizedSource { .. } => "batch-oversized-source",
            Self::SizeOverflow => "batch-size-overflow",
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(self) -> Option<Comparison> {
        match self {
            Self::OversizedSource { size, limit } => {
                Some(Comparison::at_most(limit, size))
            }
            Self::NoLimit | Self::SizeOverflow => None,
        }
    }
}
