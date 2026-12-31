//! The versioned documents that leave the program as JSON; pure.
//!
//! The types here are copies of domain values in the form that other
//! programs read. They are apart from the domain, so that a format stays the
//! same when the domain changes, and the other way round.
//!
//! - A [`Finding`] is one warning or error.
//! - A [`PlanDocument`] is a whole plan: what is created, and what is loaded
//!   when.
//! - A [`ManifestDocument`] lists every source with its place in the output.
//!
//! Conversion goes one way. A document can be read again to be inspected,
//! but it never becomes a plan, because somebody may have edited it and the
//! checks of the plan would not see that.
//!
//! Equal plans give equal bytes: objects have a fixed order of keys, and
//! lists have the order of the output.

mod error;
mod finding;
mod manifest;
mod parts;
mod plan;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub use error::{DocumentError, PathNotUtf8};
pub use finding::{Finding, Level, StagingDocument, StagingState};
pub use manifest::{ManifestDocument, ManifestEntry, SourceTag};
pub use parts::{
    ColumnDocument, FingerprintDocument, Location, Operation,
    PayloadDocument, SourceLocation,
};
pub use plan::{
    AlignmentDocument, BatchDocument, BatchLimitsDocument,
    BatchSource, Matching, OrderDirection, OrderKey,
    OrderingDocument, OutputDocument, PlanDocument, SourceCheck,
    StreamDocument,
};

pub(crate) use parts::portable;

/// The version of the plan and of the manifest document.
///
/// Every new, changed or removed entry raises it, also one of a [`Finding`],
/// because the warnings are part of the plan. A reader refuses entries that
/// it does not know, so none can be added quietly.
pub const SCHEMA_VERSION: u64 = 1;

/// The only entry that every version of a document has.
#[derive(Deserialize)]
struct Versioned {
    schema_version: u64,
}

/// Write a document as JSON with one entry per line.
///
/// # Errors
///
/// Returns [`DocumentError::Unwritable`] when the JSON library fails.
pub fn to_json(
    document: &impl Serialize,
) -> Result<String, DocumentError> {
    serde_json::to_string_pretty(document)
        .map(|text| text + "\n")
        .map_err(|error| DocumentError::Unwritable {
            reason: error.to_string(),
        })
}

/// Read a document of the version `expected`.
///
/// The version is read first and alone. A later version has entries that are
/// unknown here, and the message about one of them would hide the reason.
pub(crate) fn from_json<D: DeserializeOwned>(
    text: &str,
    expected: u64,
) -> Result<D, DocumentError> {
    let malformed =
        |error: serde_json::Error| DocumentError::Malformed {
            reason: error.to_string(),
        };
    let Versioned { schema_version } =
        serde_json::from_str(text).map_err(malformed)?;
    if schema_version == expected {
        serde_json::from_str(text).map_err(malformed)
    } else {
        Err(DocumentError::SchemaVersion {
            expected,
            observed: schema_version,
        })
    }
}

#[cfg(test)]
mod tests;
