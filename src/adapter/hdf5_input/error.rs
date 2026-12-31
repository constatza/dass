//! Failure types for datasets that cannot be read.

use std::fmt;

use dass_domain::diagnostic::Comparison;

use super::dataset_path::SourceDatasetPath;
use crate::adapter::AdapterErrorCategory;

/// Why a dataset of an HDF5 file cannot be loaded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Hdf5Error {
    /// The library does not accept the file.
    #[error("file cannot be opened as HDF5: {reason}")]
    NotOpened {
        /// The message of the library.
        reason: String,
    },
    /// The file has no object at the declared path.
    #[error(
        "file has no dataset {dataset}: {missing} does not exist"
    )]
    Missing {
        /// The declared path.
        dataset: SourceDatasetPath,
        /// The part of the path up to the first name that is not there.
        missing: String,
    },
    /// The declared path names another kind of object.
    #[error("{dataset} is a {observed}, not a dataset")]
    NotADataset {
        /// The declared path.
        dataset: SourceDatasetPath,
        /// What the path names.
        observed: &'static str,
    },
    /// The dataset is declared to have no value at all, not even an empty
    /// array. The library would return zeros for it.
    #[error("dataset {dataset} has a null dataspace")]
    NullDataspace {
        /// The declared path.
        dataset: SourceDatasetPath,
    },
    /// The dataset has elements, but none was ever written. The library would
    /// return its fill value for each of them, which is no source data.
    #[error("dataset {dataset} was created but never written")]
    NeverWritten {
        /// The declared path.
        dataset: SourceDatasetPath,
    },
    /// Some chunks of the dataset were never written. The library would
    /// return its fill value for their elements, which is no source data.
    #[error(
        "dataset {dataset} is incomplete: {allocated} of {expected} chunks were written"
    )]
    PartlyWritten {
        /// The declared path.
        dataset: SourceDatasetPath,
        /// The number of chunks in the file.
        allocated: u64,
        /// The number of chunks that all elements need.
        expected: u64,
    },
    /// The values are not in the file itself. No fingerprint of the file
    /// covers them, and values that are not found would read as zeros.
    #[error("dataset {dataset} {place}")]
    StoredElsewhere {
        /// The declared path.
        dataset: SourceDatasetPath,
        /// How the file refers to the values.
        place: ForeignStorage,
    },
    /// The values were encoded by a filter that this program cannot undo.
    #[error(
        "dataset {dataset} needs filter {filter}, which is not available"
    )]
    FilterUnavailable {
        /// The declared path.
        dataset: SourceDatasetPath,
        /// The filter as the library describes it.
        filter: String,
    },
    /// The elements have a type that cannot be collected.
    #[error("dataset {dataset} has unsupported elements: {observed}")]
    UnsupportedType {
        /// The declared path.
        dataset: SourceDatasetPath,
        /// The name of the type.
        observed: String,
    },
    /// An element of a boolean dataset is neither zero nor one.
    #[error(
        "dataset {dataset}: element {index} is {observed}, which is no boolean"
    )]
    InvalidBoolean {
        /// The declared path.
        dataset: SourceDatasetPath,
        /// The place of the element in C order, counted from zero.
        index: usize,
        /// The stored number.
        observed: i8,
    },
    /// A text is not valid UTF-8.
    #[error("dataset {dataset}: text {index} is not valid UTF-8")]
    NotUtf8 {
        /// The declared path.
        dataset: SourceDatasetPath,
        /// The place of the text in C order, counted from zero.
        index: usize,
    },
    /// A text goes on after a null character. HDF5 ends a text there, so
    /// most programs would lose the rest without a sign.
    #[error(
        "dataset {dataset}: text {index} contains a null character"
    )]
    NullCharacter {
        /// The declared path.
        dataset: SourceDatasetPath,
        /// The place of the text in C order, counted from zero.
        index: usize,
    },
    /// A text of variable length is absent, which is not the same as empty.
    /// Arrays have no missing values.
    #[error("dataset {dataset}: text {index} is missing")]
    MissingText {
        /// The declared path.
        dataset: SourceDatasetPath,
        /// The place of the text in C order, counted from zero.
        index: usize,
    },
    /// The library failed on the dataset, which happens when the file is
    /// damaged.
    #[error("dataset {dataset} cannot be read: {reason}")]
    Library {
        /// The declared path.
        dataset: SourceDatasetPath,
        /// The message of the library.
        reason: String,
    },
}

