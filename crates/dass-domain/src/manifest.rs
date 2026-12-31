//! Which files belong to which stream, in two stages.
//!
//! A [`Candidate`] is a path that might belong to a stream, with the text
//! captured from it. A [`Manifest`] judges all candidates by the schemas of
//! its own [`StreamSet`]: one with valid tags becomes an [`AcceptedSource`],
//! any other a [`RejectedCandidate`] that keeps the reason. After its
//! metadata is read, an accepted source becomes an [`InspectedSource`].
//!
//! The manifest keeps the stream definitions and source roots that its
//! sources were checked against. Later stages take them from there, so tags
//! can never be planned under another schema than the one that accepted them.

mod error;

use std::collections::{BTreeMap, BTreeSet};

use nonempty::NonEmpty;

use super::accumulate::{both, collect_all, index_unique};
use super::count::ByteCount;
use super::diagnostic::{Diagnostic, DiagnosticCause};
use super::payload::Payload;
use super::source_path::SourcePath;
use super::source_root::SourceRoots;
use super::stability::{Fingerprint, StabilityPolicy};
use super::stream::{StreamName, StreamSet};
use super::tag::TagValue;
use super::tags::{TagName, Tags};

pub use error::{InspectionError, ManifestError, RejectionReason};

/// A path that matched a stream's broad file rule, and what its name says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    stream: StreamName,
    path: SourcePath,
    captures: Result<Vec<(TagName, String)>, Box<RejectionReason>>,
}

/// A file with valid tags for its stream.
///
/// Sources are ordered by stream, then tags, never by the order in which
/// files were found.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct AcceptedSource {
    stream: StreamName,
    tags: Tags,
    path: SourcePath,
    // Last, so that it never decides the order.
    raw_tags: BTreeMap<TagName, String>,
}

/// A candidate that is not a valid source, with the reason.
///
/// It always prevents a plan. A file that is meant to be left out is excluded
/// by the stream's file rule and never becomes a candidate, so leaving one
/// out is a visible setting and not a side effect of a misspelled name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedCandidate {
    stream: StreamName,
    path: SourcePath,
    reason: Box<RejectionReason>,
}

/// The metadata read from one source file, without its values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspection {
    payload: Payload,
    decoded_size: ByteCount,
    fingerprint: Fingerprint,
}

/// An accepted source whose metadata is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedSource {
    source: AcceptedSource,
    inspection: Inspection,
}

/// The sources of all streams, unique by stream and tags, and what was
/// rejected.
///
/// `S` is [`AcceptedSource`] before inspection and [`InspectedSource`]
/// after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest<S> {
    streams: StreamSet,
    roots: SourceRoots,
    sources: Vec<S>,
    rejected: Vec<RejectedCandidate>,
}

impl Candidate {
    /// Note that the name of `path` has the form that `stream` declares.
    ///
    /// `captures` is the text found for each tag, still unchecked.
    pub fn matched<V: Into<String>>(
        stream: StreamName,
        path: SourcePath,
        captures: impl IntoIterator<Item = (TagName, V)>,
    ) -> Self {
        let captures = captures
            .into_iter()
            .map(|(name, raw)| (name, raw.into()))
            .collect();
        Self {
            stream,
            path,
            captures: Ok(captures),
        }
    }

    /// Note that `path` provides no tags for `stream`, and why.
    #[must_use]
    pub fn rejected(
        stream: StreamName,
        path: SourcePath,
        reason: RejectionReason,
    ) -> Self {
        Self {
            stream,
            path,
            captures: Err(Box::new(reason)),
        }
    }

