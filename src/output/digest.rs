//! Digests of the values of one source.
//!
//! A digest is taken of the values that are handed to a writer, and another
//! one of what a reader finds at their place. Equal digests show that every
//! value arrived, without keeping the values until the output is verified.
//!
//! A digest depends on the values and their order only. It is independent of
//! how a file divides or encodes them, so a table has the same one whatever
//! its row groups are.

use std::mem;

use blake3::{Hash, Hasher};
use dass_domain::datatype::DataType;
use dass_domain::destination::{ArrayPart, Contribution};
use dass_domain::payload::TableSchema;
use dass_domain::storage_layout::StorageLayout;
use ndarray::{ArrayViewD, Slice};
use polars::prelude::{ChunkedArray, PolarsDataType, PolarsResult};

use super::cells::{Cells, positions};
use super::tiles::{Tile, tiles};
use crate::payload::{LoadedArray, LoadedTable, TableError, widen};

macro_rules! number_elements {
    ($($number:ident)+) => {
        $(impl Element for $number {
            fn append_to(&self, bytes: &mut Vec<u8>) {
                bytes.extend_from_slice(&self.to_le_bytes());
            }
        })+
    };
}

/// How many bytes are collected before they are hashed. Hashing every
/// element by itself would be much slower.
const BUFFER: usize = 64 * 1024;

/// Marks a row without a value in a column. The marker for a value differs,
/// so a missing value is never taken for a value of zero or an empty text.
const NULL: u8 = 0;

/// Marks a row with a value, which follows.
const PRESENT: u8 = 1;

/// The digest of a sequence of values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ValuesDigest(Hash);

/// A value that can become part of a digest.
///
/// Its bytes have to say where they end if their number varies. Two
/// sequences with the same bytes in all would otherwise have one digest.
pub(super) trait Element {
    /// Append the bytes of the value to `bytes`.
    fn append_to(&self, bytes: &mut Vec<u8>);
}

/// A digest of values that arrive in several parts.
pub(super) struct ValuesHasher {
    hasher: Hasher,
    buffer: Vec<u8>,
}

/// A digest of the rows of a table that arrive in several parts.
///
/// It has a digest for each column, so it does not depend on the parts.
pub(super) struct TableHasher {
    columns: Vec<Hasher>,
}

number_elements!(i8 i16 i32 i64 u8 u16 u32 u64 f32 f64);

/// The byte is the one of the number that both formats store.
impl Element for bool {
    fn append_to(&self, bytes: &mut Vec<u8>) {
        bytes.push(u8::from(*self));
    }
}

impl Element for str {
    fn append_to(&self, bytes: &mut Vec<u8>) {
        append_text(self.as_bytes(), bytes);
    }
}

impl Element for String {
    fn append_to(&self, bytes: &mut Vec<u8>) {
        self.as_str().append_to(bytes);
    }
}

impl<E: Element + ?Sized> Element for &E {
    fn append_to(&self, bytes: &mut Vec<u8>) {
        (*self).append_to(bytes);
    }
}

impl<E: Element> Element for Option<E> {
    fn append_to(&self, bytes: &mut Vec<u8>) {
        match self {
            None => bytes.push(NULL),
            Some(value) => {
                bytes.push(PRESENT);
                value.append_to(bytes);
            }
        }
    }
}

impl ValuesHasher {
    pub(super) fn new() -> Self {
        Self::continuing(Hasher::new())
    }

    fn continuing(hasher: Hasher) -> Self {
        Self {
            hasher,
            buffer: Vec::with_capacity(BUFFER),
        }
    }

    /// Continue with `values`.
    pub(super) fn update(
        &mut self,
        values: impl IntoIterator<Item = impl Element>,
    ) {
        for value in values {
            value.append_to(&mut self.buffer);
            if self.buffer.len() >= BUFFER {
                self.flush();
            }
        }
    }

    pub(super) fn finish(self) -> ValuesDigest {
        ValuesDigest(self.into_hasher().finalize())
    }

    /// Hash everything that is still buffered.
    fn into_hasher(mut self) -> Hasher {
        self.flush();
        self.hasher
    }

    fn flush(&mut self) {
        self.hasher.update(&self.buffer);
        self.buffer.clear();
    }
}

impl TableHasher {
    /// Start a digest of rows with the columns of `schema`.
    pub(super) fn new(schema: &TableSchema) -> Self {
        Self {
            columns: schema
                .columns()
                .iter()
                .map(|_| Hasher::new())
                .collect(),
        }
    }

