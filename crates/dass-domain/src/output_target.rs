//! Where one stream's collected output goes, and the rules of that place.
//!
//! Arrays are stored in HDF5 datasets and tables in Parquet files, with no
//! conversion between the two. [`StreamOutput::declare`] turns a declared
//! destination, operation and datatype policy into a value that can only
//! describe a legal combination, so a stacked table is refused before any
//! file is inspected.

mod error;

use std::fmt;

use super::compression::ArrayCompression;
use super::datatype::DatatypePolicy;
use super::name;
use super::operation::CollectionOperation;
use super::payload::PayloadKind;
use super::storage_layout::Chunking;

pub use error::{DatasetPathError, OutputError};

/// Top-level HDF5 groups that hold the index and provenance, not payloads.
const RESERVED_GROUPS: [&str; 2] = ["index", "meta"];

/// The declared destination of one stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputDestination {
    /// A dataset inside the collection's HDF5 file.
    ///
    /// The chunk shape and the compression of chunks belong here because
    /// only this kind of output has chunks. A table cannot be declared with
    /// either.
    Hdf5Dataset {
        /// The dataset to create.
        dataset: DatasetPath,
        /// How its chunk shape is chosen.
        chunking: Chunking,
        /// How its chunks are compressed.
        compression: ArrayCompression,
    },
    /// A Parquet file of its own.
    ParquetFile(TableName),
}

/// A destination together with the operation rules legal for it.
///
/// Every combination of the fields below is valid. A table has no operation
/// field because its only operation is appending rows, and no datatype
/// policy because its columns must match exactly.
///
/// An array output names its operation:
///
/// ```
/// use dass_domain::compression::ArrayCompression;
/// use dass_domain::datatype::DatatypePolicy;
/// use dass_domain::operation::CollectionOperation;
/// use dass_domain::output_target::{DatasetPath, StreamOutput};
/// use dass_domain::storage_layout::Chunking;
///
/// fn stacked(dataset: DatasetPath, chunking: Chunking) -> StreamOutput {
///     let datatype = DatatypePolicy::Exact;
///     let operation = CollectionOperation::Stack;
///     let compression = ArrayCompression::None;
///     StreamOutput::Array {
///         dataset,
///         operation,
///         datatype,
///         chunking,
///         compression,
///     }
/// }
/// ```
///
/// Without one it does not compile, so equal source shapes can never be
/// combined by guessing:
///
/// ```compile_fail,E0063
/// use dass_domain::compression::ArrayCompression;
/// use dass_domain::datatype::DatatypePolicy;
/// use dass_domain::output_target::{DatasetPath, StreamOutput};
/// use dass_domain::storage_layout::Chunking;
///
/// fn undecided(dataset: DatasetPath, chunking: Chunking) -> StreamOutput {
///     let datatype = DatatypePolicy::Exact;
///     let compression = ArrayCompression::None;
///     StreamOutput::Array { dataset, datatype, chunking, compression }
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamOutput {
    /// Array sources collected into one HDF5 dataset.
    Array {
        /// The dataset to create.
        dataset: DatasetPath,
        /// How sources are combined.
        operation: CollectionOperation,
        /// Which element type the dataset has.
        datatype: DatatypePolicy,
        /// How the chunk shape of the dataset is chosen.
        chunking: Chunking,
        /// How the chunks of the dataset, and those of the tags beside
        /// it, are compressed.
        compression: ArrayCompression,
    },
    /// Table sources appended row-wise into one Parquet file.
    Table {
        /// The table to create.
        table: TableName,
    },
}

validated_name! {
    /// The name of one collected table, which becomes its file name stem.
    TableName
}

/// An absolute path of one dataset inside the output HDF5 file.
///
/// Each segment is a valid name, and the groups that hold the index and
/// provenance are refused, so a payload can never overwrite them.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DatasetPath(Vec<String>);

