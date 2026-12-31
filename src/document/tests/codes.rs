//! One table with every variant of every public error.
//!
//! The macro turns the patterns of an enum into a `match` without a
//! catch-all arm, so a new variant does not compile until it has a row.

use std::collections::BTreeSet;
use std::io;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::PathBuf;

use dass_domain::alignment::{AlignedMembers, AlignmentError};
use dass_domain::batch::BatchError;
use dass_domain::compression::InvalidDeflateLevel;
use dass_domain::count::ByteCount;
use dass_domain::datatype::{DataType, DatatypeError};
use dass_domain::diagnostic::{Cause, Diagnostic, DiagnosticCause};
use dass_domain::join::{JoinError, JoinNotice};
use dass_domain::manifest::{
    InspectionError, ManifestError, RejectionReason,
};
use dass_domain::name::NameError;
use dass_domain::operation::CollectionOperation;
use dass_domain::ordering::OrderingError;
use dass_domain::output_target::{
    DatasetPathError, OutputError, StreamOutput, TableName,
};
use dass_domain::payload::{
    Column, DuplicateColumn, Nullability, Payload, PayloadKind,
    TableSchema,
};
use dass_domain::schema::{SchemaError, TagSchema, TagSpec};
use dass_domain::shape::{Axis, Shape, ShapeError};
use dass_domain::source_path::{SourcePath, SourcePathError};
use dass_domain::source_root::{SourceRootError, SourceRoots};
use dass_domain::stability::{
    Fingerprint, StabilityError, StabilityPolicy,
};
use dass_domain::storage_layout::{ChunkShape, StorageLayoutError};
use dass_domain::stream::{StreamName, StreamSetError};
use dass_domain::tag::{TagError, TagKind};
use dass_domain::tags::TagName;
use nonempty::nonempty;
use tempfile::TempDir;

use crate::adapter::{
    AdapterError, Cell, DelimitedError, DelimitedSpecError, Excerpt,
    ForeignStorage, Hdf5Error, NpyError, SourceDatasetPath,
    SourceDatasetPathError, SourceFileError,
};
use crate::config::{
    ConfigCause, ConfigError, ConfigProblem, StructurePlace,
};
use crate::discovery::{
    AmbiguousBoundary, DiscoveryError, PatternError,
    StreamDiscoveryError, UnmatchableGlob, WalkError,
};
use crate::document::{DocumentError, PathNotUtf8};
use crate::orchestration::{ExecutionError, Interruption, PlanError};
use crate::output::{
    Artifact, ContributionError, CreateError, DestinationError,
    Mismatch, OutputPathError, ProvenanceError, PublishError,
    ReadError, Remains, StagingDirectory, Unfinished, WriteError,
};
use crate::payload::TableError;

/// Build one example for each variant and check its code.
///
/// - `variant => example, "code";` is a failure with a code of its own.
/// - `variant => example, inner;` passes on the code of the error inside,
///   which has a row in its own table.
macro_rules! codes {
    ($rows:ident, $error:ty {
        $($pattern:pat => $example:expr, $code:tt;)+
    }) => {{
        let _every_variant_has_a_row = |error: &$error| match error {
            $($pattern => (),)+
        };
        $(
            let error: $error = $example;
            assert!(matches!(error, $pattern), "{error:?}");
            codes!(@row $rows, error, $code);
        )+
    }};
    (@row $rows:ident, $error:ident, inner) => {
        // The set of all codes is complete only at the end.
        $rows.inner.push($error.code());
    };
    (@row $rows:ident, $error:ident, $code:literal) => {
        assert_eq!($error.code(), $code);
        $rows.own.push(Row {
            code: $code,
            message: $error.to_string(),
        });
    };
}

/// Show one example for each variant of an error that has no code, because
/// it only holds others.
macro_rules! holders {
    ($error:ty { $($pattern:pat => $example:expr, $text:expr;)+ }) => {{
        let _every_variant_has_a_row = |error: &$error| match error {
            $($pattern => (),)+
        };
        $(
            let error: $error = $example;
            assert!(matches!(error, $pattern), "{error:?}");
            assert_eq!(error.to_string(), $text);
        )+
    }};
}

/// A code with the message of the example it was taken from.
struct Row {
    code: &'static str,
    message: String,
}

#[derive(Default)]
struct Rows {
    own: Vec<Row>,
    inner: Vec<&'static str>,
}

fn text() -> String {
    "x".to_owned()
}

fn file() -> PathBuf {
    "x".into()
}

fn failed() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn tag() -> TagName {
    TagName::try_new("run").unwrap()
}

fn stream() -> StreamName {
    StreamName::try_new("a").unwrap()
}

fn source() -> SourcePath {
    SourceRoots::try_new([PathBuf::from("/data")])
        .unwrap()
        .iter()
        .next()
        .unwrap()
        .locate("x")
        .unwrap()
}

fn shape() -> Shape {
    Shape::new(vec![2])
}

fn payload() -> Payload {
    Payload::Array {
        shape: shape(),
        datatype: DataType::F64,
    }
}

fn columns() -> TableSchema {
    TableSchema::try_new(nonempty![Column {
        name: text(),
        datatype: DataType::F64,
        nullability: Nullability::Required,
    }])
    .unwrap()
}

fn cell() -> Cell {
    Cell {
        line: 1,
        column: text(),
        expected: DataType::F64,
        observed: Excerpt::new("y"),
    }
}

fn dataset() -> SourceDatasetPath {
    SourceDatasetPath::try_new("/x").unwrap()
}

