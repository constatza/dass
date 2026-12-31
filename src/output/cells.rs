//! Columns of values that describe sources, whatever file they go to.
//!
//! Tags, provenance and the collection record are small sets of numbers and
//! texts that are stored in HDF5 as well as in Parquet. Both writers take
//! them in this one form, so a fact cannot differ between the two.

use dass_domain::datatype::DataType;
use dass_domain::tag::{TagKind, TagValue};

/// The types a described value can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CellKind {
    Unsigned,
    Signed,
    Text,
}

/// A value that is repeated over consecutive positions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Run<T> {
    pub(super) value: T,
    pub(super) length: u64,
}

/// One column of values with one type.
///
/// Repeated values are kept once, since a tag is the same for all positions
/// of its source.
#[derive(Debug, Clone)]
pub(super) enum Cells {
    Unsigned(Vec<Run<u64>>),
    Signed(Vec<Run<i64>>),
    Text(Vec<Run<String>>),
}

impl CellKind {
    /// Return the type in which values of a tag are stored.
    ///
    /// Exact decimals are texts, because no number type of either format
    /// holds all of them.
    pub(super) fn of_tag(kind: TagKind) -> Self {
        match kind {
            TagKind::Unsigned => Self::Unsigned,
            TagKind::Signed => Self::Signed,
            TagKind::Decimal | TagKind::String => Self::Text,
        }
    }

    /// Return the element type of a dataset or column of this kind.
    pub(super) fn datatype(self) -> DataType {
        match self {
            Self::Unsigned => DataType::U64,
            Self::Signed => DataType::I64,
            Self::Text => DataType::String,
        }
    }
}

impl<T> Run<T> {
    /// Describe a value at a single position.
    fn once(value: T) -> Self {
        Self { value, length: 1 }
    }
}

impl Cells {
    /// Collect one number per position.
    pub(super) fn unsigned(
        values: impl IntoIterator<Item = u64>,
    ) -> Self {
        Self::Unsigned(
            values
                .into_iter()
                .map(Run::once)
                .collect(),
        )
    }

    /// Collect one signed number per position.
    pub(super) fn signed(
        values: impl IntoIterator<Item = i64>,
    ) -> Self {
        Self::Signed(
            values
                .into_iter()
                .map(Run::once)
                .collect(),
        )
    }

    /// Collect one text per position.
    pub(super) fn text(
        values: impl IntoIterator<Item = String>,
    ) -> Self {
        Self::Text(
            values
                .into_iter()
                .map(Run::once)
                .collect(),
        )
    }

    /// Repeat one text over `length` positions.
    pub(super) fn repeated(value: String, length: u64) -> Self {
        Self::Text(vec![Run { value, length }])
    }

    /// Repeat one number over `length` positions.
    pub(super) fn repeated_number(value: u64, length: u64) -> Self {
        Self::Unsigned(vec![Run { value, length }])
    }

    /// Collect the values of one tag, each over its number of positions.
    ///
    /// Returns [`None`] when a value is missing or not of this `kind`. Tags
    /// that were extracted by the schema that declares them always fit.
    pub(super) fn of_tag<'a>(
        kind: TagKind,
        values: impl Iterator<Item = (Option<&'a TagValue>, u64)>,
    ) -> Option<Self> {
        let mut values = values;
        match CellKind::of_tag(kind) {
            CellKind::Unsigned => runs(&mut values, |value| {
                if let TagValue::Unsigned(number) = value {
                    Some(*number)
                } else {
                    None
                }
            })
            .map(Self::Unsigned),
            CellKind::Signed => runs(&mut values, |value| {
                if let TagValue::Signed(number) = value {
                    Some(*number)
                } else {
                    None
                }
            })
            .map(Self::Signed),
            CellKind::Text => {
                runs(&mut values, |value| match value {
                    TagValue::Decimal(decimal) => {
                        Some(decimal.to_string())
                    }
                    TagValue::Str(text) => Some(text.clone()),
                    TagValue::Unsigned(_) | TagValue::Signed(_) => {
                        None
                    }
                })
                .map(Self::Text)
            }
        }
    }

