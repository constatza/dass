//! Failure type for comparing the state of a source with its plan.

use super::{Fingerprint, StabilityPolicy};

/// Why a source cannot be trusted to be the planned one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StabilityError {
    /// A fingerprint was taken under another policy than the plan's.
    #[error(
        "expected {expected} fingerprint, observed {observed} fingerprint"
    )]
    PolicyMismatch {
        /// The policy of the plan.
        expected: StabilityPolicy,
        /// The policy the fingerprint serves.
        observed: StabilityPolicy,
    },
    /// The file is not the one that was planned.
    #[error(
        "source changed after planning: expected {expected}, observed {observed}"
    )]
    SourceChanged {
        /// The state recorded in the plan.
        expected: Fingerprint,
        /// The state found now.
        observed: Fingerprint,
    },
}

impl StabilityError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::PolicyMismatch { .. } => {
                "source-fingerprint-policy"
            }
            Self::SourceChanged { .. } => "source-changed",
        }
    }
}
