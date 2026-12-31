//! The collection plan: everything execution needs, checked beforehand.
//!
//! A [`DraftPlan`] is a bundle of settings and inspected sources that may
//! still contradict each other. [`DraftPlan::validate`] consumes it and
//! either returns a [`ValidatedPlan`] or every problem it found. Execution
//! accepts only the latter, which has no public constructor and no way to be
//! changed:
//!
//! ```
//! use dass_domain::plan::{DraftPlan, ValidatedPlan};
//!
//! fn execute(plan: &ValidatedPlan) {}
//!
//! fn run(draft: DraftPlan) {
//!     if let Ok(plan) = draft.validate() {
//!         execute(&plan);
//!     }
//! }
//! ```
//!
//! A draft cannot be executed:
//!
//! ```compile_fail
//! use dass_domain::plan::{DraftPlan, ValidatedPlan};
//!
//! fn execute(plan: &ValidatedPlan) {}
//!
//! fn run(draft: DraftPlan) {
//!     execute(&draft);
//! }
//! ```
//!
//! The records of a plan can be copied and rearranged:
//!
//! ```
//! fn reorder(plan: &mut dass_domain::plan::ValidatedPlan) {
//!     let mut records = plan.records().clone();
//!     records.tail.reverse();
//! }
//! ```
//!
//! Those in the plan cannot:
//!
//! ```compile_fail
//! fn reorder(plan: &mut dass_domain::plan::ValidatedPlan) {
//!     let records = plan.records();
//!     records.tail.reverse();
//! }
//! ```

use std::collections::BTreeSet;

use nonempty::NonEmpty;

use super::accumulate::{both, collect_all};
use super::alignment::{
    AlignmentError, AlignmentGroup, check_alignment,
};
use super::batch::BatchLimits;
use super::count::ByteCount;
use super::destination::Placement;
use super::diagnostic::Diagnostic;
use super::footprint::Footprint;
use super::join::{DroppedRecord, join_streams};
use super::manifest::{InspectedSource, Manifest, RejectedCandidate};
use super::match_tags::MatchTags;
use super::ordering::{
    OrderedRecords, OrderingSpec, RecordPosition, order_records,
};
use super::planned_output::{PlannedOutput, plan_output};
use super::source_root::SourceRoots;
use super::stability::StabilityPolicy;
use super::stream::{StreamDef, StreamName, StreamSet};
use super::tag_output::CompanionTagPlan;

validated_name! {
    /// The configured name of one collection.
    CollectionName
}

/// Settings and sources that have not been checked against each other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftPlan {
    /// The name of the collection.
    pub collection: CollectionName,
    /// Streams whose samples must correspond.
    pub alignment: Vec<AlignmentGroup>,
    /// The output order of records.
    pub ordering: OrderingSpec,
    /// How much may be loaded at once.
    pub batch_limits: BatchLimits,
    /// How sources are checked for changes after planning.
    pub stability: StabilityPolicy,
    /// The memory for chunks of a compressed dataset that are not complete
    /// yet. Such a chunk is compressed once if it stays there until the last
    /// source that fills it, and again for every source otherwise.
    ///
    /// The value belongs to the writer and is no property of the
    /// collection. It is part of the plan so that the estimate and the writer
    /// use the same one.
    pub chunk_cache: ByteCount,
    /// The streams to collect, the source roots, the inspected sources and
    /// the rejected candidates.
    pub manifest: Manifest<InspectedSource>,
}

/// The complete output of one stream and how to produce it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedStream {
    definition: StreamDef,
    output: PlannedOutput,
}

/// An immutable plan that passed every check and can be executed.
///
/// Equal inputs give equal plans, whatever order files, streams or groups
/// were supplied in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedPlan {
    collection: CollectionName,
    streams: StreamSet,
    alignment: Vec<AlignmentGroup>,
    ordering: OrderingSpec,
    batch_limits: BatchLimits,
    stability: StabilityPolicy,
    chunk_cache: ByteCount,
    roots: SourceRoots,
    records: NonEmpty<MatchTags>,
    planned: Vec<PlannedStream>,
    dropped: Vec<DroppedRecord>,
    warnings: Vec<Diagnostic>,
    footprint: Footprint,
}

