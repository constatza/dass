//! The stages of a collection, one function each.
//!
//! This is the only module that knows discovery, adapters and output at the
//! same time. It hands the result of one to the next and decides nothing:
//! which files belong together, where values go and how much is loaded at
//! once all follow from the plan. Commands are made of these stages:
//!
//! - [`discover`] and [`plan`] read the sources but write nothing.
//! - [`execute`] writes the planned output under a temporary name.
//! - [`verify`] compares it with the plan and lets it appear.
//!
//! Each stage takes the value that the one before it returned, and the
//! configuration travels inside, so results of different configurations
//! cannot be mixed.
//!
//! [`plan`] and [`execute`] read sources with as many [`Workers`] as they are
//! given. Everything else happens in the calling thread, and the number of
//! workers changes neither a result nor an error.
//!
//! The stages say what they do in `tracing` events. Nothing depends on
//! whether somebody listens. The events about single files come from the
//! workers, so their order depends on time. So does their number after a
//! failure, since files that come later may be left out.

mod error;

use std::convert::Infallible;
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use dass_domain::accumulate::collect_all;
use dass_domain::batch::{Batch, BatchLimits, consecutive_groups};
use dass_domain::count::ByteCount;
use dass_domain::destination::{Contribution, Placement};
use dass_domain::diagnostic::Diagnostic;
use dass_domain::manifest::{
    AcceptedSource, InspectedSource, Inspection, RejectedCandidate,
};
use dass_domain::plan::{DraftPlan, ValidatedPlan};
use dass_domain::planned_output::PlannedOutput;
use dass_domain::stream::StreamName;
use nonempty::NonEmpty;
use tracing::{debug, info};

use crate::adapter::{AdapterError, SourceFormat};
use crate::caught::caught;
use crate::config::Configuration;
use crate::discovery::{
    self, Discovery, DiscoveryCounts, DiscoveryError,
    PathExplanation, SkippedEntries,
};
use crate::output::{
    CHUNK_CACHE, Complete, CreationTime, Destination,
    OutputInProgress, RunFacts,
};
use crate::parallel::{Crew, Workers, with_crew};
use crate::payload::{LoadedPayload, widen};

pub use error::{ExecutionError, Interruption, PlanError};

/// What inspecting or loading a source gives.
type Read<T> = Result<T, Diagnostic<AdapterError>>;

/// The sources of a collection that were found but not opened yet.
#[derive(Debug, Clone)]
pub struct DiscoveredCollection {
    configuration: Configuration,
    discovery: Discovery,
}

/// A collection that passed every check and can be written.
#[derive(Debug, Clone)]
pub struct PlannedCollection {
    configuration: Configuration,
    files: DiscoveryCounts,
    plan: ValidatedPlan,
}

impl DiscoveredCollection {
    /// Return the entries that were left out because of their kind.
    #[must_use]
    pub fn skipped(&self) -> &SkippedEntries {
        self.discovery.skipped()
    }
}

impl PlannedCollection {
    /// Return the configuration that the plan was made from.
    #[must_use]
    pub fn configuration(&self) -> &Configuration {
        &self.configuration
    }

    /// Return how many files were found and what became of them.
    #[must_use]
    pub fn files(&self) -> DiscoveryCounts {
        self.files
    }

    /// Return what is to be written.
    #[must_use]
    pub fn plan(&self) -> &ValidatedPlan {
        &self.plan
    }
}

/// Find the sources of all configured streams.
///
/// Nothing at or below the output is a source, and neither is what an
/// earlier run left beside it. It does not matter whether the output exists.
///
/// # Errors
///
/// Returns a [`DiscoveryError`] when the source roots cannot be searched or
/// when files of one stream have the same tags.
pub fn discover(
    configuration: Configuration,
) -> Result<DiscoveredCollection, DiscoveryError> {
    let discovery = discovery::discover(
        configuration.roots(),
        configuration.streams(),
        &outputs(&configuration),
    )?;
    let counts = discovery.counts();
    info!(
        found = counts.found,
        accepted = counts.accepted,
        rejected = counts.rejected,
        skipped_links = counts.skipped_links,
        skipped_special = counts.skipped_special,
        "searched the source roots"
    );
    Ok(DiscoveredCollection {
        configuration,
        discovery,
    })
}

