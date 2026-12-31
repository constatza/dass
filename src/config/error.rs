//! Failure types for reading a configuration.

use std::fmt;

use dass_domain::alignment::AlignmentError;
use dass_domain::batch::BatchError;
use dass_domain::compression::InvalidDeflateLevel;
use dass_domain::diagnostic::{
    Comparison, Diagnostic, DiagnosticCause, Severity,
};
use dass_domain::name::NameError;
use dass_domain::ordering::OrderingError;
use dass_domain::output_target::{DatasetPathError, OutputError};
use dass_domain::payload::DuplicateColumn;
use dass_domain::schema::SchemaError;
use dass_domain::stream::StreamSetError;
use nonempty::NonEmpty;

use crate::adapter::{DelimitedSpecError, SourceDatasetPathError};
use crate::discovery::StreamDiscoveryError;
use crate::output::OutputPathError;

/// Why a text is not a usable configuration.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ConfigError {
    /// The text is not TOML, or a key is unknown, missing or has a value of
    /// the wrong kind. Reading stops there, so there is only one.
    #[error("`{place}`: {message}")]
    Structure {
        /// Where it is.
        place: StructurePlace,
        /// The line concerned and what would be legal there.
        message: String,
    },
    /// Values are not legal, or contradict each other.
    #[error("{}", lines(.0))]
    Values(NonEmpty<ConfigProblem>),
}

/// The part of a configuration that has another structure than expected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructurePlace {
    /// The value of this key, or the table with this key lacks another one.
    Key(String),
    /// The table that contains all others.
    TopLevel,
    /// The text as a whole, because it is not TOML.
    Text,
}

/// One value that is not legal.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigProblem {
    /// The key as a path, such as `streams.features.output.hdf5.dataset`.
    pub key: String,
    /// What is wrong with its value.
    ///
    /// It is boxed, because it would make every successful conversion more
    /// expensive too.
    pub cause: Box<ConfigCause>,
}