    /// Continue with the rows of `table`, which has the same columns.
    ///
    /// # Errors
    ///
    /// Returns [`TableError::ColumnType`] when a column is not of its
    /// declared type, which a [`LoadedTable`] excludes.
    pub(super) fn update(
        &mut self,
        table: &LoadedTable,
    ) -> Result<(), TableError> {
        for ((declared, column), hasher) in table
            .schema()
            .columns()
            .iter()
            .zip(table.frame().columns())
            .zip(&mut self.columns)
        {
            let series = column.as_materialized_series();
            match declared.datatype {
                DataType::Bool => add_column(hasher, series.bool()),
                DataType::I8 => add_column(hasher, series.i8()),
                DataType::I16 => add_column(hasher, series.i16()),
                DataType::I32 => add_column(hasher, series.i32()),
                DataType::I64 => add_column(hasher, series.i64()),
                DataType::U8 => add_column(hasher, series.u8()),
                DataType::U16 => add_column(hasher, series.u16()),
                DataType::U32 => add_column(hasher, series.u32()),
                DataType::U64 => add_column(hasher, series.u64()),
                DataType::F32 => add_column(hasher, series.f32()),
                DataType::F64 => add_column(hasher, series.f64()),
                DataType::String => add_column(hasher, series.str()),
            }
            .map_err(|_| TableError::ColumnType {
                column: declared.name.clone(),
                expected: declared.datatype,
                observed: column.dtype().to_string(),
            })?;
        }
        Ok(())
    }

    pub(super) fn finish(self) -> ValuesDigest {
        let mut columns = Hasher::new();
        for column in &self.columns {
            columns.update(column.finalize().as_bytes());
        }
        ValuesDigest(columns.finalize())
    }
}

impl ValuesDigest {
    fn of(values: impl IntoIterator<Item = impl Element>) -> Self {
        let mut hasher = ValuesHasher::new();
        hasher.update(values);
        hasher.finish()
    }

    /// Digest `values`, which are written as `contribution` into a dataset
    /// with this `layout`, in the order of [`tiles`].
    pub(super) fn of_array(
        values: &LoadedArray,
        contribution: &Contribution<ArrayPart>,
        layout: &StorageLayout,
    ) -> Self {
        let tiles: Vec<_> =
            tiles(contribution.part().region(), layout)
                .into_iter()
                .map(|tile| within_source(tile, contribution))
                .collect();
        match values {
            LoadedArray::Bool(array) => {
                of_parts(&array.view(), &tiles)
            }
            LoadedArray::I8(array) => of_parts(&array.view(), &tiles),
            LoadedArray::I16(array) => {
                of_parts(&array.view(), &tiles)
            }
            LoadedArray::I32(array) => {
                of_parts(&array.view(), &tiles)
            }
            LoadedArray::I64(array) => {
                of_parts(&array.view(), &tiles)
            }
            LoadedArray::U8(array) => of_parts(&array.view(), &tiles),
            LoadedArray::U16(array) => {
                of_parts(&array.view(), &tiles)
            }
            LoadedArray::U32(array) => {
                of_parts(&array.view(), &tiles)
            }
            LoadedArray::U64(array) => {
                of_parts(&array.view(), &tiles)
            }
            LoadedArray::F32(array) => {
                of_parts(&array.view(), &tiles)
            }
            LoadedArray::F64(array) => {
                of_parts(&array.view(), &tiles)
            }
            LoadedArray::String(array) => {
                of_parts(&array.view(), &tiles)
            }
        }
    }

    /// Digest the rows of a table column by column.
    ///
    /// # Errors
    ///
    /// Returns [`TableError::ColumnType`] when a column is not of its
    /// declared type, which a [`LoadedTable`] excludes.
    pub(super) fn of_table(
        table: &LoadedTable,
    ) -> Result<Self, TableError> {
        let mut hasher = TableHasher::new(table.schema());
        hasher.update(table)?;
        Ok(hasher.finish())
    }

    /// Digest one value per position.
    pub(super) fn of_cells(cells: &Cells) -> Self {
        match cells {
            Cells::Unsigned(runs) => Self::of(positions(runs)),
            Cells::Signed(runs) => Self::of(positions(runs)),
            Cells::Text(runs) => Self::of(positions(runs)),
        }
    }
}

/// Append the bytes of a text after their number.
pub(super) fn append_text(text: &[u8], bytes: &mut Vec<u8>) {
    widen(text.len()).append_to(bytes);
    bytes.extend_from_slice(text);
}

/// Continue the digest of one column with more of its values.
fn add_column<T>(
    hasher: &mut Hasher,
    column: PolarsResult<&ChunkedArray<T>>,
) -> PolarsResult<()>
where
    T: PolarsDataType,
    for<'a> T::Physical<'a>: Element,
{
    let column = column?;
    let mut values = ValuesHasher::continuing(mem::take(hasher));
    values.update(column.iter());
    *hasher = values.into_hasher();
    Ok(())
}

