//! Which contribution is written next.
//!
//! Every planned contribution is due exactly once, in the order of the plan.
//! A fixed order makes the files independent of how sources were loaded, and
//! it lets a writer finish one output before it starts the next. What this
//! module releases for writing is known to be what the plan expects, so the
//! writers check nothing again. It remembers a digest of the released values,
//! with which the finished files are compared.

use dass_domain::batch::Batch;
use dass_domain::datatype::DatatypeError;
use dass_domain::destination::{
    ArrayPart, Contribution, DestinationRange, Placement, TablePart,
};
use dass_domain::diagnostic::Comparison;
use dass_domain::payload::Payload;
use dass_domain::plan::{PlannedStream, ValidatedPlan};
use dass_domain::planned_output::{
    PlannedArray, PlannedOutput, PlannedTable,
};
use dass_domain::stream::StreamName;

use nonempty::NonEmpty;

use super::digest::ValuesDigest;
use super::provenance::datatype;
use crate::payload::{
    LoadedArray, LoadedPayload, LoadedTable, TableError, widen,
};

/// Why a loaded source cannot be written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ContributionError {
    /// The plan has no such contribution.
    #[error("source is not part of the plan")]
    Foreign,
    /// The contribution is already in the output.
    #[error("source was already written")]
    Repeated,
    /// Another contribution comes first.
    #[error("source is not due yet: {due} comes first")]
    NotDue {
        /// The path of the source that is due.
        due: String,
    },
    /// The values have another shape or type than planned.
    #[error(
        "source holds {} {}, but {} {} is planned",
        datatype(observed),
        observed.shape(),
        datatype(expected),
        expected.shape()
    )]
    NotAsPlanned {
        /// The planned content.
        expected: Box<Payload>,
        /// The content that was supplied.
        observed: Box<Payload>,
    },
    /// The values cannot be converted to the type of the output.
    #[error(transparent)]
    Datatype(#[from] DatatypeError),
    /// The columns of a table contradict their declaration.
    #[error(transparent)]
    Columns(#[from] TableError),
    /// The output lacks some of its contributions.
    #[error(
        "{count} planned sources were not written, the first is {first}"
    )]
    Missing {
        /// The path of the first missing source.
        first: String,
        /// The number of missing sources.
        count: u64,
    },
}

/// One planned contribution with the output it belongs to.
#[derive(Debug, Clone, Copy)]
enum Due<'p> {
    Array(
        &'p PlannedStream,
        &'p PlannedArray,
        &'p Contribution<ArrayPart>,
    ),
    Table(
        &'p PlannedStream,
        &'p PlannedTable,
        &'p Contribution<TablePart>,
    ),
}

/// Whether a stream has further contributions after one of them.
///
/// Its writer has to give up everything it holds in memory with the last one.
/// The next source to be loaded belongs to another stream, and the estimate
/// of the plan counts one stream at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Turn {
    /// Another contribution of the same stream is next.
    Continues,
    /// This was the last contribution of the stream.
    Ends,
}

/// The contributions of a plan, divided into written and due ones.
#[derive(Debug)]
pub(super) struct Schedule<'p> {
    plan: &'p ValidatedPlan,
    contributions: Vec<Due<'p>>,
    /// The values of the contributions written so far, which are the first
    /// ones of `contributions`.
    digests: Vec<ValuesDigest>,
}

/// A contribution that was handed to its writer.
#[derive(Debug)]
pub(super) struct WrittenSource<'p, P> {
    contribution: &'p Contribution<P>,
    digest: ValuesDigest,
}

/// The output of one stream, all contributions of which were written.
#[derive(Debug)]
pub(super) enum WrittenOutput<'p> {
    Array(&'p PlannedArray, Vec<WrittenSource<'p, ArrayPart>>),
    Table(&'p PlannedTable, Vec<WrittenSource<'p, TablePart>>),
}

