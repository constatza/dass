//! Showing warnings and errors in the format the user asked for.

use std::io::Write;

use clap::ValueEnum;
use dass::document::{Finding, Level};

/// The form of results, warnings and errors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum Format {
    /// Sentences for people
    #[default]
    Text,
    /// JSON for programs: one document as the result, and one line for each
    /// warning or error
    Json,
}

/// How much is said beside the result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verbosity {
    /// Only errors.
    Quiet,
    /// Errors and warnings.
    Normal,
    /// Also the steps of the run, with numbers.
    Steps,
    /// Also every file.
    Files,
}

/// Writes each finding as soon as it is known.
#[derive(Debug)]
pub(super) struct Reporter<'w, W> {
    diagnostics: &'w mut W,
    format: Format,
    verbosity: Verbosity,
    collection: Option<String>,
}

impl<'w, W: Write> Reporter<'w, W> {
    pub(super) fn new(
        diagnostics: &'w mut W,
        format: Format,
        verbosity: Verbosity,
    ) -> Self {
        Self {
            diagnostics,
            format,
            verbosity,
            collection: None,
        }
    }

    /// Name the collection in all findings from now on.
    pub(super) fn name_collection(&mut self, name: String) {
        self.collection = Some(name);
    }

    pub(super) fn report(&mut self, finding: Finding) {
        if self.verbosity == Verbosity::Quiet
            && finding.severity == Level::Warning
        {
            return;
        }
        let finding = Finding {
            collection: self.collection.clone(),
            ..finding
        };
        // There is no other place to report that this one cannot be written.
        self.diagnostics
            .write_all(render(&finding, self.format).as_bytes())
            .ok();
    }
}

/// Write a finding as text with an empty line behind it, or as one line of
/// JSON.
fn render(finding: &Finding, format: Format) -> String {
    let text = || format!("{finding}\n\n");
    match format {
        Format::Text => text(),
        // A finding consists of texts and numbers, for which JSON always has
        // a form. The text is better than silence if this ever changes.
        Format::Json => finding
            .to_json()
            .map_or_else(|_| text(), |json| json + "\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(format: Format, verbosity: Verbosity) -> String {
        let mut diagnostics = Vec::new();
        let mut reporter =
            Reporter::new(&mut diagnostics, format, verbosity);
        reporter.report(Finding::new(Level::Warning, "w", "w"));
        reporter.name_collection("c".to_owned());
        for code in ["b", "a"] {
            reporter.report(Finding {
                note: Some("n".to_owned()),
                ..Finding::new(Level::Error, code, "two\nlines")
            });
        }
        String::from_utf8(diagnostics).unwrap()
    }

    #[test]
    fn both_formats_show_the_same_findings_in_the_same_order() {
        assert_eq!(
            written(Format::Text, Verbosity::Quiet),
            "error[b]: two\nlines\n\nnote: n\n\n\
             error[a]: two\nlines\n\nnote: n\n\n"
        );
        let json = written(Format::Json, Verbosity::Quiet);
        let codes: Vec<_> = json
            .lines()
            .map(|line| {
                let finding: Finding =
                    serde_json::from_str(line).unwrap();
                assert_eq!(finding.collection.as_deref(), Some("c"));
                assert_eq!(finding.message, "two\nlines");
                assert_eq!(finding.note.as_deref(), Some("n"));
                finding.code
            })
            .collect();
        assert_eq!(codes, ["b", "a"]);
        assert!(
            written(Format::Text, Verbosity::Normal)
                .starts_with("warning[w]: w\n\n")
        );
    }
}
