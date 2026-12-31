//! The settings of a collection, read from TOML.
//!
//! [`Configuration::parse`] turns a text into settings that are legal by
//! themselves and agree with each other. It reads no file, so whether the
//! sources exist and fit is found out later.
//!
//! # The file
//!
//! ```
//! # use std::path::{Path, PathBuf};
//! # use dass::config::Configuration;
//! # let configuration = Configuration::parse(r##"
//! schema_version = 1
//!
//! [collection]
//! name = "experiment"
//! roots = ["data", "/archive/runs"]   # searched for sources
//! output = "collected"                # must not exist yet
//! match_tags = ["sample"]             # what one record has in common
//! source_check = "metadata"           # or "none" or "hash"
//!
//! [discovery]                         # optional, for all roots
//! max_depth = 2                       # 1 is the root only; default: all
//! hidden = "skip"                     # or "include"
//! links = "skip"                      # or "follow"
//!
//! [batch]                             # at least one of the two
//! max_files = 16
//! max_bytes = 1_073_741_824
//!
//! [order]                             # or: records = [{ sample = "2" }, ..]
//! tags = [{ tag = "sample", direction = "descending" }]
//!
//! [alignment]                         # optional; equal samples per record
//! examples = ["features", "targets"]
//!
//! [streams.features]
//! include = ["features-*.csv"]
//! exclude = ["old/**"]                # optional
//! pattern = "features-{sample}.csv"
//! tags = { sample = { type = "unsigned", digits = 3 } }
//! join = "exact"                      # or "inner" or "left"
//! operation = { kind = "concatenate", axis = 0 }
//! output = { parquet = { table = "features" } }
//! tag_output = "companion"            # or "disabled", the default
//!
//! [streams.features.format.csv]       # or txt, which needs a delimiter
//! header = true
//! columns = [
//!     { name = "x", type = "f64" },
//!     { name = "note", type = "string", nullable = true },
//! ]                                   # or: every_column = { type = "f64" }
//! select = ["x"]                      # optional
//! comment = "#"                       # optional
//! nulls = ["NA"]                      # optional, besides the empty field
//!
//! [streams.targets]
//! include = ["targets-*.npy"]
//! pattern = "targets-{sample}.npy"
//! tags = { sample = "unsigned" }      # or signed, decimal, string
//! format = "npy"                      # or: { hdf5 = { dataset = "/x" } }
//! operation = { kind = "stack", axis = 0 }
//! datatype = "f64"                    # optional lossless conversion
//!
//! [streams.targets.output.hdf5]
//! dataset = "/data/targets"
//! chunk_shape = [64, 128]             # or: chunk_bytes = 1_048_576
//! compression = { deflate = 4 }       # default: "none"
//! # "##, Path::new("/work"));
//! # let configuration = configuration.unwrap();
//! # let output = configuration.output().path();
//! # assert_eq!(output, Path::new("/work/collected"));
//! ```
//!
//! Relative paths start at the directory of the file and not at the working
//! directory, so a configuration means the same wherever it is used from.

#[macro_use]
mod choice;
mod convert;
mod error;
mod format;
mod raw;
mod route;
mod stream;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use dass_domain::accumulate::{both, collect_all};
use dass_domain::alignment::{AlignmentGroup, GroupName};
use dass_domain::batch::BatchLimits;
use dass_domain::count::ByteCount;
use dass_domain::ordering::{
    Direction, ExplicitOrder, OrderField, OrderingSpec, TagOrder,
};
use dass_domain::plan::CollectionName;
use dass_domain::stability::StabilityPolicy;
use dass_domain::stream::{StreamName, StreamSet, StreamSetError};
use dass_domain::tags::TagName;
use nonempty::NonEmpty;
use serde::Deserialize;

use crate::adapter::SourceFormat;
use crate::discovery::{
    DiscoveryStreams, HiddenFiles, RootSpec, SymbolicLinks,
    TraversalDepth, WalkPolicy,
};
use crate::output::OutputPaths;

use convert::{
    Checked, at, choice, count, distinct, item, listed, positive,
    problem,
};
use raw::{
    RawBatch, RawCollection, RawConfiguration, RawDirection,
    RawDiscovery, RawHidden, RawLinks, RawOrder, RawOrderField,
    RawSourceCheck, RawStream, RawVersion,
};
use stream::{stream, tag_name};

pub use error::{
    ConfigCause, ConfigError, ConfigProblem, StructurePlace,
};