fn declarations(rows: &mut Rows) {
    const BYTES: ByteCount = ByteCount::new(1);
    codes!(rows, NameError {
        NameError::Empty => NameError::Empty, "name-empty";
        NameError::UnsafeCharacter { .. } => NameError::UnsafeCharacter { name: text(), character: '/' }, "name-unsafe-character";
        NameError::TooLong { .. } => NameError::TooLong { observed: 2, limit: 1 }, "name-too-long";
        NameError::ReservedDeviceName { .. } => NameError::ReservedDeviceName { name: text() }, "name-reserved";
    });
    codes!(rows, TagError {
        TagError::InvalidNumber { .. } => TagError::InvalidNumber { raw: text(), kind: TagKind::Unsigned }, "tag-invalid-value";
        TagError::InvalidText { .. } => TagError::InvalidText { raw: text() }, "tag-invalid-text";
    });
    codes!(rows, SchemaError {
        SchemaError::DuplicateDeclaration { .. } => SchemaError::DuplicateDeclaration { name: tag() }, "tag-declared-twice";
        SchemaError::UndeclaredTag { .. } => SchemaError::UndeclaredTag { name: tag() }, "tag-undeclared";
        SchemaError::MissingTag { .. } => SchemaError::MissingTag { name: tag() }, "tag-missing";
        SchemaError::DuplicateCapture { .. } => SchemaError::DuplicateCapture { name: tag() }, "tag-captured-twice";
        SchemaError::InvalidValue { .. } => SchemaError::InvalidValue { name: tag(), cause: TagError::InvalidText { raw: text() } }, inner;
        SchemaError::DigitCount { .. } => SchemaError::DigitCount { name: tag(), raw: text(), expected: NonZeroUsize::MIN, observed: 2 }, "tag-digit-count";
        SchemaError::NoMatchTagNames => SchemaError::NoMatchTagNames, "match-tags-empty";
    });
    let output = || {
        Box::new(StreamOutput::Table {
            table: TableName::try_new("t").unwrap(),
        })
    };
    codes!(rows, StreamSetError {
        StreamSetError::DuplicateStream { .. } => StreamSetError::DuplicateStream { name: stream() }, "stream-repeated";
        StreamSetError::NamesDifferInCase { .. } => StreamSetError::NamesDifferInCase { first: stream(), second: stream() }, "stream-names-differ-in-case";
        StreamSetError::NoRequiredStream => StreamSetError::NoRequiredStream, "streams-none-required";
        StreamSetError::NoMatchTags => StreamSetError::NoMatchTags, "match-tags-missing";
        StreamSetError::MatchTag { .. } => StreamSetError::MatchTag { stream: stream(), cause: SchemaError::NoMatchTagNames }, inner;
        StreamSetError::MatchTagKind { .. } => StreamSetError::MatchTagKind { tag: tag(), stream: stream(), observed: TagKind::Signed, reference: stream(), expected: TagKind::Unsigned }, "match-tag-kind";
        StreamSetError::DestinationClash { .. } => StreamSetError::DestinationClash { first: stream(), first_output: output(), second: stream(), second_output: output() }, "stream-outputs-conflict";
    });
    codes!(rows, DatasetPathError {
        DatasetPathError::NotAbsolute { .. } => DatasetPathError::NotAbsolute { path: text() }, "dataset-not-absolute";
        DatasetPathError::Segment { .. } => DatasetPathError::Segment { path: text(), cause: NameError::Empty }, inner;
        DatasetPathError::ReservedGroup { .. } => DatasetPathError::ReservedGroup { path: text(), group: "meta" }, "dataset-group-reserved";
    });
    codes!(rows, InvalidDeflateLevel { InvalidDeflateLevel { .. } => InvalidDeflateLevel { level: 0 }, "deflate-level-invalid"; });
    codes!(rows, DuplicateColumn { DuplicateColumn { .. } => DuplicateColumn { name: text() }, "column-repeated"; });
    codes!(rows, SourcePathError { SourcePathError { .. } => SourcePathError { root: file(), relative: file() }, "source-path-invalid"; });
    codes!(rows, OutputError {
        OutputError::TableOperation { .. } => OutputError::TableOperation { table: TableName::try_new("t").unwrap(), observed: CollectionOperation::Stack }, "output-table-operation";
        OutputError::TableDatatypeTarget { .. } => OutputError::TableDatatypeTarget { table: TableName::try_new("t").unwrap(), target: DataType::F64 }, "output-table-datatype-target";
        OutputError::PayloadKind { .. } => OutputError::PayloadKind { expected: PayloadKind::Array, observed: PayloadKind::Table }, "output-payload-kind";
        OutputError::TableSchema { .. } => OutputError::TableSchema { expected: columns(), observed: columns() }, "output-table-schema";
    });
    codes!(rows, OrderingError {
        OrderingError::NotAMatchTag { .. } => OrderingError::NotAMatchTag { name: tag() }, "order-not-a-match-tag";
        OrderingError::RepeatedField { .. } => OrderingError::RepeatedField { name: tag() }, "order-repeated-field";
        OrderingError::RepeatedRecord { .. } => {
            let tag = tag();
            let names = TagSchema::try_new([(tag.clone(), TagSpec::String)]).unwrap().match_tag_names([&tag]).unwrap();
            OrderingError::RepeatedRecord { tags: names.normalize([(tag, "x")]).unwrap() }
        }, "order-repeated-record";
        OrderingError::UnknownRecord => OrderingError::UnknownRecord, "order-unknown-record";
        OrderingError::UnlistedRecord => OrderingError::UnlistedRecord, "order-unlisted-record";
    });
    codes!(rows, BatchError {
        BatchError::NoLimit => BatchError::NoLimit, "batch-no-limit";
        BatchError::OversizedSource { .. } => BatchError::OversizedSource { size: BYTES, limit: BYTES }, "batch-oversized-source";
        BatchError::SizeOverflow => BatchError::SizeOverflow, "batch-size-overflow";
    });
}

