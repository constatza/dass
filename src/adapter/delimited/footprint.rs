//! How much memory it takes to turn a text into a table.
//!
//! Batches are sized by this number, so it must never be too low. The values
//! alone are a poor measure: a file with one row and thousands of columns
//! needs far more for the columns themselves, and one long text exists
//! several times while it is read.

use dass_domain::count::{ByteCount, ElementCount};
use dass_domain::datatype::DataType;

use crate::payload::widen;

/// The size of the fixed parts: the buffers of the file and of the parser,
/// and the small values that exist once per file.
const BASE: u64 = 16 * 1024;

/// The memory that one column needs besides its values: its builder, its
/// entries in the schema and in the parsed record, and the finished column.
const PER_COLUMN: u64 = 1536;

/// How often the name of a column is in memory at the same time.
const NAME_COPIES: u64 = 6;

/// The size of the reference to one text in a Polars column.
const TEXT_VIEW: ByteCount = ByteCount::new(16);

/// The length of the longest text that is stored inside its reference.
const LONGEST_INLINE_TEXT: usize = 12;

/// The first block that Polars reserves for the longer texts of a column.
const FIRST_TEXT_BLOCK: u64 = 8 * 1024;

/// The size up to which each block is twice as large as the one before.
const LARGEST_TEXT_BLOCK: u64 = 16 * 1024 * 1024;

/// How much larger than all texts of a column their blocks can be, apart from
/// the first one. See [`text_blocks`].
const STORED_TEXT_FACTOR: u64 = 3;

/// How much larger than a record its copy can be. The parser doubles the
/// copy when it is too short, and the old one exists until that is done.
/// There is one copy, which is used for all records in turn.
const RECORD_COPY_FACTOR: u64 = 3;

/// The most memory per byte of a record for the list of its field ends.
///
/// Every field takes a byte, and its end takes eight. The parser doubles the
/// list when it is too short, like the copy of the record. In a valid file
/// there is one field per column, which [`PER_COLUMN`] contains. This is for
/// a record of delimiters only, which is read completely before anyone sees
/// that it has too many fields.
const FIELD_ENDS_FACTOR: u64 = 8 * RECORD_COPY_FACTOR;

/// One column of a table that is being built.
#[derive(Debug, Clone, Copy)]
pub(super) struct ColumnFootprint {
    /// The type of the values.
    pub(super) datatype: DataType,
    /// The length of the name in bytes.
    pub(super) name: usize,
    /// The bytes of all texts that are stored outside their references;
    /// zero for other types.
    pub(super) stored_text: usize,
}

/// Return the largest amount of memory that is in use while a text is loaded
/// as a table, or [`None`] when no `u64` can hold it.
///
/// - `text` is the length of the text, which stays in memory to the end.
/// - `longest_record` is the length of the longest record in it.
/// - `capacity` is the number of rows that the columns have room for.
pub(super) fn loading_size(
    text: usize,
    longest_record: usize,
    capacity: usize,
    columns: impl IntoIterator<Item = ColumnFootprint>,
) -> Option<ByteCount> {
    let record =
        widen(longest_record).checked_mul(RECORD_COPY_FACTOR)?;
    let fixed = [widen(text), record, BASE]
        .into_iter()
        .map(ByteCount::new);
    let capacity = ElementCount::new(widen(capacity));
    let columns = columns
        .into_iter()
        .map(|column| column_size(column, capacity))
        .collect::<Option<Vec<_>>>()?;
    ByteCount::checked_sum(fixed.chain(columns))
}