impl DraftPlan {
    /// Check the draft and derive the complete plan.
    ///
    /// Problems that do not depend on each other are reported together: a
    /// wrong shape in one stream does not hide a misaligned record or an
    /// oversized file. Only a failed match ends the search early, because
    /// without records there is nothing further to compare.
    ///
    /// # Errors
    ///
    /// Returns every error found, in an order that does not depend on the
    /// order of the input. When matching left something out, the warnings
    /// about it follow, since they may explain an error.
    pub fn validate(
        self,
    ) -> Result<ValidatedPlan, NonEmpty<Diagnostic>> {
        let Self {
            collection,
            mut alignment,
            ordering,
            batch_limits,
            stability,
            chunk_cache,
            manifest,
        } = self;
        alignment.sort_by(|a, b| a.name().cmp(b.name()));
        let streams = manifest.streams().clone();
        let roots = manifest.roots().clone();

        let settings = both(
            require_accepted(&manifest),
            require_distinct_groups(&alignment),
        );
        let checked =
            both(settings, require_policy(&manifest, stability));
        let (_, joined) = both(
            checked,
            join_streams(&streams, manifest.into_sources()),
        )?;

        // A stand-in order lets the remaining checks run when the declared
        // one is invalid. Its error is kept, so no plan can use it.
        let (ordered, ordering_is_valid) =
            match order_records(&joined, &ordering) {
                Ok(ordered) => (ordered, Ok(())),
                Err(errors) => (
                    OrderedRecords::by_match_tags(&joined),
                    Err(errors),
                ),
            };
        let aligned: Result<(), _> =
            collect_all(alignment.iter().map(|group| {
                check_alignment(&joined, &streams, group)
            }))
            .map_err(NonEmpty::flatten);
        let planned: Result<Vec<Option<_>>, _> =
            collect_all(streams.iter().map(|stream| {
                plan_stream(stream, &ordered, batch_limits)
            }))
            .map_err(NonEmpty::flatten);
        // What matching left out may be the reason for what is wrong later.
        let with_notices = |mut findings: NonEmpty<Diagnostic>| {
            let notices = unreported(joined.notices(), &findings);
            findings.extend(notices);
            findings
        };
        let (_, planned) =
            both(both(ordering_is_valid, aligned), planned)
                .map_err(with_notices)?;
        let planned: Vec<PlannedStream> =
            planned.into_iter().flatten().collect();

        let footprint = Footprint::of_plan(&planned, chunk_cache)
            .map_err(with_notices)?;
        let records = ordered
            .records()
            .as_ref()
            .map(|record| record.tags().clone());
        Ok(ValidatedPlan {
            collection,
            alignment,
            ordering,
            batch_limits,
            stability,
            chunk_cache,
            roots,
            records,
            planned,
            dropped: joined.dropped().to_vec(),
            warnings: joined.notices(),
            footprint,
            streams,
        })
    }
}

impl PlannedStream {
    /// Return the stream's configured definition.
    #[must_use]
    pub fn definition(&self) -> &StreamDef {
        &self.definition
    }

    /// Return what the writer creates for the stream.
    #[must_use]
    pub fn output(&self) -> &PlannedOutput {
        &self.output
    }

    /// Iterate every source with its place, in output order.
    pub fn placements(&self) -> impl Iterator<Item = &Placement> {
        self.output.placements()
    }

    /// Return the tags to write beside the output, if enabled.
    #[must_use]
    pub fn companion_tags(&self) -> Option<CompanionTagPlan<'_>> {
        CompanionTagPlan::plan(
            self.definition.tag_output,
            &self.definition.schema,
            self.output.operation().output_axis(),
            self.placements(),
        )
    }
}

impl ValidatedPlan {
    /// Return the name of the collection.
    #[must_use]
    pub fn collection(&self) -> &CollectionName {
        &self.collection
    }

    /// Return all stream definitions, including streams without sources.
    #[must_use]
    pub fn streams(&self) -> &StreamSet {
        &self.streams
    }

    /// Return the alignment groups in name order.
    #[must_use]
    pub fn alignment(&self) -> &[AlignmentGroup] {
        &self.alignment
    }

    /// Return the declared order of records.
    #[must_use]
    pub fn ordering(&self) -> &OrderingSpec {
        &self.ordering
    }

    /// Return the declared batch limits.
    #[must_use]
    pub fn batch_limits(&self) -> BatchLimits {
        self.batch_limits
    }

    /// Return how sources are checked for changes before they are read.
    ///
    /// Every source of the plan has a fingerprint of this policy.
    #[must_use]
    pub fn stability(&self) -> StabilityPolicy {
        self.stability
    }

    /// Return the memory for incomplete chunks of a compressed dataset.
    ///
    /// Only one dataset is written at a time, so this is the most for the
    /// whole plan. Datasets without compression need none.
    #[must_use]
    pub fn chunk_cache(&self) -> ByteCount {
        self.chunk_cache
    }

    /// Return the configured source roots in their declared order.
    ///
    /// Every source path of the plan refers to one of them.
    #[must_use]
    pub fn roots(&self) -> &SourceRoots {
        &self.roots
    }