/// A stream with its finished output.
#[derive(Debug)]
pub(super) struct WrittenStream<'p> {
    stream: &'p PlannedStream,
    output: WrittenOutput<'p>,
}

/// The values of one contribution, ready to be written.
#[derive(Debug)]
pub(super) enum Released<'p> {
    Array(ReleasedArray<'p>),
    Table(ReleasedTable<'p>),
}

/// An array with the element type of its dataset and its place there.
#[derive(Debug)]
pub(super) struct ReleasedArray<'p> {
    stream: &'p PlannedStream,
    array: &'p PlannedArray,
    region: &'p [DestinationRange],
    values: LoadedArray,
}

/// Rows with the columns of their table.
#[derive(Debug)]
pub(super) struct ReleasedTable<'p> {
    table: &'p PlannedTable,
    rows: LoadedTable,
}

impl ContributionError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Foreign => "contribution-foreign",
            Self::Repeated => "contribution-repeated",
            Self::NotDue { .. } => "contribution-not-due",
            Self::NotAsPlanned { .. } => {
                "contribution-not-as-planned"
            }
            Self::Datatype(cause) => cause.code(),
            Self::Columns(cause) => cause.code(),
            Self::Missing { .. } => "contribution-missing",
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::NotAsPlanned { expected, observed } => {
                let content = |payload: &Payload| {
                    format!(
                        "{} {}",
                        datatype(payload),
                        payload.shape()
                    )
                };
                Some(Comparison::new(
                    content(expected),
                    content(observed),
                ))
            }
            Self::Datatype(cause) => cause.comparison(),
            Self::Columns(cause) => cause.comparison(),
            Self::Foreign
            | Self::Repeated
            | Self::NotDue { .. }
            | Self::Missing { .. } => None,
        }
    }
}

impl<'p> Due<'p> {
    fn placement(self) -> &'p Placement {
        match self {
            Self::Array(_, _, contribution) => {
                contribution.placement()
            }
            Self::Table(_, _, contribution) => {
                contribution.placement()
            }
        }
    }

    fn stream(self) -> &'p StreamName {
        match self {
            Self::Array(stream, _, _) | Self::Table(stream, _, _) => {
                &stream.definition().name
            }
        }
    }

    /// Return the path of the source for a message.
    fn path(self) -> String {
        self.placement()
            .source()
            .path()
            .to_string()
    }
}

impl<'p> Schedule<'p> {
    /// Plan to write every contribution of `plan`.
    pub(super) fn of(plan: &'p ValidatedPlan) -> Self {
        let contributions = plan
            .planned()
            .iter()
            .flat_map(|stream| match stream.output() {
                PlannedOutput::Array(array) => {
                    in_order(array.batches())
                        .map(|contribution| {
                            Due::Array(stream, array, contribution)
                        })
                        .collect::<Vec<_>>()
                }
                PlannedOutput::Table(table) => {
                    in_order(table.batches())
                        .map(|contribution| {
                            Due::Table(stream, table, contribution)
                        })
                        .collect()
                }
            })
            .collect();
        Self {
            plan,
            contributions,
            digests: Vec::new(),
        }
    }

    /// Release the values of the contribution at `placement` for writing,
    /// and tell whether its stream ends with it.
    ///
    /// The contribution then counts as written, so a caller that fails to
    /// write it must give up the output.
    ///
    /// # Errors
    ///
    /// Returns a [`ContributionError`] when another contribution is due, or
    /// when `payload` is not what the plan expects.
    pub(super) fn release(
        &mut self,
        placement: &Placement,
        payload: LoadedPayload,
    ) -> Result<(Released<'p>, Turn), ContributionError> {
        let position = self.digests.len();
        let due = self
            .contributions
            .get(position)
            .copied()
            .filter(|due| due.placement() == placement)
            .ok_or_else(|| self.misplaced(placement))?;
        let (released, digest) = due.release(payload)?;
        self.digests.push(digest);
        let turn = match self
            .contributions
            .get(position.saturating_add(1))
        {
            Some(next) if next.stream() == due.stream() => {
                Turn::Continues
            }
            Some(_) | None => Turn::Ends,
        };
        Ok((released, turn))
    }