    /// Decide whether this is a source under the definitions in `streams`.
    ///
    /// # Errors
    ///
    /// Returns [`ManifestError::UnknownStream`] when there is no definition
    /// to decide by.
    fn judge(
        self,
        streams: &StreamSet,
    ) -> Result<Result<AcceptedSource, RejectedCandidate>, Diagnostic>
    {
        let Some(definition) = streams.get(&self.stream) else {
            return Err(Diagnostic::new(
                ManifestError::UnknownStream,
            )
            .in_stream(&self.stream)
            .at_path(&self.path));
        };
        let tags = self.captures.and_then(|captures| {
            let texts = captures
                .iter()
                .map(|(name, raw)| (name.clone(), raw));
            definition
                .schema
                .extract(texts)
                .map(|tags| (tags, captures.into_iter().collect()))
                .map_err(|cause| {
                    Box::new(RejectionReason::InvalidTags(cause))
                })
        });
        Ok(match tags {
            Ok((tags, raw_tags)) => Ok(AcceptedSource {
                stream: self.stream,
                tags,
                path: self.path,
                raw_tags,
            }),
            Err(reason) => Err(RejectedCandidate {
                stream: self.stream,
                path: self.path,
                reason,
            }),
        })
    }
}

impl AcceptedSource {
    /// Return the stream the file belongs to.
    #[must_use]
    pub fn stream(&self) -> &StreamName {
        &self.stream
    }

    /// Return the normalized tags of the file.
    #[must_use]
    pub fn tags(&self) -> &Tags {
        &self.tags
    }

    /// Return the location of the file.
    #[must_use]
    pub fn path(&self) -> &SourcePath {
        &self.path
    }

    /// Attach the metadata read from the file.
    #[must_use]
    pub fn inspected(
        self,
        inspection: Inspection,
    ) -> InspectedSource {
        InspectedSource {
            source: self,
            inspection,
        }
    }

    /// Report `cause` with the stream, tags and path of this file.
    pub fn diagnostic<C: DiagnosticCause>(
        &self,
        cause: impl Into<C>,
    ) -> Diagnostic<C> {
        Diagnostic::new(cause)
            .in_stream(&self.stream)
            .for_tags(&self.tags)
            .at_path(&self.path)
    }
}

impl RejectedCandidate {
    /// Return the stream whose file rule the path matched.
    #[must_use]
    pub fn stream(&self) -> &StreamName {
        &self.stream
    }

    /// Return the location of the file.
    #[must_use]
    pub fn path(&self) -> &SourcePath {
        &self.path
    }

    /// Return why the file is not a source.
    #[must_use]
    pub fn reason(&self) -> &RejectionReason {
        &self.reason
    }

    /// Describe the rejection as an error.
    #[must_use]
    pub fn diagnostic(&self) -> Diagnostic {
        Diagnostic::new(self.reason().clone())
            .in_stream(&self.stream)
            .at_path(&self.path)
    }
}

impl Inspection {
    /// Combine what was read from one file.
    ///
    /// - `payload` is the shape and datatype, or the table schema and row
    ///   count.
    /// - `decoded_size` is the memory the fully loaded file needs. It must
    ///   not be too low, since batches are sized by it.
    /// - `fingerprint` is the state of the file at that time, taken under
    ///   the plan's [`StabilityPolicy`].
    ///
    /// # Errors
    ///
    /// Returns [`InspectionError::DecodedSizeTooSmall`] when an array of
    /// fixed-width elements cannot fit into `decoded_size`, and
    /// [`InspectionError::SizeOverflow`] when no `u64` could hold its size.
    /// Text and tables have no minimum that follows from their metadata.
    pub fn try_new(
        payload: Payload,
        decoded_size: ByteCount,
        fingerprint: Fingerprint,
    ) -> Result<Self, InspectionError> {
        if let Payload::Array { shape, datatype } = &payload
            && let Some(width) = datatype.width()
        {
            let required = shape
                .element_count()
                .and_then(|count| {
                    ByteCount::of_elements(count, width)
                })
                .ok_or_else(|| InspectionError::SizeOverflow {
                    shape: shape.clone(),
                    datatype: *datatype,
                })?;
            if decoded_size < required {
                return Err(InspectionError::DecodedSizeTooSmall {
                    shape: shape.clone(),
                    datatype: *datatype,
                    required,
                    observed: decoded_size,
                });
            }
        }
        Ok(Self {
            payload,
            decoded_size,
            fingerprint,
        })
    }
}