/// The only version of the file that this program reads.
const SCHEMA_VERSION: i64 = 1;

/// Settings that are legal and agree with each other.
///
/// Every stream has exactly one format, because both come from one table of
/// the file.
#[derive(Debug, Clone)]
pub struct Configuration {
    text: String,
    collection: CollectionName,
    roots: NonEmpty<RootSpec>,
    output: OutputPaths,
    streams: DiscoveryStreams,
    formats: BTreeMap<StreamName, SourceFormat>,
    alignment: Vec<AlignmentGroup>,
    ordering: OrderingSpec,
    batch_limits: BatchLimits,
    stability: StabilityPolicy,
}

impl Configuration {
    /// Read the settings in `text`, a file in `directory`.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Structure`] for the first key that is unknown,
    /// missing or of the wrong kind, and otherwise [`ConfigError::Values`]
    /// with every value that is not legal. Settings that depend on all
    /// streams are checked only when every stream is legal by itself.
    pub fn parse(
        text: &str,
        directory: &Path,
    ) -> Result<Self, ConfigError> {
        let version: RawVersion = decode(text)?;
        require_version(version.schema_version.0)
            .map_err(ConfigError::Values)?;
        convert(text, decode(text)?, directory)
            .map_err(ConfigError::Values)
    }

    /// Return the text the settings were read from.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Return the name of the collection.
    #[must_use]
    pub fn collection(&self) -> &CollectionName {
        &self.collection
    }

    /// Return the directories to search, in their declared order.
    #[must_use]
    pub fn roots(&self) -> &NonEmpty<RootSpec> {
        &self.roots
    }

    /// Return the paths of the collection to write.
    #[must_use]
    pub fn output(&self) -> &OutputPaths {
        &self.output
    }

    /// Return the streams with the rules that find their files.
    #[must_use]
    pub fn streams(&self) -> &DiscoveryStreams {
        &self.streams
    }

    /// Iterate all streams in name order, each with the format of its files.
    pub fn formats(
        &self,
    ) -> impl Iterator<Item = (&StreamName, &SourceFormat)> {
        self.formats.iter()
    }

    /// Return the streams whose samples must correspond.
    #[must_use]
    pub fn alignment(&self) -> &[AlignmentGroup] {
        &self.alignment
    }

    /// Return the order of records.
    #[must_use]
    pub fn ordering(&self) -> &OrderingSpec {
        &self.ordering
    }

    /// Return how much may be loaded at once.
    #[must_use]
    pub fn batch_limits(&self) -> BatchLimits {
        self.batch_limits
    }

    /// Return how sources are checked for changes after planning.
    #[must_use]
    pub fn stability(&self) -> StabilityPolicy {
        self.stability
    }
}

/// Read `text` into raw types, and find the key of a failure.
fn decode<'t, T: Deserialize<'t>>(
    text: &'t str,
) -> Result<T, ConfigError> {
    let structure =
        |place, error: &toml::de::Error| ConfigError::Structure {
            place,
            message: error.to_string().trim_end().to_owned(),
        };
    let table = toml::Deserializer::parse(text)
        .map_err(|error| structure(StructurePlace::Text, &error))?;
    serde_path_to_error::deserialize(table).map_err(|error| {
        let key = error.path().to_string();
        structure(
            // This is how the library calls the whole file.
            if key == "." {
                StructurePlace::TopLevel
            } else {
                StructurePlace::Key(key)
            },
            error.inner(),
        )
    })
}

fn require_version(observed: i64) -> Checked<()> {
    if observed == SCHEMA_VERSION {
        Ok(())
    } else {
        Err(problem(
            "schema_version",
            ConfigCause::SchemaVersion {
                observed,
                legal: SCHEMA_VERSION,
            },
        ))
    }
}

