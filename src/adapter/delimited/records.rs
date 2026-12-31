//! The records of a delimited text, with nothing skipped silently.
//!
//! The `csv` parser accepts every input and repairs it: it drops blank
//! lines, ends a record at a lone carriage return, closes an open quote at
//! the end of the file and joins text that follows a closing quote. Each of
//! these can shift or change data without a trace. [`Records`] therefore
//! compares every parsed record with the text it came from. It does not
//! parse on its own: it only checks that the text is one of the ways to
//! write exactly these fields.

use csv::{Reader, ReaderBuilder, StringRecord};

use super::error::DelimitedError;
use super::spec::{CommentPrefix, DelimitedSpec, QUOTE};

/// The mark that some programs write at the start of UTF-8 files.
const BYTE_ORDER_MARK: char = '\u{feff}';

/// Reads one record after the other and knows the line of each.
#[derive(Debug)]
pub(super) struct Records<'t> {
    reader: Reader<&'t [u8]>,
    delimiter: char,
    comment: Option<char>,
    text: &'t str,
    /// The number of bytes before the next record or comment.
    offset: usize,
    /// The line at `offset`, counted from one.
    line: u64,
    /// The length of the longest record so far.
    longest: usize,
}

impl<'t> Records<'t> {
    /// Read `text` as `spec` declares it.
    pub(super) fn new(text: &'t str, spec: &DelimitedSpec) -> Self {
        let delimiter = spec.delimiter().byte();
        let comment = spec.comment().map(CommentPrefix::byte);
        let mut reader = ReaderBuilder::new()
            // The number of fields is checked with a better message.
            .flexible(true)
            .delimiter(delimiter)
            .comment(comment)
            .from_reader(text.as_bytes());
        // The header is a record like any other for the parser. Without this
        // it would keep two copies of the first record to the end, also when
        // it is told that there is no header. That record can be the whole
        // file, and the estimated size of a file does not contain them.
        reader.set_headers(StringRecord::new());
        Self {
            reader,
            delimiter: char::from(delimiter),
            comment: comment.map(char::from),
            text,
            offset: 0,
            line: 1,
            longest: 0,
        }
    }

    /// Read the next record into `record` and return its first line, or
    /// [`None`] at the end of the text.
    ///
    /// # Errors
    ///
    /// Returns a [`DelimitedError`] about the structure of the text: a blank
    /// line, a lone carriage return, or quotes that are not closed.
    pub(super) fn read(
        &mut self,
        record: &mut StringRecord,
    ) -> Result<Option<u64>, DelimitedError> {
        self.skip_comments()?;
        if self.rest().is_empty() {
            return Ok(None);
        }
        let line = self.line;
        self.reader
            .read_record(record)
            .map_err(|error| DelimitedError::Parser {
                line,
                reason: error.to_string(),
            })?;

        let raw = self.consume(self.parsed_length());
        self.longest = self.longest.max(raw.len());
        if let Err(index) =
            check_spelling(raw, record, self.delimiter)
        {
            return Err(DelimitedError::Quoting {
                line,
                position: index.saturating_add(1),
            });
        }
        // The parser leaves the second half of a CRLF for the next call.
        if raw.ends_with('\r') {
            if !self.rest().starts_with('\n') {
                return Err(DelimitedError::LoneCarriageReturn {
                    line: self.line,
                });
            }
            self.consume(1);
        }
        Ok(Some(line))
    }

    /// Return the length in bytes of the longest record that was read.
    pub(super) fn longest(&self) -> usize {
        self.longest
    }

    /// Return the text that was not consumed yet.
    fn rest(&self) -> &'t str {
        self.text
            .get(self.offset..)
            .unwrap_or_default()
    }

    /// Return how many bytes the parser has read beyond the offset.
    fn parsed_length(&self) -> usize {
        // A text in memory is never longer than `usize::MAX`.
        usize::try_from(self.reader.position().byte())
            .unwrap_or(usize::MAX)
            .saturating_sub(self.offset)
    }

    /// Move on by `length` bytes and return them.
    fn consume(&mut self, length: usize) -> &'t str {
        let consumed = self
            .rest()
            .get(..length)
            .unwrap_or_default();
        let ends = consumed.matches('\n').count();
        self.line = self
            .line
            .saturating_add(u64::try_from(ends).unwrap_or(u64::MAX));
        self.offset = self
            .offset
            .saturating_add(consumed.len());
        consumed
    }

    /// Move to the start of the next record.
    ///
    /// The parser skips comments too, but does not tell how many, so the
    /// line of the record would be unknown.
    fn skip_comments(&mut self) -> Result<(), DelimitedError> {
        while self
            .comment
            .is_some_and(|prefix| self.rest().starts_with(prefix))
        {
            let length = self
                .rest()
                .split_inclusive('\n')
                .next()
                .map_or(0, str::len);
            self.consume(length);
        }
        if self.rest().starts_with(['\n', '\r']) {
            Err(DelimitedError::BlankLine { line: self.line })
        } else {
            Ok(())
        }
    }
}