fn planning(rows: &mut Rows) {
    const BYTES: ByteCount = ByteCount::new(1);
    let member = dass_domain::alignment::AlignedMember {
        stream: stream(),
        shape: shape(),
        operation: CollectionOperation::Stack,
        count: None,
    };
    let chunk = || ChunkShape::new(nonempty![NonZeroU64::MIN]);
    codes!(rows, SourceRootError {
        SourceRootError::NoRoots => SourceRootError::NoRoots, "roots-empty";
        SourceRootError::RepeatedRoot { .. } => SourceRootError::RepeatedRoot { path: file() }, "root-repeated";
        SourceRootError::UnknownRoot { .. } => SourceRootError::UnknownRoot { id: source().root().id(), path: file() }, "root-unknown";
    });
    codes!(rows, RejectionReason {
        RejectionReason::PatternMismatch { .. } => RejectionReason::PatternMismatch { pattern: text() }, "candidate-pattern-mismatch";
        RejectionReason::NotUtf8 => RejectionReason::NotUtf8, "candidate-not-utf8";
        RejectionReason::InvalidTags(_) => SchemaError::NoMatchTagNames.into(), inner;
    });
    codes!(rows, ManifestError {
        ManifestError::UnknownStream => ManifestError::UnknownStream, "stream-unknown";
        ManifestError::DuplicateTags { .. } => ManifestError::DuplicateTags { paths: nonempty![source()] }, "tags-duplicate";
        ManifestError::NotInspected => ManifestError::NotInspected, "inspection-missing";
        ManifestError::UnexpectedInspection => ManifestError::UnexpectedInspection, "inspection-unexpected";
    });
    codes!(rows, InspectionError {
        InspectionError::DecodedSizeTooSmall { .. } => InspectionError::DecodedSizeTooSmall { shape: shape(), datatype: DataType::F64, required: BYTES, observed: BYTES }, "inspection-size-too-small";
        InspectionError::SizeOverflow { .. } => InspectionError::SizeOverflow { shape: shape(), datatype: DataType::F64 }, "inspection-size-overflow";
    });
    codes!(rows, JoinError {
        JoinError::MissingRecord => JoinError::MissingRecord, "record-missing";
        JoinError::AmbiguousRecord { .. } => JoinError::AmbiguousRecord { paths: nonempty![source()] }, "record-ambiguous";
        JoinError::EmptyStream => JoinError::EmptyStream, "stream-empty";
        JoinError::NoRecords => JoinError::NoRecords, "records-none";
        JoinError::NeverMatches => JoinError::NeverMatches, "stream-never-matches";
    });
    codes!(rows, JoinNotice {
        JoinNotice::RecordDropped { .. } => JoinNotice::RecordDropped { sources: nonempty![(stream(), source())], missing_from: nonempty![stream()] }, "record-dropped";
        JoinNotice::RecordGap => JoinNotice::RecordGap, "record-gap";
        JoinNotice::StreamAbsent => JoinNotice::StreamAbsent, "stream-absent";
    });
    codes!(rows, AlignmentError {
        AlignmentError::UnknownStream { .. } => AlignmentError::UnknownStream { stream: stream() }, "alignment-unknown-stream";
        AlignmentError::TooFewMembers => AlignmentError::TooFewMembers, "alignment-too-few-members";
        AlignmentError::DuplicateGroup => AlignmentError::DuplicateGroup, "alignment-duplicate-group";
        AlignmentError::MissingRecord => AlignmentError::MissingRecord, "alignment-record-missing";
        AlignmentError::CountMismatch { .. } => AlignmentError::CountMismatch { members: AlignedMembers(nonempty![member.clone()]) }, "alignment-count-mismatch";
    });
    codes!(rows, ShapeError {
        ShapeError::AxisOutOfRange { .. } => ShapeError::AxisOutOfRange { axis: Axis::new(1), rank: 1 }, "shape-axis-out-of-range";
        ShapeError::Incompatible { .. } => ShapeError::Incompatible { input_index: 1, expected: shape(), observed: shape() }, "shape-incompatible";
        ShapeError::DimensionOverflow => ShapeError::DimensionOverflow, "shape-overflow";
    });
    codes!(rows, DatatypeError {
        DatatypeError::Mixed { .. } => DatatypeError::Mixed { expected: DataType::F64, observed: DataType::I8 }, "datatype-mixed";
        DatatypeError::Lossy { .. } => DatatypeError::Lossy { from: DataType::F64, to: DataType::I8 }, "datatype-lossy";
    });
    codes!(rows, StorageLayoutError {
        StorageLayoutError::TooManyDimensions { .. } => StorageLayoutError::TooManyDimensions { shape: shape(), limit: 0 }, "output-rank";
        StorageLayoutError::Rank { .. } => StorageLayoutError::Rank { shape: shape(), chunk: chunk() }, "chunk-rank";
        StorageLayoutError::ChunkTooLarge { .. } => StorageLayoutError::ChunkTooLarge { chunk: chunk(), datatype: DataType::F64, limit: BYTES }, "chunk-too-large";
    });
    codes!(rows, StabilityError {
        StabilityError::PolicyMismatch { .. } => StabilityError::PolicyMismatch { expected: StabilityPolicy::Metadata, observed: StabilityPolicy::Unchecked }, "source-fingerprint-policy";
        StabilityError::SourceChanged { .. } => StabilityError::SourceChanged { expected: Fingerprint::Unchecked, observed: Fingerprint::Unchecked }, "source-changed";
    });
    codes!(rows, Cause {
        Cause::Root(_) => SourceRootError::NoRoots.into(), inner;
        Cause::Rejection(_) => RejectionReason::NotUtf8.into(), inner;
        Cause::Manifest(_) => ManifestError::UnknownStream.into(), inner;
        Cause::Join(_) => JoinError::NoRecords.into(), inner;
        Cause::JoinNotice(_) => JoinNotice::RecordGap.into(), inner;
        Cause::Ordering(_) => OrderingError::UnknownRecord.into(), inner;
        Cause::Alignment(_) => AlignmentError::TooFewMembers.into(), inner;
        Cause::Shape(_) => ShapeError::DimensionOverflow.into(), inner;
        Cause::Datatype(_) => DatatypeError::Lossy { from: DataType::F64, to: DataType::I8 }.into(), inner;
        Cause::Output(_) => OutputError::PayloadKind { expected: PayloadKind::Array, observed: PayloadKind::Table }.into(), inner;
        Cause::Layout(_) => StorageLayoutError::TooManyDimensions { shape: shape(), limit: 0 }.into(), inner;
        Cause::Stability(_) => StabilityError::PolicyMismatch { expected: StabilityPolicy::Metadata, observed: StabilityPolicy::Unchecked }.into(), inner;
        Cause::Batch(_) => BatchError::NoLimit.into(), inner;
    });
}