fn convert(
    text: &str,
    raw: RawConfiguration,
    directory: &Path,
) -> Checked<Configuration> {
    let RawCollection {
        name,
        roots,
        output,
        match_tags,
        source_check,
    } = raw.collection;

    let name = at("collection.name", CollectionName::try_new(name));
    let places = both(
        source_roots(roots, directory),
        both(
            output_paths(&output, directory),
            walk_policy(&raw.discovery),
        ),
    );
    let limits = batch_limits(&raw.batch);
    let related = streams(raw.streams, &match_tags).and_then(
        |(streams, formats)| {
            both(
                alignment(raw.alignment, streams.set()),
                ordering(raw.order, streams.set()),
            )
            .map(|settings| (streams, formats, settings))
        },
    );

    let ((collection, places), (batch_limits, related)) =
        both(both(name, places), both(limits, related))?;
    let (roots, (output, policy)) = places;
    let (streams, formats, (alignment, ordering)) = related;
    Ok(Configuration {
        text: text.to_owned(),
        collection,
        roots: roots.map(|path| RootSpec { path, policy }),
        output,
        streams,
        formats,
        alignment,
        ordering,
        batch_limits,
        stability: match source_check {
            RawSourceCheck::None => StabilityPolicy::Unchecked,
            RawSourceCheck::Metadata => StabilityPolicy::Metadata,
            RawSourceCheck::Hash => StabilityPolicy::ContentHash,
        },
    })
}

fn source_roots(
    raw: Vec<PathBuf>,
    directory: &Path,
) -> Checked<NonEmpty<PathBuf>> {
    let key = "collection.roots";
    let roots: Vec<_> = collect_all(raw.into_iter().enumerate().map(
        |(index, root)| resolved(&item(key, index), &root, directory),
    ))
    .map_err(NonEmpty::flatten)?;
    listed(key, "source root", roots)
}

fn output_paths(
    raw: &Path,
    directory: &Path,
) -> Checked<OutputPaths> {
    let key = "collection.output";
    let path = resolved(key, raw, directory)?;
    at(key, OutputPaths::try_new(&path))
}

/// Return `path` as seen from `directory`.
///
/// Joining an empty path would give the directory itself, which nobody means
/// by it.
fn resolved(
    key: &str,
    path: &Path,
    directory: &Path,
) -> Checked<PathBuf> {
    if path == Path::new("") {
        Err(problem(key, ConfigCause::EmptyPath))
    } else {
        Ok(directory.join(path))
    }
}

fn walk_policy(raw: &RawDiscovery) -> Checked<WalkPolicy> {
    let depth = match raw.max_depth {
        None => TraversalDepth::Unlimited,
        Some(levels) => TraversalDepth::AtMost(count(
            "discovery.max_depth",
            levels.0,
        )?),
    };
    Ok(WalkPolicy {
        depth,
        hidden: match raw.hidden {
            RawHidden::Skip => HiddenFiles::Skip,
            RawHidden::Include => HiddenFiles::Include,
        },
        links: match raw.links {
            RawLinks::Skip => SymbolicLinks::Skip,
            RawLinks::Follow => SymbolicLinks::Follow,
        },
    })
}

fn batch_limits(raw: &RawBatch) -> Checked<BatchLimits> {
    let files = raw
        .max_files
        .map(|files| count("batch.max_files", files.0))
        .transpose();
    let bytes = raw
        .max_bytes
        .map(|bytes| positive("batch.max_bytes", bytes.0))
        .transpose();
    let (files, bytes) = both(files, bytes)?;
    let bytes = bytes.map(|bytes| ByteCount::new(bytes.get()));
    BatchLimits::try_new(files, bytes)
        .map_err(|error| problem("batch", ConfigCause::Batch(error)))
}

/// Convert all streams and combine them.
fn streams(
    raw: BTreeMap<String, RawStream>,
    raw_match_tags: &[String],
) -> Checked<(DiscoveryStreams, BTreeMap<StreamName, SourceFormat>)> {
    let declared: Result<Vec<_>, _> = collect_all(
        raw.into_iter()
            .map(|(name, raw)| stream(&name, raw)),
    )
    .map_err(NonEmpty::flatten);
    let match_tags: Result<Vec<_>, _> =
        collect_all(raw_match_tags.iter().enumerate().map(
            |(index, name)| {
                tag_name(&item("collection.match_tags", index), name)
            },
        ))
        .map_err(NonEmpty::flatten);
    let match_tags = both(
        distinct("collection.match_tags", raw_match_tags),
        match_tags,
    );
    let (declared, ((), match_tags)) = both(declared, match_tags)?;

    let formats = declared
        .iter()
        .map(|(stream, format)| {
            (stream.definition().name.clone(), format.clone())
        })
        .collect();
    let streams = declared
        .into_iter()
        .map(|(stream, _)| stream);
    let streams = DiscoveryStreams::try_new(streams, match_tags)
        .map_err(|errors| {
            errors.map(|error| ConfigProblem {
                key: stream_set_key(&error).to_owned(),
                cause: Box::new(error.into()),
            })
        })?;
    Ok((streams, formats))
}