impl InspectedSource {
    /// Return the stream the file belongs to.
    #[must_use]
    pub fn stream(&self) -> &StreamName {
        &self.source.stream
    }

    /// Return the normalized tags of the file.
    #[must_use]
    pub fn tags(&self) -> &Tags {
        &self.source.tags
    }

    /// Iterate all tags in name order: the name, the text in the path and
    /// the normalized value.
    ///
    /// Different texts can have one value, such as `017` and `17`, so the
    /// value does not tell what the file is called.
    pub fn raw_tags(
        &self,
    ) -> impl Iterator<Item = (&TagName, &str, &TagValue)> {
        // Both have exactly the declared tags, in the same order.
        self.source
            .raw_tags
            .values()
            .zip(self.source.tags.iter())
            .map(|(raw, (name, value))| (name, raw.as_str(), value))
    }

    /// Return the location of the file.
    #[must_use]
    pub fn path(&self) -> &SourcePath {
        &self.source.path
    }

    /// Return what the file contains.
    #[must_use]
    pub fn payload(&self) -> &Payload {
        &self.inspection.payload
    }

    /// Return the memory the fully loaded file needs.
    #[must_use]
    pub fn decoded_size(&self) -> ByteCount {
        self.inspection.decoded_size
    }

    /// Return the state of the file when it was inspected.
    #[must_use]
    pub fn fingerprint(&self) -> &Fingerprint {
        &self.inspection.fingerprint
    }

    /// Report `cause` with the stream, tags and path of this file.
    pub fn diagnostic<C: DiagnosticCause>(
        &self,
        cause: impl Into<C>,
    ) -> Diagnostic<C> {
        self.source.diagnostic(cause)
    }

    /// Require that the file is still the planned one.
    ///
    /// `observed` is the state of the file now, taken under the policy of
    /// the plan.
    ///
    /// # Errors
    ///
    /// Returns a [`StabilityError`](super::stability::StabilityError) with
    /// the planned and the observed state, and with the path, tags and
    /// stream of the file.
    pub fn require_unchanged(
        &self,
        observed: &Fingerprint,
    ) -> Result<(), Diagnostic> {
        self.fingerprint()
            .require_unchanged(observed)
            .map_err(|error| self.diagnostic(error))
    }

    /// Require that the file was inspected under `policy`.
    pub(super) fn require_policy(
        &self,
        policy: StabilityPolicy,
    ) -> Result<(), Diagnostic> {
        self.fingerprint()
            .require_policy(policy)
            .map_err(|error| self.diagnostic(error))
    }

    /// Report `cause` as an error of the whole stream of this file.
    pub(super) fn stream_diagnostic<C: DiagnosticCause>(
        &self,
        cause: impl Into<C>,
    ) -> Diagnostic<C> {
        Diagnostic::new(cause).in_stream(self.stream())
    }
}

impl Manifest<AcceptedSource> {
    /// Judge all `candidates` by the definitions in `streams`.
    ///
    /// `roots` is the list of source roots that every path must refer to.
    /// Rejected candidates are kept as data, so they can be listed.
    ///
    /// # Errors
    ///
    /// Returns one diagnostic per path below a root of another list or for
    /// a stream that is not defined, and one per set of files that share a
    /// stream and normalized tags, naming every file in it. The rejected
    /// candidates follow, because no manifest is left to list them.
    pub fn try_new(
        streams: StreamSet,
        roots: SourceRoots,
        candidates: impl IntoIterator<Item = Candidate>,
    ) -> Result<Self, NonEmpty<Diagnostic>> {
        let mut candidates: Vec<_> = candidates.into_iter().collect();
        candidates.sort_by(|a, b| {
            (&a.stream, &a.path).cmp(&(&b.stream, &b.path))
        });

        let mut accepted = Vec::new();
        let mut rejected = Vec::new();
        let judged: Result<(), _> =
            collect_all(candidates.into_iter().map(|candidate| {
                require_known_root(&roots, &candidate)?;
                match candidate.judge(&streams)? {
                    Ok(source) => accepted.push(source),
                    Err(candidate) => rejected.push(candidate),
                }
                Ok(())
            }));
        match both(judged, require_unique_tags(accepted)) {
            Ok(((), sources)) => Ok(Self {
                streams,
                roots,
                sources,
                rejected,
            }),
            Err(mut errors) => {
                errors.extend(
                    rejected
                        .iter()
                        .map(RejectedCandidate::diagnostic),
                );
                Err(errors)
            }
        }
    }

