//! The description of a whole collection.
//!
//! It is a file of its own, because a collection of tables only has no HDF5
//! file. A collection with arrays carries a copy inside that file, which can
//! then be used alone. Both are rendered from one value.

use dass_domain::plan::ValidatedPlan;
use dass_domain::shape::Shape;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cells::Cells;
use super::inventory::KnownDataset;
use super::layout::meta_dataset;
use crate::document::{DocumentError, from_json};
use crate::payload::widen;

/// The version of the layout of a collection and of its description.
const SCHEMA_VERSION: u64 = 1;

/// The entry that tells whether a collection is finished.
const COMPLETION_STATE: &str = "completion_state";

/// What an output records about the run that made it.
///
/// The library reads neither the clock nor its environment, so the caller
/// supplies all of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFacts {
    /// The version of the program.
    pub tool_version: String,
    /// When the run started.
    pub created: CreationTime,
    /// The text of the configuration, which is stored unchanged.
    pub configuration: String,
}

/// A moment in whole seconds since the start of 1970 in UTC.
///
/// It is the only part of an output that differs when the same collection is
/// made again.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
)]
pub struct CreationTime(u64);

/// Whether the files that contain this entry form a finished collection.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub(super) enum CompletionState {
    /// Files may be missing or incomplete.
    Writing,
    /// Every file was compared with the plan.
    Complete,
}

/// What planning found, in numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ValidationSummary {
    pub(super) streams: u64,
    pub(super) records: u64,
    pub(super) sources: u64,
    pub(super) dropped_records: u64,
    pub(super) warnings: u64,
}

/// The entries of the description, in the order of the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CollectionRecord {
    schema_version: u64,
    collection: String,
    tool_version: String,
    creation_time: CreationTime,
    configuration: String,
    validation_summary: ValidationSummary,
    completion_state: CompletionState,
}

impl CreationTime {
    /// Take over a time in seconds.
    #[must_use]
    pub const fn from_unix_seconds(seconds: u64) -> Self {
        Self(seconds)
    }

    /// Return the time in seconds.
    #[must_use]
    pub const fn unix_seconds(self) -> u64 {
        self.0
    }
}

impl CollectionRecord {
    /// Describe the collection of `plan` while it is being written.
    pub(super) fn of(plan: &ValidatedPlan, run: RunFacts) -> Self {
        let planned = plan.planned();
        Self {
            schema_version: SCHEMA_VERSION,
            collection: plan.collection().to_string(),
            tool_version: run.tool_version,
            creation_time: run.created,
            configuration: run.configuration,
            validation_summary: ValidationSummary {
                streams: widen(planned.len()),
                records: widen(plan.records().len()),
                sources: widen(
                    planned
                        .iter()
                        .map(|stream| stream.placements().count())
                        .sum(),
                ),
                dropped_records: widen(plan.dropped().len()),
                warnings: widen(plan.warnings().len()),
            },
            completion_state: CompletionState::Writing,
        }
    }

    /// Describe the same collection as finished.
    pub(super) fn completed(self) -> Self {
        Self {
            completion_state: CompletionState::Complete,
            ..self
        }
    }

    /// Read the description of a collection.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::SchemaVersion`] for another version of the
    /// layout, and [`DocumentError::Malformed`] when an entry is missing,
    /// unknown or wrong.
    pub(super) fn from_json(
        bytes: &[u8],
    ) -> Result<Self, DocumentError> {
        let text = str::from_utf8(bytes).map_err(|error| {
            DocumentError::Malformed {
                reason: error.to_string(),
            }
        })?;
        from_json(text, SCHEMA_VERSION)
    }

    pub(super) fn collection(&self) -> &str {
        &self.collection
    }

    pub(super) fn tool_version(&self) -> &str {
        &self.tool_version
    }

    pub(super) fn creation_time(&self) -> CreationTime {
        self.creation_time
    }