/// Return which key declares what `error` refuses.
fn stream_set_key(error: &StreamSetError) -> &'static str {
    match error {
        StreamSetError::DuplicateStream { .. }
        | StreamSetError::NamesDifferInCase { .. }
        | StreamSetError::NoRequiredStream
        | StreamSetError::DestinationClash { .. } => "streams",
        StreamSetError::NoMatchTags
        | StreamSetError::MatchTag { .. }
        | StreamSetError::MatchTagKind { .. } => {
            "collection.match_tags"
        }
    }
}

/// Convert the alignment groups.
///
/// Planning would find an unknown stream as well, but only after all files
/// were read.
fn alignment(
    raw: BTreeMap<String, Vec<String>>,
    streams: &StreamSet,
) -> Checked<Vec<AlignmentGroup>> {
    collect_all(raw.into_iter().map(|(name, members)| {
        let key = format!("alignment.{name}");
        let group = at(&key, GroupName::try_new(name));
        let is_distinct = distinct(&key, &members);
        let members: Result<Vec<_>, _> =
            collect_all(members.into_iter().enumerate().map(
                |(index, member)| {
                    known_stream(&item(&key, index), member, streams)
                },
            ))
            .map_err(NonEmpty::flatten);
        let (group, members) =
            both(group, both(is_distinct, members))?;
        let ((), members) = members;
        at(key, AlignmentGroup::try_new(group, members))
    }))
    .map_err(NonEmpty::flatten)
}

fn known_stream(
    key: &str,
    observed: String,
    streams: &StreamSet,
) -> Checked<StreamName> {
    streams
        .iter()
        .map(|stream| &stream.name)
        .find(|name| name.as_str() == observed)
        .cloned()
        .ok_or_else(|| {
            problem(
                key,
                ConfigCause::Unknown {
                    observed,
                    legal: streams
                        .iter()
                        .map(|stream| stream.name.to_string())
                        .collect(),
                },
            )
        })
}

fn ordering(
    raw: RawOrder,
    streams: &StreamSet,
) -> Checked<OrderingSpec> {
    match (raw.tags, raw.records) {
        (Some(fields), None) => {
            let key = "order.tags";
            let fields: Vec<_> =
                collect_all(fields.into_iter().enumerate().map(
                    |(index, field)| {
                        let key = item(key, index);
                        order_field(&key, field, streams)
                    },
                ))
                .map_err(NonEmpty::flatten)?;
            let fields = listed(key, "tag", fields)?;
            at(key, TagOrder::try_new(fields))
                .map(OrderingSpec::ByTags)
        }
        (None, Some(records)) => {
            let key = "order.records";
            let records: Vec<_> =
                collect_all(records.into_iter().enumerate().map(
                    |(index, record)| {
                        let key = item(key, index);
                        let captures: Vec<_> =
                            collect_all(record.into_iter().map(
                                |(name, value)| {
                                    tag_name(&key, &name)
                                        .map(|name| (name, value))
                                },
                            ))
                            .map_err(NonEmpty::flatten)?;
                        at(
                            key,
                            streams
                                .match_tag_names()
                                .normalize(captures),
                        )
                    },
                ))
                .map_err(NonEmpty::flatten)?;
            let records = listed(key, "record", records)?;
            at(key, ExplicitOrder::try_new(records))
                .map(OrderingSpec::Explicit)
        }
        (tags, records) => Err(choice(
            "order",
            &[
                ("tags", tags.is_some()),
                ("records", records.is_some()),
            ],
        )),
    }
}

/// Convert one tag to sort by, which must be a match tag.
fn order_field(
    key: &str,
    raw: RawOrderField,
    streams: &StreamSet,
) -> Checked<OrderField> {
    let match_tags = streams.match_tag_names();
    let known: Option<&TagName> = match_tags
        .names()
        .find(|name| name.as_str() == raw.tag);
    let Some(name) = known else {
        return Err(problem(
            format!("{key}.tag"),
            ConfigCause::Unknown {
                observed: raw.tag,
                legal: match_tags
                    .names()
                    .map(ToString::to_string)
                    .collect(),
            },
        ));
    };
    Ok(OrderField {
        name: name.clone(),
        direction: match raw.direction {
            RawDirection::Ascending => Direction::Ascending,
            RawDirection::Descending => Direction::Descending,
        },
    })
}
