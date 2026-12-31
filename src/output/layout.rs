//! The names of all files of a collection and of all objects inside them.
//!
//! Stream, table and tag names are safe as a path component by their type,
//! and payload datasets cannot lie in `/index` or `/meta`, so no two of these
//! names can be equal.

use std::fmt;
use std::path::{Path, PathBuf};

use dass_domain::output_target::TableName;
use dass_domain::plan::{PlannedStream, ValidatedPlan};
use dass_domain::planned_output::PlannedOutput;
use dass_domain::stream::StreamName;
use dass_domain::tag_output::TagOutput;
use dass_domain::tags::TagName;

/// One file of a collection.
///
/// Its text form is the path below the directory of the collection, with
/// `/` on every platform.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Artifact {
    /// The description of the whole collection.
    Record,
    /// All arrays, with an index of their sources.
    Arrays,
    /// The rows of one table stream.
    Table(TableName),
    /// The tags of each row of a table.
    TagSidecar(TableName),
    /// One row for each source of any stream.
    Provenance,
}

impl Artifact {
    /// Return where the file is when the collection is in `directory`.
    #[must_use]
    pub fn below(&self, directory: &Path) -> PathBuf {
        directory.join(self.to_string())
    }

    /// Read the text form.
    ///
    /// Returns [`None`] for a file that no collection has.
    pub(super) fn parse(text: &str) -> Option<Self> {
        let table = |name: &str| TableName::try_new(name).ok();
        match text {
            "collection.json" => Some(Self::Record),
            "arrays.h5" => Some(Self::Arrays),
            "index/provenance.parquet" => Some(Self::Provenance),
            table_file => {
                let name = table_file
                    .strip_prefix("tables/")?
                    .strip_suffix(".parquet")?;
                match name.strip_suffix(".tags") {
                    Some(name) => table(name).map(Self::TagSidecar),
                    None => table(name).map(Self::Table),
                }
            }
        }
    }
}

impl fmt::Display for Artifact {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Record => formatter.write_str("collection.json"),
            Self::Arrays => formatter.write_str("arrays.h5"),
            Self::Table(table) => {
                write!(formatter, "tables/{table}.parquet")
            }
            Self::TagSidecar(table) => {
                write!(formatter, "tables/{table}.tags.parquet")
            }
            Self::Provenance => {
                formatter.write_str("index/provenance.parquet")
            }
        }
    }
}

/// List the files that the collection of `plan` consists of.
pub(super) fn artifacts(plan: &ValidatedPlan) -> Vec<Artifact> {
    let mut artifacts: Vec<_> = plan
        .planned()
        .iter()
        .flat_map(|stream| {
            [Some(primary_artifact(stream)), tag_sidecar(stream)]
        })
        .flatten()
        .chain([Artifact::Record, Artifact::Provenance])
        .collect();
    artifacts.sort();
    artifacts.dedup();
    artifacts
}

/// Return the file that holds the values of `stream`.
pub(super) fn primary_artifact(stream: &PlannedStream) -> Artifact {
    match stream.output() {
        PlannedOutput::Array(_) => Artifact::Arrays,
        PlannedOutput::Table(table) => {
            Artifact::Table(table.table().clone())
        }
    }
}

/// Return the file with the tags of each row, if `stream` has one.
pub(super) fn tag_sidecar(
    stream: &PlannedStream,
) -> Option<Artifact> {
    match (stream.definition().tag_output, stream.output()) {
        (TagOutput::Companion, PlannedOutput::Table(table)) => {
            Some(Artifact::TagSidecar(table.table().clone()))
        }
        (TagOutput::Companion, PlannedOutput::Array(_))
        | (TagOutput::Disabled, _) => None,
    }
}

/// Return where the tags of each position of `stream` are stored, if they
/// are: a file for a table, and a group of the HDF5 file for an array.
pub(super) fn companion_location(
    stream: &PlannedStream,
) -> Option<String> {
    match (stream.definition().tag_output, stream.output()) {
        (TagOutput::Disabled, _) => None,
        (TagOutput::Companion, PlannedOutput::Table(_)) => {
            tag_sidecar(stream).map(|sidecar| sidecar.to_string())
        }
        (TagOutput::Companion, PlannedOutput::Array(_)) => {
            Some(companion_group(&stream.definition().name))
        }
    }
}