fn discovery(rows: &mut Rows) {
    codes!(rows, WalkError {
        WalkError::Roots(_) => SourceRootError::NoRoots.into(), inner;
        WalkError::RootUnavailable { .. } => WalkError::RootUnavailable { path: file(), cause: failed() }, "root-unavailable";
        WalkError::RootNotDirectory { .. } => WalkError::RootNotDirectory { path: file() }, "root-not-directory";
        WalkError::OverlappingRoots { .. } => WalkError::OverlappingRoots { first: file(), second: file() }, "roots-overlap";
        WalkError::RootInsideOutput { .. } => WalkError::RootInsideOutput { root: file(), output: file() }, "root-inside-output";
        WalkError::OutputUnavailable { .. } => WalkError::OutputUnavailable { path: file(), cause: failed() }, "output-unavailable";
        WalkError::Unreadable { .. } => WalkError::Unreadable { path: file(), cause: failed() }, "source-tree-unreadable";
        WalkError::LinkLoop { .. } => WalkError::LinkLoop { ancestor: file(), link: file() }, "link-loop";
        WalkError::LinkIntoRoot { .. } => WalkError::LinkIntoRoot { path: file(), target: file(), root: file() }, "link-into-root";
        WalkError::Location(_) => SourcePathError { root: file(), relative: file() }.into(), inner;
    });
    codes!(rows, PatternError {
        PatternError::Backslash { .. } => PatternError::Backslash { character: 1 }, "pattern-backslash";
        PatternError::UnclosedField { .. } => PatternError::UnclosedField { character: 1 }, "pattern-field-unclosed";
        PatternError::UnopenedField { .. } => PatternError::UnopenedField { character: 1 }, "pattern-field-unopened";
        PatternError::InvalidFieldName { .. } => PatternError::InvalidFieldName { character: 1, cause: NameError::Empty }, "pattern-field-name-invalid";
        PatternError::RepeatedField { .. } => PatternError::RepeatedField { field: tag() }, "pattern-field-repeated";
        PatternError::UndeclaredField { .. } => PatternError::UndeclaredField { field: tag() }, "pattern-field-undeclared";
        PatternError::UnusedDeclaration { .. } => PatternError::UnusedDeclaration { tag: tag() }, "pattern-tag-unused";
        PatternError::AmbiguousBoundary { .. } => PatternError::AmbiguousBoundary { token: 1, boundary: AmbiguousBoundary::TwoVariableFields { left: tag(), right: tag() } }, "pattern-ambiguous-boundary";
        PatternError::TooComplex { .. } => PatternError::TooComplex { cause: regex::Error::CompiledTooBig(1) }, "pattern-too-complex";
    });
    codes!(rows, StreamDiscoveryError {
        StreamDiscoveryError::NoInclude => StreamDiscoveryError::NoInclude, "include-empty";
        StreamDiscoveryError::GlobBackslash { .. } => StreamDiscoveryError::GlobBackslash { glob: text() }, "glob-backslash";
        StreamDiscoveryError::UnmatchableGlob { .. } => StreamDiscoveryError::UnmatchableGlob { glob: text(), cause: UnmatchableGlob::Empty }, "glob-unmatchable";
        StreamDiscoveryError::InvalidGlob { .. } => StreamDiscoveryError::InvalidGlob { glob: text(), cause: globset::ErrorKind::UnclosedClass }, "glob-invalid";
        StreamDiscoveryError::Pattern { .. } => StreamDiscoveryError::Pattern { pattern: text(), cause: PatternError::Backslash { character: 1 } }, inner;
    });
}