/// Explain what [`discover`] makes of `path`.
///
/// # Errors
///
/// Returns a [`DiscoveryError`] when the source roots cannot be searched.
pub fn explain(
    configuration: &Configuration,
    path: &Path,
) -> Result<PathExplanation, DiscoveryError> {
    discovery::explain(
        configuration.roots(),
        configuration.streams(),
        &outputs(configuration),
        path,
    )
}

/// List the places that a collection writes to, none of which has sources.
fn outputs(configuration: &Configuration) -> [PathBuf; 2] {
    let paths = configuration.output();
    [paths.path().to_owned(), paths.staging().to_owned()]
}

/// Inspect all discovered sources and plan their collection.
///
/// The `workers` inspect as many sources at once as the configuration allows
/// to be loaded at once.
///
/// # Errors
///
/// Returns [`PlanError::Sources`] with every source that cannot be read, or
/// [`PlanError::Rules`] with everything that prevents the declared
/// collection. Rejected files are reported in both cases.
pub fn plan(
    discovered: DiscoveredCollection,
    workers: Workers,
) -> Result<PlannedCollection, PlanError> {
    let DiscoveredCollection {
        configuration,
        discovery,
    } = discovered;
    let files = discovery.counts();
    let manifest = discovery.into_manifest();
    let limits = configuration.batch_limits();
    let stability = configuration.stability();
    let inspected: Vec<_> =
        collect_all(configuration.formats().flat_map(
            |(stream, format)| {
                let sources = manifest
                    .sources()
                    .iter()
                    .filter(|source| source.stream() == stream);
                inspect_stream(
                    format,
                    sources.collect(),
                    limits,
                    workers,
                    |source, sufficient| {
                        format.largest_inspection(source, sufficient)
                    },
                    |source| {
                        format.inspect(
                            source,
                            stability,
                            limits.bytes(),
                        )
                    },
                )
            },
        ))
        .map_err(|unreadable| PlanError::Sources {
            unreadable,
            rejected: manifest
                .rejected()
                .iter()
                .map(RejectedCandidate::diagnostic)
                .collect(),
        })?;
    let manifest = manifest
        .inspected(inspected)
        .map_err(PlanError::Rules)?;
    let plan = DraftPlan {
        collection: configuration.collection().clone(),
        alignment: configuration.alignment().to_vec(),
        ordering: configuration.ordering().clone(),
        batch_limits: limits,
        stability,
        chunk_cache: CHUNK_CACHE,
        manifest,
    }
    .validate()
    .map_err(PlanError::Rules)?;
    info!(
        inspected = files.accepted,
        records = plan.records().len(),
        dropped_records = plan.dropped().len(),
        output_bytes = plan.estimated_output_size().get(),
        "planned the collection"
    );
    Ok(PlannedCollection {
        configuration,
        files,
        plan,
    })
}

