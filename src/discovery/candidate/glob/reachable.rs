//! Whether every alternative of a glob can match the path of a file.
//!
//! The glob library accepts `archive/` or `./*.csv`, which never match a
//! path below a root. Such a glob has no effect, and nothing would tell the
//! user.
//!
//! The check follows all alternatives in braces at the same time. For each it
//! only remembers what was written since the last `/`, so its cost does not
//! grow with the number of combinations.

use std::collections::BTreeSet;
use std::mem;

use super::super::super::path_text::SEPARATOR;

/// Why a glob, or an alternative in it, matches no file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum UnmatchableGlob {
    /// There is nothing to compare a path with.
    #[error("it is empty")]
    Empty,
    /// Only an absolute path begins with `/`.
    #[error(
        "it begins with \"/\", but paths are relative to their source root"
    )]
    LeadingSeparator,
    /// Only a directory could be written with a `/` at the end.
    #[error(
        "it ends with \"/\"; add \"**\" to select all files below the directory, as in \"archive/**\""
    )]
    TrailingSeparator,
    /// There is no name between two separators.
    #[error("it has no name between \"/\" and \"/\"")]
    EmptyComponent,
    /// The paths of files contain only names.
    #[error(
        "it contains the directory {component:?}, but paths are relative to their source root and consist of names only"
    )]
    RelativeComponent {
        /// Either `.` or `..`.
        component: &'static str,
    },
    /// The glob library compares single bytes with the content of brackets,
    /// and every other character has several.
    #[error(
        "brackets stand for one ASCII character and cannot contain {character:?}; write alternatives in braces, as in \"{{\u{e4},\u{f6}}}\""
    )]
    NonAsciiClass {
        /// The first such character.
        character: char,
    },
}

/// What one alternative contains since its last separator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Component {
    /// Nothing, and there was no separator yet.
    Start,
    /// Nothing after a separator.
    Empty,
    /// Exactly `.`.
    Dot,
    /// Exactly `..`.
    DotDot,
    /// Something that can match the name of a file or directory.
    Name,
}

/// The different states of all alternatives up to some character.
type Alternatives = BTreeSet<Component>;

/// A group in braces that is not closed yet.
struct Group {
    /// The states in front of the group, from which each member starts.
    before: Alternatives,
    /// The states after the members that are complete.
    after: Alternatives,
}

impl Component {
    /// Add a dot.
    fn with_dot(self) -> Self {
        match self {
            Self::Start | Self::Empty => Self::Dot,
            Self::Dot => Self::DotDot,
            Self::DotDot | Self::Name => Self::Name,
        }
    }

    /// Require a name in front of a separator.
    fn before_separator(self) -> Result<(), UnmatchableGlob> {
        match self {
            Self::Start => Err(UnmatchableGlob::LeadingSeparator),
            Self::Empty => Err(UnmatchableGlob::EmptyComponent),
            Self::Dot | Self::DotDot | Self::Name => {
                self.require_no_dots()
            }
        }
    }

    /// Require a name at the end of the glob.
    fn at_end(self) -> Result<(), UnmatchableGlob> {
        match self {
            Self::Start => Err(UnmatchableGlob::Empty),
            Self::Empty => Err(UnmatchableGlob::TrailingSeparator),
            Self::Dot | Self::DotDot | Self::Name => {
                self.require_no_dots()
            }
        }
    }

    fn require_no_dots(self) -> Result<(), UnmatchableGlob> {
        let component = match self {
            Self::Dot => ".",
            Self::DotDot => "..",
            Self::Start | Self::Empty | Self::Name => return Ok(()),
        };
        Err(UnmatchableGlob::RelativeComponent { component })
    }
}

/// Require that every alternative of `glob` can match the path of a file.
///
/// `glob` must be accepted by the glob library, so its brackets and braces
/// are balanced, and contain no backslash.
///
/// # Errors
///
/// Returns the first [`UnmatchableGlob`] found from left to right.
pub(super) fn require_matchable(
    glob: &str,
) -> Result<(), UnmatchableGlob> {
    let mut current = Alternatives::from([Component::Start]);
    let mut groups: Vec<Group> = Vec::new();
    let mut rest = glob.chars();
    while let Some(character) = rest.next() {
        match (character, groups.last_mut()) {
            (SEPARATOR, _) => {
                current
                    .iter()
                    .try_for_each(|state| state.before_separator())?;
                current = Alternatives::from([Component::Empty]);
            }
            ('.', _) => {
                current = current
                    .into_iter()
                    .map(Component::with_dot)
                    .collect();
            }
            ('{', _) => groups.push(Group {
                before: current.clone(),
                after: Alternatives::new(),
            }),
            (',', Some(group)) => {
                let member =
                    mem::replace(&mut current, group.before.clone());
                group.after.extend(member);
            }
            ('}', Some(_)) => {
                if let Some(group) = groups.pop() {
                    current.extend(group.after);
                }
            }
            ('[', _) => {
                rest = after_class(rest.as_str())?.chars();
                current = Alternatives::from([Component::Name]);
            }
            // Wildcards belong here too. They could match nothing, but a
            // path has no empty parts for them.
            _ => current = Alternatives::from([Component::Name]),
        }
    }
    current
        .iter()
        .try_for_each(|state| state.at_end())
}

/// Return what follows a class, given the text after its opening bracket.
///
/// This has to agree with the glob library on where a class ends: a `]` in
/// front of all other members is one of them, and so is a `]` that closes a
/// named class such as `[:digit:]`.
fn after_class(text: &str) -> Result<&str, UnmatchableGlob> {
    let members = text
        .strip_prefix(['!', '^'])
        .unwrap_or(text);
    let mut rest = members
        .strip_prefix(']')
        .unwrap_or(members)
        .chars();
    while let Some(character) = rest.next() {
        match character {
            ']' => break,
            '[' => {
                if let Some(after) = after_named_class(rest.as_str())
                {
                    rest = after.chars();
                }
            }
            _ if character.is_ascii() => {}
            _ => {
                return Err(UnmatchableGlob::NonAsciiClass {
                    character,
                });
            }
        }
    }
    Ok(rest.as_str())
}

/// Return what follows a named class such as `[:digit:]`, given the text
/// after its opening bracket.
fn after_named_class(text: &str) -> Option<&str> {
    text.strip_prefix(':')?
        .trim_start_matches(|letter: char| {
            letter.is_ascii_lowercase()
        })
        .strip_prefix(":]")
}

#[cfg(test)]
mod tests;