    pub(super) fn summary(&self) -> &ValidationSummary {
        &self.validation_summary
    }

    pub(super) fn is_complete(&self) -> bool {
        match self.completion_state {
            CompletionState::Writing => false,
            CompletionState::Complete => true,
        }
    }

    /// Return the content of the file with the description.
    pub(super) fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(self).map(|text| text + "\n")
    }

    /// Return one HDF5 dataset for each entry.
    ///
    /// They are derived from the same serialized form as the file, so an
    /// entry cannot be in one of the two only. An entry with parts is stored
    /// as JSON text.
    pub(super) fn datasets(
        &self,
    ) -> serde_json::Result<Vec<KnownDataset>> {
        let Value::Object(entries) = serde_json::to_value(self)?
        else {
            return Ok(Vec::new());
        };
        Ok(entries
            .into_iter()
            .map(|(name, value)| KnownDataset {
                path: meta_dataset(&name),
                shape: Shape::new(Vec::new()),
                cells: scalar(value),
            })
            .collect())
    }
}

/// Return the path of the dataset that tells whether a file is finished.
pub(super) fn completion_dataset() -> String {
    meta_dataset(COMPLETION_STATE)
}

/// Store a JSON value as the closest type of a dataset.
fn scalar(value: Value) -> Cells {
    match value {
        Value::Number(number) => match number.as_u64() {
            Some(number) => Cells::unsigned([number]),
            None => Cells::text([number.to_string()]),
        },
        Value::String(text) => Cells::text([text]),
        Value::Null
        | Value::Bool(_)
        | Value::Array(_)
        | Value::Object(_) => Cells::text([value.to_string()]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::test_support::{
        Synthetic, array_stream, run_facts, table_stream,
    };

    fn record() -> CollectionRecord {
        let plan =
            Synthetic::new([array_stream("a"), table_stream("t")])
                .array("a", 1, &[3])
                .array("a", 2, &[3])
                .table("t", 1, 4)
                .table("t", 2, 4)
                .plan();
        CollectionRecord::of(&plan, run_facts())
    }

    #[test]
    fn the_file_lists_all_entries_in_a_fixed_order() {
        assert_eq!(
            record().completed().to_json().unwrap(),
            r#"{
  "schema_version": 1,
  "collection": "example",
  "tool_version": "1.2.3",
  "creation_time": 1700000000,
  "configuration": "name = \"example\"\n",
  "validation_summary": {
    "streams": 2,
    "records": 2,
    "sources": 4,
    "dropped_records": 0,
    "warnings": 0
  },
  "completion_state": "complete"
}
"#
        );
    }

    #[test]
    fn the_datasets_hold_the_entries_of_the_file() {
        let record = record();
        let file: Value =
            serde_json::from_str(&record.to_json().unwrap()).unwrap();
        let file = file.as_object().unwrap();

        let datasets = record.datasets().unwrap();

        assert_eq!(datasets.len(), file.len());
        for dataset in datasets {
            let entry = dataset
                .path
                .strip_prefix("/meta/")
                .unwrap();
            let value = &file[entry];
            let expected = if let Some(number) = value.as_u64() {
                Cells::unsigned([number])
            } else if let Some(text) = value.as_str() {
                Cells::text([text.to_owned()])
            } else {
                Cells::text([value.to_string()])
            };
            assert_eq!(dataset.cells, expected, "{entry}");
            assert_eq!(dataset.shape.rank(), 0);
        }
    }

    #[test]
    fn a_collection_is_not_complete_before_it_is_said_so() {
        let state = |record: &CollectionRecord| {
            record
                .datasets()
                .unwrap()
                .into_iter()
                .find(|dataset| dataset.path == completion_dataset())
                .unwrap()
                .cells
        };
        let record = record();

        assert_eq!(
            state(&record),
            Cells::text(["writing".to_owned()])
        );
        assert_eq!(
            state(&record.completed()),
            Cells::text(["complete".to_owned()])
        );
    }
}