/// Return the most memory that loading any text of `text` bytes can take, or
/// [`None`] when no `u64` can hold it.
///
/// - `names` is the length of all column names together.
/// - `columns` has the types of the columns, each with how many there are.
///
/// Every value takes at least one byte of the text, the delimiter after it
/// included. All values together therefore take no more than if each byte
/// was a value of the widest type. The text may also break every rule, since
/// it takes memory until this is found.
pub(super) fn largest_loading_size(
    text: u64,
    names: u64,
    columns: impl IntoIterator<Item = (DataType, u64)>,
) -> Option<ByteCount> {
    let mut per_byte = 0;
    let mut fixed =
        BASE.checked_add(names.checked_mul(NAME_COPIES)?)?;
    for (datatype, count) in columns {
        let (width, text_copies, text_block) = match datatype.width()
        {
            Some(width) => (width, 0, 0),
            None => (TEXT_VIEW, STORED_TEXT_FACTOR, FIRST_TEXT_BLOCK),
        };
        // One more for the bit that tells whether there is a value.
        let value = width
            .get()
            .checked_add(text_copies)?
            .checked_add(1)?;
        per_byte = value.max(per_byte);
        let column = PER_COLUMN.checked_add(text_block)?;
        fixed = fixed.checked_add(
            column
                .checked_add(1)?
                .checked_mul(count)?,
        )?;
    }
    // The last value may have no delimiter after it.
    let values = text
        .checked_add(1)?
        .checked_mul(per_byte)?;
    let texts = text.checked_mul(
        RECORD_COPY_FACTOR
            .checked_add(FIELD_ENDS_FACTOR)?
            .checked_add(1)?,
    )?;
    values
        .checked_add(texts)?
        .checked_add(fixed)
        .map(ByteCount::new)
}

/// Return how many bytes `text` takes besides its reference.
pub(super) fn stored_length(text: &str) -> usize {
    if text.len() <= LONGEST_INLINE_TEXT {
        0
    } else {
        text.len()
    }
}

/// Return the memory for one column with room for `capacity` rows.
fn column_size(
    column: ColumnFootprint,
    capacity: ElementCount,
) -> Option<ByteCount> {
    let values = ByteCount::of_elements(
        capacity,
        column
            .datatype
            .width()
            .unwrap_or(TEXT_VIEW),
    )?;
    // One bit per row tells whether there is a value.
    let validity = capacity.get().div_ceil(8);
    let names = widen(column.name).checked_mul(NAME_COPIES)?;
    ByteCount::checked_sum([
        values,
        ByteCount::new(validity),
        ByteCount::new(names),
        ByteCount::new(PER_COLUMN),
        text_blocks(column)?,
    ])
}

/// Return the size of the blocks that hold the longer texts of a column.
///
/// Polars starts a new block when a text does not fit into the current one,
/// so the unused end of a block is shorter than the first text of the next.
/// All blocks but the last therefore take less than twice their texts. The
/// last one can be empty except for one text.
fn text_blocks(column: ColumnFootprint) -> Option<ByteCount> {
    if column.datatype != DataType::String {
        return Some(ByteCount::ZERO);
    }
    let stored = widen(column.stored_text);
    stored
        .checked_mul(2)?
        .checked_add(stored.min(LARGEST_TEXT_BLOCK))?
        .checked_add(FIRST_TEXT_BLOCK)
        .map(ByteCount::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(datatype: DataType, stored: usize) -> ColumnFootprint {
        ColumnFootprint {
            datatype,
            name: 1,
            stored_text: stored,
        }
    }

    fn size(
        longest_record: usize,
        capacity: usize,
        columns: &[ColumnFootprint],
    ) -> u64 {
        loading_size(100, longest_record, capacity, columns.to_vec())
            .unwrap()
            .get()
    }

    #[test]
    fn every_part_is_counted() {
        let column_base = NAME_COPIES + PER_COLUMN;

        assert_eq!(size(0, 0, &[]), 100 + BASE);
        assert_eq!(size(10, 0, &[]), 130 + BASE);
        assert_eq!(
            size(0, 9, &[column(DataType::F64, 0); 2]),
            100 + BASE + 2 * (72 + 2 + column_base)
        );
        assert_eq!(
            size(0, 9, &[column(DataType::String, 50)]),
            100 + BASE
                + 144
                + 2
                + column_base
                + 150
                + FIRST_TEXT_BLOCK
        );
    }

    #[test]
    fn the_last_text_block_has_a_largest_size() {
        let stored = 100 * 1024 * 1024;

        assert_eq!(
            text_blocks(column(DataType::String, stored)),
            Some(ByteCount::new(
                2 * widen(stored)
                    + LARGEST_TEXT_BLOCK
                    + FIRST_TEXT_BLOCK
            ))
        );
    }

    #[test]
    fn an_overflowing_size_is_noticed() {
        assert_eq!(
            loading_size(
                0,
                0,
                usize::MAX,
                [column(DataType::F64, 0)]
            ),
            None
        );
    }
}
