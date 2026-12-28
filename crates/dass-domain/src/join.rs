//! Matching the sources of all streams into logical records.
//!
//! Sources are related only by their match tags. The result,
//! `JoinedRecords`, is the single input that ordering accepts, so streams
//! can never be sorted separately and paired by position.
//!
//! A record is kept when every required stream has it. What happens
//! otherwise depends on the streams that do have it:
//!
//! - If one of them is
//!   [`RequiredExact`](StreamMatching::RequiredExact), planning fails, since
//!   such a stream must not lose a record.
//! - If all of them may lose records, the record is dropped and returned as
//!   data, never discarded silently.
//!
//! An optional stream may lack a kept record. That gap is returned as data
//! too. The stream's output then simply has no contribution for the record,
//! and every contribution names its record, so a reader can tell which
//! subset the output covers. No fill value is invented. Alignment checking
//! turns a gap into an error when the stream belongs to an alignment group.

mod error;

use std::collections::{BTreeMap, BTreeSet};

use nonempty::NonEmpty;

use super::accumulate::{both, collect_all, index_unique};
use super::diagnostic::Diagnostic;
use super::manifest::InspectedSource;
use super::match_tags::MatchTags;
use super::source_path::SourcePath;
use super::stream::{StreamMatching, StreamName, StreamSet};

pub use error::{JoinError, JoinNotice};

/// The sources of all streams, at most one per stream and record.
type RecordIndex = BTreeMap<(StreamName, MatchTags), InspectedSource>;

/// One logical record: its match tags and one source per stream.
///
/// Required streams always have a source. An optional stream may not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct JoinedRecord {
    tags: MatchTags,
    sources: BTreeMap<StreamName, InspectedSource>,
}

/// A record that some required stream lacks and that no stream insists on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DroppedRecord {
    tags: MatchTags,
    sources: NonEmpty<(StreamName, SourcePath)>,
    missing_from: NonEmpty<StreamName>,
}

/// A kept record for which an optional stream has no source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RecordGap {
    stream: StreamName,
    tags: MatchTags,
}

/// Proof that all sources were matched by tags, before any ordering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct JoinedRecords {
    records: NonEmpty<JoinedRecord>,
    dropped: Vec<DroppedRecord>,
    gaps: Vec<RecordGap>,
    absent: BTreeSet<StreamName>,
}

impl JoinedRecord {
    /// Return the tags that identify the record in every stream.
    pub(super) fn tags(&self) -> &MatchTags {
        &self.tags
    }

    /// Return the record's source in `stream`, if it has one there.
    pub(super) fn source(
        &self,
        stream: &StreamName,
    ) -> Option<&InspectedSource> {
        self.sources.get(stream)
    }
}

impl DroppedRecord {
    /// Return the tags of the dropped record.
    #[must_use]
    pub fn tags(&self) -> &MatchTags {
        &self.tags
    }

    /// Return the files that are left out with the record.
    #[must_use]
    pub fn sources(&self) -> &NonEmpty<(StreamName, SourcePath)> {
        &self.sources
    }

    /// Return the required streams that lack the record.
    #[must_use]
    pub fn missing_from(&self) -> &NonEmpty<StreamName> {
        &self.missing_from
    }

    /// Describe the dropped record as a warning.
    #[must_use]
    pub fn diagnostic(&self) -> Diagnostic {
        Diagnostic::new(JoinNotice::RecordDropped {
            sources: self.sources.clone(),
            missing_from: self.missing_from.clone(),
        })
        .for_tags(self.tags.as_tags())
    }
}

impl RecordGap {
    /// Return the optional stream without a source for the record.
    pub(super) fn stream(&self) -> &StreamName {
        &self.stream
    }

    /// Return the tags of the record.
    pub(super) fn tags(&self) -> &MatchTags {
        &self.tags
    }

    /// Describe the gap as a warning.
    fn diagnostic(&self) -> Diagnostic {
        Diagnostic::new(JoinNotice::RecordGap)
            .in_stream(&self.stream)
            .for_tags(self.tags.as_tags())
    }
}

impl JoinedRecords {
    /// Return the kept records in ascending order of their match tags.
    pub(super) fn records(&self) -> &NonEmpty<JoinedRecord> {
        &self.records
    }

    /// Return the records left out, in ascending order of their match tags.
    pub(super) fn dropped(&self) -> &[DroppedRecord] {
        &self.dropped
    }

    /// Return the kept records that optional streams lack.
    pub(super) fn gaps(&self) -> &[RecordGap] {
        &self.gaps
    }

    /// Return the optional streams without any source.
    pub(super) fn absent(&self) -> &BTreeSet<StreamName> {
        &self.absent
    }

    /// Describe everything that was left out as warnings.
    pub(super) fn notices(&self) -> Vec<Diagnostic> {
        let dropped = self
            .dropped
            .iter()
            .map(DroppedRecord::diagnostic);
        let gaps = self
            .gaps
            .iter()
            .map(RecordGap::diagnostic);
        let absent = self.absent.iter().map(|stream| {
            Diagnostic::new(JoinNotice::StreamAbsent)
                .in_stream(stream)
        });
        dropped
            .chain(gaps)
            .chain(absent)
            .collect()
    }
}

/// Match the inspected `sources` of all `streams` by their match tags.
///
/// # Errors
///
/// Returns every [`JoinError`] found, with stream and tags:
///
/// - several sources of one stream for the same record;
/// - a required stream without sources;
/// - a record missing from a required stream while an exact stream has it;
/// - no record left at all, or an optional stream whose sources match none.
///
/// The records that would have been dropped follow the errors, since they
/// often explain why nothing is left.
pub(super) fn join_streams(
    streams: &StreamSet,
    sources: Vec<InspectedSource>,
) -> Result<JoinedRecords, NonEmpty<Diagnostic>> {
    let absent = absent_streams(streams, &sources);
    let indexed = index_records(streams, sources);
    let (absent, indexed) = both(absent, indexed)?;
    match_records(streams, indexed, absent)
}

