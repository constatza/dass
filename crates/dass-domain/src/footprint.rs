//! Upper bounds for the resources one plan uses.

use nonempty::NonEmpty;

use super::accumulate::collect_all;
use super::batch::{Batch, BatchError};
use super::count::ByteCount;
use super::datatype::{Conversion, DataType};
use super::diagnostic::Diagnostic;
use super::plan::PlannedStream;
use super::planned_output::PlannedOutput;
use super::tag_output::CompanionTagPlan;

/// The number of streams whose memory counts at one moment: the one that is
/// processed, and what the allocator kept of those before it.
const STREAMS_IN_MEMORY: usize = 2;

/// The stored size and the peak memory of a stream or of a whole plan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Footprint {
    /// The uncompressed size of everything written.
    pub(super) output: ByteCount,
    /// The most source data, chunks, row groups and expanded tags in memory
    /// at one moment, with the copies that writing them takes.
    pub(super) active: ByteCount,
}

impl Footprint {
    /// Estimate all `streams` of a plan, which are processed one at a time.
    /// The writer keeps up to `chunk_cache` of unfinished compressed chunks.
    ///
    /// The two streams that need the most memory count together. A stream
    /// gives up everything it needed, but the allocator of the system keeps
    /// blocks for later that are not very large. The next stream can use them
    /// only if its own blocks fit in, and what is kept of several streams is
    /// no more than the largest of them needed.
    ///
    /// # Errors
    ///
    /// Returns [`BatchError::SizeOverflow`] with the name of every stream
    /// that is too large by itself, or without a name when only all streams
    /// together are.
    pub(super) fn of_plan(
        streams: &[PlannedStream],
        chunk_cache: ByteCount,
    ) -> Result<Self, NonEmpty<Diagnostic>> {
        let estimates: Vec<Self> =
            collect_all(streams.iter().map(|stream| {
                Self::of_stream(stream, chunk_cache).ok_or_else(
                    || {
                        Diagnostic::new(BatchError::SizeOverflow)
                            .in_stream(&stream.definition().name)
                    },
                )
            }))?;
        let output = ByteCount::checked_sum(
            estimates
                .iter()
                .map(|stream| stream.output),
        );
        let mut active: Vec<_> = estimates
            .iter()
            .map(|stream| stream.active)
            .collect();
        active.sort_unstable_by(|a, b| b.cmp(a));
        let active = ByteCount::checked_sum(
            active
                .into_iter()
                .take(STREAMS_IN_MEMORY),
        );
        output
            .zip(active)
            .map(|(output, active)| Self { output, active })
            .ok_or_else(|| {
                NonEmpty::new(Diagnostic::new(
                    BatchError::SizeOverflow,
                ))
            })
    }

    /// Estimate one stream with its companion tags, or return [`None`] on
    /// overflow.
    fn of_stream(
        stream: &PlannedStream,
        chunk_cache: ByteCount,
    ) -> Option<Self> {
        let tags = stream.companion_tags();
        let (values, stored_tags) = match stream.output() {
            PlannedOutput::Array(array) => {
                // Texts have another form in the output library.
                let texts = array.datatype() == DataType::String;
                let values =
                    Self::of_batches(array.batches(), |part| {
                        texts
                            || part.conversion()
                                != Conversion::Unchanged
                    })?;
                let values = Self {
                    active: values.active.checked_add(
                        array.chunk_buffers(chunk_cache)?,
                    )?,
                    ..values
                };
                (
                    values,
                    tags.as_ref()
                        .map(CompanionTagPlan::dataset_size),
                )
            }
            PlannedOutput::Table(table) => {
                let values =
                    Self::of_batches(table.batches(), |_| false)?;
                let values = Self {
                    active: values
                        .active
                        .checked_add(table.row_group_size()?)?,
                    ..values
                };
                (
                    values,
                    tags.as_ref()
                        .map(CompanionTagPlan::sidecar_size),
                )
            }
        };
        let (Some(tags), Some(stored_tags)) = (tags, stored_tags)
        else {
            return Some(values);
        };
        Some(Self {
            output: values
                .output
                .checked_add(stored_tags?)?,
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