fn adapters(rows: &mut Rows) {
    const BYTES: ByteCount = ByteCount::new(1);
    let file_error = || SourceFileError::RewrittenWhileReading;
    codes!(rows, TableError {
        TableError::ColumnCount { .. } => TableError::ColumnCount { expected: 1, observed: 2 }, "table-column-count";
        TableError::ColumnName { .. } => TableError::ColumnName { expected: text(), observed: text() }, "table-column-name";
        TableError::ColumnType { .. } => TableError::ColumnType { column: text(), expected: DataType::F64, observed: text() }, "table-column-type";
        TableError::MissingValues { .. } => TableError::MissingValues { column: text(), count: 1 }, "table-values-missing";
        TableError::Frame(_) => TableError::Frame(text()), "table-frame";
    });
    codes!(rows, SourceFileError {
        SourceFileError::Unavailable(_) => SourceFileError::Unavailable(failed()), "source-unavailable";
        SourceFileError::Unreadable(_) => SourceFileError::Unreadable(failed()), "source-unreadable";
        SourceFileError::TooLarge { .. } => SourceFileError::TooLarge { observed: BYTES, limit: BYTES }, "source-too-large";
        SourceFileError::ChangedWhileReading { .. } => SourceFileError::ChangedWhileReading { before: Fingerprint::Unchecked, after: Fingerprint::Unchecked }, "source-changed-while-reading";
        SourceFileError::RewrittenWhileReading => file_error(), "source-rewritten-while-reading";
    });
    codes!(rows, DelimitedSpecError {
        DelimitedSpecError::UnusableCharacter { .. } => DelimitedSpecError::UnusableCharacter { character: '"' }, "format-character-unusable";
        DelimitedSpecError::AmbiguousCharacter { .. } => DelimitedSpecError::AmbiguousCharacter { character: ';' }, "format-character-ambiguous";
        DelimitedSpecError::UnknownColumn { .. } => DelimitedSpecError::UnknownColumn { name: text() }, "format-column-unknown";
        DelimitedSpecError::RepeatedColumn { .. } => DelimitedSpecError::RepeatedColumn { name: text() }, "format-column-repeated";
    });
    codes!(rows, DelimitedError {
        DelimitedError::NotUtf8 { .. } => DelimitedError::NotUtf8 { line: 1 }, "text-not-utf8";
        DelimitedError::RepeatedByteOrderMark => DelimitedError::RepeatedByteOrderMark, "text-repeated-byte-order-mark";
        DelimitedError::Empty => DelimitedError::Empty, "text-empty";
        DelimitedError::BlankLine { .. } => DelimitedError::BlankLine { line: 1 }, "text-blank-line";
        DelimitedError::LoneCarriageReturn { .. } => DelimitedError::LoneCarriageReturn { line: 1 }, "text-lone-carriage-return";
        DelimitedError::Quoting { .. } => DelimitedError::Quoting { line: 1, position: 1 }, "text-quoting";
        DelimitedError::Parser { .. } => DelimitedError::Parser { line: 1, reason: text() }, "text-parser";
        DelimitedError::HeaderLength { .. } => DelimitedError::HeaderLength { line: 1, expected: 1, observed: 2 }, "text-header-length";
        DelimitedError::HeaderName { .. } => DelimitedError::HeaderName { line: 1, position: 1, expected: text(), observed: Excerpt::new("y") }, "text-header-name";
        DelimitedError::RepeatedName { .. } => DelimitedError::RepeatedName { line: 1, cause: DuplicateColumn { name: text() } }, "text-header-repeated-name";
        DelimitedError::UnknownColumn { .. } => DelimitedError::UnknownColumn { line: 1, name: text() }, "text-column-unknown";
        DelimitedError::FieldCount { .. } => DelimitedError::FieldCount { line: 1, expected: 1, observed: 2 }, "text-field-count";
        DelimitedError::MissingValue(_) => DelimitedError::MissingValue(cell()), "text-value-missing";
        DelimitedError::InvalidValue(_) => DelimitedError::InvalidValue(cell()), "text-value-invalid";
        DelimitedError::OutOfRange(_) => DelimitedError::OutOfRange(cell()), "text-value-out-of-range";
        DelimitedError::TextTooLong { .. } => DelimitedError::TextTooLong { line: 1, column: text(), limit: 1 }, "text-value-too-long";
        DelimitedError::TooManyRows { .. } => DelimitedError::TooManyRows { line: 1, limit: 1 }, "text-too-many-rows";
        DelimitedError::Table(_) => TableError::Frame(text()).into(), inner;
    });
    codes!(rows, NpyError {
        NpyError::Header { .. } => NpyError::Header { reason: text() }, "npy-header";
        NpyError::HeaderTooLong { .. } => NpyError::HeaderTooLong { observed: BYTES, limit: BYTES }, "npy-header-too-long";
        NpyError::HeaderTooNested { .. } => NpyError::HeaderTooNested { limit: 1 }, "npy-header-too-nested";
        NpyError::UnsupportedType { .. } => NpyError::UnsupportedType { descriptor: Excerpt::new("y") }, "npy-type-unsupported";
        NpyError::Length { .. } => NpyError::Length { expected: BYTES, observed: BYTES }, "npy-length";
        NpyError::InvalidElement { .. } => NpyError::InvalidElement { reason: text() }, "npy-element-invalid";
    });
    codes!(rows, SourceDatasetPathError {
        SourceDatasetPathError::NotAbsolute { .. } => SourceDatasetPathError::NotAbsolute { path: text() }, "source-dataset-not-absolute";
        SourceDatasetPathError::EmptyName { .. } => SourceDatasetPathError::EmptyName { path: text() }, "source-dataset-empty-name";
        SourceDatasetPathError::NullCharacter { .. } => SourceDatasetPathError::NullCharacter { path: text() }, "source-dataset-null-character";
    });
    codes!(rows, Hdf5Error {
        Hdf5Error::NotOpened { .. } => Hdf5Error::NotOpened { reason: text() }, "hdf5-not-opened";
        Hdf5Error::Missing { .. } => Hdf5Error::Missing { dataset: dataset(), missing: text() }, "hdf5-dataset-missing";
        Hdf5Error::NotADataset { .. } => Hdf5Error::NotADataset { dataset: dataset(), observed: "group" }, "hdf5-not-a-dataset";
        Hdf5Error::NullDataspace { .. } => Hdf5Error::NullDataspace { dataset: dataset() }, "hdf5-null-dataspace";
        Hdf5Error::NeverWritten { .. } => Hdf5Error::NeverWritten { dataset: dataset() }, "hdf5-never-written";
        Hdf5Error::PartlyWritten { .. } => Hdf5Error::PartlyWritten { dataset: dataset(), allocated: 1, expected: 2 }, "hdf5-partly-written";
        Hdf5Error::StoredElsewhere { .. } => Hdf5Error::StoredElsewhere { dataset: dataset(), place: ForeignStorage::VirtualDataset }, "hdf5-stored-elsewhere";
        Hdf5Error::FilterUnavailable { .. } => Hdf5Error::FilterUnavailable { dataset: dataset(), filter: text() }, "hdf5-filter-unavailable";
        Hdf5Error::UnsupportedType { .. } => Hdf5Error::UnsupportedType { dataset: dataset(), observed: text() }, "hdf5-type-unsupported";
        Hdf5Error::InvalidBoolean { .. } => Hdf5Error::InvalidBoolean { dataset: dataset(), index: 1, observed: 2 }, "hdf5-boolean-invalid";
        Hdf5Error::NotUtf8 { .. } => Hdf5Error::NotUtf8 { dataset: dataset(), index: 1 }, "hdf5-not-utf8";
        Hdf5Error::NullCharacter { .. } => Hdf5Error::NullCharacter { dataset: dataset(), index: 1 }, "hdf5-null-character";
        Hdf5Error::MissingText { .. } => Hdf5Error::MissingText { dataset: dataset(), index: 1 }, "hdf5-text-missing";
        Hdf5Error::Library { .. } => Hdf5Error::Library { dataset: dataset(), reason: text() }, "hdf5-library";
    });
    codes!(rows, AdapterError {
        AdapterError::File(_) => file_error().into(), inner;
        AdapterError::Delimited(_) => DelimitedError::Empty.into(), inner;
        AdapterError::Npy(_) => NpyError::HeaderTooNested { limit: 1 }.into(), inner;
        AdapterError::Hdf5(_) => Hdf5Error::NotOpened { reason: text() }.into(), inner;
        AdapterError::Inspection(_) => InspectionError::SizeOverflow { shape: shape(), datatype: DataType::F64 }.into(), inner;
        AdapterError::SizeOverflow => AdapterError::SizeOverflow, "source-size-overflow";
        AdapterError::Dimensions { .. } => AdapterError::Dimensions { shape: Excerpt::new("y") }, "source-dimensions";
        AdapterError::Changed(_) => AdapterError::Changed(Box::new(JoinError::NoRecords.into())), inner;
        AdapterError::NotAsPlanned { .. } => AdapterError::NotAsPlanned { expected: Box::new(payload()), observed: Box::new(payload()) }, "source-not-as-planned";
        AdapterError::TooMuchMemory { .. } => AdapterError::TooMuchMemory { observed: BYTES, limit: BYTES }, "source-too-much-memory";
        AdapterError::Panicked { .. } => AdapterError::Panicked { reason: Excerpt::new("y"), place: None }, "source-library-panic";
    });
}

