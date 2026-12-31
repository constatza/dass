//! Stream definitions and the rules a set of streams must satisfy together.
//!
//! A stream is one family of related files, such as all feature files. A
//! [`StreamSet`] is only built when every stream can take part in matching:
//! names are distinct, all streams agree on the match tags, at least one
//! stream decides which records exist, and no two outputs collide.

mod error;

use std::collections::BTreeMap;

use nonempty::NonEmpty;

use super::output_target::StreamOutput;
use super::schema::{MatchTagNames, TagSchema};
use super::tag_output::TagOutput;
use super::tags::TagName;

pub use error::StreamSetError;

/// Whether a stream must be present, and what happens to unmatched records.
///
/// One enum holds the legal combinations of presence and join policy, so a
/// contradiction such as "optional but exact" cannot be written.
///
/// The required streams together decide the record set: a record is kept
/// when every one of them has it. The variants differ in what happens to a
/// record that is not kept.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StreamMatching {
    /// The stream is required and none of its records may be lost. If
    /// another required stream lacks one of them, planning fails.
    #[default]
    RequiredExact,
    /// The stream is required, and its records may be dropped when another
    /// required stream lacks them. Dropped records are reported.
    RequiredInner,
    /// The stream adds data to records the required streams define, and may
    /// lack some or all of them. Its additional records are dropped and
    /// reported.
    OptionalLeft,
}

validated_name! {
    /// The configured name of one stream, such as `features`.
    StreamName
}

/// Everything the domain needs to know about one configured stream.
///
/// The fields are independent and each is valid by its own type, so they
/// are public. Rules that involve several streams belong to [`StreamSet`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamDef {
    /// The name used in diagnostics, alignment groups and outputs.
    pub name: StreamName,
    /// The tags captured from this stream's file names.
    pub schema: TagSchema,
    /// Presence and join behaviour.
    pub matching: StreamMatching,
    /// Destination, operation and datatype rule.
    pub output: StreamOutput,
    /// Whether tags are also written as data beside the output.
    pub tag_output: TagOutput,
}

/// Streams that can be matched and stored together, ordered by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamSet {
    streams: BTreeMap<StreamName, StreamDef>,
    match_tag_names: MatchTagNames,
}

impl StreamMatching {
    /// Return whether the stream helps decide which records exist.
    #[must_use]
    pub fn is_required(self) -> bool {
        match self {
            Self::RequiredExact | Self::RequiredInner => true,
            Self::OptionalLeft => false,
        }
    }
}

impl StreamSet {
    /// Combine `streams`, matched to each other by `match_tags`.
    ///
    /// # Errors
    ///
    /// Returns every [`StreamSetError`] found: stream names that are equal
    /// or differ only in case, no required stream, match tags that a stream
    /// does not declare or declares with another kind, and outputs that
    /// cannot coexist.
    pub fn try_new(
        streams: impl IntoIterator<Item = StreamDef>,
        match_tags: impl IntoIterator<Item = TagName>,
    ) -> Result<Self, NonEmpty<StreamSetError>> {
        let mut errors = Vec::new();
        let mut by_name = BTreeMap::new();
        for stream in streams {
            if by_name.contains_key(&stream.name) {
                errors.push(StreamSetError::DuplicateStream {
                    name: stream.name,
                });
            } else {
                by_name.insert(stream.name.clone(), stream);
            }
        }
        for (first, second) in pairs(&by_name) {
            errors.extend(names_differing_in_case(first, second));
            errors.extend(clashing_outputs(first, second));
        }

        let has_required_stream = by_name
            .values()
            .any(|stream| stream.matching.is_required());
        if !has_required_stream {
            errors.push(StreamSetError::NoRequiredStream);
        }

        let match_tags: Vec<_> = match_tags.into_iter().collect();
        let agreed =
            agree_on_match_tags(&by_name, &match_tags, &mut errors);
        match (NonEmpty::from_vec(errors), agreed) {
            (None, Some(match_tag_names)) => Ok(Self {
                streams: by_name,
                match_tag_names,
            }),
            (Some(errors), _) => Err(errors),
            // Without any stream there is nothing to agree on, which the
            // missing required stream already reports.
            (None, None) => {
                Err(NonEmpty::new(StreamSetError::NoRequiredStream))
            }
        }
    }

