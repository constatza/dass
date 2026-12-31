//! Globs that mean the same on every platform and have no part without
//! effect.

mod reachable;

use globset::{ErrorKind, GlobBuilder, GlobSet};
use unicode_normalization::UnicodeNormalization;

use super::super::path_text::{BACKSLASH, MatchScope};
use super::StreamDiscoveryError;

pub use reachable::UnmatchableGlob;

/// Says what to do about a glob that the library cannot compile.
const TOO_LARGE: &str =
    "it is too large; split it into several globs";

/// One glob and the part of a path it describes.
#[derive(Debug, Clone)]
pub(super) struct PathGlob {
    scope: MatchScope,
    // A set of one glob. The library compiles a single matcher only by a
    // function that panics when the glob is too large.
    matcher: GlobSet,
}

impl PathGlob {
    /// Compile `glob`.
    ///
    /// # Errors
    ///
    /// Returns [`StreamDiscoveryError::GlobBackslash`],
    /// [`StreamDiscoveryError::UnmatchableGlob`] or
    /// [`StreamDiscoveryError::InvalidGlob`]. Each contains the glob.
    pub(super) fn try_new(
        glob: &str,
    ) -> Result<Self, StreamDiscoveryError> {
        if glob.contains(BACKSLASH) {
            return Err(StreamDiscoveryError::GlobBackslash {
                glob: glob.to_owned(),
            });
        }
        let invalid = |cause| StreamDiscoveryError::InvalidGlob {
            glob: glob.to_owned(),
            cause,
        };
        let composed: String = glob.nfc().collect();
        // The defaults would let `*` cross directories and would drop an
        // empty alternative, so that `*{,_raw}.csv` missed `a.csv`.
        let parsed = GlobBuilder::new(&composed)
            .literal_separator(true)
            .empty_alternates(true)
            .build()
            .map_err(|error| invalid(error.kind().clone()))?;
        reachable::require_matchable(&composed).map_err(|cause| {
            StreamDiscoveryError::UnmatchableGlob {
                glob: glob.to_owned(),
                cause,
            }
        })?;
        // The syntax is valid at this point, so only the size limit of the
        // library is left as a reason. Its own message does not say so.
        let matcher = GlobSet::new([parsed]).map_err(|_| {
            invalid(ErrorKind::Regex(TOO_LARGE.to_owned()))
        })?;
        Ok(Self {
            scope: MatchScope::of(glob),
            matcher,
        })
    }

    /// Return whether the glob matches `path`, in the form of
    /// [`PathText`](super::PathText).
    pub(super) fn matches(&self, path: &str) -> bool {
        self.matcher
            .is_match(self.scope.select(path))
    }
}
