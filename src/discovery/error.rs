//! Failure type for a whole discovery.

use std::fmt;

use dass_domain::diagnostic::{Diagnostic, DiagnosticCause};
use nonempty::NonEmpty;

use super::walker::WalkError;

/// Why the sources of a collection are not known.
#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    /// The source roots could not be searched completely.
    #[error("{}", Listed(.0))]
    Walk(NonEmpty<Diagnostic<WalkError>>),
    /// The files found do not make up a consistent list of sources.
    #[error("{}", Listed(.0))]
    Manifest(NonEmpty<Diagnostic>),
}

/// Diagnostics with an empty line between them.
struct Listed<'a, C>(&'a NonEmpty<Diagnostic<C>>);

impl<C: DiagnosticCause> fmt::Display for Listed<'_, C> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.head.fmt(formatter)?;
        self.0
            .tail
            .iter()
            .try_for_each(|finding| {
                write!(formatter, "\n\n{finding}")
            })
    }
}