    /// Return what was written, stream by stream in the order of the plan.
    ///
    /// # Errors
    ///
    /// Returns [`ContributionError::Missing`] when a contribution is still
    /// due.
    pub(super) fn finish(
        self,
    ) -> Result<Vec<WrittenStream<'p>>, ContributionError> {
        self.require_finished()?;
        let mut digests = self.digests.into_iter();
        let streams = self
            .plan
            .planned()
            .iter()
            .map(|stream| {
                let output = match stream.output() {
                    PlannedOutput::Array(array) => {
                        WrittenOutput::Array(
                            array,
                            with_digests(
                                array.batches(),
                                &mut digests,
                            ),
                        )
                    }
                    PlannedOutput::Table(table) => {
                        WrittenOutput::Table(
                            table,
                            with_digests(
                                table.batches(),
                                &mut digests,
                            ),
                        )
                    }
                };
                WrittenStream { stream, output }
            });
        Ok(streams.collect())
    }

    /// Require that no contribution is due any more.
    ///
    /// # Errors
    ///
    /// Returns [`ContributionError::Missing`] otherwise.
    pub(super) fn require_finished(
        &self,
    ) -> Result<(), ContributionError> {
        let missing = self
            .contributions
            .get(self.digests.len()..)
            .unwrap_or_default();
        match missing.first() {
            None => Ok(()),
            Some(first) => Err(ContributionError::Missing {
                first: first.path(),
                count: widen(missing.len()),
            }),
        }
    }

    /// Explain why `placement` is not the next one.
    fn misplaced(&self, placement: &Placement) -> ContributionError {
        let position = self
            .contributions
            .iter()
            .position(|due| due.placement() == placement);
        let written = self.digests.len();
        match (position, self.contributions.get(written)) {
            (None, _) => ContributionError::Foreign,
            (Some(position), Some(due)) if position > written => {
                ContributionError::NotDue { due: due.path() }
            }
            (Some(_), _) => ContributionError::Repeated,
        }
    }
}

impl<'p> Due<'p> {
    /// Require that `payload` is as planned, convert its values, and digest
    /// them.
    fn release(
        self,
        payload: LoadedPayload,
    ) -> Result<(Released<'p>, ValuesDigest), ContributionError> {
        let expected = self.placement().source().payload();
        let observed = payload.describe();
        if observed != *expected {
            return Err(not_as_planned(expected, observed));
        }
        match (self, payload) {
            (
                Self::Array(stream, array, contribution),
                LoadedPayload::Array(values),
            ) => {
                let part = contribution.part();
                let values = values.converted(part.conversion())?;
                let digest = ValuesDigest::of_array(
                    &values,
                    contribution,
                    array.layout(),
                );
                let released = ReleasedArray {
                    stream,
                    array,
                    region: part.region(),
                    values,
                };
                Ok((Released::Array(released), digest))
            }
            (
                Self::Table(_, table, _),
                LoadedPayload::Table(rows),
            ) => {
                let digest = ValuesDigest::of_table(&rows)?;
                let released = ReleasedTable { table, rows };
                Ok((Released::Table(released), digest))
            }
            (Self::Array(..), LoadedPayload::Table(_))
            | (Self::Table(..), LoadedPayload::Array(_)) => {
                Err(not_as_planned(expected, observed))
            }
        }
    }
}

impl<'p> ReleasedArray<'p> {
    /// Return the stream whose output is [`array`](Self::array).
    pub(super) fn stream(&self) -> &'p PlannedStream {
        self.stream
    }

    pub(super) fn array(&self) -> &'p PlannedArray {
        self.array
    }

    /// Return the block to fill, with one range per axis of the dataset.
    pub(super) fn region(&self) -> &'p [DestinationRange] {
        self.region
    }

    pub(super) fn values(&self) -> &LoadedArray {
        &self.values
    }
}

