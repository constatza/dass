//! The answer of `explain` as text or JSON; pure.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::path::Path;

use dass::discovery::{
    ExplainedTag, PathExplanation, PathVerdict, SearchResult,
};
use dass::document::{DocumentError, Finding, SCHEMA_VERSION};
use dass::domain::destination::Placement;
use dass::domain::source_path::SourcePath;
use dass::domain::stream::StreamName;
use dass::orchestration::PlannedCollection;
use serde::Serialize;

use super::reporter::Format;

/// Everything that is known about one path.
#[derive(Debug, Serialize)]
struct Answer {
    schema_version: u64,
    /// The path as the user wrote it.
    path: String,
    /// The place below a root, or nothing for a path outside of all.
    source: Option<Source>,
    search: Option<Search>,
    streams: Vec<StreamAnswer>,
}

#[derive(Debug, Serialize)]
struct Source {
    /// The root as it is configured.
    root: String,
    /// The path from there, with `/` on every platform.
    path: String,
}

/// The serialized form of a [`SearchResult`].
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Search {
    Found,
    Absent,
    Directory,
    LinkSkipped,
    SpecialSkipped,
    LeftOut,
}

#[derive(Debug, Serialize)]
struct StreamAnswer {
    stream: String,
    #[serde(flatten)]
    verdict: Verdict,
}

/// The first step that the path fails, or its tags and its place.
#[derive(Debug, Serialize)]
#[serde(tag = "verdict", rename_all = "kebab-case")]
enum Verdict {
    NotIncluded,
    Excluded,
    Rejected {
        reason: Box<Finding>,
    },
    Accepted {
        tags: BTreeMap<String, Tag>,
        place: Place,
    },
}

#[derive(Debug, Serialize)]
struct Tag {
    raw: String,
    /// The normalized value. It is a text for every kind of tag, because
    /// many JSON readers round large numbers.
    value: String,
}

/// Where the values of an accepted source are in the output.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum Place {
    /// They fill these positions of a dataset or table.
    Planned {
        output: String,
        record: usize,
        axis: usize,
        start: u64,
        end: u64,
    },
    /// Nowhere: another stream lacks the record.
    RecordLeftOut,
    /// The search does not find the file.
    NotFound,
    /// The collection cannot be planned, so nothing has a place.
    NoPlan,
}

impl From<SearchResult> for Search {
    fn from(result: SearchResult) -> Self {
        match result {
            SearchResult::Found => Self::Found,
            SearchResult::Absent => Self::Absent,
            SearchResult::Directory => Self::Directory,
            SearchResult::LinkSkipped => Self::LinkSkipped,
            SearchResult::SpecialSkipped => Self::SpecialSkipped,
            SearchResult::LeftOut => Self::LeftOut,
        }
    }
}

impl From<ExplainedTag> for Tag {
    fn from(tag: ExplainedTag) -> Self {
        Self {
            raw: tag.raw,
            value: tag.value.to_string(),
        }
    }
}

impl Place {
    fn of(
        stream: &StreamName,
        source: &SourcePath,
        search: SearchResult,
        planned: Option<&PlannedCollection>,
    ) -> Self {
        if search != SearchResult::Found {
            return Self::NotFound;
        }
        let Some(planned) = planned else {
            return Self::NoPlan;
        };
        let found = planned
            .plan()
            .planned_stream(stream)
            .and_then(|stream| {
                let placement = stream
                    .placements()
                    .find(|place| place.source().path() == source)?;
                Some((stream.output().name(), placement))
            });
        found.map_or(Self::RecordLeftOut, |(output, placement)| {
            Self::planned(output, placement)
        })
    }

    fn planned(output: String, placement: &Placement) -> Self {
        let range = placement.range();
        Self::Planned {
            output,
            record: placement.record().index(),
            axis: range.axis().index(),
            start: range.offset().get(),
            end: range.end().get(),
        }
    }
}

impl StreamAnswer {
    fn of(
        stream: &StreamName,
        verdict: PathVerdict,
        place: impl FnOnce() -> Place,
    ) -> Self {
        Self {
            stream: stream.to_string(),
            verdict: match verdict {
                PathVerdict::NotIncluded => Verdict::NotIncluded,
                PathVerdict::Excluded => Verdict::Excluded,
                PathVerdict::Rejected(reason) => Verdict::Rejected {
                    reason: Box::new(Finding::of(&reason)),
                },
                PathVerdict::Accepted(tags) => Verdict::Accepted {
                    tags: tags
                        .into_iter()
                        .map(|tag| (tag.name.to_string(), tag.into()))
                        .collect(),
                    place: place(),
                },
            },
        }
    }
}

