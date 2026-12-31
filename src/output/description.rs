//! Everything an output says about itself.
//!
//! All of it follows from the plan and the facts about the run, so it is
//! complete before any value is read. The files are written from it, and
//! verification compares them with it.

use dass_domain::plan::ValidatedPlan;

use super::error::WriteError;
use super::inventory::KnownDataset;
use super::provenance::{StreamProvenance, provenance};
use super::record::{CollectionRecord, RunFacts};

/// The descriptions of a collection and of its sources.
#[derive(Debug)]
pub(super) struct Description {
    pub(super) record: CollectionRecord,
    pub(super) provenance: Vec<StreamProvenance>,
}

impl Description {
    /// Describe the collection of `plan` while it is being written.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::RunFact`] when a text about the run contains a
    /// null character, and [`WriteError::Provenance`] when a fact about a
    /// source has no stored form.
    pub(super) fn of(
        plan: &ValidatedPlan,
        run: RunFacts,
    ) -> Result<Self, WriteError> {
        for (fact, text) in [
            ("tool version", &run.tool_version),
            ("configuration", &run.configuration),
        ] {
            if let Some(offset) = text.find('\0') {
                return Err(WriteError::RunFact { fact, offset });
            }
        }
        Ok(Self {
            record: CollectionRecord::of(plan, run),
            provenance: provenance(plan)?,
        })
    }

    /// List the datasets that carry the descriptions in the HDF5 file.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Record`] when the record cannot be rendered.
    pub(super) fn datasets(
        &self,
    ) -> Result<Vec<KnownDataset>, WriteError> {
        let sources = self
            .provenance
            .iter()
            .flat_map(|stream| stream.index.iter().cloned());
        Ok(self
            .record
            .datasets()?
            .into_iter()
            .chain(sources)
            .collect())
    }
}
