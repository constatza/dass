//! Builders for collections of real files in a temporary directory.

#![cfg(test)]
#![allow(
    dead_code,
    reason = "each test crate uses a subset of these test-only helpers"
)]

// Cargo also compiles this file as a test crate of its own, where the module
// would be searched beside it.
#[path = "common/damaged.rs"]
pub(crate) mod damaged;
#[path = "common/described.rs"]
pub(crate) mod described;
#[path = "common/portable.rs"]
pub(crate) mod portable;
#[path = "common/process.rs"]
pub(crate) mod process;
#[path = "common/project.rs"]
pub(crate) mod project;

use std::fs;
use std::path::{Path, PathBuf};

use dass::adapter::{AdapterError, SourceFormat};
use dass::discovery::{
    Discovery, DiscoveryError, DiscoveryStreams, RootSpec,
    StreamDiscovery, StreamDiscoveryError, WalkPolicy, discover,
};
use dass::domain::compression::ArrayCompression;
use dass::domain::count::ByteCount;
use dass::domain::datatype::DatatypePolicy;
use dass::domain::diagnostic::Diagnostic;
use dass::domain::manifest::{AcceptedSource, InspectedSource};
use dass::domain::operation::CollectionOperation;
use dass::domain::output_target::{DatasetPath, StreamOutput};
use dass::domain::schema::{TagSchema, TagSpec};
use dass::domain::stability::StabilityPolicy;
use dass::domain::storage_layout::Chunking;
use dass::domain::stream::{StreamDef, StreamMatching, StreamName};
use dass::domain::tag_output::TagOutput;
use dass::domain::tags::TagName;
use nonempty::NonEmpty;
use tempfile::TempDir;

/// An unsigned tag of any length.
pub(crate) const UNSIGNED: TagSpec =
    TagSpec::Unsigned { digits: None };

/// One discovered file, and the directory that keeps it alive.
pub(crate) struct SourceFixture {
    _directory: TempDir,
    pub(crate) path: PathBuf,
    pub(crate) source: AcceptedSource,
}

impl SourceFixture {
    /// Let `write` create the file of sample 1 in stream `x`.
    ///
    /// Its name ends in `.csv` for every format, since the declared format
    /// alone decides how a file is read.
    pub(crate) fn written(write: impl FnOnce(&Path)) -> Self {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("x1.csv");
        write(&path);
        let streams = by_sample([csv_stream("x")]);
        let discovery =
            discover_below(directory.path(), &streams).unwrap();
        let source = discovery.manifest().sources()[0].clone();
        Self {
            _directory: directory,
            path,
            source,
        }
    }

    /// Create the file of sample 1 in stream `x` with this content.
    pub(crate) fn new(content: impl AsRef<[u8]>) -> Self {
        Self::written(|path| fs::write(path, content).unwrap())
    }

    /// Inspect the file without a limit.
    pub(crate) fn inspect(
        &self,
        format: &SourceFormat,
        policy: StabilityPolicy,
    ) -> Result<InspectedSource, Diagnostic<AdapterError>> {
        format
            .inspect(&self.source, policy, None)
            .map(|inspection| {
                self.source
                    .clone()
                    .inspected(inspection)
            })
    }
}

pub(crate) fn tag(name: &str) -> TagName {
    TagName::try_new(name).unwrap()
}

pub(crate) fn stream_name(name: &str) -> StreamName {
    StreamName::try_new(name).unwrap()
}

/// A required array stream with these tags.
pub(crate) fn definition(
    name: &str,
    tags: &[(&str, TagSpec)],
) -> StreamDef {
    let declarations = tags
        .iter()
        .map(|(name, spec)| (tag(name), spec.clone()));
    StreamDef {
        name: stream_name(name),
        schema: TagSchema::try_new(declarations).unwrap(),
        matching: StreamMatching::default(),
        output: StreamOutput::Array {
            dataset: DatasetPath::try_new(&format!("/data/{name}"))
                .unwrap(),
            operation: CollectionOperation::CONCATENATE_ROWS,
            datatype: DatatypePolicy::Exact,
            chunking: Chunking::TargetSize(ByteCount::new(1024)),
            compression: ArrayCompression::None,
        },
        tag_output: TagOutput::Disabled,
    }
}

/// Declare a stream that finds its files by one glob and a pattern.
pub(crate) fn declare(
    name: &str,
    tags: &[(&str, TagSpec)],
    include: &str,
    pattern: &str,
) -> Result<StreamDiscovery, NonEmpty<Diagnostic<StreamDiscoveryError>>>
{
    const NOTHING: [&str; 0] = [];
    StreamDiscovery::try_new(
        definition(name, tags),
        [include],
        NOTHING,
        pattern,
    )
}

/// A stream of `<name><sample>.csv` files with an unsigned tag.
pub(crate) fn csv_stream(name: &str) -> StreamDiscovery {
    declare(
        name,
        &[("sample", UNSIGNED)],
        &format!("{name}*.csv"),
        &format!("{name}{{sample}}.csv"),
    )
    .unwrap()
}

/// Combine streams that are matched by `sample`.
pub(crate) fn by_sample(
    streams: impl IntoIterator<Item = StreamDiscovery>,
) -> DiscoveryStreams {
    DiscoveryStreams::try_new(streams, [tag("sample")]).unwrap()
}

/// Create empty files below `root`, in the given order.
pub(crate) fn create(root: &Path, files: &[&str]) {
    for file in files {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
    }
}

/// Discover `streams` below one root with the default policy.
pub(crate) fn discover_below(
    root: impl Into<PathBuf>,
    streams: &DiscoveryStreams,
) -> Result<Discovery, DiscoveryError> {
    let root = RootSpec {
        path: root.into(),
        policy: WalkPolicy::default(),
    };
    discover(&NonEmpty::new(root), streams, &[])
}
