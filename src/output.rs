//! Writing a planned collection to disk.
//!
//! An output is a directory with HDF5 for arrays, Parquet for tables, and a
//! description of where everything came from. It is built under another
//! name beside its destination, read back, compared with the plan, and only
//! then renamed, so that a reader finds a complete collection or
//! none.
//!
//! What is stored where, which rows describe a source, which source is
//! written next, and whether a file is as planned are decided by functions
//! of plain values. The writers and readers of the two formats apply those
//! decisions and know nothing of each other.

mod cells;
mod companion;
mod described_tables;
mod description;
mod destination;
mod digest;
mod error;
mod file_states;
mod hdf5_output;
mod inventory;
mod layout;
mod parquet_output;
#[cfg(test)]
#[path = "../tests/common/portable.rs"]
mod portable;
mod provenance;
mod reader;
mod record;
mod schedule;
mod staging;
#[cfg(test)]
mod test_support;
mod tiles;
mod transaction;
mod verification;

pub use destination::{
    Destination, DestinationError, OutputPathError, OutputPaths,
};
pub use error::{CreateError, PublishError, WriteError};
pub use hdf5_output::CHUNK_CACHE;
pub use inventory::{Damage, Mismatch};
pub use layout::Artifact;
pub use provenance::ProvenanceError;
pub use reader::{
    ReadError, StoredCollection, StoredColumn, StoredContent,
    StoredStream, Unfinished, inspect,
};
pub use record::{CreationTime, RunFacts};
pub use schedule::ContributionError;
pub use staging::{Remains, StagingDirectory};
pub use transaction::{
    Complete, MEMORY_OVERHEAD, OutputInProgress, Verified,
};