/// Write all planned sources, one batch after the other.
///
/// - `tool_version` and `created` are recorded in the output.
/// - `workers` load the sources of one batch at the same time, if their
///   format gains from it. They are written one after the other, in the order
///   of the plan.
/// - `load` reads one source; [`SourceFormat::load`] is the real one. The
///   values of a batch are given up one by one as they are written, and the
///   next batch is loaded only when none is left.
///
/// # Errors
///
/// Returns [`ExecutionError::NotStarted`] when the place for the output is
/// not free, [`ExecutionError::NotWithdrawn`] when this turns out so late
/// that a directory stays behind, and [`ExecutionError::Unfinished`] when a source cannot be
/// loaded or something cannot be written. Of several sources that cannot be
/// loaded, it names the first in the order of the plan.
pub fn execute<L: Into<LoadedPayload> + Send>(
    collection: &PlannedCollection,
    tool_version: String,
    created: CreationTime,
    workers: Workers,
    load: impl Fn(&SourceFormat, &InspectedSource) -> Read<L> + Sync,
) -> Result<OutputInProgress<'_>, ExecutionError> {
    let PlannedCollection {
        configuration,
        plan,
        ..
    } = collection;
    let paths = configuration.output();
    let destination = Destination::try_new(paths.clone())
        .map_err(|cause| ExecutionError::NotStarted(cause.into()))?;
    let run = RunFacts {
        tool_version,
        created,
        configuration: configuration.text().to_owned(),
    };
    let output = OutputInProgress::create(plan, destination, run)
        .map_err(ExecutionError::of_start)?;
    let staging = output.staging().clone();
    configuration
        .formats()
        .filter_map(|(name, format)| {
            Some((format, plan.planned_stream(name)?))
        })
        .try_fold(output, |output, (format, stream)| {
            let load = |source: &InspectedSource| {
                debug!(stream = %source.stream(), source = %source.path(), "load");
                guarded(|| load(format, source), |error| {
                    source.diagnostic(error)
                })
            };
            let name = &stream.definition().name;
            match stream.output() {
                PlannedOutput::Array(array) => {
                    let batches = array.batches();
                    let threads =
                        useful_threads(format, workers, longest(batches));
                    with_crew(threads, load, |crew| {
                        write_batches(output, name, batches, crew)
                    })
                }
                PlannedOutput::Table(table) => {
                    let batches = table.batches();
                    let threads =
                        useful_threads(format, workers, longest(batches));
                    with_crew(threads, load, |crew| {
                        write_batches(output, name, batches, crew)
                    })
                }
            }
        })
        .map_err(|cause| ExecutionError::Unfinished {
            staging: staging.remains(),
            cause,
        })
}

/// Compare the written output with the plan and let it appear.
///
/// # Errors
///
/// - [`ExecutionError::Unfinished`] when the output is not as planned.
/// - [`ExecutionError::Unconfirmed`] when it was, but its files changed since
///   then or cannot be marked as complete.
/// - [`ExecutionError::Unpublished`] when it is as planned to the end, but
///   cannot be moved to its destination.
///
/// Nothing appears at the destination in any of these cases.
pub fn verify(
    output: OutputInProgress<'_>,
) -> Result<Complete, ExecutionError> {
    let staging = output.staging().clone();
    info!("compare the written files with the plan");
    let verified = output.verify().map_err(|cause| {
        ExecutionError::Unfinished {
            staging: staging.remains(),
            cause: Interruption::Output(cause),
        }
    })?;
    let bytes_written = verified.size();
    let complete = verified.publish().map_err(|error| {
        ExecutionError::of_publication(staging.remains(), error)
    })?;
    info!(
        bytes_written,
        output = %complete.path().display(),
        "finished the collection"
    );
    Ok(complete)
}