    /// Return the match tags of every record, in output order.
    #[must_use]
    pub fn records(&self) -> &NonEmpty<MatchTags> {
        &self.records
    }

    /// Return the match tags of the record at `position`.
    ///
    /// Returns [`None`] for a position that belongs to a larger plan.
    #[must_use]
    pub fn record(
        &self,
        position: RecordPosition,
    ) -> Option<&MatchTags> {
        self.records.get(position.index())
    }

    /// Return the planned streams in name order.
    ///
    /// Optional streams without any source have no output and are missing.
    #[must_use]
    pub fn planned(&self) -> &[PlannedStream] {
        &self.planned
    }

    /// Return the planned stream called `name`, if it has an output.
    #[must_use]
    pub fn planned_stream(
        &self,
        name: &StreamName,
    ) -> Option<&PlannedStream> {
        self.planned
            .iter()
            .find(|stream| stream.definition.name == *name)
    }

    /// Return the records that an inner or left join left out.
    #[must_use]
    pub fn dropped(&self) -> &[DroppedRecord] {
        &self.dropped
    }

    /// Return everything that was tolerated but should be known.
    #[must_use]
    pub fn warnings(&self) -> &[Diagnostic] {
        &self.warnings
    }

    /// Return the estimated uncompressed size of all payload values and
    /// companion tags.
    #[must_use]
    pub fn estimated_output_size(&self) -> ByteCount {
        self.footprint.output
    }

    /// Return an upper bound for the memory that depends on the sources
    /// while executing: their data, converted values, expanded tags, the
    /// unfinished row group of a table and its encoded form, and chunks with
    /// the [`chunk_cache`] where an array is compressed.
    ///
    /// It counts the two largest streams, because the allocator may keep what
    /// one gave up. It does not grow with the size of the output. What the
    /// libraries need in any case is not included, nor is the plan itself.
    ///
    /// [`chunk_cache`]: Self::chunk_cache
    #[must_use]
    pub fn estimated_active_memory(&self) -> ByteCount {
        self.footprint.active
    }
}

/// Refuse every rejected candidate, so that no file is left out unnoticed.
fn require_accepted(
    manifest: &Manifest<InspectedSource>,
) -> Result<(), NonEmpty<Diagnostic>> {
    collect_all(
        manifest
            .rejected()
            .iter()
            .map(RejectedCandidate::diagnostic)
            .map(Err::<(), _>),
    )
}

/// Refuse every source that was not inspected under `policy`.
fn require_policy(
    manifest: &Manifest<InspectedSource>,
    policy: StabilityPolicy,
) -> Result<(), NonEmpty<Diagnostic>> {
    collect_all(
        manifest
            .sources()
            .iter()
            .map(|source| source.require_policy(policy)),
    )
}

/// Refuse two groups with one name, which diagnostics could not tell apart.
///
/// `groups` are sorted by name.
fn require_distinct_groups(
    groups: &[AlignmentGroup],
) -> Result<(), NonEmpty<Diagnostic>> {
    collect_all(
        groups
            .iter()
            .zip(groups.iter().skip(1))
            .map(|(group, next)| {
                if group.name() == next.name() {
                    Err(Diagnostic::new(
                        AlignmentError::DuplicateGroup,
                    )
                    .in_group(group.name()))
                } else {
                    Ok(())
                }
            }),
    )
}

/// Plan the output and batches of one stream.
///
/// Returns [`None`] for an optional stream without sources.
fn plan_stream(
    stream: &StreamDef,
    ordered: &OrderedRecords<'_>,
    limits: BatchLimits,
) -> Result<Option<PlannedStream>, NonEmpty<Diagnostic>> {
    let Some(sources) = ordered.sources_of(&stream.name) else {
        return Ok(None);
    };
    let admitted: Result<(), _> = collect_all(
        sources
            .iter()
            .map(|(_, source)| limits.admit(source)),
    );
    let output = plan_output(&stream.output, sources, limits);
    let ((), output) = both(admitted, output)?;
    Ok(Some(PlannedStream {
        definition: stream.clone(),
        output,
    }))
}

/// Return those of `notices` about whose record and stream `findings` say
/// nothing. A gap that a group does not allow, for example, is an error and
/// needs no notice.
///
/// There can be as many of both as records, so they are not compared pair by
/// pair.
fn unreported(
    notices: Vec<Diagnostic>,
    findings: &NonEmpty<Diagnostic>,
) -> Vec<Diagnostic> {
    let reported: BTreeSet<_> = findings
        .iter()
        .map(|finding| (finding.stream(), finding.tags()))
        .collect();
    notices
        .into_iter()
        .filter(|notice| {
            notice.stream().is_none()
                || !reported
                    .contains(&(notice.stream(), notice.tags()))
        })
        .collect()
}
