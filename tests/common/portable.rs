//! Texts with paths, the same on every system.

use std::fmt;
use std::path::MAIN_SEPARATOR;

/// Render `text` with `/` between the parts of its paths.
///
/// The program shows paths as the system writes them, so on Windows they
/// have a backslash where the tests expect a slash. A path in quotes has two
/// of them there. This is not for JSON, where a backslash can also belong to
/// another character.
pub(crate) fn portable(text: impl fmt::Display) -> String {
    let quoted = MAIN_SEPARATOR
        .escape_default()
        .to_string();
    text.to_string()
        .replace(&quoted, "/")
        .replace(MAIN_SEPARATOR, "/")
}