impl StreamOutput {
    /// Combine the declared settings of one stream, refusing illegal pairs.
    ///
    /// # Errors
    ///
    /// For a table destination, returns
    /// [`OutputError::TableOperation`] unless `operation` is concatenation
    /// along axis 0, because stacking tables or joining them sideways has no
    /// tabular meaning, and [`OutputError::TableDatatypeTarget`] when a
    /// single target type is declared, because columns have their own types.
    pub fn declare(
        destination: OutputDestination,
        operation: CollectionOperation,
        datatype: DatatypePolicy,
    ) -> Result<Self, OutputError> {
        match destination {
            OutputDestination::Hdf5Dataset {
                dataset,
                chunking,
                compression,
            } => Ok(Self::Array {
                dataset,
                operation,
                datatype,
                chunking,
                compression,
            }),
            OutputDestination::ParquetFile(table) => {
                if operation != CollectionOperation::CONCATENATE_ROWS
                {
                    return Err(OutputError::TableOperation {
                        table,
                        observed: operation,
                    });
                }
                match datatype {
                    DatatypePolicy::Exact => {
                        Ok(Self::Table { table })
                    }
                    DatatypePolicy::Target(target) => {
                        Err(OutputError::TableDatatypeTarget {
                            table,
                            target,
                        })
                    }
                }
            }
        }
    }

    /// Return how sources are combined.
    #[must_use]
    pub fn operation(&self) -> CollectionOperation {
        match self {
            Self::Array { operation, .. } => *operation,
            Self::Table { .. } => {
                CollectionOperation::CONCATENATE_ROWS
            }
        }
    }

    /// Return the only payload kind this output accepts.
    #[must_use]
    pub fn payload_kind(&self) -> PayloadKind {
        match self {
            Self::Array { .. } => PayloadKind::Array,
            Self::Table { .. } => PayloadKind::Table,
        }
    }

    /// Return whether both outputs cannot exist side by side.
    ///
    /// Datasets clash when one path equals or contains the other, since an
    /// HDF5 object is either a dataset or a group. Tables clash when their
    /// names differ at most in case, since they become file names and some
    /// file systems ignore case.
    #[must_use]
    pub fn clashes_with(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Array { dataset: a, .. },
                Self::Array { dataset: b, .. },
            ) => a.0.starts_with(&b.0) || b.0.starts_with(&a.0),
            (Self::Table { table: a }, Self::Table { table: b }) => a
                .as_str()
                .eq_ignore_ascii_case(b.as_str()),
            (Self::Array { .. }, Self::Table { .. })
            | (Self::Table { .. }, Self::Array { .. }) => false,
        }
    }
}