/// How a dataset refers to values outside its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForeignStorage {
    /// A link leads to a dataset of another file.
    ExternalLink,
    /// The dataset is put together from other datasets.
    VirtualDataset,
    /// The dataset lists other files that hold its bytes.
    ExternalFiles,
}

/// Why a text is no path of a source dataset.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SourceDatasetPathError {
    /// The path does not start at the root of the file.
    #[error("source dataset path {path:?} must start with '/'")]
    NotAbsolute {
        /// The refused text.
        path: String,
    },
    /// The path names no dataset, or two separators follow each other.
    #[error("source dataset path {path:?} has an empty name")]
    EmptyName {
        /// The refused text.
        path: String,
    },
    /// HDF5 names cannot contain this character.
    #[error("source dataset path {path:?} contains a null character")]
    NullCharacter {
        /// The refused text.
        path: String,
    },
}

impl Hdf5Error {
    /// Return which kind of failure this is.
    #[must_use]
    pub fn category(&self) -> AdapterErrorCategory {
        match self {
            Self::NotOpened { .. }
            | Self::InvalidBoolean { .. }
            | Self::NotUtf8 { .. }
            | Self::NullCharacter { .. }
            | Self::Library { .. } => {
                AdapterErrorCategory::MalformedFile
            }
            Self::Missing { .. }
            | Self::NeverWritten { .. }
            | Self::PartlyWritten { .. }
            | Self::MissingText { .. } => {
                AdapterErrorCategory::MissingData
            }
            Self::NotADataset { .. } => {
                AdapterErrorCategory::InvalidConfiguration
            }
            Self::NullDataspace { .. }
            | Self::StoredElsewhere { .. }
            | Self::FilterUnavailable { .. }
            | Self::UnsupportedType { .. } => {
                AdapterErrorCategory::UnsupportedFeature
            }
        }
    }

    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotOpened { .. } => "hdf5-not-opened",
            Self::Missing { .. } => "hdf5-dataset-missing",
            Self::NotADataset { .. } => "hdf5-not-a-dataset",
            Self::NullDataspace { .. } => "hdf5-null-dataspace",
            Self::NeverWritten { .. } => "hdf5-never-written",
            Self::PartlyWritten { .. } => "hdf5-partly-written",
            Self::StoredElsewhere { .. } => "hdf5-stored-elsewhere",
            Self::FilterUnavailable { .. } => {
                "hdf5-filter-unavailable"
            }
            Self::UnsupportedType { .. } => "hdf5-type-unsupported",
            Self::InvalidBoolean { .. } => "hdf5-boolean-invalid",
            Self::NotUtf8 { .. } => "hdf5-not-utf8",
            Self::NullCharacter { .. } => "hdf5-null-character",
            Self::MissingText { .. } => "hdf5-text-missing",
            Self::Library { .. } => "hdf5-library",
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::NotADataset { observed, .. } => {
                Some(Comparison::new(
                    "a dataset",
                    format_args!("a {observed}"),
                ))
            }
            Self::PartlyWritten {
                allocated,
                expected,
                ..
            } => Some(Comparison::new(
                format_args!("{expected} chunks"),
                format_args!("{allocated} chunks"),
            )),
            Self::InvalidBoolean { observed, .. } => {
                Some(Comparison::new("0 or 1", observed))
            }
            Self::NotOpened { .. }
            | Self::Missing { .. }
            | Self::NullDataspace { .. }
            | Self::NeverWritten { .. }
            | Self::StoredElsewhere { .. }
            | Self::FilterUnavailable { .. }
            | Self::UnsupportedType { .. }
            | Self::NotUtf8 { .. }
            | Self::NullCharacter { .. }
            | Self::MissingText { .. }
            | Self::Library { .. } => None,
        }
    }
}

impl SourceDatasetPathError {
    /// Return which kind of failure this is.
    #[must_use]
    pub fn category(&self) -> AdapterErrorCategory {
        AdapterErrorCategory::InvalidConfiguration
    }

    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotAbsolute { .. } => "source-dataset-not-absolute",
            Self::EmptyName { .. } => "source-dataset-empty-name",
            Self::NullCharacter { .. } => {
                "source-dataset-null-character"
            }
        }
    }
}

/// Write the predicate of a sentence about the dataset.
impl fmt::Display for ForeignStorage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::ExternalLink => "is a link into another file",
            Self::VirtualDataset => "is virtual",
            Self::ExternalFiles => "stores its values in other files",
        })
    }
}
