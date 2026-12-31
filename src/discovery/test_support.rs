//! Small constructors shared by the unit tests of discovery.

use dass_domain::compression::ArrayCompression;
use dass_domain::count::ByteCount;
use dass_domain::datatype::DatatypePolicy;
use dass_domain::operation::CollectionOperation;
use dass_domain::output_target::{DatasetPath, StreamOutput};
use dass_domain::schema::{TagSchema, TagSpec};
use dass_domain::storage_layout::Chunking;
use dass_domain::stream::{StreamDef, StreamMatching, StreamName};
use dass_domain::tag_output::TagOutput;
use dass_domain::tags::TagName;

/// An unsigned tag of any length.
pub(super) const UNSIGNED: TagSpec =
    TagSpec::Unsigned { digits: None };

pub(super) fn tag(name: &str) -> TagName {
    TagName::try_new(name).unwrap()
}

pub(super) fn schema(declarations: &[(&str, TagSpec)]) -> TagSchema {
    TagSchema::try_new(
        declarations
            .iter()
            .map(|(name, spec)| (tag(name), spec.clone())),
    )
    .unwrap()
}

/// A required array stream with these tags.
pub(super) fn stream(
    name: &str,
    declarations: &[(&str, TagSpec)],
) -> StreamDef {
    StreamDef {
        name: StreamName::try_new(name).unwrap(),
        schema: schema(declarations),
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