/// Digest `parts` of an array one after the other, each in C order.
fn of_parts<T: Element>(
    array: &ArrayViewD<'_, T>,
    parts: &[Vec<Slice>],
) -> ValuesDigest {
    let mut hasher = ValuesHasher::new();
    for part in parts {
        let values = array.slice_each_axis(|axis| {
            part.get(axis.axis.index())
                .copied()
                .unwrap_or_else(|| Slice::from(..))
        });
        hasher.update(&values);
    }
    hasher.finish()
}

/// Return where the elements of `tile` are in the source, whose first element
/// is at the beginning of its region.
///
/// A stacked source lacks the axis along which it is stacked.
fn within_source(
    tile: Tile,
    contribution: &Contribution<ArrayPart>,
) -> Vec<Slice> {
    let part = contribution.part();
    let is_stacked =
        part.shape().dimensions().len() < part.region().len();
    let collected = contribution.placement().range().axis();
    tile.into_iter()
        .zip(part.region())
        .filter(|(_, whole)| {
            !(is_stacked && whole.axis() == collected)
        })
        .map(|(range, whole)| {
            let start = whole.offset().get();
            Slice::from(
                position(range.start.saturating_sub(start))
                    ..position(range.end.saturating_sub(start)),
            )
        })
        .collect()
}

/// Convert a position in a loaded array. No array in memory has more
/// elements than this type can count, so the fallback is never used.
fn position(position: u64) -> isize {
    isize::try_from(position).unwrap_or(isize::MAX)
}

#[cfg(test)]
mod tests {
    use nonempty::nonempty;
    use polars::prelude::DataFrame;

    use super::*;
    use crate::output::test_support::noted;

    fn table(rows: &[(f64, Option<&str>)]) -> ValuesDigest {
        ValuesDigest::of_table(&noted(rows)).unwrap()
    }

    #[test]
    fn values_have_one_digest_however_they_arrive() {
        let mut parts = ValuesHasher::new();
        parts.update([1_u16, 2]);
        parts.update([3_u16]);

        assert_eq!(parts.finish(), ValuesDigest::of([1_u16, 2, 3]));
    }

    #[test]
    fn more_values_than_fit_into_the_buffer_all_count() {
        let count = u32::try_from(BUFFER).unwrap();
        let whole = ValuesDigest::of(0..count);

        assert_ne!(whole, ValuesDigest::of(1..count));
        assert_ne!(whole, ValuesDigest::of(0..count - 1));
    }

    #[test]
    fn texts_do_not_run_into_each_other() {
        assert_ne!(
            ValuesDigest::of(["ab", "c"]),
            ValuesDigest::of(["a", "bc"])
        );
        assert_ne!(
            ValuesDigest::of(["", "a"]),
            ValuesDigest::of(["a", ""])
        );
    }

    #[test]
    fn values_that_compare_equal_can_differ() {
        assert_ne!(
            ValuesDigest::of([0.0_f64]),
            ValuesDigest::of([-0.0_f64])
        );
    }

    #[test]
    fn repeated_cells_equal_the_values_at_their_positions() {
        assert_eq!(
            ValuesDigest::of_cells(&Cells::repeated(
                "a".to_owned(),
                2
            )),
            ValuesDigest::of(["a", "a"])
        );
    }

    #[test]
    fn every_change_of_a_table_changes_its_digest() {
        let rows = [(1.0, Some("a")), (2.0, None)];
        let changed = nonempty![
            [(1.0, None), (2.0, Some("a"))],
            [(1.0, Some("a")), (2.0, Some(""))],
            [(2.0, Some("a")), (1.0, None)],
            [(1.0, Some("a")), (-2.0, None)],
        ];

        for changed in changed {
            assert_ne!(table(&rows), table(&changed), "{changed:?}");
        }
        assert_ne!(table(&rows), table(&rows[..1]));
    }

    /// Without a marker for values, both would be a row of zero bytes.
    #[test]
    fn a_missing_value_and_an_empty_text_can_not_be_exchanged() {
        assert_ne!(
            table(&[(1.0, None), (1.0, Some(""))]),
            table(&[(1.0, Some("")), (1.0, None)])
        );
    }

    #[test]
    fn the_pieces_of_a_table_do_not_matter() {
        let first = noted(&[(1.0, Some("a"))]);
        let mut frame: DataFrame = first.frame().clone();
        frame
            .vstack_mut(noted(&[(2.0, None)]).frame())
            .unwrap();
        let pieces =
            LoadedTable::try_new(first.schema().clone(), frame)
                .unwrap();

        assert_eq!(
            ValuesDigest::of_table(&pieces).unwrap(),
            table(&[(1.0, Some("a")), (2.0, None)])
        );
    }
}
