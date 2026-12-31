//! Failure type for aligning streams.

use std::fmt;

use nonempty::NonEmpty;

use super::super::count::ElementCount;
use super::super::diagnostic::Comparison;
use super::super::operation::CollectionOperation;
use super::super::shape::{Axis, Shape};
use super::super::stream::StreamName;

/// Why an alignment group is invalid or not satisfied.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AlignmentError {
    /// The group names a stream that is not defined.
    #[error("aligned stream \"{stream}\" is not defined")]
    UnknownStream {
        /// The undefined member.
        stream: StreamName,
    },
    /// The group has nothing to compare.
    #[error("an alignment group needs at least two streams")]
    TooFewMembers,
    /// Two groups have the same name.
    #[error("repeated definition")]
    DuplicateGroup,
    /// An optional member lacks a record that the others have.
    #[error("missing tags")]
    MissingRecord,
    /// The members have different sample counts for one record.
    #[error("shape mismatch")]
    CountMismatch {
        /// The shape and sample count of every member.
        members: AlignedMembers,
    },
}

/// One member's view of a record in an alignment group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlignedMember {
    /// The member stream.
    pub stream: StreamName,
    /// The shape of the member's source.
    pub shape: Shape,
    /// How the member's sources are combined.
    pub operation: CollectionOperation,
    /// The number of samples the source contributes, or [`None`] when it
    /// lacks the collection axis.
    pub count: Option<ElementCount>,
}

/// All members compared for one record, written as one line each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlignedMembers(pub NonEmpty<AlignedMember>);

impl AlignmentError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownStream { .. } => "alignment-unknown-stream",
            Self::TooFewMembers => "alignment-too-few-members",
            Self::DuplicateGroup => "alignment-duplicate-group",
            Self::MissingRecord => "alignment-record-missing",
            Self::CountMismatch { .. } => "alignment-count-mismatch",
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::CountMismatch { members } => {
                let observed: Vec<_> = members
                    .0
                    .iter()
                    .map(|member| {
                        format!("{}: {member}", member.stream)
                    })
                    .collect();
                Some(Comparison::new(
                    "equal sample counts",
                    observed.join(", "),
                ))
            }
            Self::UnknownStream { .. }
            | Self::TooFewMembers
            | Self::DuplicateGroup
            | Self::MissingRecord => None,
        }
    }
}

/// Write the shape, and the sample count where the shape does not show it.
///
/// Readers take the first dimension for the sample count. Members collected
/// along another axis, or stacked, say how they are counted.
impl fmt::Display for AlignedMember {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.shape.fmt(formatter)?;
        match (self.operation, self.count) {
            (CollectionOperation::Stack, _) => {
                formatter.write_str(" (stacked: 1)")
            }
            (CollectionOperation::Concatenate { axis }, None) => {
                write!(formatter, " (no axis {axis})")
            }
            (
                CollectionOperation::Concatenate { axis },
                Some(count),
            ) => {
                if axis == Axis::new(0) {
                    Ok(())
                } else {
                    write!(formatter, " (axis {axis}: {count})")
                }
            }
        }
    }
}

/// Write one indented line per member, with the shapes lined up.
impl fmt::Display for AlignedMembers {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label =
            |member: &AlignedMember| format!("{}:", member.stream);
        let width = self
            .0
            .iter()
            .map(|member| label(member).len())
            .max()
            .unwrap_or_default();
        self.0.iter().try_for_each(|member| {
            writeln!(
                formatter,
                "    {:width$} {member}",
                label(member)
            )
        })
    }
}