/// What can be wrong with the value of a key.
///
/// Rules that belong to another module are reported with the error of that
/// module.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ConfigCause {
    /// The file was written for another version of the program.
    #[error(
        "schema version {observed} is not supported; the only legal value is {legal}"
    )]
    SchemaVersion {
        /// The declared version.
        observed: i64,
        /// The version this program reads.
        legal: i64,
    },
    /// A number is outside of the range that makes sense.
    #[error("{observed} is not legal; use {legal}")]
    Number {
        /// The declared number.
        observed: i64,
        /// The legal numbers, in words.
        legal: &'static str,
    },
    /// A name does not refer to anything.
    #[error("{observed:?} is unknown; use {}", quoted(.legal))]
    Unknown {
        /// The declared name.
        observed: String,
        /// Everything that could be named here.
        legal: Vec<String>,
    },
    /// A list names something twice.
    #[error("{observed:?} is repeated; name everything once")]
    Repeated {
        /// The repeated name.
        observed: String,
    },
    /// Not exactly one of several settings is present.
    #[error("{} present; use exactly one of {}", present(.observed), quoted(.legal))]
    Choice {
        /// The settings that are present.
        observed: Vec<&'static str>,
        /// The settings to choose from.
        legal: Vec<&'static str>,
    },
    /// The files contain tables, but the output is for arrays.
    #[error(
        "\"hdf5\" cannot hold the tables that the format \"{format}\" gives; use {{ parquet = {{ table = \"..\" }} }}"
    )]
    OutputOfTables {
        /// The declared format.
        format: &'static str,
    },
    /// The files contain arrays, but the output is for tables.
    #[error(
        "\"parquet\" cannot hold the arrays that the format \"{format}\" gives; use {{ hdf5 = {{ dataset = \"/..\" }} }}"
    )]
    OutputOfArrays {
        /// The declared format.
        format: &'static str,
    },
    /// A path is empty.
    #[error("\"\" is not a path; name a directory")]
    EmptyPath,
    /// The output would have no name, or one that is too long.
    #[error(transparent)]
    OutputPath(#[from] OutputPathError),
    /// A list has no items.
    #[error("the list is empty; at least one {item} is required")]
    EmptyList {
        /// What the list contains.
        item: &'static str,
    },
    /// Nothing says how the sources of a stream are combined.
    #[error(
        "aggregation operation is unspecified\n\n\
         Equal source shapes do not determine whether to:\n    \
         concatenate along an existing axis: \
         {{ kind = \"concatenate\", axis = 0 }}, or\n    \
         stack along a new axis: {{ kind = \"stack\", axis = 0 }}"
    )]
    NoOperation,
    /// Sources can be stacked along a new first axis only.
    #[error(
        "stream \"{stream}\" cannot stack along axis {observed}; the only legal value is 0"
    )]
    StackAxis {
        /// The stream concerned.
        stream: String,
        /// The declared axis.
        observed: i64,
    },
    /// Only CSV has a usual delimiter.
    #[error(
        "missing; the format \"txt\" has no usual delimiter, so declare one ASCII character such as \"\\t\", \" \" or \";\""
    )]
    NoDelimiter,
    /// The columns are declared in no way or in two.
    #[error(
        "{observed} of `columns` and `every_column` are present; exactly one of them is required"
    )]
    Columns {
        /// How many there are, in words.
        observed: &'static str,
    },
    /// Column names can come from the header only.
    #[error(
        "false is not legal together with `every_column`, which takes the names of the columns from the header; use true or declare `columns`"
    )]
    HeaderRequired,
    /// Two keys give different answers to one question.
    #[error(
        "`chunk_bytes` and `chunk_shape` are both present; use one of them"
    )]
    TwoChunkings,
    /// Text has no digits to count.
    #[error(
        "digits = {observed} is not legal for a \"string\" tag; use it for numbers only"
    )]
    DigitsOfText {
        /// The declared count.
        observed: i64,
    },
    /// Memory would not be limited.
    #[error("{0}; set `max_files`, `max_bytes` or both")]
    Batch(BatchError),
    /// A name could not become a part of a path.
    #[error(transparent)]
    Name(#[from] NameError),
    /// A deflate level does not exist.
    #[error(transparent)]
    Compression(#[from] InvalidDeflateLevel),
    /// The text of an ordered record is no value of its tag.
    #[error(transparent)]
    Tags(#[from] SchemaError),
    /// The dataset to write cannot have this path.
    #[error(transparent)]
    OutputDataset(#[from] DatasetPathError),
    /// The dataset to read cannot have this path.
    #[error(transparent)]
    SourceDataset(#[from] SourceDatasetPathError),
    /// The declaration of a delimited text contradicts itself.
    #[error(transparent)]
    Delimited(#[from] DelimitedSpecError),
    /// Two columns have one name.
    #[error(transparent)]
    Column(#[from] DuplicateColumn),
    /// The output cannot be made in the declared way.
    #[error(transparent)]
    Output(#[from] OutputError),
    /// The order of records contradicts itself.
    #[error(transparent)]
    Ordering(#[from] OrderingError),
    /// An alignment group compares nothing.
    #[error(transparent)]
    Alignment(#[from] AlignmentError),
    /// The streams cannot be collected together.
    #[error(transparent)]
    Streams(#[from] StreamSetError),
    /// The files of a stream cannot be found by its globs and pattern.
    #[error("{0}")]
    Files(Diagnostic<StreamDiscoveryError>),
}

impl StructurePlace {
    /// Return the key, if there is one.
    #[must_use]
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::Key(key) => Some(key),
            Self::TopLevel | Self::Text => None,
        }
    }
}

impl fmt::Display for StructurePlace {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Key(key) => key,
            Self::TopLevel => "top level",
            Self::Text => "not a TOML file",
        })
    }
}

impl ConfigError {
    /// The stable identifier of [`Self::Structure`] for machine readers. The
    /// other variant is a list of problems with codes of their own.
    pub const STRUCTURE: &'static str = "config-structure";
}

impl DiagnosticCause for ConfigCause {
    fn code(&self) -> &'static str {
        match self {
            Self::SchemaVersion { .. } => "config-schema-version",
            Self::Number { .. } => "config-number",
            Self::Unknown { .. } => "config-choice-unknown",
            Self::Repeated { .. } => "config-repeated",
            Self::Choice { .. } => "config-choice-count",
            Self::OutputOfTables { .. } => "config-output-of-tables",
            Self::OutputOfArrays { .. } => "config-output-of-arrays",
            Self::EmptyPath => "config-path-empty",
            Self::EmptyList { .. } => "config-list-empty",
            Self::NoOperation => "config-operation-missing",
            Self::StackAxis { .. } => "config-stack-axis",
            Self::NoDelimiter => "config-delimiter-missing",
            Self::Columns { .. } => "config-columns-choice",
            Self::HeaderRequired => "config-header-required",
            Self::TwoChunkings => "config-two-chunkings",
            Self::DigitsOfText { .. } => "config-digits-of-text",
            Self::Batch(cause) => cause.code(),
            Self::Name(cause) => cause.code(),
            Self::Compression(cause) => cause.code(),
            Self::Tags(cause) => cause.code(),
            Self::OutputDataset(cause) => cause.code(),
            Self::SourceDataset(cause) => cause.code(),
            Self::Delimited(cause) => cause.code(),
            Self::Column(cause) => cause.code(),
            Self::Output(cause) => cause.code(),
            Self::Ordering(cause) => cause.code(),
            Self::Alignment(cause) => cause.code(),
            Self::Streams(cause) => cause.code(),
            Self::OutputPath(cause) => cause.code(),
            Self::Files(cause) => cause.code(),
        }
    }

    fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::SchemaVersion { observed, legal } => {
                Some(Comparison::new(legal, observed))
            }
            Self::Number { observed, legal } => {
                Some(Comparison::new(legal, observed))
            }
            Self::Unknown { observed, legal } => {
                Some(Comparison::new(
                    format_args!("one of {}", quoted(legal)),
                    format_args!("{observed:?}"),
                ))
            }
            Self::Choice { observed, legal } => {
                Some(Comparison::new(
                    format_args!("one of {}", quoted(legal)),
                    quoted(observed),
                ))
            }
            Self::StackAxis { observed, .. } => {
                Some(Comparison::new(0, observed))
            }
            Self::Batch(cause) => cause.comparison(),
            Self::Name(cause) => cause.comparison(),
            Self::Tags(cause) => cause.comparison(),
            Self::Output(cause) => cause.comparison(),
            Self::Alignment(cause) => cause.comparison(),
            Self::Streams(cause) => cause.comparison(),
            Self::OutputPath(cause) => cause.comparison(),
            Self::Repeated { .. }
            | Self::OutputOfTables { .. }
            | Self::OutputOfArrays { .. }
            | Self::EmptyPath
            | Self::EmptyList { .. }
            | Self::NoOperation
            | Self::NoDelimiter
            | Self::Columns { .. }
            | Self::HeaderRequired
            | Self::TwoChunkings
            | Self::DigitsOfText { .. }
            | Self::Compression(_)
            | Self::OutputDataset(_)
            | Self::SourceDataset(_)
            | Self::Delimited(_)
            | Self::Column(_)
            | Self::Ordering(_)
            | Self::Files(_) => None,
        }
    }

    fn severity(&self) -> Severity {
        Severity::Error
    }
}

impl std::error::Error for ConfigProblem {}

impl fmt::Display for ConfigProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "`{}`: {}", self.key, self.cause)
    }
}

/// Write the problems with an empty line between them.
fn lines(problems: &NonEmpty<ConfigProblem>) -> String {
    let texts: Vec<_> = problems
        .iter()
        .map(ToString::to_string)
        .collect();
    texts.join("\n\n")
}

fn present(names: &[&str]) -> String {
    match names {
        [] => "nothing is".to_owned(),
        names => format!("{} are", quoted(names)),
    }
}

fn quoted(names: &[impl fmt::Debug]) -> String {
    let names: Vec<_> = names
        .iter()
        .map(|name| format!("{name:?}"))
        .collect();
    names.join(", ")
}