impl DatasetPath {
    /// Parse an absolute dataset path such as `/data/features`.
    ///
    /// # Errors
    ///
    /// Returns a [`DatasetPathError`] when the path does not start with
    /// `/`, has a segment that is not a valid name, or lies in a reserved
    /// group.
    pub fn try_new(path: &str) -> Result<Self, DatasetPathError> {
        let Some(relative) = path.strip_prefix('/') else {
            return Err(DatasetPathError::NotAbsolute {
                path: path.to_owned(),
            });
        };
        let segments = relative
            .split('/')
            .map(|segment| {
                name::validate(segment.to_owned()).map_err(|cause| {
                    DatasetPathError::Segment {
                        path: path.to_owned(),
                        cause,
                    }
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let reserved = RESERVED_GROUPS
            .into_iter()
            .find(|group| {
                segments
                    .first()
                    .is_some_and(|first| first == group)
            });
        match reserved {
            Some(group) => Err(DatasetPathError::ReservedGroup {
                path: path.to_owned(),
                group,
            }),
            None => Ok(Self(segments)),
        }
    }

    /// Iterate the group names and finally the dataset name.
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }
}

impl fmt::Display for DatasetPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .try_for_each(|segment| write!(formatter, "/{segment}"))
    }
}

impl fmt::Display for StreamOutput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Array { dataset, .. } => {
                write!(formatter, "dataset {dataset}")
            }
            Self::Table { table } => {
                write!(formatter, "table {table}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::count::ByteCount;
    use crate::datatype::DataType;
    use crate::name::NameError;
    use crate::shape::Axis;

    fn dataset(path: &str) -> StreamOutput {
        StreamOutput::Array {
            dataset: DatasetPath::try_new(path).unwrap(),
            operation: CollectionOperation::Stack,
            datatype: DatatypePolicy::Exact,
            chunking: Chunking::TargetSize(ByteCount::new(1024)),
            compression: ArrayCompression::None,
        }
    }

    fn table(name: &str) -> StreamOutput {
        StreamOutput::Table {
            table: TableName::try_new(name).unwrap(),
        }
    }

    fn declare_table(
        operation: CollectionOperation,
        datatype: DatatypePolicy,
    ) -> Result<StreamOutput, OutputError> {
        let name = TableName::try_new("weather").unwrap();
        StreamOutput::declare(
            OutputDestination::ParquetFile(name),
            operation,
            datatype,
        )
    }

    #[test]
    fn dataset_path_round_trips_through_text() {
        let path = DatasetPath::try_new("/data/features").unwrap();

        assert_eq!(path.to_string(), "/data/features");
        assert_eq!(
            path.segments().collect::<Vec<_>>(),
            ["data", "features"]
        );
    }

    #[test]
    fn unsafe_dataset_paths_are_rejected() {
        assert!(matches!(
            DatasetPath::try_new("data/x"),
            Err(DatasetPathError::NotAbsolute { .. })
        ));
        for path in ["/", "//x", "/data/", "/data//x"] {
            assert!(matches!(
                DatasetPath::try_new(path),
                Err(DatasetPathError::Segment {
                    cause: NameError::Empty,
                    ..
                })
            ));
        }
        assert!(matches!(
            DatasetPath::try_new("/data/../meta"),
            Err(DatasetPathError::Segment {
                cause: NameError::UnsafeCharacter { .. },
                ..
            })
        ));
        for path in ["/index", "/meta/x"] {
            assert!(matches!(
                DatasetPath::try_new(path),
                Err(DatasetPathError::ReservedGroup { .. })
            ));
        }
    }

    #[test]
    fn table_accepts_only_appending_rows() {
        let sideways =
            CollectionOperation::Concatenate { axis: Axis::new(1) };

        assert_eq!(
            declare_table(
                CollectionOperation::CONCATENATE_ROWS,
                DatatypePolicy::Exact
            ),
            Ok(table("weather"))
        );
        for operation in [CollectionOperation::Stack, sideways] {
            assert!(matches!(
                declare_table(operation, DatatypePolicy::Exact),
                Err(OutputError::TableOperation { observed, .. })
                    if observed == operation
            ));
        }
    }

    #[test]
    fn table_refuses_one_target_type_for_all_columns() {
        assert!(matches!(
            declare_table(
                CollectionOperation::CONCATENATE_ROWS,
                DatatypePolicy::Target(DataType::F64)
            ),
            Err(OutputError::TableDatatypeTarget {
                target: DataType::F64,
                ..
            })
        ));
    }

    #[test]
    fn outputs_that_cannot_coexist_clash() {
        for (a, b, clash) in [
            (dataset("/data/a"), dataset("/data/a"), true),
            (dataset("/data/a"), dataset("/data/a/b"), true),
            (dataset("/data/a"), dataset("/data/ab"), false),
            (table("a"), table("A"), true),
            (table("a"), table("b"), false),
            (table("a"), dataset("/a"), false),
        ] {
            assert_eq!(a.clashes_with(&b), clash, "{a}, {b}");
            assert_eq!(b.clashes_with(&a), clash, "{b}, {a}");
        }
    }
}
