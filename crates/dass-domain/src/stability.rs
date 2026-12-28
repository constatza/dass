//! Detecting that a source changed between planning and reading.
//!
//! The plan was checked against the files as they were. If one is replaced
//! afterwards, its planned shape and place may be wrong, or the output may
//! silently mix two versions of the data. The plan therefore keeps a
//! [`Fingerprint`] of each source as plain data. Taking a fingerprint reads
//! the file system and is the caller's job; which one to take and what a
//! difference means is decided here.

mod error;

use std::fmt;

use super::count::ByteCount;

pub use error::StabilityError;

/// How thoroughly sources are checked for changes, for a whole plan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StabilityPolicy {
    /// Changes are not detected.
    Unchecked,
    /// Compare size and modification time, which costs almost nothing but
    /// misses a change that keeps both.
    #[default]
    Metadata,
    /// Compare the complete content, which reads each file once more.
    ContentHash,
}

/// The moment a file was last modified, in nanoseconds since the start of
/// 1970 in UTC. Earlier moments are negative.
///
/// A plain number, because the domain only compares it for equality and
/// never asks a clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModificationTime(i128);

/// A 256-bit digest of a file's complete content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentDigest([u8; 32]);

/// The state of one source file, as far as the policy asks for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fingerprint {
    /// Nothing is known, so no change can be detected.
    Unchecked,
    /// What the file system says about the file.
    Metadata {
        /// The size of the file on disk.
        length: ByteCount,
        /// When the file was last modified.
        modified: ModificationTime,
    },
    /// What the file contains.
    ContentHash {
        /// The number of bytes that were hashed.
        length: ByteCount,
        /// The digest of those bytes.
        digest: ContentDigest,
    },
}

impl ModificationTime {
    /// Wrap a number of nanoseconds since the start of 1970 in UTC.
    #[must_use]
    pub const fn from_unix_nanoseconds(nanoseconds: i128) -> Self {
        Self(nanoseconds)
    }

    /// Return the nanoseconds since the start of 1970 in UTC.
    #[must_use]
    pub const fn unix_nanoseconds(self) -> i128 {
        self.0
    }
}

impl ContentDigest {
    /// Wrap the bytes of a digest.
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Return the bytes of the digest.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl Fingerprint {
    /// Return the policy this fingerprint serves.
    #[must_use]
    pub fn policy(&self) -> StabilityPolicy {
        match self {
            Self::Unchecked => StabilityPolicy::Unchecked,
            Self::Metadata { .. } => StabilityPolicy::Metadata,
            Self::ContentHash { .. } => StabilityPolicy::ContentHash,
        }
    }

    /// Require that this fingerprint was taken under `policy`.
    ///
    /// # Errors
    ///
    /// Returns [`StabilityError::PolicyMismatch`] otherwise. Such a source
    /// would be checked less strictly than declared, or not at all.
    pub(super) fn require_policy(
        &self,
        policy: StabilityPolicy,
    ) -> Result<(), StabilityError> {
        if self.policy() == policy {
            Ok(())
        } else {
            Err(StabilityError::PolicyMismatch {
                expected: policy,
                observed: self.policy(),
            })
        }
    }

    /// Require that `observed` equals this planned fingerprint.
    ///
    /// # Errors
    ///
    /// Returns [`StabilityError::PolicyMismatch`] when the two cannot be
    /// compared and [`StabilityError::SourceChanged`] when they differ.
    pub(super) fn require_unchanged(
        &self,
        observed: &Self,
    ) -> Result<(), StabilityError> {
        observed.require_policy(self.policy())?;
        if self == observed {
            Ok(())
        } else {
            Err(StabilityError::SourceChanged {
                expected: *self,
                observed: *observed,
            })
        }
    }
}

impl fmt::Display for StabilityPolicy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Unchecked => "no",
            Self::Metadata => "metadata",
            Self::ContentHash => "content hash",
        })
    }
}

/// Write the digest as lower-case hexadecimal digits.
impl fmt::Display for ContentDigest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .try_for_each(|byte| write!(formatter, "{byte:02x}"))
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unchecked => formatter.write_str("unchecked"),
            Self::Metadata { length, modified } => write!(
                formatter,
                "{length} modified at {} ns",
                modified.0
            ),
            Self::ContentHash { length, digest } => {
                write!(formatter, "{length} with digest {digest}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata(length: u64, modified: i128) -> Fingerprint {
        Fingerprint::Metadata {
            length: ByteCount::new(length),
            modified: ModificationTime::from_unix_nanoseconds(
                modified,
            ),
        }
    }

    fn hash(length: u64, byte: u8) -> Fingerprint {
        Fingerprint::ContentHash {
            length: ByteCount::new(length),
            digest: ContentDigest::new([byte; 32]),
        }
    }

    #[test]
    fn equal_fingerprints_are_unchanged() {
        for state in
            [Fingerprint::Unchecked, metadata(8, -5), hash(8, 1)]
        {
            assert_eq!(state.require_unchanged(&state), Ok(()));
        }
    }

    #[test]
    fn every_recorded_part_reveals_a_change() {
        for (planned, observed) in [
            (metadata(8, 5), metadata(9, 5)),
            (metadata(8, 5), metadata(8, 6)),
            (hash(8, 1), hash(9, 1)),
            (hash(8, 1), hash(8, 2)),
        ] {
            assert_eq!(
                planned.require_unchanged(&observed),
                Err(StabilityError::SourceChanged {
                    expected: planned,
                    observed,
                })
            );
        }
    }

    #[test]
    fn fingerprints_of_different_policies_are_not_compared() {
        let states =
            [Fingerprint::Unchecked, metadata(8, 5), hash(8, 1)];
        for planned in states {
            for observed in states {
                if planned.policy() == observed.policy() {
                    continue;
                }
                assert_eq!(
                    planned.require_unchanged(&observed),
                    Err(StabilityError::PolicyMismatch {
                        expected: planned.policy(),
                        observed: observed.policy(),
                    })
                );
            }
        }
    }

    #[test]
    fn digest_is_written_in_hexadecimal() {
        let text = ContentDigest::new([0x0a; 32]).to_string();

        assert_eq!(text, "0a".repeat(32));
    }
}