fn taken() -> DestinationError {
    DestinationError::Exists { path: file() }
}

fn output(rows: &mut Rows) {
    codes!(rows, OutputPathError {
        OutputPathError::Unnamed { .. } => OutputPathError::Unnamed { path: file() }, "output-unnamed";
        OutputPathError::Reserved { .. } => OutputPathError::Reserved { name: "x".into() }, "output-name-reserved";
        OutputPathError::NameTooLong { .. } => OutputPathError::NameTooLong { name: "x".into(), observed: 2, limit: 1 }, "output-name-too-long";
    });
    codes!(rows, DestinationError {
        DestinationError::Exists { .. } => taken(), "output-exists";
        DestinationError::Unfinished { .. } => DestinationError::Unfinished { path: file() }, "output-unfinished";
        DestinationError::NoParent { .. } => DestinationError::NoParent { path: file() }, "output-parent-missing";
        DestinationError::Unknown { .. } => DestinationError::Unknown { path: file(), cause: failed() }, "output-unknown";
    });
    codes!(rows, ContributionError {
        ContributionError::Foreign => ContributionError::Foreign, "contribution-foreign";
        ContributionError::Repeated => ContributionError::Repeated, "contribution-repeated";
        ContributionError::NotDue { .. } => ContributionError::NotDue { due: text() }, "contribution-not-due";
        ContributionError::NotAsPlanned { .. } => ContributionError::NotAsPlanned { expected: Box::new(payload()), observed: Box::new(payload()) }, "contribution-not-as-planned";
        ContributionError::Datatype(_) => DatatypeError::Lossy { from: DataType::F64, to: DataType::I8 }.into(), inner;
        ContributionError::Columns(_) => TableError::Frame(text()).into(), inner;
        ContributionError::Missing { .. } => ContributionError::Missing { first: text(), count: 1 }, "contribution-missing";
    });
    codes!(rows, ProvenanceError {
        ProvenanceError::PathNotUtf8 { .. } => ProvenanceError::PathNotUtf8 { path: file() }, "provenance-path-not-utf8";
        ProvenanceError::TimeOutOfRange { .. } => ProvenanceError::TimeOutOfRange { path: file() }, "provenance-time-out-of-range";
        ProvenanceError::TagNotAsDeclared { .. } => ProvenanceError::TagNotAsDeclared { stream: stream(), tag: tag() }, "provenance-tag-not-as-declared";
    });
    codes!(rows, WriteError {
        WriteError::Destination(_) => taken().into(), inner;
        WriteError::Contribution(_) => ContributionError::Foreign.into(), inner;
        WriteError::RunFact { .. } => WriteError::RunFact { fact: "tool version", offset: 1 }, "output-run-fact";
        WriteError::Provenance(_) => ProvenanceError::TimeOutOfRange { path: file() }.into(), inner;
        WriteError::Record { .. } => WriteError::Record { reason: text() }, "output-record";
        WriteError::File { .. } => WriteError::File { action: "write", path: file(), cause: failed() }, "output-file";
        WriteError::Hdf5 { .. } => WriteError::Hdf5 { object: text(), reason: text() }, "output-hdf5";
        WriteError::NullCharacter { .. } => WriteError::NullCharacter { object: text(), index: 1 }, "output-null-character";
        WriteError::Parquet { .. } => WriteError::Parquet { artifact: Artifact::Provenance, reason: text() }, "output-parquet";
        WriteError::Verification(_) => WriteError::Verification(Box::new(nonempty![Mismatch::MissingFile { path: file() }])), "output-not-as-planned";
    });
    let changed = || DocumentError::SchemaVersion {
        expected: 1,
        observed: 2,
    };
    codes!(rows, ReadError {
        ReadError::Access(_) => WriteError::Record { reason: text() }.into(), inner;
        ReadError::NoRecord { .. } => ReadError::NoRecord { path: file() }, "collection-absent";
        ReadError::Unfinished { .. } => ReadError::Unfinished { path: file(), reason: Unfinished::NotWritten }, "collection-incomplete";
        ReadError::Record { .. } => ReadError::Record { path: file(), cause: changed() }, inner;
        ReadError::Damaged(_) => ReadError::Damaged(Box::new(nonempty![Mismatch::MissingFile { path: file() }])), "collection-damaged";
    });
    codes!(rows, DocumentError {
        DocumentError::Path(_) => PathNotUtf8 { path: file() }.into(), "document-path-not-utf8";
        DocumentError::Unwritable { .. } => DocumentError::Unwritable { reason: text() }, "document-unwritable";
        DocumentError::SchemaVersion { .. } => DocumentError::SchemaVersion { expected: 1, observed: 2 }, "document-schema-version";
        DocumentError::Malformed { .. } => DocumentError::Malformed { reason: text() }, "document-malformed";
    });
}

