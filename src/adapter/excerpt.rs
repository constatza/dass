//! Shortened quotations from files.

use std::fmt;

/// The beginning of a text from a file, short enough for a message.
///
/// With a wrong delimiter or a lost quote, one field can be as long as the
/// whole file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Excerpt {
    text: String,
    is_complete: bool,
}

impl Excerpt {
    /// The largest number of characters that is kept.
    const LENGTH: usize = 40;

    /// Take the beginning of `text`.
    #[must_use]
    pub fn new(text: &str) -> Self {
        let kept: String = text
            .chars()
            .take(Self::LENGTH)
            .collect();
        Self {
            is_complete: kept.len() == text.len(),
            text: kept,
        }
    }

    /// Return the kept text without quotes or marks.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Return the text without quotes, and with three dots after it when
    /// something was left out. Programs compare it with another value.
    pub(super) fn unquoted(&self) -> String {
        let mark = if self.is_complete { "" } else { "..." };
        format!("{}{mark}", self.text)
    }

    /// Return whether nothing was left out.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.is_complete
    }
}

/// Write the text in quotes with control characters made visible, and three
/// dots after it when something was left out.
impl fmt::Display for Excerpt {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:?}", self.text)?;
        if self.is_complete {
            Ok(())
        } else {
            formatter.write_str("...")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_long_texts_are_shortened() {
        let short = "\u{e9}".repeat(Excerpt::LENGTH);
        let long = format!("{short}x");

        assert_eq!(
            Excerpt::new(&short).to_string(),
            format!("{short:?}")
        );
        assert_eq!(
            Excerpt::new(&long).to_string(),
            format!("{short:?}...")
        );
        assert_eq!(Excerpt::new(&long).as_str(), short);
        assert!(!Excerpt::new(&long).is_complete());
        assert!(Excerpt::new(&short).is_complete());
        assert_eq!(Excerpt::new("a\tb").to_string(), r#""a\tb""#);
    }
}