impl<'p> ReleasedTable<'p> {
    pub(super) fn table(&self) -> &'p PlannedTable {
        self.table
    }

    pub(super) fn rows(&self) -> &LoadedTable {
        &self.rows
    }
}

impl<'p> WrittenStream<'p> {
    pub(super) fn stream(&self) -> &'p PlannedStream {
        self.stream
    }

    /// Return the output with its sources in the order in which they were
    /// written.
    pub(super) fn output(&self) -> &WrittenOutput<'p> {
        &self.output
    }
}

impl<'p, P> WrittenSource<'p, P> {
    pub(super) fn contribution(&self) -> &'p Contribution<P> {
        self.contribution
    }

    /// Return the digest of the values in the type of the output.
    pub(super) fn digest(&self) -> ValuesDigest {
        self.digest
    }
}

/// List the contributions of one output in the order in which they are
/// written.
fn in_order<P>(
    batches: &NonEmpty<Batch<P>>,
) -> impl Iterator<Item = &Contribution<P>> {
    batches
        .iter()
        .flat_map(Batch::contributions)
}

/// Give each contribution its own digest. The `digests` have to be in the
/// order of [`in_order`], in which contributions are released.
fn with_digests<'p, P>(
    batches: &'p NonEmpty<Batch<P>>,
    digests: &mut impl Iterator<Item = ValuesDigest>,
) -> Vec<WrittenSource<'p, P>> {
    in_order(batches)
        .zip(digests)
        .map(|(contribution, digest)| WrittenSource {
            contribution,
            digest,
        })
        .collect()
}

fn not_as_planned(
    expected: &Payload,
    observed: Payload,
) -> ContributionError {
    ContributionError::NotAsPlanned {
        expected: Box::new(expected.clone()),
        observed: Box::new(observed),
    }
}

#[cfg(test)]
mod tests {
    use dass_domain::datatype::DataType;

    use super::*;
    use crate::output::cells::Cells;
    use crate::output::test_support::{
        Synthetic, array_stream, converted_stream, noted, numbers,
        placements, rows, table_stream,
    };

    fn plan() -> ValidatedPlan {
        Synthetic::new([array_stream("a"), table_stream("t")])
            .array("a", 1, &[2])
            .array("a", 2, &[1])
            .table("t", 1, 1)
            .table("t", 2, 3)
            .plan()
    }

    #[test]
    fn contributions_are_released_in_plan_order() {
        let plan = plan();
        let placements = placements(&plan);
        let mut schedule = Schedule::of(&plan);

        let mut turns = Vec::new();
        for (placement, payload) in placements.iter().zip([
            numbers(&[2]),
            numbers(&[1]),
            rows(1),
            rows(3),
        ]) {
            assert!(schedule.require_finished().is_err());
            let (_, turn) = schedule
                .release(placement, payload)
                .unwrap();
            turns.push(turn);
        }

        assert_eq!(
            turns,
            [
                Turn::Continues,
                Turn::Ends,
                Turn::Continues,
                Turn::Ends
            ]
        );

        assert_eq!(schedule.require_finished(), Ok(()));
        assert_eq!(
            schedule
                .release(placements[3], rows(3))
                .unwrap_err(),
            ContributionError::Repeated
        );
    }

