//! Upper bounds for the resources one plan uses.

use nonempty::NonEmpty;

use super::accumulate::collect_all;
use super::batch::{Batch, BatchError};
use super::count::ByteCount;
use super::datatype::Conversion;
use super::diagnostic::Diagnostic;
use super::plan::PlannedStream;
use super::planned_output::PlannedOutput;

/// The stored size and the peak memory of a stream or of a whole plan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Footprint {
    /// The uncompressed size of everything written.
    pub(super) output: ByteCount,
    /// The most source data in memory at one moment.
    pub(super) active: ByteCount,
}

impl Footprint {
    /// Estimate all `streams` of a plan, which are processed one at a time.
    ///
    /// # Errors
    ///
    /// Returns [`BatchError::SizeOverflow`] with the name of every stream
    /// that is too large by itself, or without a name when only all streams
    /// together are.
    pub(super) fn of_plan(
        streams: &[PlannedStream],
    ) -> Result<Self, NonEmpty<Diagnostic>> {
        let estimates: Vec<Self> =
            collect_all(streams.iter().map(|stream| {
                Self::of_stream(stream).ok_or_else(|| {
                    Diagnostic::new(BatchError::SizeOverflow)
                        .in_stream(&stream.definition().name)
                })
            }))?;
        estimates
            .into_iter()
            .try_fold(Self::default(), |total, stream| {
                Some(Self {
                    output: total
                        .output
                        .checked_add(stream.output)?,
                    active: total.active.max(stream.active),
                })
            })
            .ok_or_else(|| {
                NonEmpty::new(Diagnostic::new(
                    BatchError::SizeOverflow,
                ))
            })
    }

    /// Estimate one stream with its companion tags, or return [`None`] on
    /// overflow.
    fn of_stream(stream: &PlannedStream) -> Option<Self> {
        let values = match stream.output() {
            PlannedOutput::Array(array) => {
                Self::of_batches(array.batches(), |part| {
                    part.conversion() != Conversion::Unchanged
                })?
            }
            PlannedOutput::Table(table) => {
                Self::of_batches(table.batches(), |_| false)?
            }
        };
        let Some(tags) = stream.companion_tags() else {
            return Some(values);
        };
        Some(Self {
            output: values
                .output
                .checked_add(tags.stored_size()?)?,
            active: values
                .active
                .checked_add(tags.buffer_size()?)?,
        })
    }

    /// Estimate the payload values of `batches`.
    ///
    /// Peak memory is that of the largest batch, plus the converted copy of
    /// one source where `converts` says that values are converted.
    fn of_batches<P>(
        batches: &NonEmpty<Batch<P>>,
        converts: impl Fn(&P) -> bool,
    ) -> Option<Self> {
        batches
            .iter()
            .try_fold(Self::default(), |total, batch| {
                let mut output = total.output;
                let mut converted = ByteCount::ZERO;
                for contribution in batch.contributions() {
                    let stored =
                        contribution.placement().stored_size();
                    output = output.checked_add(stored)?;
                    if converts(contribution.part()) {
                        converted = converted.max(stored);
                    }
                }
                let active = batch
                    .decoded_size()
                    .checked_add(converted)?;
                Some(Self {
                    output,
                    active: total.active.max(active),
                })
            })
    }
}