impl Answer {
    fn of(
        path: &Path,
        explanation: PathExplanation,
        planned: Option<&PlannedCollection>,
    ) -> Self {
        let path = path.to_string_lossy().into_owned();
        let schema_version = SCHEMA_VERSION;
        match explanation {
            PathExplanation::Outside => Self {
                schema_version,
                path,
                source: None,
                search: None,
                streams: Vec::new(),
            },
            PathExplanation::Below {
                source,
                search,
                streams,
            } => Self {
                schema_version,
                path,
                source: Some(Source {
                    root: source
                        .root()
                        .path()
                        .to_string_lossy()
                        .into_owned(),
                    path: source
                        .relative()
                        .iter()
                        .map(|part| part.to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/"),
                }),
                search: Some(search.into()),
                streams: streams
                    .into_iter()
                    .map(|(stream, verdict)| {
                        StreamAnswer::of(&stream, verdict, || {
                            Place::of(
                                &stream, &source, search, planned,
                            )
                        })
                    })
                    .collect(),
            },
        }
    }
}

impl fmt::Display for Search {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Found => "found",
            Self::Absent => "nothing is there",
            Self::Directory => "it is a directory, and only files are sources",
            Self::LinkSkipped => "it is a symbolic link, which is not followed",
            Self::SpecialSkipped => "it is no regular file",
            Self::LeftOut => {
                "not looked at: it is hidden, too deep, behind a link or part of the output"
            }
        })
    }
}

impl fmt::Display for Place {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Planned {
                output,
                record,
                axis,
                start,
                end,
            } => write!(
                formatter,
                "record {record}, positions {start}..{end} on axis {axis} of {output}"
            ),
            Self::RecordLeftOut => formatter.write_str(
                "none, because another stream lacks this record",
            ),
            Self::NotFound => formatter.write_str(
                "none, because the search does not find the file",
            ),
            Self::NoPlan => formatter.write_str(
                "not known, because the collection cannot be planned",
            ),
        }
    }
}

impl fmt::Display for StreamAnswer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "stream \"{}\": ", self.stream)?;
        match &self.verdict {
            Verdict::NotIncluded => {
                formatter.write_str("no include glob selects it\n")
            }
            Verdict::Excluded => formatter.write_str(
                "selected, but an exclude glob removes it\n",
            ),
            Verdict::Rejected { reason } => {
                writeln!(
                    formatter,
                    "selected, but rejected [{}]",
                    reason.code
                )?;
                for line in reason.message.lines() {
                    if line.is_empty() {
                        writeln!(formatter)?;
                    } else {
                        writeln!(formatter, "  {line}")?;
                    }
                }
                Ok(())
            }
            Verdict::Accepted { tags, place } => {
                formatter.write_str("accepted\n")?;
                for (name, Tag { raw, value }) in tags {
                    writeln!(
                        formatter,
                        "  tag {name}: {raw:?} is {value}"
                    )?;
                }
                writeln!(formatter, "  place: {place}")
            }
        }
    }
}

impl fmt::Display for Answer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Some(source), Some(search)) =
            (&self.source, self.search)
        else {
            return writeln!(
                formatter,
                "{} is not below a source root as it is written; a file that is reached through a link has to be named by the path of the link",
                self.path
            );
        };
        writeln!(
            formatter,
            "{} below source root {}",
            source.path, source.root
        )?;
        writeln!(formatter, "search: {search}")?;
        self.streams
            .iter()
            .try_for_each(|stream| {
                formatter.write_char('\n')?;
                stream.fmt(formatter)
            })
    }
}

/// Return whether the place of the path in the output has to be looked up.
pub(super) fn needs_plan(explanation: &PathExplanation) -> bool {
    match explanation {
        PathExplanation::Outside => false,
        PathExplanation::Below {
            search, streams, ..
        } => {
            *search == SearchResult::Found
                && streams.iter().any(|(_, verdict)| {
                    matches!(verdict, PathVerdict::Accepted(_))
                })
        }
    }
}

/// Describe what becomes of `path`. Without a plan nothing has a place.
pub(super) fn render(
    path: &Path,
    explanation: PathExplanation,
    planned: Option<&PlannedCollection>,
    format: Format,
) -> Result<String, DocumentError> {
    let answer = Answer::of(path, explanation, planned);
    match format {
        Format::Text => Ok(answer.to_string()),
        Format::Json => dass::document::to_json(&answer),
    }
}