    #[test]
    fn each_written_contribution_keeps_its_own_digest() {
        let plan = plan();
        let mut schedule = Schedule::of(&plan);
        let array = |values: &[f64]| {
            LoadedPayload::Array(LoadedArray::F64(
                ndarray::arr1(values).into_dyn().into(),
            ))
        };
        for (placement, payload) in
            placements(&plan).into_iter().zip([
                array(&[1.0, 2.0]),
                array(&[3.0]),
                rows(1),
                rows(3),
            ])
        {
            schedule
                .release(placement, payload)
                .unwrap();
        }

        let streams = schedule.finish().unwrap();

        let [arrays, tables] = streams.as_slice() else {
            panic!("{streams:?}");
        };
        let WrittenOutput::Array(_, arrays) = arrays.output() else {
            panic!("{arrays:?}");
        };
        let name = &tables.stream().definition().name;
        assert_eq!(name.as_str(), "t");
        let WrittenOutput::Table(_, tables) = tables.output() else {
            panic!("{tables:?}");
        };
        let digests: Vec<_> = arrays
            .iter()
            .map(WrittenSource::digest)
            .collect();
        assert_eq!(
            digests,
            [[1.0, 2.0].as_slice(), &[3.0]].map(|values| {
                let cells = values
                    .iter()
                    .map(|value: &f64| value.to_bits());
                ValuesDigest::of_cells(&Cells::unsigned(cells))
            })
        );
        let digests: Vec<_> = tables
            .iter()
            .map(WrittenSource::digest)
            .collect();
        assert_eq!(
            digests,
            [1, 3].map(|count| {
                let rows = vec![(0.5, None); count];
                ValuesDigest::of_table(&noted(&rows)).unwrap()
            })
        );
        let second = tables[1].contribution().placement();
        assert_eq!(second.range().offset().get(), 1);
    }

    #[test]
    fn a_contribution_out_of_turn_is_refused() {
        let plan = plan();
        let placements = placements(&plan);
        let mut schedule = Schedule::of(&plan);
        let other = Synthetic::new([array_stream("a")])
            .array("a", 1, &[7])
            .plan();
        let foreign = other.planned()[0]
            .placements()
            .next()
            .unwrap();

        assert_eq!(
            schedule
                .release(foreign, numbers(&[7]))
                .unwrap_err(),
            ContributionError::Foreign
        );
        assert_eq!(
            schedule
                .release(placements[1], numbers(&[1]))
                .unwrap_err(),
            ContributionError::NotDue {
                due: placements[0]
                    .source()
                    .path()
                    .to_string()
            }
        );
        schedule
            .release(placements[0], numbers(&[2]))
            .unwrap();
        assert_eq!(
            schedule
                .release(placements[0], numbers(&[2]))
                .unwrap_err(),
            ContributionError::Repeated
        );
        assert_eq!(
            schedule.require_finished(),
            Err(ContributionError::Missing {
                first: placements[1]
                    .source()
                    .path()
                    .to_string(),
                count: 3
            })
        );
    }

    #[test]
    fn other_values_than_planned_are_refused() {
        let plan = plan();
        let mut schedule = Schedule::of(&plan);
        let first = placements(&plan)[0];

        for (payload, message) in [
            (
                numbers(&[2, 1]),
                "source holds f64 [2, 1], but f64 [2] is planned",
            ),
            (
                rows(2),
                "source holds [x: f64, note: string?] [2, 2], but f64 [2] is planned",
            ),
        ] {
            let error = schedule
                .release(first, payload)
                .unwrap_err();

            assert_eq!(error.to_string(), message);
        }
    }

    #[test]
    fn values_are_released_with_the_type_of_the_output() {
        let plan =
            Synthetic::new([converted_stream("a", DataType::F64)])
                .typed("a", 1, &[2], DataType::I16)
                .plan();
        let values = LoadedArray::I16(
            ndarray::arr1(&[1_i16, -1])
                .into_dyn()
                .into(),
        );

        let (released, _) = Schedule::of(&plan)
            .release(
                placements(&plan)[0],
                LoadedPayload::Array(values),
            )
            .unwrap();

        let Released::Array(released) = released else {
            panic!("{released:?}");
        };
        assert_eq!(released.values().datatype(), DataType::F64);
        assert_eq!(released.region().len(), 1);
    }
}
