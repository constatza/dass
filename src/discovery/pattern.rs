//! Tag patterns: where the tags are in the path of a file.
//!
//! A pattern such as `run_{run}/u{sample}.npy` consists of literal text and
//! fields. A field only marks the place of a tag; how the tag is spelled
//! comes from the schema of the stream. Before any path is matched, a pattern
//! must be proved to split every path in at most one way. The regular
//! expression that then does the matching never has to choose between two
//! readings, so its preference for long or short captures cannot influence
//! which files belong together.

mod boundary;
mod error;
mod token;

use dass_domain::schema::{TagSchema, TagSpec};
use dass_domain::tags::TagName;
use regex::Regex;

use super::path_text::MatchScope;
use boundary::prove_unique;
use token::{Token, Tokens};

pub use error::{AmbiguousBoundary, PatternError};

/// A pattern that is proved to read every path in at most one way.
#[derive(Debug, Clone)]
pub(super) struct CompiledPattern {
    text: String,
    scope: MatchScope,
    matcher: Regex,
    fields: Vec<TagName>,
}

impl CompiledPattern {
    /// Compile `text` for the tags declared in `schema`.
    ///
    /// # Errors
    ///
    /// Returns a [`PatternError`] when the text is malformed, its fields are
    /// not exactly the declared tags, or a path could be split in more than
    /// one way.
    pub(super) fn try_new(
        text: &str,
        schema: &TagSchema,
    ) -> Result<Self, PatternError> {
        let tokens = Tokens::try_new(text, schema)?;
        prove_unique(&tokens)?;
        let expression: String =
            tokens.iter().map(expression).collect();
        let matcher = Regex::new(&format!(r"\A{expression}\z"))
            .map_err(|cause| PatternError::TooComplex { cause })?;
        let fields = tokens
            .iter()
            .filter_map(|token| match token {
                Token::Field { name, .. } => Some(name.clone()),
                Token::Literal(_) => None,
            })
            .collect();
        Ok(Self {
            text: text.to_owned(),
            scope: MatchScope::of(text),
            matcher,
            fields,
        })
    }

    /// Return the pattern as it was configured.
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// Read the raw text of every tag from `path`.
    ///
    /// `path` is relative to its root, in NFC and separated by `/`. Returns
    /// [`None`] unless the pattern describes all of it, or all of the file
    /// name if the pattern has no `/`.
    pub(super) fn captures(
        &self,
        path: &str,
    ) -> Option<Vec<(TagName, String)>> {
        let captures = self
            .matcher
            .captures(self.scope.select(path))?;
        // The first group is the whole match, the others are the fields.
        let texts = captures.iter().skip(1).flatten();
        Some(
            self.fields
                .iter()
                .cloned()
                .zip(texts.map(|text| text.as_str().to_owned()))
                .collect(),
        )
    }
}

/// Return the expression for one token, with one group per field.
fn expression(token: &Token) -> String {
    match token {
        Token::Literal(text) => regex::escape(text),
        Token::Field { spec, .. } => format!("({})", spelling(spec)),
    }
}

/// Return an expression for every spelling that `spec` accepts.
///
/// It uses `[0-9]`, since `\d` would also accept digits that normalization
/// refuses. For a decimal with a fixed digit count it also accepts several
/// decimal points, which would take an expression of quadratic length to
/// exclude. Normalization refuses those. The boundaries stay unique, because
/// the proof only uses the digit count and the characters at both ends.
fn spelling(spec: &TagSpec) -> String {
    match spec {
        TagSpec::Unsigned { digits: None } => "[0-9]+".to_owned(),
        TagSpec::Unsigned {
            digits: Some(digits),
        } => format!("[0-9]{{{digits}}}"),
        TagSpec::Signed { digits: None } => "-?[0-9]+".to_owned(),
        TagSpec::Signed {
            digits: Some(digits),
        } => format!("-?[0-9]{{{digits}}}"),
        TagSpec::Decimal { digits: None } => {
            r"[+-]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)".to_owned()
        }
        TagSpec::Decimal {
            digits: Some(digits),
        } => format!(r"[+-]?\.?(?:[0-9]\.?){{{digits}}}"),
        TagSpec::String => "[^/]+".to_owned(),
    }
}

#[cfg(test)]
mod tests;