/// Decode the content of a file, without its byte-order mark.
///
/// # Errors
///
/// Returns [`DelimitedError::NotUtf8`] with the line of the first byte that
/// is no text, and [`DelimitedError::RepeatedByteOrderMark`] when a second
/// mark follows the first.
pub(super) fn decode(bytes: &[u8]) -> Result<&str, DelimitedError> {
    let text = str::from_utf8(bytes).map_err(|error| {
        let valid = bytes
            .get(..error.valid_up_to())
            .unwrap_or_default();
        let line = valid
            .split(|byte| *byte == b'\n')
            .count();
        DelimitedError::NotUtf8 {
            line: u64::try_from(line).unwrap_or(u64::MAX),
        }
    })?;
    match text.strip_prefix(BYTE_ORDER_MARK) {
        Some(text) if text.starts_with(BYTE_ORDER_MARK) => {
            Err(DelimitedError::RepeatedByteOrderMark)
        }
        Some(text) => Ok(text),
        None => Ok(text),
    }
}

/// Require that `raw` consists of the fields of `record`, each written
/// plainly or in quotes, with delimiters between them and at most one line
/// end after them.
///
/// # Errors
///
/// Returns the index of the first field that is written in another way.
fn check_spelling(
    raw: &str,
    record: &StringRecord,
    delimiter: char,
) -> Result<(), usize> {
    let last = record.len().saturating_sub(1);
    let mut rest = raw;
    for (index, field) in record.iter().enumerate() {
        let after = strip_field(rest, field).ok_or(index)?;
        rest = if index == last {
            after
        } else {
            after
                .strip_prefix(delimiter)
                .ok_or(index)?
        };
    }
    if matches!(rest, "" | "\n" | "\r" | "\r\n") {
        Ok(())
    } else {
        Err(last)
    }
}