fn configuration(rows: &mut Rows) {
    codes!(rows, ConfigCause {
        ConfigCause::SchemaVersion { .. } => ConfigCause::SchemaVersion { observed: 2, legal: 1 }, "config-schema-version";
        ConfigCause::Number { .. } => ConfigCause::Number { observed: 0, legal: "1 or more" }, "config-number";
        ConfigCause::Unknown { .. } => ConfigCause::Unknown { observed: text(), legal: vec![text()] }, "config-choice-unknown";
        ConfigCause::Repeated { .. } => ConfigCause::Repeated { observed: text() }, "config-repeated";
        ConfigCause::Choice { .. } => ConfigCause::Choice { observed: vec![], legal: vec!["x"] }, "config-choice-count";
        ConfigCause::OutputOfTables { .. } => ConfigCause::OutputOfTables { format: "csv" }, "config-output-of-tables";
        ConfigCause::OutputOfArrays { .. } => ConfigCause::OutputOfArrays { format: "npy" }, "config-output-of-arrays";
        ConfigCause::EmptyPath => ConfigCause::EmptyPath, "config-path-empty";
        ConfigCause::OutputPath(_) => OutputPathError::Unnamed { path: file() }.into(), inner;
        ConfigCause::EmptyList { .. } => ConfigCause::EmptyList { item: "root" }, "config-list-empty";
        ConfigCause::NoOperation => ConfigCause::NoOperation, "config-operation-missing";
        ConfigCause::StackAxis { .. } => ConfigCause::StackAxis { stream: text(), observed: 1 }, "config-stack-axis";
        ConfigCause::NoDelimiter => ConfigCause::NoDelimiter, "config-delimiter-missing";
        ConfigCause::Columns { .. } => ConfigCause::Columns { observed: "none" }, "config-columns-choice";
        ConfigCause::HeaderRequired => ConfigCause::HeaderRequired, "config-header-required";
        ConfigCause::TwoChunkings => ConfigCause::TwoChunkings, "config-two-chunkings";
        ConfigCause::DigitsOfText { .. } => ConfigCause::DigitsOfText { observed: 1 }, "config-digits-of-text";
        ConfigCause::Batch(_) => ConfigCause::Batch(BatchError::NoLimit), inner;
        ConfigCause::Name(_) => NameError::Empty.into(), inner;
        ConfigCause::Compression(_) => InvalidDeflateLevel { level: 0 }.into(), inner;
        ConfigCause::Tags(_) => SchemaError::NoMatchTagNames.into(), inner;
        ConfigCause::OutputDataset(_) => DatasetPathError::NotAbsolute { path: text() }.into(), inner;
        ConfigCause::SourceDataset(_) => SourceDatasetPathError::EmptyName { path: text() }.into(), inner;
        ConfigCause::Delimited(_) => DelimitedSpecError::UnknownColumn { name: text() }.into(), inner;
        ConfigCause::Column(_) => DuplicateColumn { name: text() }.into(), inner;
        ConfigCause::Output(_) => OutputError::PayloadKind { expected: PayloadKind::Array, observed: PayloadKind::Table }.into(), inner;
        ConfigCause::Ordering(_) => OrderingError::UnknownRecord.into(), inner;
        ConfigCause::Alignment(_) => AlignmentError::TooFewMembers.into(), inner;
        ConfigCause::Streams(_) => StreamSetError::NoMatchTags.into(), inner;
        ConfigCause::Files(_) => ConfigCause::Files(Diagnostic::new(StreamDiscoveryError::NoInclude)), inner;
    });
    rows.own.push(Row {
        code: ConfigError::STRUCTURE,
        message: text(),
    });
}

