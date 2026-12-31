//! What the provenance of a collection says about its streams; pure.

use std::fmt;

use nonempty::NonEmpty;

use crate::output::inventory::Mismatch;
use crate::output::layout::Artifact;
use crate::output::record::ValidationSummary;
use crate::payload::widen;

/// The place of one source, as its row in the provenance table says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::output) struct ListedSource {
    pub(in crate::output) stream: String,
    pub(in crate::output) artifact: String,
    pub(in crate::output) object: String,
    pub(in crate::output) axis: u64,
    pub(in crate::output) offset: u64,
    pub(in crate::output) length: u64,
    /// Where the tags of each position are.
    pub(in crate::output) tags: Option<String>,
}

/// Where the tags of each position of a stream are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TagPlace {
    /// In a file beside the table.
    File(Artifact),
    /// In a group of the HDF5 file.
    Group(String),
}

/// All sources of one stream together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ListedStream {
    pub(super) name: String,
    pub(super) artifact: Artifact,
    pub(super) object: String,
    pub(super) axis: u64,
    pub(super) tags: Option<TagPlace>,
    pub(super) sources: usize,
    /// The number of positions that the sources fill.
    pub(super) length: u64,
}

impl fmt::Display for TagPlace {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(artifact) => artifact.fmt(formatter),
            Self::Group(group) => formatter.write_str(group),
        }
    }
}

impl ListedStream {
    /// Start a stream with the place that its first source names.
    ///
    /// Returns [`None`] when no collection has files with such names.
    fn try_new(source: &ListedSource) -> Option<Self> {
        let artifact = Artifact::parse(&source.artifact)?;
        let tags = match (&artifact, source.tags.as_deref()) {
            (Artifact::Arrays | Artifact::Table(_), None) => None,
            (Artifact::Arrays, Some(group)) => {
                Some(TagPlace::Group(group.to_owned()))
            }
            (Artifact::Table(_), Some(file)) => {
                Some(TagPlace::File(Artifact::parse(file)?))
            }
            (
                Artifact::Record
                | Artifact::TagSidecar(_)
                | Artifact::Provenance,
                _,
            ) => return None,
        };
        Some(Self {
            name: source.stream.clone(),
            artifact,
            object: source.object.clone(),
            axis: source.axis,
            tags,
            sources: 0,
            length: 0,
        })
    }
}

/// Put the sources of each stream together, and compare their number with
/// the `summary` that was made when they were planned.
///
/// The sources of a stream have to follow each other without a gap, because
/// they are listed in the order in which they fill the output.
///
/// # Errors
///
/// Returns every difference.
pub(super) fn list_streams(
    sources: &[ListedSource],
    summary: &ValidationSummary,
) -> Result<Vec<ListedStream>, Box<NonEmpty<Mismatch>>> {
    let mut streams: Vec<ListedStream> = Vec::new();
    let mut mismatches = Vec::new();
    for group in sources.chunk_by(|a, b| {
        a.stream == b.stream
            && a.artifact == b.artifact
            && a.object == b.object
            && a.axis == b.axis
            && a.tags == b.tags
    }) {
        let [first, ..] = group else { continue };
        let Some(mut stream) = ListedStream::try_new(first) else {
            mismatches.push(Mismatch::Values {
                artifact: Artifact::Provenance,
                object: format!("stream \"{}\"", first.stream),
            });
            continue;
        };
        for source in group {
            if source.offset != stream.length {
                mismatches.push(Mismatch::Start {
                    stream: stream.name.clone(),
                    expected: stream.length,
                    observed: source.offset,
                });
            }
            stream.length = source
                .offset
                .saturating_add(source.length);
        }
        stream.sources = group.len();
        streams.push(stream);
    }
    if summary.sources != widen(sources.len()) {
        mismatches.push(Mismatch::Rows {
            artifact: Artifact::Provenance,
            expected: summary.sources,
            observed: widen(sources.len()),
        });
    }
    match NonEmpty::from_vec(mismatches) {
        None => Ok(streams),
        Some(mismatches) => Err(Box::new(mismatches)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARRAY: [&str; 3] = ["a", "arrays.h5", "/data/a"];
    const TABLE: [&str; 3] = ["t", "tables/t.parquet", "t"];

    fn source(
        [stream, artifact, object]: [&str; 3],
        offset: u64,
        tags: Option<&str>,
    ) -> ListedSource {
        ListedSource {
            stream: stream.to_owned(),
            artifact: artifact.to_owned(),
            object: object.to_owned(),
            axis: 0,
            offset,
            length: 2,
            tags: tags.map(str::to_owned),
        }
    }

    fn summary(sources: u64) -> ValidationSummary {
        ValidationSummary {
            streams: 1,
            records: 1,
            sources,
            dropped_records: 0,
            warnings: 0,
        }
    }

    #[test]
    fn sources_of_a_stream_are_put_together() {
        let sidecar = "tables/t.tags.parquet";

        let streams = list_streams(
            &[
                source(ARRAY, 0, Some("/index/x/a")),
                source(ARRAY, 2, Some("/index/x/a")),
                source(TABLE, 0, Some(sidecar)),
            ],
            &summary(3),
        )
        .unwrap();

        let places: Vec<_> = streams
            .iter()
            .map(|stream| {
                (
                    stream.name.as_str(),
                    stream.sources,
                    stream.length,
                    stream
                        .tags
                        .as_ref()
                        .unwrap()
                        .to_string(),
                )
            })
            .collect();
        assert_eq!(
            places,
            [
                ("a", 2, 4, "/index/x/a".to_owned()),
                ("t", 1, 2, sidecar.to_owned()),
            ]
        );
    }

    #[test]
    fn every_contradiction_in_the_list_is_reported() {
        let error = list_streams(
            &[
                source(ARRAY, 0, None),
                source(ARRAY, 3, None),
                source(["x", "../y", "z"], 0, None),
                source(["y", "collection.json", "z"], 0, None),
                source(TABLE, 0, Some("elsewhere")),
            ],
            &summary(6),
        )
        .unwrap_err();

        let texts: Vec<_> = error
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            texts,
            [
                "index/provenance.parquet: a source of stream \"a\" starts at position 3, but 2 is planned",
                "index/provenance.parquet: values of stream \"x\" are not as planned",
                "index/provenance.parquet: values of stream \"y\" are not as planned",
                "index/provenance.parquet: values of stream \"t\" are not as planned",
                "index/provenance.parquet has 5 rows, but 6 are planned",
            ]
        );
    }
}