/// Return what follows `field` at the start of `raw`, or [`None`] when `raw`
/// does not start with a complete spelling of it.
fn strip_field<'t>(raw: &'t str, field: &str) -> Option<&'t str> {
    let Some(quoted) = raw.strip_prefix(QUOTE) else {
        return raw.strip_prefix(field);
    };
    let mut parts = field.split(QUOTE);
    let first = parts.next().unwrap_or_default();
    parts
        .try_fold(quoted.strip_prefix(first)?, |rest, part| {
            // A quote inside the field is written twice.
            rest.strip_prefix(QUOTE)?
                .strip_prefix(QUOTE)?
                .strip_prefix(part)
        })?
        .strip_prefix(QUOTE)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use dass_domain::datatype::DataType;
    use dass_domain::payload::Nullability;
    use proptest::prelude::*;

    use super::super::spec::{
        DelimitedOptions, Delimiter, FileColumns, Selection,
    };
    use super::*;

    /// Read all records of a text with comma and `#`, with their lines.
    fn records(
        text: &str,
    ) -> Result<Vec<(u64, Vec<String>)>, DelimitedError> {
        let spec = DelimitedSpec::try_new(DelimitedOptions {
            delimiter: Delimiter::COMMA,
            comment: Some(CommentPrefix::try_new('#').unwrap()),
            columns: FileColumns::Uniform {
                datatype: DataType::String,
                nullability: Nullability::Nullable,
            },
            selection: Selection::All,
            null_tokens: BTreeSet::new(),
        })
        .unwrap();
        let mut records = Records::new(text, &spec);
        let mut record = StringRecord::new();
        let mut found = Vec::new();
        while let Some(line) = records.read(&mut record)? {
            let fields = record
                .iter()
                .map(str::to_owned)
                .collect();
            found.push((line, fields));
        }
        Ok(found)
    }

    fn owned(expected: &[(u64, &[&str])]) -> Vec<(u64, Vec<String>)> {
        expected
            .iter()
            .map(|(line, fields)| {
                let fields = fields
                    .iter()
                    .map(|&field| field.to_owned());
                (*line, fields.collect())
            })
            .collect()
    }

    #[test]
    fn line_ends_and_a_missing_last_one_are_equivalent() {
        let expected = owned(&[(1, &["a", "b"]), (2, &["1", "2"])]);

        for text in
            ["a,b\n1,2\n", "a,b\r\n1,2\r\n", "a,b\n1,2", "a,b\r\n1,2"]
        {
            assert_eq!(records(text).unwrap(), expected, "{text:?}");
        }
    }

    #[test]
    fn physical_lines_are_counted_across_comments_and_quotes() {
        for end in ["\n", "\r\n"] {
            let text = [
                "# one",
                "a,b",
                "# \"",
                "\"x",
                "#y\",\"\"",
                "3,4#",
                "#",
            ]
            .join(end);

            assert_eq!(
                records(&text).unwrap(),
                owned(&[
                    (2, &["a", "b"]),
                    (4, &[&format!("x{end}#y"), ""]),
                    (6, &["3", "4#"]),
                ]),
                "{text:?}"
            );
        }
    }

    #[test]
    fn quotes_protect_every_special_character() {
        assert_eq!(
            records(
                "\"a,b\",\"say \"\"hi\"\"\",5\"\n\"\"\"\",\"\r\","
            )
            .unwrap(),
            owned(&[
                (1, &["a,b", "say \"hi\"", "5\""]),
                (2, &["\"", "\r", ""]),
            ])
        );
    }

    #[test]
    fn blank_lines_are_reported_wherever_they_are() {
        for (text, line) in [
            ("\na\n", 1),
            ("a\n\nb\n", 2),
            ("a\r\n\r\nb\r\n", 2),
            ("a\n#\n\nb\n", 3),
            ("a\nb\n\n", 3),
        ] {
            assert_eq!(
                records(text),
                Err(DelimitedError::BlankLine { line }),
                "{text:?}"
            );
        }
    }

    #[test]
    fn whitespace_is_data() {
        assert_eq!(
            records("a\n  \n b ,\t\n").unwrap(),
            owned(&[(1, &["a"]), (2, &["  "]), (3, &[" b ", "\t"]),])
        );
    }

    #[test]
    fn a_lone_carriage_return_does_not_end_a_record() {
        for (text, line) in
            [("a\n1\r2\n", 2), ("a\r", 1), ("a\rb", 1)]
        {
            assert_eq!(
                records(text),
                Err(DelimitedError::LoneCarriageReturn { line }),
                "{text:?}"
            );
        }
    }

    #[test]
    fn quotes_must_enclose_the_whole_field() {
        for (text, line, position) in [
            ("a,b\n1,\"open\n2,x\n", 2, 2),
            ("\"a\"b,c\n", 1, 1),
            ("a,\"b\" \n", 1, 2),
            ("\"", 1, 1),
            ("\"a\"\"", 1, 1),
        ] {
            assert_eq!(
                records(text),
                Err(DelimitedError::Quoting { line, position }),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_record_must_account_for_all_of_its_text() {
        let record = StringRecord::from(vec!["a", "b"]);
        let check = |raw| check_spelling(raw, &record, ',');

        assert_eq!(check("a,\"b\"\r"), Ok(()));
        assert_eq!(check("a,b\nc"), Err(1));
        assert_eq!(check("a;b"), Err(0));
        assert_eq!(check("a"), Err(0));
    }

    #[test]
    fn only_a_leading_byte_order_mark_is_dropped() {
        assert_eq!(decode(b"\xef\xbb\xbfa"), Ok("a"));
        assert_eq!(decode("a\u{feff}".as_bytes()), Ok("a\u{feff}"));
        assert_eq!(
            decode("\u{feff}\u{feff}a".as_bytes()),
            Err(DelimitedError::RepeatedByteOrderMark)
        );
    }

    #[test]
    fn bytes_that_are_no_text_are_reported_with_their_line() {
        assert_eq!(
            decode(b"a\nb\n\xff"),
            Err(DelimitedError::NotUtf8 { line: 3 })
        );
    }

    /// Write records with the reference writer of the `csv` crate.
    fn written(records: &[Vec<String>]) -> String {
        let mut writer = csv::WriterBuilder::new()
            .flexible(true)
            .comment(Some(b'#'))
            .from_writer(Vec::new());
        for record in records {
            writer.write_record(record).unwrap();
        }
        String::from_utf8(writer.into_inner().unwrap()).unwrap()
    }

    /// Return how many lines a record with these fields spans.
    fn height(fields: &[String]) -> u64 {
        let ends = fields
            .iter()
            .flat_map(|field| field.matches('\n'))
            .count();
        u64::try_from(ends)
            .unwrap()
            .strict_add(1)
    }

    proptest! {
        #[test]
        fn written_records_are_read_back(
            expected in prop::collection::vec(
                prop::collection::vec("[a#,\"\r\n \u{e9}]{0,4}", 1..4),
                0..5,
            )
        ) {
            let text = written(&expected);
            let mut line = 1;
            let mut with_lines = Vec::new();
            for fields in expected {
                let height = height(&fields);
                with_lines.push((line, fields));
                line = height.strict_add(line);
            }

            prop_assert_eq!(records(&text), Ok(with_lines), "{:?}", text);
        }

        /// Whatever is accepted means the same when it is written again,
        /// and no line of it is left out.
        #[test]
        fn accepted_text_has_one_meaning(
            text in "([a,\"#]|\r?\n|\r){0,12}"
        ) {
            if let Ok(found) = records(&text) {
                let fields: Vec<_> =
                    found.iter().map(|(_, fields)| fields.clone()).collect();
                let again = records(&written(&fields)).unwrap();
                let again: Vec<_> =
                    again.into_iter().map(|(_, fields)| fields).collect();
                prop_assert_eq!(&fields, &again);

                let used: u64 =
                    fields.iter().map(|fields| height(fields)).sum();
                let lines = u64::try_from(
                    text.split_inclusive('\n').count()
                )
                .unwrap();
                prop_assert!(used <= lines);
                if !text.contains('#') {
                    prop_assert_eq!(used, lines);
                }
            }
        }
    }
}