    /// Return the stream called `name`, if it is defined.
    #[must_use]
    pub fn get(&self, name: &StreamName) -> Option<&StreamDef> {
        self.streams.get(name)
    }

    /// Iterate the streams in name order.
    pub fn iter(&self) -> impl Iterator<Item = &StreamDef> {
        self.streams.values()
    }

    /// Return the tags that identify a record in every stream.
    #[must_use]
    pub fn match_tag_names(&self) -> &MatchTagNames {
        &self.match_tag_names
    }
}

/// Select the match tags in every stream and require the same kinds.
///
/// Failures are added to `errors`. Returns [`None`] when no stream could
/// make the selection.
fn agree_on_match_tags(
    streams: &BTreeMap<StreamName, StreamDef>,
    match_tags: &[TagName],
    errors: &mut Vec<StreamSetError>,
) -> Option<MatchTagNames> {
    if match_tags.is_empty() {
        errors.push(StreamSetError::NoMatchTags);
        return None;
    }
    let mut agreed: Option<(&StreamName, MatchTagNames)> = None;
    for stream in streams.values() {
        let selected = match stream
            .schema
            .match_tag_names(match_tags)
        {
            Ok(selected) => selected,
            Err(causes) => {
                errors.extend(causes.map(|cause| {
                    StreamSetError::MatchTag {
                        stream: stream.name.clone(),
                        cause,
                    }
                }));
                continue;
            }
        };
        match &agreed {
            None => agreed = Some((&stream.name, selected)),
            Some((reference, expected)) => {
                errors.extend(kind_conflicts(
                    (reference, expected),
                    (&stream.name, &selected),
                ));
            }
        }
    }
    agreed.map(|(_, names)| names)
}

/// List the match tags whose kind differs between two streams.
fn kind_conflicts(
    (reference, expected): (&StreamName, &MatchTagNames),
    (stream, observed): (&StreamName, &MatchTagNames),
) -> Vec<StreamSetError> {
    expected
        .iter()
        .zip(observed.iter())
        .filter(|((_, expected), (_, observed))| expected != observed)
        .map(|((tag, expected), (_, observed))| {
            StreamSetError::MatchTagKind {
                tag: tag.clone(),
                stream: stream.clone(),
                observed,
                reference: reference.clone(),
                expected,
            }
        })
        .collect()
}

/// Iterate every pair of streams, each with the smaller name first.
fn pairs(
    streams: &BTreeMap<StreamName, StreamDef>,
) -> impl Iterator<Item = (&StreamDef, &StreamDef)> {
    streams
        .values()
        .enumerate()
        .flat_map(|(index, second)| {
            streams
                .values()
                .take(index)
                .map(move |first| (first, second))
        })
}

/// Report two streams whose names differ only in case.
///
/// Stream names become file and dataset names. A file system that ignores
/// case would store both streams in one file. Names are ASCII by
/// construction, so no other letters need folding.
fn names_differing_in_case(
    first: &StreamDef,
    second: &StreamDef,
) -> Option<StreamSetError> {
    first
        .name
        .as_str()
        .eq_ignore_ascii_case(second.name.as_str())
        .then(|| StreamSetError::NamesDifferInCase {
            first: first.name.clone(),
            second: second.name.clone(),
        })
}

/// Report two streams whose outputs cannot coexist.
fn clashing_outputs(
    first: &StreamDef,
    second: &StreamDef,
) -> Option<StreamSetError> {
    first
        .output
        .clashes_with(&second.output)
        .then(|| StreamSetError::DestinationClash {
            first: first.name.clone(),
            first_output: Box::new(first.output.clone()),
            second: second.name.clone(),
            second_output: Box::new(second.output.clone()),
        })
}