/// Whoever reads a code can rely on it to mean one thing.
#[test]
fn every_error_variant_has_a_code_of_its_own() {
    let mut rows = Rows::default();
    for table in [
        declarations,
        planning,
        discovery,
        adapters,
        output,
        configuration,
    ] {
        table(&mut rows);
    }

    let codes: BTreeSet<_> = rows
        .own
        .iter()
        .map(|row| row.code)
        .collect();
    for Row { code, message } in &rows.own {
        assert_eq!(
            rows.own
                .iter()
                .filter(|row| row.code == *code)
                .count(),
            1,
            "{code}"
        );
        assert!(
            code.bytes().all(|byte| byte == b'-'
                || byte.is_ascii_lowercase()
                || byte.is_ascii_digit()),
            "{code}"
        );
        assert!(!message.is_empty(), "{code}");
    }
    for code in rows.inner {
        assert!(codes.contains(code), "{code}");
    }
}

/// These errors have no code, because each holds one that has.
#[test]
fn every_error_that_holds_another_shows_it() {
    let cause = || WriteError::from(taken());
    let shown = taken().to_string();
    let finding = || Diagnostic::<WriteError>::new(cause());
    let walk = || {
        nonempty![Diagnostic::new(WalkError::RootNotDirectory {
            path: file()
        })]
    };
    let rules = || nonempty![Diagnostic::new(JoinError::NoRecords)];
    let unreadable = || Diagnostic::new(AdapterError::SizeOverflow);
    let place = TempDir::new().unwrap();
    let staging =
        StagingDirectory::create(&place.path().join("x")).unwrap();
    let structure = || ConfigError::Structure {
        place: StructurePlace::Key(text()),
        message: text(),
    };

    holders!(ConfigError {
        ConfigError::Structure { .. } => structure(), "`x`: x";
        ConfigError::Values(_) => ConfigError::Values(nonempty![ConfigProblem { key: text(), cause: Box::new(ConfigCause::EmptyPath) }]), format!("`x`: {}", ConfigCause::EmptyPath);
    });
    holders!(DiscoveryError {
        DiscoveryError::Walk(_) => DiscoveryError::Walk(walk()), walk().head.to_string();
        DiscoveryError::Manifest(_) => DiscoveryError::Manifest(rules()), rules().head.to_string();
    });
    holders!(PlanError {
        PlanError::Sources { .. } => PlanError::Sources { unreadable: nonempty![unreadable()], rejected: vec![] }, unreadable().to_string();
        PlanError::Rules(_) => PlanError::Rules(rules()), rules().head.to_string();
    });
    holders!(Interruption {
        Interruption::Output(_) => Interruption::Output(cause()), shown;
        Interruption::Load(_) => unreadable().into(), unreadable().to_string();
        Interruption::Write(_) => Interruption::Write(finding()), finding().to_string();
    });
    holders!(CreateError {
        CreateError::Refused(_) => CreateError::Refused(cause()), shown;
        CreateError::NotWithdrawn { .. } => CreateError::NotWithdrawn { staging: file(), cause: taken(), obstacle: failed() }, shown;
        CreateError::Interrupted { .. } => CreateError::Interrupted { staging: staging.clone(), cause: cause() }, shown;
    });
    holders!(PublishError {
        PublishError::Unconfirmed(_) => PublishError::Unconfirmed(cause()), shown;
        PublishError::Unnamed(_) => PublishError::Unnamed(cause()), shown;
    });
    holders!(ExecutionError {
        ExecutionError::NotStarted(_) => ExecutionError::NotStarted(cause()), shown;
        ExecutionError::NotWithdrawn { .. } => ExecutionError::NotWithdrawn { staging: file(), cause: taken(), obstacle: failed() }, shown;
        ExecutionError::Unfinished { .. } => ExecutionError::Unfinished { staging: Remains::Own(file()), cause: Interruption::Output(cause()) }, shown;
        ExecutionError::Unconfirmed { .. } => ExecutionError::Unconfirmed { staging: Remains::Lost(file()), cause: cause() }, shown;
        ExecutionError::Unpublished { .. } => ExecutionError::Unpublished { staging: Remains::Unknown(file()), cause: cause() }, shown;
    });
}
