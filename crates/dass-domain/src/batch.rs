//! Grouping sources into batches that fit in memory.
//!
//! A batch holds complete files, and only one batch is loaded at a time.
//! Limits apply to the estimated decoded size of the files, which must not be
//! too low. A file that exceeds the byte limit on its own is refused during
//! planning, because no batching can make it fit.

mod error;

use std::num::NonZeroUsize;

use nonempty::NonEmpty;

use super::count::ByteCount;
use super::destination::Contribution;
use super::diagnostic::Diagnostic;
use super::manifest::InspectedSource;

pub use error::BatchError;

/// How much may be loaded at once. "No limit" cannot be expressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchLimits {
    /// At most this many files.
    Files(NonZeroUsize),
    /// At most this many decoded bytes.
    Bytes(ByteCount),
    /// Both limits at once.
    FilesAndBytes {
        /// The most files per batch.
        files: NonZeroUsize,
        /// The most decoded bytes per batch.
        bytes: ByteCount,
    },
}

/// Sources of one stream that are loaded together, in output order.
///
/// `P` is what writing their kind of payload needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch<P> {
    contributions: NonEmpty<Contribution<P>>,
    decoded_size: ByteCount,
}

impl BatchLimits {
    /// Combine two optional settings.
    ///
    /// # Errors
    ///
    /// Returns [`BatchError::NoLimit`] when both are absent, since memory
    /// use would then grow with the input.
    pub fn try_new(
        files: Option<NonZeroUsize>,
        bytes: Option<ByteCount>,
    ) -> Result<Self, BatchError> {
        match (files, bytes) {
            (Some(files), Some(bytes)) => {
                Ok(Self::FilesAndBytes { files, bytes })
            }
            (Some(files), None) => Ok(Self::Files(files)),
            (None, Some(bytes)) => Ok(Self::Bytes(bytes)),
            (None, None) => Err(BatchError::NoLimit),
        }
    }

    /// Return the most files per batch, if limited.
    #[must_use]
    pub fn files(self) -> Option<NonZeroUsize> {
        match self {
            Self::Files(files)
            | Self::FilesAndBytes { files, .. } => Some(files),
            Self::Bytes(_) => None,
        }
    }

    /// Return the most decoded bytes per batch, if limited.
    #[must_use]
    pub fn bytes(self) -> Option<ByteCount> {
        match self {
            Self::Bytes(bytes)
            | Self::FilesAndBytes { bytes, .. } => Some(bytes),
            Self::Files(_) => None,
        }
    }

    /// Require `source` to fit into a batch of its own.
    ///
    /// # Errors
    ///
    /// Returns [`BatchError::OversizedSource`] with the path, the estimated
    /// size and the limit.
    pub(super) fn admit(
        self,
        source: &InspectedSource,
    ) -> Result<(), Diagnostic> {
        match self.bytes() {
            Some(limit) if source.decoded_size() > limit => {
                Err(source.diagnostic(BatchError::OversizedSource {
                    size: source.decoded_size(),
                    limit,
                }))
            }
            Some(_) | None => Ok(()),
        }
    }

    /// Return the new size of `batch` with `added` bytes more, or [`None`]
    /// when another file does not fit.
    fn extended_size<P>(
        self,
        batch: &Batch<P>,
        added: ByteCount,
    ) -> Option<ByteCount> {
        let has_room = self.files().is_none_or(|limit| {
            batch.contributions.len() < limit.get()
        });
        batch
            .decoded_size
            .checked_add(added)
            .filter(|size| {
                has_room
                    && self
                        .bytes()
                        .is_none_or(|limit| *size <= limit)
            })
    }
}

impl<P> Batch<P> {
    fn starting_with(contribution: Contribution<P>) -> Self {
        Self {
            decoded_size: decoded_size(&contribution),
            contributions: NonEmpty::new(contribution),
        }
    }

    /// Return the sources to load together, in output order.
    #[must_use]
    pub fn contributions(&self) -> &NonEmpty<Contribution<P>> {
        &self.contributions
    }

    /// Return the memory all sources of the batch need when loaded.
    #[must_use]
    pub fn decoded_size(&self) -> ByteCount {
        self.decoded_size
    }
}

/// Return the memory the source of `contribution` needs when loaded.
fn decoded_size<P>(contribution: &Contribution<P>) -> ByteCount {
    contribution
        .placement()
        .source()
        .decoded_size()
}

/// Split one stream's `contributions` into consecutive batches.
///
/// Each batch takes as many of the following sources as the limits allow, so
/// the result depends only on the output order. Whether each source fits at
/// all is decided by [`BatchLimits::admit`], before anything is placed.
pub(super) fn plan_batches<P>(
    contributions: NonEmpty<Contribution<P>>,
    limits: BatchLimits,
) -> NonEmpty<Batch<P>> {
    let mut batches =
        NonEmpty::new(Batch::starting_with(contributions.head));
    for contribution in contributions.tail {
        let batch = batches.last_mut();
        match limits.extended_size(batch, decoded_size(&contribution))
        {
            Some(size) => {
                batch.contributions.push(contribution);
                batch.decoded_size = size;
            }
            None => {
                batches.push(Batch::starting_with(contribution));
            }
        }
    }
    batches
}
