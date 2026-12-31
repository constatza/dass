//! From one `[streams.<name>]` table to a stream and its adapter.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use dass_domain::accumulate::{both, collect_all};
use dass_domain::datatype::DatatypePolicy;
use dass_domain::diagnostic::Diagnostic;
use dass_domain::operation::CollectionOperation;
use dass_domain::output_target::{OutputError, StreamOutput};
use dass_domain::schema::{TagSchema, TagSpec};
use dass_domain::shape::Axis;
use dass_domain::stream::{StreamDef, StreamMatching, StreamName};
use dass_domain::tag_output::TagOutput;
use dass_domain::tags::TagName;
use nonempty::NonEmpty;

use super::convert::{Checked, at, count, number, problem};
use super::error::{ConfigCause, ConfigProblem};
use super::format::data_type;
use super::raw::{
    RawJoin, RawNumber, RawOperation, RawOperationKind, RawStream,
    RawTag, RawTagOutput,
};
use super::route::route;
use crate::adapter::SourceFormat;
use crate::discovery::{StreamDiscovery, StreamDiscoveryError};

/// The kinds of tags a configuration can name.
const TAG_TYPES: [&str; 4] =
    ["unsigned", "signed", "decimal", "string"];

/// Convert the table of the stream called `name`.
pub(super) fn stream(
    name: &str,
    raw: RawStream,
) -> Checked<(StreamDiscovery, SourceFormat)> {
    let key = format!("streams.{name}");
    let RawStream {
        include,
        exclude,
        pattern,
        tags,
        join,
        format,
        operation,
        output,
        datatype,
        tag_output,
    } = raw;

    let identity = both(
        at(&key, StreamName::try_new(name)),
        tag_schema(&format!("{key}.tags"), tags),
    );
    let operation =
        declared_operation(&key, name, operation.as_ref());
    let route = route(&key, format, output);
    let route = both(operation, route).and_then(
        |(operation, (format, destination))| {
            let datatype =
                datatype.map_or(DatatypePolicy::Exact, |datatype| {
                    DatatypePolicy::Target(data_type(datatype))
                });
            StreamOutput::declare(destination, operation, datatype)
                .map(|output| (format, output))
                .map_err(|error| {
                    problem(
                        format!("{key}.{}", output_key(&error)),
                        error,
                    )
                })
        },
    );

    let ((name, schema), (format, output)) = both(identity, route)?;
    let definition = StreamDef {
        name,
        schema,
        matching: match join {
            RawJoin::Exact => StreamMatching::RequiredExact,
            RawJoin::Inner => StreamMatching::RequiredInner,
            RawJoin::Left => StreamMatching::OptionalLeft,
        },
        output,
        tag_output: match tag_output {
            RawTagOutput::Disabled => TagOutput::Disabled,
            RawTagOutput::Companion => TagOutput::Companion,
        },
    };
    StreamDiscovery::try_new(definition, include, &exclude, &pattern)
        .map(|discovery| (discovery, format))
        .map_err(|findings| {
            findings.map(|finding| ConfigProblem {
                key: files_key(&key, &exclude, &finding),
                cause: Box::new(ConfigCause::Files(finding)),
            })
        })
}

/// Convert the name of a tag.
pub(super) fn tag_name(key: &str, name: &str) -> Checked<TagName> {
    at(key, TagName::try_new(name))
}

/// Return which key of a stream declares what `error` refuses.
fn output_key(error: &OutputError) -> &'static str {
    match error {
        OutputError::TableOperation { .. } => "operation",
        OutputError::TableDatatypeTarget { .. } => "datatype",
        OutputError::PayloadKind { .. }
        | OutputError::TableSchema { .. } => "output",
    }
}

/// Return which key declares the glob or pattern that `finding` refuses.
fn files_key(
    stream: &str,
    exclude: &[String],
    finding: &Diagnostic<StreamDiscoveryError>,
) -> String {
    let key = match finding.cause() {
        StreamDiscoveryError::Pattern { .. } => "pattern",
        StreamDiscoveryError::GlobBackslash { glob }
        | StreamDiscoveryError::UnmatchableGlob { glob, .. }
        | StreamDiscoveryError::InvalidGlob { glob, .. }
            if exclude.contains(glob) =>
        {
            "exclude"
        }
        StreamDiscoveryError::NoInclude
        | StreamDiscoveryError::GlobBackslash { .. }
        | StreamDiscoveryError::UnmatchableGlob { .. }
        | StreamDiscoveryError::InvalidGlob { .. } => "include",
    };
    format!("{stream}.{key}")
}

fn tag_schema(
    key: &str,
    tags: BTreeMap<String, RawTag>,
) -> Checked<TagSchema> {
    let declarations: Vec<_> =
        collect_all(tags.into_iter().map(|(name, tag)| {
            let key = format!("{key}.{name}");
            both(tag_name(&key, &name), tag_spec(&key, tag))
        }))
        .map_err(NonEmpty::flatten)?;
    at(key, TagSchema::try_new(declarations))
}

fn tag_spec(key: &str, raw: RawTag) -> Checked<TagSpec> {
    let (kind, digits) = match raw {
        RawTag::Type(kind) => (kind, None),
        RawTag::Constrained(tag) => (tag.r#type, tag.digits),
    };
    let checked =
        |digits: Option<RawNumber>| -> Checked<Option<NonZeroUsize>> {
            digits
                .map(|digits| {
                    count(&format!("{key}.digits"), digits.0)
                })
                .transpose()
        };
    match kind.as_str() {
        "unsigned" => {
            checked(digits).map(|digits| TagSpec::Unsigned { digits })
        }
        "signed" => {
            checked(digits).map(|digits| TagSpec::Signed { digits })
        }
        "decimal" => {
            checked(digits).map(|digits| TagSpec::Decimal { digits })
        }
        "string" => match digits {
            None => Ok(TagSpec::String),
            Some(RawNumber(observed)) => Err(problem(
                format!("{key}.digits"),
                ConfigCause::DigitsOfText { observed },
            )),
        },
        _ => Err(problem(
            key,
            ConfigCause::Unknown {
                observed: kind,
                legal: TAG_TYPES.map(str::to_owned).to_vec(),
            },
        )),
    }
}

fn declared_operation(
    stream_key: &str,
    stream: &str,
    raw: Option<&RawOperation>,
) -> Checked<CollectionOperation> {
    let key = format!("{stream_key}.operation");
    let Some(&RawOperation {
        kind,
        axis: RawNumber(axis),
    }) = raw
    else {
        return Err(problem(key, ConfigCause::NoOperation));
    };
    let key = format!("{key}.axis");
    match kind {
        RawOperationKind::Concatenate => usize::try_from(axis)
            .map(|axis| CollectionOperation::Concatenate {
                axis: Axis::new(axis),
            })
            .map_err(|_| number(&key, axis, "a whole number from 0")),
        RawOperationKind::Stack if axis == 0 => {
            Ok(CollectionOperation::Stack)
        }
        RawOperationKind::Stack => Err(problem(
            key,
            ConfigCause::StackAxis {
                stream: stream.to_owned(),
                observed: axis,
            },
        )),
    }
}
