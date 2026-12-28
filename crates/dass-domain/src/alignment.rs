//! Streams whose samples must correspond record by record.
//!
//! Equal totals do not prove that features and targets belong together: two
//! records of 100 and 200 rows add up to the same total as two of 150. An
//! [`AlignmentGroup`] therefore compares every single record. What is
//! compared is the number of output positions a source fills along its
//! stream's collection axis, so a stacked source counts as one sample.

mod error;

use std::collections::BTreeSet;

use nonempty::NonEmpty;

use super::accumulate::collect_all;
use super::diagnostic::Diagnostic;
use super::join::{JoinedRecord, JoinedRecords};
use super::operation::contribution_length;
use super::stream::{StreamDef, StreamName, StreamSet};

pub use error::{AlignedMember, AlignedMembers, AlignmentError};

validated_name! {
    /// The configured name of one alignment group, such as `examples`.
    GroupName
}

/// Two or more streams that must agree on the sample count of each record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlignmentGroup {
    name: GroupName,
    members: BTreeSet<StreamName>,
}

impl AlignmentGroup {
    /// Align the streams called `members`.
    ///
    /// Whether they are defined is decided when a plan is validated.
    ///
    /// # Errors
    ///
    /// Returns [`AlignmentError::TooFewMembers`] unless there are at least
    /// two distinct streams to compare.
    pub fn try_new(
        name: GroupName,
        members: impl IntoIterator<Item = StreamName>,
    ) -> Result<Self, AlignmentError> {
        let members: BTreeSet<_> = members.into_iter().collect();
        if members.len() < 2 {
            return Err(AlignmentError::TooFewMembers);
        }
        Ok(Self { name, members })
    }

    /// Return the name of the group.
    #[must_use]
    pub fn name(&self) -> &GroupName {
        &self.name
    }

    /// Return the aligned streams.
    #[must_use]
    pub fn members(&self) -> &BTreeSet<StreamName> {
        &self.members
    }
}

/// Require every record to have equally many samples in all of `group`.
///
/// Optional members without any source are left out of the comparison: a
/// wholly absent stream has nothing to misalign. An optional member that
/// lacks only some records is an error, since its samples would shift
/// against those of the other members.
///
/// # Errors
///
/// Returns one diagnostic per misaligned or incomplete record, naming the
/// tags and the group, or one per member that is not in `streams`.
pub(super) fn check_alignment(
    joined: &JoinedRecords,
    streams: &StreamSet,
    group: &AlignmentGroup,
) -> Result<(), NonEmpty<Diagnostic>> {
    let members: Vec<_> = collect_all(
        group
            .members
            .iter()
            .filter(|name| !joined.absent().contains(*name))
            .map(|name| {
                streams.get(name).ok_or_else(|| {
                    Diagnostic::new(AlignmentError::UnknownStream {
                        stream: name.clone(),
                    })
                    .in_group(&group.name)
                })
            }),
    )?;
    let missing = joined
        .gaps()
        .iter()
        .filter(|gap| group.members.contains(gap.stream()))
        .map(|gap| {
            Diagnostic::new(AlignmentError::MissingRecord)
                .in_stream(gap.stream())
                .for_tags(gap.tags().as_tags())
                .in_group(&group.name)
        });
    let mismatched = joined
        .records()
        .iter()
        .filter_map(|record| {
            compare_counts(record, &members).map(|members| {
                Diagnostic::new(AlignmentError::CountMismatch {
                    members,
                })
                .for_tags(record.tags().as_tags())
                .in_group(&group.name)
            })
        });
    collect_all(
        missing
            .chain(mismatched)
            .map(Err::<(), _>),
    )
}

/// Return the members of `record` when their sample counts differ.
///
/// A source without the collection axis has no count. It then differs from
/// every member that has one.
fn compare_counts(
    record: &JoinedRecord,
    members: &[&StreamDef],
) -> Option<AlignedMembers> {
    let counted =
        NonEmpty::collect(members.iter().filter_map(|stream| {
            let source = record.source(&stream.name)?;
            let shape = source.payload().shape();
            let operation = stream.output.operation();
            Some(AlignedMember {
                stream: stream.name.clone(),
                count: contribution_length(&shape, operation).ok(),
                shape,
                operation,
            })
        }))?;
    let agrees = counted
        .tail()
        .iter()
        .all(|member| member.count == counted.head.count);
    (!agrees).then_some(AlignedMembers(counted))
}