    /// Replace every source by its inspection result.
    ///
    /// Results are matched to sources by the source itself, so they may
    /// arrive in any order, for example from several threads.
    ///
    /// # Errors
    ///
    /// Returns [`ManifestError::NotInspected`] for every source without a
    /// result, and [`ManifestError::UnexpectedInspection`] for every result
    /// that is not of a source of this manifest or repeats one.
    pub fn inspected(
        self,
        results: impl IntoIterator<Item = InspectedSource>,
    ) -> Result<Manifest<InspectedSource>, NonEmpty<Diagnostic>> {
        let mut results: Vec<_> = results.into_iter().collect();
        results.sort_by(|a, b| a.source.cmp(&b.source));

        let mut waiting: BTreeSet<_> =
            self.sources.into_iter().collect();
        let known = collect_all(results.into_iter().map(|result| {
            if waiting.remove(&result.source) {
                Ok(result)
            } else {
                Err(result
                    .diagnostic(ManifestError::UnexpectedInspection))
            }
        }));
        let complete: Result<(), _> =
            collect_all(waiting.iter().map(|source| {
                Err(source.diagnostic(ManifestError::NotInspected))
            }));
        let (sources, ()) = both(known, complete)?;
        Ok(Manifest {
            streams: self.streams,
            roots: self.roots,
            sources,
            rejected: self.rejected,
        })
    }
}

impl<S> Manifest<S> {
    /// Return the stream definitions that the sources were judged by.
    #[must_use]
    pub fn streams(&self) -> &StreamSet {
        &self.streams
    }

    /// Return the source roots that all paths refer to.
    #[must_use]
    pub fn roots(&self) -> &SourceRoots {
        &self.roots
    }

    /// Return the sources, ordered by stream name and tags.
    #[must_use]
    pub fn sources(&self) -> &[S] {
        &self.sources
    }

    /// Return the candidates that are not sources, by stream and path.
    #[must_use]
    pub fn rejected(&self) -> &[RejectedCandidate] {
        &self.rejected
    }

    /// Take the sources out, ordered by stream name and tags.
    pub(super) fn into_sources(self) -> Vec<S> {
        self.sources
    }
}

/// Refuse a path whose root is not an entry of `roots`.
fn require_known_root(
    roots: &SourceRoots,
    candidate: &Candidate,
) -> Result<(), Diagnostic> {
    roots
        .require(candidate.path.root())
        .map_err(|error| {
            Diagnostic::new(error)
                .in_stream(&candidate.stream)
                .at_path(&candidate.path)
        })
}

/// Order `accepted` by stream and tags, refusing sources that share both.
///
/// Such sources are ambiguous: nothing says which one is meant.
fn require_unique_tags(
    mut accepted: Vec<AcceptedSource>,
) -> Result<Vec<AcceptedSource>, NonEmpty<Diagnostic>> {
    accepted.sort();
    index_unique(accepted.into_iter().map(|source| {
        ((source.stream.clone(), source.tags.clone()), source)
    }))
    .map(|sources| sources.into_values().collect())
    .map_err(|groups| {
        groups.map(|((stream, tags), sources)| {
            Diagnostic::new(ManifestError::DuplicateTags {
                paths: sources.map(|source| source.path),
            })
            .for_tags(&tags)
            .in_stream(&stream)
        })
    })
}