/// Return the HDF5 group with the tags of each position of a stream.
pub(super) fn companion_group(stream: &StreamName) -> String {
    format!("/index/materialized_tags/{stream}")
}

/// Return the HDF5 dataset with one tag of each position of a stream.
pub(super) fn companion_dataset(
    stream: &StreamName,
    tag: &TagName,
) -> String {
    format!("{}/{tag}", companion_group(stream))
}

/// Return the HDF5 dataset with one tag of each source of a stream.
pub(super) fn tag_index(
    stream: &StreamName,
    tag: &TagName,
) -> String {
    format!("/index/tags/{stream}/{tag}")
}

/// Return the HDF5 dataset with one `fact` about each source of a stream.
pub(super) fn source_index(
    fact: &str,
    stream: &StreamName,
) -> String {
    format!("/index/{fact}/{stream}")
}

/// Return the HDF5 dataset with one entry of the collection record.
pub(super) fn meta_dataset(entry: &str) -> String {
    format!("/meta/{entry}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::test_support::{
        Synthetic, array_stream, stream_name, table_stream,
        with_companion,
    };

    fn names(plan: &ValidatedPlan) -> Vec<String> {
        artifacts(plan)
            .iter()
            .map(Artifact::to_string)
            .collect()
    }

    #[test]
    fn every_table_name_gives_a_legal_file_name() {
        let longest = (1..=300)
            .rev()
            .find_map(|length| {
                TableName::try_new("t".repeat(length)).ok()
            })
            .unwrap();

        for artifact in [
            Artifact::Table(longest.clone()),
            Artifact::TagSidecar(longest),
        ] {
            let path = artifact.below(Path::new(""));
            assert!(path.file_name().unwrap().len() <= 255);
        }
    }

    #[test]
    fn a_file_is_known_by_its_text_form_only() {
        let name = || TableName::try_new("t").unwrap();
        for artifact in [
            Artifact::Record,
            Artifact::Arrays,
            Artifact::Table(name()),
            Artifact::TagSidecar(name()),
            Artifact::Provenance,
        ] {
            let text = artifact.to_string();
            assert_eq!(Artifact::parse(&text), Some(artifact));
        }
        for text in
            ["", "tables/../x.parquet", "tables/t", "t.parquet"]
        {
            assert_eq!(Artifact::parse(text), None, "{text}");
        }
    }

    #[test]
    fn only_files_with_content_are_listed() {
        let arrays = Synthetic::new([
            with_companion(array_stream("a")),
            array_stream("b"),
        ])
        .array("a", 1, &[2])
        .array("b", 1, &[2])
        .plan();
        let tables = Synthetic::new([
            with_companion(table_stream("t")),
            table_stream("u"),
        ])
        .table("t", 1, 3)
        .table("u", 1, 3)
        .plan();

        assert_eq!(
            names(&arrays),
            [
                "collection.json",
                "arrays.h5",
                "index/provenance.parquet"
            ]
        );
        assert_eq!(
            names(&tables),
            [
                "collection.json",
                "tables/t.parquet",
                "tables/u.parquet",
                "tables/t.tags.parquet",
                "index/provenance.parquet",
            ]
        );
    }

    #[test]
    fn companions_are_located_by_the_kind_of_output() {
        let plan = Synthetic::new([
            with_companion(array_stream("a")),
            array_stream("b"),
            with_companion(table_stream("t")),
        ])
        .array("a", 1, &[2])
        .array("b", 1, &[2])
        .table("t", 1, 3)
        .plan();

        let locations: Vec<_> = plan
            .planned()
            .iter()
            .map(companion_location)
            .collect();

        assert_eq!(
            locations,
            [
                Some("/index/materialized_tags/a".to_owned()),
                None,
                Some("tables/t.tags.parquet".to_owned()),
            ]
        );
    }

    #[test]
    fn index_datasets_are_grouped_by_fact() {
        let stream = stream_name("a");
        let tag = TagName::try_new("run").unwrap();

        assert_eq!(
            [
                companion_dataset(&stream, &tag),
                tag_index(&stream, &tag),
                source_index("source_files", &stream),
                meta_dataset("tool_version"),
            ],
            [
                "/index/materialized_tags/a/run",
                "/index/tags/a/run",
                "/index/source_files/a",
                "/meta/tool_version",
            ]
        );
    }
}