/// Inspect the `sources` of one stream with `inspect`, and return the results
/// in their order.
///
/// Values are parsed completely in some formats, so the sources that are
/// inspected at the same time must fit into memory together. How much they
/// need is not known yet, but `bound` returns a bound for a source. It is
/// [`SourceFormat::largest_inspection`], whose second argument is explained
/// there.
fn inspect_stream(
    format: &SourceFormat,
    sources: Vec<&AcceptedSource>,
    limits: BatchLimits,
    workers: Workers,
    bound: impl Fn(&AcceptedSource, ByteCount) -> Option<ByteCount>,
    inspect: impl Fn(&AcceptedSource) -> Read<Inspection> + Sync,
) -> Vec<Read<InspectedSource>> {
    let Some(sources) = NonEmpty::from_vec(sources) else {
        return Vec::new();
    };
    // What was read is given up at once, so there are never more files in
    // memory than threads.
    let most = limits
        .files()
        .unwrap_or(NonZeroUsize::MAX)
        .min(sources.len_nonzero());
    let threads = useful_threads(format, workers, most);
    let groups = match limits.bytes() {
        Some(bytes) if threads > NonZeroUsize::MIN => {
            // Groups of files up to this size can use every thread.
            let share = bytes
                .get()
                .checked_div(widen(threads.get()))
                .map_or(ByteCount::ZERO, ByteCount::new);
            consecutive_groups(
                sources,
                BatchLimits::Bytes(bytes),
                // A file without a bound is inspected alone. So is one for
                // which a library panics here: the inspection parses it
                // again and then reports the panic with the file.
                |source| {
                    caught(|| bound(source, share))
                        .ok()
                        .flatten()
                        .unwrap_or(ByteCount::new(u64::MAX))
                },
            )
            .map(|(group, _)| group)
        }
        Some(_) | None => NonEmpty::new(sources),
    };
    let inspect = |source: &AcceptedSource| {
        debug!(stream = %source.stream(), source = %source.path(), "inspect");
        let inspected = guarded(
            || inspect(source),
            |error| source.diagnostic(error),
        );
        // Every source that cannot be read is reported, so a failure is a
        // result like any other and stops nothing.
        Ok::<_, Infallible>(
            inspected.map(|inspection| {
                source.clone().inspected(inspection)
            }),
        )
    };
    with_crew(threads, inspect, |crew| {
        groups
            .into_iter()
            .flat_map(|group| {
                let Ok(results) = crew.run(group);
                results
            })
            .collect()
    })
}

/// Return how many threads shall read files of `format`, of which `most` can
/// be in memory at once.
fn useful_threads(
    format: &SourceFormat,
    workers: Workers,
    most: NonZeroUsize,
) -> NonZeroUsize {
    if format.gains_from_threads() {
        workers.get().min(most)
    } else {
        NonZeroUsize::MIN
    }
}

/// Return the number of sources in the longest batch.
fn longest<P>(batches: &NonEmpty<Batch<P>>) -> NonZeroUsize {
    batches
        .iter()
        .map(|batch| batch.contributions().len_nonzero())
        .fold(NonZeroUsize::MIN, NonZeroUsize::max)
}

/// Read a source, and report a panic of a library like any other failure.
fn guarded<T>(
    read: impl FnOnce() -> Read<T>,
    diagnostic: impl FnOnce(AdapterError) -> Diagnostic<AdapterError>,
) -> Read<T> {
    caught(read).unwrap_or_else(|panic| {
        Err(diagnostic(AdapterError::panicked(panic)))
    })
}

/// Load and write the batches of one stream.
fn write_batches<'p, P, L: Into<LoadedPayload>>(
    output: OutputInProgress<'p>,
    stream: &StreamName,
    batches: &'p NonEmpty<Batch<P>>,
    crew: &Crew<'_, &'p InspectedSource, L, Diagnostic<AdapterError>>,
) -> Result<OutputInProgress<'p>, Interruption> {
    let total = batches.len();
    batches.iter().zip(1_usize..).try_fold(
        output,
        |output, (batch, number)| {
            info!(
                %stream,
                batch = number,
                batches = total,
                sources = batch.contributions().len(),
                "load a batch"
            );
            let placements = || {
                batch
                    .contributions()
                    .iter()
                    .map(Contribution::placement)
            };
            let loaded =
                crew.run(placements().map(Placement::source))?;
            info!(
                %stream,
                batch = number,
                batches = total,
                bytes_read = source_bytes(batch),
                "write the batch"
            );
            placements().zip(loaded).try_fold(
                output,
                |output, (placement, payload)| {
                    output
                        .write(placement, payload.into())
                        .map_err(|error| {
                            Interruption::Write(
                                placement.source().diagnostic(error),
                            )
                        })
                },
            )
        },
    )
}

/// Return the size of the files of a batch, for an event. A file that cannot
/// be asked counts as empty, since loading reports what is wrong with it.
fn source_bytes<P>(batch: &Batch<P>) -> u64 {
    batch
        .contributions()
        .iter()
        .filter_map(|contribution| {
            let source = contribution.placement().source();
            fs::metadata(source.path().full()).ok()
        })
        .map(|state| state.len())
        .fold(0, u64::saturating_add)
}

#[cfg(test)]
mod tests;