    pub(super) fn kind(&self) -> CellKind {
        match self {
            Self::Unsigned(_) => CellKind::Unsigned,
            Self::Signed(_) => CellKind::Signed,
            Self::Text(_) => CellKind::Text,
        }
    }

    /// Return the number of positions.
    pub(super) fn length(&self) -> u64 {
        fn total<T>(runs: &[Run<T>]) -> u64 {
            runs.iter()
                .map(|run| run.length)
                .fold(0, u64::saturating_add)
        }
        match self {
            Self::Unsigned(runs) => total(runs),
            Self::Signed(runs) => total(runs),
            Self::Text(runs) => total(runs),
        }
    }
}

/// Two columns are equal when they have the same value at each position,
/// however the positions are divided into runs.
impl PartialEq for Cells {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unsigned(a), Self::Unsigned(b)) => {
                positions(a).eq(positions(b))
            }
            (Self::Signed(a), Self::Signed(b)) => {
                positions(a).eq(positions(b))
            }
            (Self::Text(a), Self::Text(b)) => {
                positions(a).eq(positions(b))
            }
            (
                Self::Unsigned(_) | Self::Signed(_) | Self::Text(_),
                _,
            ) => false,
        }
    }
}

/// Iterate the value at each position.
pub(super) fn positions<T>(
    runs: &[Run<T>],
) -> impl Iterator<Item = &T> {
    runs.iter()
        .flat_map(|run| (0..run.length).map(|_| &run.value))
}

/// Convert each value, or return [`None`] when one does not fit.
fn runs<T>(
    values: &mut dyn Iterator<Item = (Option<&TagValue>, u64)>,
    convert: impl Fn(&TagValue) -> Option<T>,
) -> Option<Vec<Run<T>>> {
    values
        .map(|(value, length)| {
            Some(Run {
                value: convert(value?)?,
                length,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use dass_domain::tag::normalize_tag;

    use super::*;

    fn of_tag(kind: TagKind, raw: &[(&str, u64)]) -> Option<Cells> {
        let values: Vec<_> = raw
            .iter()
            .map(|(raw, length)| {
                (normalize_tag(raw, kind).unwrap(), *length)
            })
            .collect();
        Cells::of_tag(
            kind,
            values
                .iter()
                .map(|(value, length)| (Some(value), *length)),
        )
    }

    #[test]
    fn every_kind_of_tag_has_an_exact_form() {
        for (kind, raw, expected) in [
            (
                TagKind::Unsigned,
                "18446744073709551615",
                Cells::unsigned([u64::MAX]),
            ),
            (
                TagKind::Signed,
                "-9223372036854775808",
                Cells::signed([i64::MIN]),
            ),
            (
                TagKind::Decimal,
                "0.2910",
                Cells::text(["0.291".to_owned()]),
            ),
            (TagKind::String, "007", Cells::text(["007".to_owned()])),
        ] {
            let cells = of_tag(kind, &[(raw, 1)]).unwrap();

            assert_eq!(cells, expected);
            assert_eq!(cells.kind(), CellKind::of_tag(kind));
        }
    }

    #[test]
    fn a_value_of_another_kind_is_noticed() {
        let number = TagValue::Unsigned(1);

        assert_eq!(
            Cells::of_tag(
                TagKind::String,
                [(Some(&number), 1)].into_iter()
            ),
            None
        );
        assert_eq!(
            Cells::of_tag(
                TagKind::Unsigned,
                [(Some(&number), 1), (None, 1)].into_iter()
            ),
            None
        );
    }

    #[test]
    fn equality_does_not_depend_on_runs() {
        let runs = of_tag(
            TagKind::Unsigned,
            &[("4", 2), ("5", 0), ("6", 1)],
        )
        .unwrap();

        assert_eq!(runs.length(), 3);
        assert_eq!(runs, Cells::unsigned([4, 4, 6]));
        assert_ne!(runs, Cells::unsigned([4, 6, 6]));
        assert_ne!(runs, Cells::unsigned([4, 4]));
        assert_ne!(runs, Cells::signed([4, 4, 6]));
    }
}