/// Find the optional streams without sources, refusing required ones.
fn absent_streams(
    streams: &StreamSet,
    sources: &[InspectedSource],
) -> Result<BTreeSet<StreamName>, NonEmpty<Diagnostic>> {
    let present: BTreeSet<_> = sources
        .iter()
        .map(InspectedSource::stream)
        .collect();
    collect_all(
        streams
            .iter()
            .filter(|stream| !present.contains(&stream.name))
            .map(|stream| {
                if stream.matching.is_required() {
                    Err(Diagnostic::new(JoinError::EmptyStream)
                        .in_stream(&stream.name))
                } else {
                    Ok(stream.name.clone())
                }
            }),
    )
}

/// Key every source by its stream and record.
fn index_records(
    streams: &StreamSet,
    sources: Vec<InspectedSource>,
) -> Result<RecordIndex, NonEmpty<Diagnostic>> {
    let names = streams.match_tag_names();
    index_unique(sources.into_iter().map(|source| {
        let record = MatchTags::project(source.tags(), names);
        ((source.stream().clone(), record), source)
    }))
    .map_err(|groups| {
        groups.map(|((stream, record), sources)| {
            Diagnostic::new(JoinError::AmbiguousRecord {
                paths: sources.map(|source| source.path().clone()),
            })
            .in_stream(&stream)
            .for_tags(record.as_tags())
        })
    })
}

/// Decide for every record whether it is kept, dropped or an error.
fn match_records(
    streams: &StreamSet,
    indexed: RecordIndex,
    absent: BTreeSet<StreamName>,
) -> Result<JoinedRecords, NonEmpty<Diagnostic>> {
    let mut candidates: BTreeMap<MatchTags, BTreeMap<_, _>> =
        BTreeMap::new();
    for ((stream, tags), source) in indexed {
        candidates
            .entry(tags)
            .or_default()
            .insert(stream, source);
    }

    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    let mut errors = Vec::new();
    for (tags, sources) in candidates {
        let missing = streams
            .iter()
            .filter(|stream| {
                stream.matching.is_required()
                    && !sources.contains_key(&stream.name)
            })
            .map(|stream| stream.name.clone());
        let Some(missing_from) = NonEmpty::collect(missing) else {
            kept.push(JoinedRecord { tags, sources });
            continue;
        };
        if is_held_exactly(streams, &sources) {
            errors.extend(missing_from.iter().map(|stream| {
                Diagnostic::new(JoinError::MissingRecord)
                    .in_stream(stream)
                    .for_tags(tags.as_tags())
            }));
        } else if let Some(sources) = NonEmpty::collect(
            sources
                .into_iter()
                .map(|(name, source)| (name, source.path().clone())),
        ) {
            dropped.push(DroppedRecord {
                tags,
                sources,
                missing_from,
            });
        }
    }

    match keep_records(streams, kept, errors, &absent) {
        Ok((records, gaps)) => Ok(JoinedRecords {
            records,
            dropped,
            gaps,
            absent,
        }),
        Err(mut errors) => {
            errors.extend(
                dropped
                    .iter()
                    .map(DroppedRecord::diagnostic),
            );
            Err(errors)
        }
    }
}

/// Require that no error occurred and that the `kept` records make a plan.
fn keep_records(
    streams: &StreamSet,
    kept: Vec<JoinedRecord>,
    errors: Vec<Diagnostic>,
    absent: &BTreeSet<StreamName>,
) -> Result<
    (NonEmpty<JoinedRecord>, Vec<RecordGap>),
    NonEmpty<Diagnostic>,
> {
    if let Some(errors) = NonEmpty::from_vec(errors) {
        return Err(errors);
    }
    let records = NonEmpty::from_vec(kept).ok_or_else(|| {
        NonEmpty::new(Diagnostic::new(JoinError::NoRecords))
    })?;
    let gaps = find_gaps(streams, &records, absent)?;
    Ok((records, gaps))
}

/// Return whether a stream that must keep its records is in `sources`.
fn is_held_exactly(
    streams: &StreamSet,
    sources: &BTreeMap<StreamName, InspectedSource>,
) -> bool {
    streams.iter().any(|stream| {
        stream.matching == StreamMatching::RequiredExact
            && sources.contains_key(&stream.name)
    })
}

/// List the kept records that present optional streams lack.
///
/// An optional stream that has files but shares no record with the required
/// streams is an error: its data would vanish completely, which points to
/// wrong tags and not to a few missing files.
fn find_gaps(
    streams: &StreamSet,
    records: &NonEmpty<JoinedRecord>,
    absent: &BTreeSet<StreamName>,
) -> Result<Vec<RecordGap>, NonEmpty<Diagnostic>> {
    let gaps: Vec<Vec<_>> = collect_all(
        streams
            .iter()
            .filter(|stream| !absent.contains(&stream.name))
            .map(|stream| {
                let gaps: Vec<_> = records
                    .iter()
                    .filter(|record| {
                        record.source(&stream.name).is_none()
                    })
                    .map(|record| RecordGap {
                        stream: stream.name.clone(),
                        tags: record.tags.clone(),
                    })
                    .collect();
                if gaps.len() == records.len() {
                    Err(Diagnostic::new(JoinError::NeverMatches)
                        .in_stream(&stream.name))
                } else {
                    Ok(gaps)
                }
            }),
    )?;
    Ok(gaps.into_iter().flatten().collect())
}
