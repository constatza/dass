use dass_domain::compression::{ArrayCompression, DeflateLevel};
use dass_domain::datatype::{DataType, DatatypePolicy};
use dass_domain::operation::CollectionOperation;
use dass_domain::output_target::StreamOutput;
use dass_domain::payload::Nullability;
use dass_domain::shape::Axis;
use dass_domain::storage_layout::{ChunkShape, Chunking};
use dass_domain::stream::{StreamDef, StreamMatching};
use dass_domain::tag_output::TagOutput;

use super::route::DEFAULT_CHUNK_SIZE;
use super::*;
use crate::adapter::{DelimitedSpec, FileColumns, Header, Selection};

/// Two streams that can be collected; tests change single lines of it.
const VALID: &str = r#"
schema_version = 1

[collection]
name = "experiment"
roots = ["data"]
output = "collected"
match_tags = ["sample"]

[batch]
max_files = 2

[order]
tags = [{ tag = "sample" }]

[alignment]
examples = ["features", "targets"]

[streams.features]
include = ["features-*.csv"]
pattern = "features-{sample}.csv"
tags = { sample = "unsigned" }
format = { csv = { header = true, every_column = { type = "f64" } } }
operation = { kind = "concatenate", axis = 0 }
output = { parquet = { table = "features" } }

[streams.targets]
include = ["targets-*.npy"]
pattern = "targets-{sample}.npy"
tags = { sample = "unsigned" }
format = "npy"
operation = { kind = "stack", axis = 0 }
output = { hdf5 = { dataset = "/data/targets" } }
"#;

fn parse(text: &str) -> Result<Configuration, ConfigError> {
    Configuration::parse(text, Path::new("/work"))
}

/// Replace one line of [`VALID`], or remove it.
fn changed(line: &str, replacement: &str) -> String {
    assert_eq!(VALID.matches(line).count(), 1, "{line}");
    VALID.replace(line, replacement)
}

/// Return the messages for [`VALID`] with one line changed.
fn problems(line: &str, replacement: &str) -> Vec<String> {
    match parse(&changed(line, replacement)).unwrap_err() {
        ConfigError::Values(problems) => problems
            .iter()
            .map(ToString::to_string)
            .collect(),
        error @ ConfigError::Structure { .. } => panic!("{error}"),
    }
}

/// Return the key and the message of a file with another structure.
fn structure(text: &str) -> (String, String) {
    match parse(text).unwrap_err() {
        ConfigError::Structure { place, message } => {
            (place.to_string(), message)
        }
        error @ ConfigError::Values(_) => panic!("{error}"),
    }
}

fn definition<'c>(
    configuration: &'c Configuration,
    name: &str,
) -> &'c StreamDef {
    configuration
        .streams()
        .set()
        .iter()
        .find(|stream| stream.name.as_str() == name)
        .unwrap()
}

/// Return the declaration of the CSV files of `features`.
fn csv(text: &str) -> DelimitedSpec {
    let configuration = parse(text).unwrap();
    let (_, format) = configuration.formats().next().unwrap();
    let SourceFormat::Csv(spec) = format else {
        panic!("{format:?}");
    };
    spec.clone()
}

#[test]
fn defaults_are_the_strict_choices() {
    let configuration = parse(VALID).unwrap();

    assert_eq!(configuration.text(), VALID);
    assert_eq!(configuration.collection().as_str(), "experiment");
    assert_eq!(
        configuration.batch_limits(),
        BatchLimits::Files(2.try_into().unwrap())
    );
    assert_eq!(configuration.stability(), StabilityPolicy::Metadata);
    assert_eq!(
        configuration.roots().head.policy,
        WalkPolicy::default()
    );
    let features = definition(&configuration, "features");
    assert_eq!(features.matching, StreamMatching::RequiredExact);
    assert_eq!(features.tag_output, TagOutput::Disabled);
    let targets = definition(&configuration, "targets");
    let StreamOutput::Array {
        operation,
        datatype,
        chunking,
        compression,
        ..
    } = &targets.output
    else {
        panic!("{:?}", targets.output);
    };
    assert_eq!(*operation, CollectionOperation::Stack);
    assert_eq!(*datatype, DatatypePolicy::Exact);
    assert_eq!(*chunking, Chunking::TargetSize(DEFAULT_CHUNK_SIZE));
    assert_eq!(*compression, ArrayCompression::None);
    let formats: Vec<_> = configuration
        .formats()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(formats, ["features", "targets"]);
}

#[test]
fn every_optional_setting_is_taken_over() {
    let text = VALID
        .replace("max_files = 2", "max_files = 2\nmax_bytes = 4096")
        .replace(
            "match_tags = [\"sample\"]",
            "match_tags = [\"sample\"]\nsource_check = \"hash\"\n\
             [discovery]\nmax_depth = 1\nhidden = \"include\"\n\
             links = \"follow\"",
        )
        .replace(
            "{ tag = \"sample\" }",
            "{ tag = \"sample\", direction = \"descending\" }",
        )
        .replace(
            "axis = 0 }\noutput = { hdf5 = { dataset = \"/data/targets\" } }",
            "axis = 0 }\ndatatype = \"f64\"\njoin = \"left\"\n\
             tag_output = \"companion\"\n\
             output = { hdf5 = { dataset = \"/data/targets\", \
             chunk_bytes = 512, compression = { deflate = 4 } } }",
        );
    let configuration = parse(&text).unwrap();

    assert_eq!(
        configuration.batch_limits(),
        BatchLimits::FilesAndBytes {
            files: 2.try_into().unwrap(),
            bytes: ByteCount::new(4096),
        }
    );
    assert_eq!(
        configuration.stability(),
        StabilityPolicy::ContentHash
    );
    assert_eq!(
        configuration.roots().head.policy,
        WalkPolicy {
            depth: TraversalDepth::ROOT_ONLY,
            hidden: HiddenFiles::Include,
            links: SymbolicLinks::Follow,
        }
    );
    let OrderingSpec::ByTags(order) = configuration.ordering() else {
        panic!("{:?}", configuration.ordering());
    };
    assert_eq!(order.fields().head.direction, Direction::Descending);
    let targets = definition(&configuration, "targets");
    assert_eq!(targets.matching, StreamMatching::OptionalLeft);
    assert_eq!(targets.tag_output, TagOutput::Companion);
    let StreamOutput::Array {
        datatype,
        chunking,
        compression,
        ..
    } = &targets.output
    else {
        panic!("{:?}", targets.output);
    };
    assert_eq!(*datatype, DatatypePolicy::Target(DataType::F64));
    assert_eq!(*chunking, Chunking::TargetSize(ByteCount::new(512)));
    assert_eq!(
        *compression,
        ArrayCompression::Deflate(DeflateLevel::try_new(4).unwrap())
    );
}

#[test]
fn relative_paths_start_at_the_directory_of_the_file() {
    let text = changed(
        "roots = [\"data\"]",
        "roots = [\"data\", \"/other\"]",
    );
    let configuration = parse(&text).unwrap();
    let roots: Vec<_> = configuration
        .roots()
        .iter()
        .map(|root| root.path.as_path())
        .collect();

    assert_eq!(roots, [Path::new("/work/data"), Path::new("/other")]);
    assert_eq!(
        configuration.output().path(),
        Path::new("/work/collected")
    );
}

#[test]
fn only_schema_version_1_is_read() {
    assert_eq!(
        problems("schema_version = 1", "schema_version = 2"),
        [
            "`schema_version`: schema version 2 is not supported; the only legal value is 1"
        ]
    );
    // The version is reported before keys that only the other one has.
    assert_eq!(
        problems("schema_version = 1", "schema_version = 2\nnew = 1")
            .len(),
        1
    );
    let (_, message) = structure(&changed("schema_version = 1", ""));
    assert!(
        message.contains("missing field `schema_version`"),
        "{message}"
    );
}

#[test]
fn a_wrong_structure_names_the_key_and_what_is_legal() {
    for (line, replacement, key, parts) in [
        (
            "name = \"experiment\"",
            "",
            "collection",
            ["missing field `name`", "[collection]"],
        ),
        (
            "name = \"experiment\"",
            "name = \"experiment\"\ntitle = 1",
            "collection",
            ["unknown field `title`", "`match_tags`"],
        ),
        (
            "roots = [\"data\"]",
            "roots = [\n  1,\n]",
            "collection.roots[0]",
            ["integer `1`", "expected"],
        ),
        (
            "max_files = 2",
            "max_flies = 2",
            "batch",
            ["`max_flies`", "`max_files`"],
        ),
        (
            "{ tag = \"sample\" }",
            "{ tag = \"sample\", direction = \"down\" }",
            "order.tags[0].direction",
            ["\"down\"", "\"ascending\" or \"descending\""],
        ),
        (
            "{ kind = \"stack\", axis = 0 }",
            "{ kind = \"copy\", axis = 0 }",
            "streams.targets.operation.kind",
            ["\"copy\"", "\"concatenate\" or \"stack\""],
        ),
        (
            "{ kind = \"stack\", axis = 0 }",
            "{ kind = \"stack\" }",
            "streams.targets.operation",
            ["missing field `axis`", "kind = \"stack\""],
        ),
        (
            "format = \"npy\"",
            "format = \"xlsx\"",
            "streams.targets.format",
            ["\"xlsx\"", "\"npy\" or a table with one of `csv`"],
        ),
        (
            "format = \"npy\"",
            "format = { cvs = {} }",
            "streams.targets.format",
            ["`cvs`", "`csv`"],
        ),
        (
            "output = { parquet = { table = \"features\" } }",
            "output = \"parquet\"",
            "streams.features.output",
            ["\"parquet\"", "{ parquet = { table = \"x\" } }"],
        ),
        (
            "[batch]\nmax_files = 2",
            "[batch]\nmax_files = 2\n[batches]",
            "batches",
            ["`batches`", "`batch`"],
        ),
        (
            "format = \"npy\"",
            "format = { hdf5 = { dataset = \"/x\", path = 1 } }",
            "streams.targets.format.hdf5",
            ["unknown field `path`", "expected `dataset`"],
        ),
        (
            "{ type = \"f64\" }",
            "{ type = \"float\" }",
            "streams.features.format.csv.every_column.type",
            ["\"float\"", "\"f64\""],
        ),
        (
            "tags = { sample = \"unsigned\" }\nformat = \"npy\"",
            "tags = { sample = 3 }\nformat = \"npy\"",
            "streams.targets.tags.sample",
            ["sample = 3", "type = \"unsigned\", digits = 3"],
        ),
    ] {
        let (observed, message) =
            structure(&changed(line, replacement));

        assert!(observed.starts_with(key), "{observed}: {message}");
        for part in parts {
            assert!(message.contains(part), "{part} in {message}");
        }
    }
}

/// A person who writes a value where a table belongs needs to see a legal
/// table, and not what the program calls it.
#[test]
fn a_value_in_the_place_of_a_table_is_answered_with_a_legal_one() {
    for (line, replacement, key, legal) in [
        (
            "{ kind = \"stack\", axis = 0 }",
            "\"stack\"",
            "streams.targets.operation",
            "expected a table such as { kind = \"concatenate\", axis = 0 }",
        ),
        (
            "{ tag = \"sample\" }",
            "\"sample\"",
            "order.tags[0]",
            "expected a table such as { tag = \"sample\", direction = \"descending\" }",
        ),
        (
            "{ type = \"f64\" }",
            "\"f64\"",
            "streams.features.format.csv.every_column",
            "expected a table such as { type = \"f64\", nullable = true }",
        ),
        (
            "every_column = { type = \"f64\" }",
            "columns = [\"x\"]",
            "streams.features.format.csv.columns[0]",
            "expected a table such as { name = \"x\", type = \"f64\" }",
        ),
        (
            "{ header = true, every_column = { type = \"f64\" } }",
            "true",
            "streams.features.format.csv",
            "expected a table such as { header = true, every_column = { type = \"f64\" } }",
        ),
        (
            "{ table = \"features\" }",
            "\"features\"",
            "streams.features.output.parquet",
            "expected a table such as { table = \"x\" }",
        ),
        (
            "{ dataset = \"/data/targets\" }",
            "\"/data/targets\"",
            "streams.targets.output.hdf5",
            "expected a table such as { dataset = \"/x\" }",
        ),
        (
            "format = \"npy\"",
            "format = { hdf5 = \"/x\" }",
            "streams.targets.format.hdf5",
            "expected a table such as { dataset = \"/x\" }",
        ),
        (
            "schema_version = 1",
            "schema_version = 1\ndiscovery = 3",
            "discovery",
            "expected a table such as { max_depth = 2, hidden = \"include\" }",
        ),
        (
            "[order]\ntags = [{ tag = \"sample\" }]",
            "[streams]\nmore = 1",
            "streams.more",
            "expected a table such as [streams.features]",
        ),
        (
            "[order]\ntags = [{ tag = \"sample\" }]",
            "",
            "top level",
            "missing field `order`",
        ),
    ] {
        let (observed, message) =
            structure(&changed(line, replacement));

        assert_eq!(observed, key, "{message}");
        assert!(message.contains(legal), "{message}");
        assert!(!message.contains("Raw"), "{message}");
    }
}

#[test]
fn a_value_in_the_place_of_a_whole_section_is_answered_likewise() {
    let tables = [
        ("[batch]\nmax_files = 2", "batch", "max_files = 16"),
        (
            "[order]\ntags = [{ tag = \"sample\" }]",
            "order",
            "tags = [{ tag = \"sample\" }]",
        ),
    ];
    for (table, key, legal) in tables {
        let text = changed(table, "").replace(
            "schema_version = 1",
            &format!("schema_version = 1\n{key} = \"sample\""),
        );
        let (observed, message) = structure(&text);

        assert_eq!(observed, key, "{message}");
        let expected =
            format!("expected a table such as {{ {legal} }}");
        assert!(message.contains(&expected), "{message}");
    }
    let (key, message) = structure(
        "schema_version = 1\ncollection = 1\nstreams = {}\norder = {}",
    );
    assert_eq!(key, "collection");
    assert!(
        message.contains("expected the table [collection] with "),
        "{message}"
    );
}

#[test]
fn every_join_and_every_check_keeps_its_name() {
    let with = |setting: &str| {
        let text = changed(
            "format = \"npy\"",
            &format!("format = \"npy\"\n{setting}"),
        );
        parse(&text).unwrap()
    };
    for (name, expected) in [
        ("exact", StreamMatching::RequiredExact),
        ("inner", StreamMatching::RequiredInner),
        ("left", StreamMatching::OptionalLeft),
    ] {
        let configuration = with(&format!("join = \"{name}\""));
        assert_eq!(
            definition(&configuration, "targets").matching,
            expected
        );
    }
    for (name, expected) in [
        ("none", StabilityPolicy::Unchecked),
        ("metadata", StabilityPolicy::Metadata),
        ("hash", StabilityPolicy::ContentHash),
    ] {
        let line = "match_tags = [\"sample\"]";
        let text = changed(
            line,
            &format!("{line}\nsource_check = \"{name}\""),
        );
        assert_eq!(parse(&text).unwrap().stability(), expected);
    }
}

/// Whatever stands in the place of a choice, the answer lists all of it.
#[test]
fn every_choice_is_answered_with_its_legal_values() {
    let types = "expected \"bool\", \"i8\", \"i16\", \"i32\", \"i64\", \"u8\", \"u16\", \"u32\", \"u64\", \"f32\", \"f64\" or \"string\"";
    let collection = "match_tags = [\"sample\"]";
    let discovery = "schema_version = 1";
    let stream = "format = \"npy\"";
    for (line, replacement, key, legal) in [
        (
            collection,
            "match_tags = [\"sample\"]\nsource_check = ?",
            "collection.source_check",
            "expected \"none\", \"metadata\" or \"hash\"",
        ),
        (
            discovery,
            "schema_version = 1\ndiscovery = { hidden = ? }",
            "discovery.hidden",
            "expected \"skip\" or \"include\"",
        ),
        (
            discovery,
            "schema_version = 1\ndiscovery = { links = ? }",
            "discovery.links",
            "expected \"skip\" or \"follow\"",
        ),
        (
            "{ tag = \"sample\" }",
            "{ tag = \"sample\", direction = ? }",
            "order.tags[0].direction",
            "expected \"ascending\" or \"descending\"",
        ),
        (
            stream,
            "format = \"npy\"\njoin = ?",
            "streams.targets.join",
            "expected \"exact\", \"inner\" or \"left\"",
        ),
        (
            stream,
            "format = ?",
            "streams.targets.format",
            "expected \"npy\" or a table with one of `csv`, `txt` and `hdf5`",
        ),
        (
            "{ kind = \"stack\", axis = 0 }",
            "{ kind = ?, axis = 0 }",
            "streams.targets.operation.kind",
            "expected \"concatenate\" or \"stack\"",
        ),
        (
            stream,
            "format = \"npy\"\ndatatype = ?",
            "streams.targets.datatype",
            types,
        ),
        (
            "{ type = \"f64\" }",
            "{ type = ? }",
            "streams.features.format.csv.every_column.type",
            types,
        ),
        (
            stream,
            "format = \"npy\"\ntag_output = ?",
            "streams.targets.tag_output",
            "expected \"disabled\" or \"companion\"",
        ),
        (
            "{ dataset = \"/data/targets\" }",
            "{ dataset = \"/x\", compression = ? }",
            "streams.targets.output.hdf5.compression",
            "expected \"none\" or a table such as { deflate = 4 }",
        ),
    ] {
        for (value, observed) in [
            ("\"other\"", "string \"other\""),
            ("1", "integer `1`"),
            ("true", "boolean `true`"),
            ("[\"x\"]", "sequence"),
        ] {
            let (found, message) = structure(&changed(
                line,
                &replacement.replace('?', value),
            ));

            assert_eq!(found, key, "{message}");
            assert!(message.contains(legal), "{message}");
            assert!(message.contains(observed), "{message}");
        }
    }
}

#[test]
fn a_table_in_the_place_of_a_name_is_answered_likewise() {
    let (key, message) = structure(&changed(
        "{ kind = \"stack\", axis = 0 }",
        "{ kind = { stack = 0 }, axis = 0 }",
    ));

    assert_eq!(key, "streams.targets.operation.kind");
    assert!(
        message
            .contains("map, expected \"concatenate\" or \"stack\""),
        "{message}"
    );
}

/// `i64` is a type of the data here, and not a kind of setting.
#[test]
fn a_value_of_the_wrong_kind_names_no_type_of_the_program() {
    for (line, replacement, legal) in [
        (
            "{ dataset = \"/data/targets\" }",
            "{ dataset = \"/x\", compression = { deflate = \"4\" } }",
            "expected a whole number",
        ),
        (
            "max_files = 2",
            "max_files = 2.5",
            "expected a whole number",
        ),
    ] {
        let (_, message) = structure(&changed(line, replacement));

        assert!(!message.contains("Raw"), "{message}");
        assert!(message.contains(legal), "{message}");
    }
}

#[test]
fn text_that_is_not_toml_is_reported_with_its_line() {
    let (key, message) = structure("schema_version = 1\n[batch\n");

    assert_eq!(key, "not a TOML file");
    assert!(message.contains("line 2"), "{message}");
}

#[test]
fn a_repeated_stream_is_not_toml() {
    let twice =
        VALID.replace("[streams.targets]", "[streams.features]");
    let (_, message) = structure(&twice);

    assert!(message.contains("duplicate key"), "{message}");
}

#[test]
fn e_unspecified_operation_explains_the_choice() {
    assert_eq!(
        problems("operation = { kind = \"stack\", axis = 0 }", ""),
        [
            "`streams.targets.operation`: aggregation operation is unspecified\n\n\
          Equal source shapes do not determine whether to:\n    \
          concatenate along an existing axis: { kind = \"concatenate\", axis = 0 }, or\n    \
          stack along a new axis: { kind = \"stack\", axis = 0 }"
        ]
    );
}

/// Require exactly one problem, whose message starts like this, for each
/// changed line.
fn assert_refused(cases: &[(&str, &str, &str)]) {
    for (line, replacement, expected) in cases {
        let problems = problems(line, replacement);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].starts_with(expected),
            "expected {expected}\nobserved {}",
            problems[0]
        );
    }
}

#[test]
fn illegal_settings_of_the_collection_name_key_observed_and_legal() {
    assert_refused(&[
        (
            "max_files = 2",
            "",
            "`batch`: a batch needs a maximum number of files, of bytes, or both; set `max_files`, `max_bytes` or both",
        ),
        (
            "max_files = 2",
            "max_files = 0",
            "`batch.max_files`: 0 is not legal; use a whole number from 1",
        ),
        (
            "max_files = 2",
            "max_bytes = -5",
            "`batch.max_bytes`: -5 is not legal; use a whole number from 1",
        ),
        (
            "roots = [\"data\"]",
            "roots = []",
            "`collection.roots`: the list is empty; at least one source root is required",
        ),
        (
            "match_tags = [\"sample\"]",
            "match_tags = [\"sample\"]\n[discovery]\nmax_depth = 0",
            "`discovery.max_depth`: 0 is not legal; use a whole number from 1",
        ),
        (
            "match_tags = [\"sample\"]",
            "match_tags = []",
            "`collection.match_tags`: at least one match tag is required",
        ),
        (
            "name = \"experiment\"",
            "name = \"my experiment\"",
            "`collection.name`: name \"my experiment\" contains ' '; use ASCII letters, digits, '_' and '-'",
        ),
        (
            "tags = [{ tag = \"sample\" }]",
            "tags = [{ tag = \"run\" }]",
            "`order.tags[0].tag`: \"run\" is unknown; use \"sample\"",
        ),
        (
            "tags = [{ tag = \"sample\" }]",
            "tags = [{ tag = \"sample\" }, { tag = \"sample\" }]",
            "`order.tags`: order field \"sample\" is listed more than once",
        ),
        (
            "tags = [{ tag = \"sample\" }]",
            "records = [{ sample = \"x\" }]",
            "`order.records[0]`: tag \"sample\": ",
        ),
        (
            "tags = [{ tag = \"sample\" }]",
            "records = [{ sample = \"1\" }, { sample = \"01\" }]",
            "`order.records`: the explicit order lists (sample=1) more than once",
        ),
        (
            "examples = [\"features\", \"targets\"]",
            "examples = [\"features\", \"target\"]",
            "`alignment.examples[1]`: \"target\" is unknown; use \"features\", \"targets\"",
        ),
        (
            "examples = [\"features\", \"targets\"]",
            "examples = [\"features\"]",
            "`alignment.examples`: an alignment group needs at least two streams",
        ),
        (
            "tags = { sample = \"unsigned\" }\nformat = \"npy\"",
            "tags = { sample = \"signed\" }\nformat = \"npy\"",
            "`collection.match_tags`: match tag \"sample\" is ",
        ),
    ]);
}

#[test]
fn illegal_settings_of_a_stream_name_key_observed_and_legal() {
    assert_refused(&[
        (
            "{ kind = \"stack\", axis = 0 }",
            "{ kind = \"stack\", axis = 1 }",
            "`streams.targets.operation.axis`: stream \"targets\" cannot stack along axis 1; the only legal value is 0",
        ),
        (
            "{ kind = \"concatenate\", axis = 0 }",
            "{ kind = \"concatenate\", axis = -1 }",
            "`streams.features.operation.axis`: -1 is not legal; use a whole number from 0",
        ),
        (
            "{ kind = \"concatenate\", axis = 0 }",
            "{ kind = \"concatenate\", axis = 1 }",
            "`streams.features.operation`: table \"features\" cannot concatenate along axis 1; tables only concatenate along axis 0",
        ),
        (
            "tags = { sample = \"unsigned\" }\nformat = \"npy\"",
            "tags = { sample = \"integer\" }\nformat = \"npy\"",
            "`streams.targets.tags.sample`: \"integer\" is unknown; use \"unsigned\", \"signed\", \"decimal\", \"string\"",
        ),
        (
            "tags = { sample = \"unsigned\" }\nformat = \"npy\"",
            "tags = { sample = { type = \"signed\", digits = 0 } }\nformat = \"npy\"",
            "`streams.targets.tags.sample.digits`: 0 is not legal; use a whole number from 1",
        ),
        (
            "tags = { sample = \"unsigned\" }\nformat = \"npy\"",
            "tags = { sample = { type = \"string\", digits = 3 } }\nformat = \"npy\"",
            "`streams.targets.tags.sample.digits`: digits = 3 is not legal for a \"string\" tag; use it for numbers only",
        ),
        (
            "include = [\"targets-*.npy\"]",
            "include = []",
            "`streams.targets.include`: At least one include glob is required",
        ),
        (
            "include = [\"targets-*.npy\"]",
            "include = [\"*.npy\"]\nexclude = [\"old/\"]",
            "`streams.targets.exclude`: Glob \"old/\"",
        ),
        (
            "pattern = \"targets-{sample}.npy\"",
            "pattern = \"targets-{run}.npy\"",
            "`streams.targets.pattern`: Pattern \"targets-{run}.npy\"",
        ),
    ]);
}

#[test]
fn illegal_settings_of_its_output_name_key_observed_and_legal() {
    assert_refused(&[
        (
            "dataset = \"/data/targets\"",
            "dataset = \"/index/x\"",
            "`streams.targets.output.hdf5.dataset`: dataset path \"/index/x\" lies in the reserved group \"/index\"",
        ),
        (
            "dataset = \"/data/targets\"",
            "dataset = \"/x\", compression = { deflate = 10 }",
            "`streams.targets.output.hdf5.compression.deflate`: deflate level 10 is not between 1 and 9",
        ),
        (
            "dataset = \"/data/targets\"",
            "dataset = \"/x\", compression = { deflate = 300 }",
            "`streams.targets.output.hdf5.compression.deflate`: 300 is not legal; use a whole number from 1 to 9",
        ),
        (
            "dataset = \"/data/targets\"",
            "dataset = \"/x\", chunk_shape = [4, 0]",
            "`streams.targets.output.hdf5.chunk_shape[1]`: 0 is not legal; use a whole number from 1",
        ),
        (
            "dataset = \"/data/targets\"",
            "dataset = \"/x\", chunk_shape = [4], chunk_bytes = 8",
            "`streams.targets.output.hdf5`: `chunk_bytes` and `chunk_shape` are both present; use one of them",
        ),
        (
            "table = \"features\"",
            "table = \"a/b\"",
            "`streams.features.output.parquet.table`: name \"a/b\" contains '/'",
        ),
        (
            "output = { parquet = { table = \"features\" } }",
            "output = { parquet = { table = \"features\" } }\ndatatype = \"f64\"",
            "`streams.features.datatype`: table \"features\" cannot convert all columns to f64",
        ),
    ]);
}

#[test]
fn illegal_settings_of_its_format_name_key_observed_and_legal() {
    assert_refused(&[
        (
            "format = \"npy\"",
            "format = { hdf5 = { dataset = \"x\" } }",
            "`streams.targets.format.hdf5.dataset`: source dataset path \"x\" must start with '/'",
        ),
        (
            "format = { csv = { header",
            "format = { txt = { header",
            "`streams.features.format.txt.delimiter`: missing; the format \"txt\" has no usual delimiter",
        ),
        (
            "csv = { header",
            "csv = { delimiter = \"\\\"\", header",
            "`streams.features.format.csv.delimiter`: '\"' cannot be a delimiter or comment prefix; use one ASCII character",
        ),
        (
            "csv = { header",
            "csv = { comment = \",\", header",
            "`streams.features.format.csv`: ',' is declared both as delimiter and as comment prefix",
        ),
        (
            "header = true",
            "header = false",
            "`streams.features.format.csv.header`: false is not legal together with `every_column`",
        ),
        (
            ", every_column = { type = \"f64\" }",
            "",
            "`streams.features.format.csv`: none of `columns` and `every_column` are present; exactly one of them is required",
        ),
        (
            "header = true",
            "header = true, columns = [{ name = \"x\", type = \"f64\" }]",
            "`streams.features.format.csv`: both of `columns` and `every_column` are present",
        ),
        (
            "every_column = { type = \"f64\" }",
            "columns = [{ name = \"x\", type = \"f64\" }, { name = \"x\", type = \"f64\" }]",
            "`streams.features.format.csv.columns`: column \"x\" is declared more than once",
        ),
        (
            "header = true",
            "header = true, select = []",
            "`streams.features.format.csv.select`: the list is empty; at least one column is required",
        ),
    ]);
}

#[test]
fn stream_names_that_differ_in_case_only_are_refused() {
    let text = VALID
        .replace("[streams.targets]", "[streams.Features]")
        .replace("[\"features\", \"targets\"]", "[]");
    let ConfigError::Values(problems) = parse(&text).unwrap_err()
    else {
        panic!("a problem with the values was expected");
    };

    assert_eq!(
        problems.head.to_string(),
        "`streams`: stream names \"Features\" and \"features\" differ only in case"
    );
}

#[test]
fn all_illegal_values_are_reported_together() {
    let text = VALID
        .replace("\"experiment\"", "\"my experiment\"")
        .replace("[\"data\"]", "[]")
        .replace("max_files = 2", "max_files = 0\nmax_bytes = 0")
        .replace(
            "kind = \"stack\", axis = 0",
            "kind = \"stack\", axis = 2",
        )
        .replace("header = true", "header = false")
        .replace("table = \"features\"", "table = \"\"");
    let ConfigError::Values(problems) = parse(&text).unwrap_err()
    else {
        panic!("a problem with the values was expected");
    };
    let keys: Vec<_> = problems
        .iter()
        .map(|problem| problem.key.as_str())
        .collect();

    assert_eq!(
        keys,
        [
            "collection.name",
            "collection.roots",
            "batch.max_files",
            "batch.max_bytes",
            "streams.features.format.csv.header",
            "streams.features.output.parquet.table",
            "streams.targets.operation.axis",
        ]
    );
}

#[test]
fn delimited_text_is_declared_completely() {
    let spec = csv(&changed(
        "{ header = true, every_column = { type = \"f64\" } }",
        "{ header = false, delimiter = \"\\t\", comment = \"#\", \
         columns = [{ name = \"x\", type = \"i32\" }, \
         { name = \"note\", type = \"string\", nullable = true }], \
         select = [\"note\"], nulls = [\"NA\"] }",
    ));

    assert_eq!(spec.delimiter().byte(), b'\t');
    assert_eq!(spec.comment().unwrap().byte(), b'#');
    assert_eq!(spec.columns().header(), Header::Absent);
    let FileColumns::Declared { schema, .. } = spec.columns() else {
        panic!("{:?}", spec.columns());
    };
    assert_eq!(schema.to_string(), "[x: i32, note: string?]");
    assert_eq!(
        *spec.selection(),
        Selection::Named(NonEmpty::new("note".to_owned()))
    );
    assert!(spec.null_tokens().contains("NA"));
}

#[test]
fn a_comma_is_the_delimiter_of_csv_only() {
    assert_eq!(csv(VALID).delimiter().byte(), b',');

    let text = changed(
        "format = { csv = { header",
        "format = { txt = { delimiter = \";\", header",
    );
    let configuration = parse(&text).unwrap();
    let (_, format) = configuration.formats().next().unwrap();
    assert!(matches!(
        format,
        SourceFormat::Txt(spec) if spec.delimiter().byte() == b';'
    ));
}

#[test]
fn every_data_type_keeps_its_name() {
    for name in [
        "bool", "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64",
        "f32", "f64", "string",
    ] {
        let spec = csv(&changed("\"f64\"", &format!("\"{name}\"")));
        let FileColumns::Uniform { datatype, .. } = spec.columns()
        else {
            panic!("{:?}", spec.columns());
        };
        assert_eq!(datatype.to_string(), name);
    }
}

#[test]
fn every_tag_type_has_its_digits() {
    for (name, kind) in [
        ("unsigned", "unsigned"),
        ("signed", "signed"),
        ("decimal", "decimal"),
    ] {
        let digits =
            format!("sample = {{ type = \"{name}\", digits = 3 }}");
        let text = VALID.replace("sample = \"unsigned\"", &digits);
        let configuration = parse(&text).unwrap();
        let schema = &definition(&configuration, "targets").schema;
        let (_, spec) = schema.iter().next().unwrap();

        assert!(
            spec.kind().to_string().contains(kind),
            "{}",
            spec.kind()
        );
        assert_eq!(
            spec.lexical_form().extent(),
            dass_domain::schema::Extent::Digits(
                3.try_into().unwrap()
            )
        );
    }
}

#[test]
fn records_can_be_listed_in_their_order() {
    let text = changed(
        "tags = [{ tag = \"sample\" }]",
        "records = [{ sample = \"2\" }, { sample = \"01\" }]",
    );
    let configuration = parse(&text).unwrap();
    let OrderingSpec::Explicit(order) = configuration.ordering()
    else {
        panic!("{:?}", configuration.ordering());
    };
    let records: Vec<_> = order
        .records()
        .iter()
        .map(ToString::to_string)
        .collect();

    assert_eq!(records, ["(sample=2)", "(sample=1)"]);
}

#[test]
fn concatenation_takes_any_existing_axis() {
    let text = changed(
        "{ kind = \"stack\", axis = 0 }",
        "{ kind = \"concatenate\", axis = 2 }",
    );
    let configuration = parse(&text).unwrap();

    assert_eq!(
        definition(&configuration, "targets")
            .output
            .operation(),
        CollectionOperation::Concatenate { axis: Axis::new(2) }
    );
}

#[test]
fn a_missing_table_is_named_without_a_key() {
    let (key, message) = structure(
        &changed("[order]", "")
            .replace("tags = [{ tag = \"sample\" }]", ""),
    );

    assert_eq!(key, "top level");
    assert!(message.contains("missing field `order`"), "{message}");
}

#[test]
fn an_output_that_cannot_hold_the_format_is_refused_at_once() {
    const CSV: &str = "format = { csv = { header = true, every_column = { type = \"f64\" } } }";
    const TABLE: &str =
        "output = { parquet = { table = \"features\" } }";
    const ARRAY: &str =
        "output = { hdf5 = { dataset = \"/data/features\" } }";
    let declared = |format: &str, output| {
        VALID
            .replace(CSV, format)
            .replace(TABLE, output)
    };
    let txt = CSV.replace("csv = {", "txt = { delimiter = \";\",");
    let hdf5 = "format = { hdf5 = { dataset = \"/x\" } }";
    let npy = "format = \"npy\"";

    for (format, output, name, legal) in [
        (CSV, ARRAY, "csv", "{ parquet = "),
        (&txt, ARRAY, "txt", "{ parquet = "),
        (npy, TABLE, "npy", "{ hdf5 = "),
        (hdf5, TABLE, "hdf5", "{ hdf5 = "),
    ] {
        let ConfigError::Values(problems) =
            parse(&declared(format, output)).unwrap_err()
        else {
            panic!("a problem with the values was expected");
        };

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems.head.key, "streams.features.output");
        let message = problems.head.to_string();
        assert!(
            message.contains(&format!("format \"{name}\"")),
            "{message}"
        );
        assert!(message.contains(legal), "{message}");
    }
    for (format, output) in
        [(CSV, TABLE), (&txt, TABLE), (npy, ARRAY), (hdf5, ARRAY)]
    {
        parse(&declared(format, output)).unwrap();
    }
}

#[test]
fn exactly_one_of_several_settings_is_required() {
    assert_refused(&[
        (
            "tags = [{ tag = \"sample\" }]",
            "",
            "`order`: nothing is present; use exactly one of \"tags\", \"records\"",
        ),
        (
            "tags = [{ tag = \"sample\" }]",
            "tags = [{ tag = \"sample\" }]\nrecords = [{ sample = \"1\" }]",
            "`order`: \"tags\", \"records\" are present; use exactly one of \"tags\", \"records\"",
        ),
        (
            "output = { parquet = { table = \"features\" } }",
            "output = { parquet = { table = \"a\" }, hdf5 = { dataset = \"/a\" } }",
            "`streams.features.output`: \"hdf5\", \"parquet\" are present; use exactly one of \"hdf5\", \"parquet\"",
        ),
        (
            "output = { parquet = { table = \"features\" } }",
            "output = {}",
            "`streams.features.output`: nothing is present; ",
        ),
        (
            "format = \"npy\"",
            "format = { hdf5 = { dataset = \"/x\" }, csv = { header = true } }",
            "`streams.targets.format`: \"csv\", \"hdf5\" are present; use exactly one of \"csv\", \"txt\", \"hdf5\"",
        ),
        (
            "format = \"npy\"",
            "format = {}",
            "`streams.targets.format`: nothing is present; ",
        ),
    ]);
}

/// A repetition hides no other mistake in the same list.
#[test]
fn a_repeated_match_tag_is_reported_beside_an_illegal_one() {
    let problems = problems(
        "match_tags = [\"sample\"]",
        "match_tags = [\"run\", \"run\", \"a b\"]",
    );

    let [repeated, illegal] = &problems[..] else {
        panic!("{problems:?}");
    };
    assert!(
        repeated.starts_with(
            "`collection.match_tags[1]`: \"run\" is repeated"
        ),
        "{repeated}"
    );
    assert!(
        illegal.starts_with("`collection.match_tags[2]`: "),
        "{illegal}"
    );
}

/// The repeated name was probably meant to be another one.
#[test]
fn repeated_names_are_refused_instead_of_ignored() {
    assert_refused(&[
        (
            "examples = [\"features\", \"targets\"]",
            "examples = [\"features\", \"targets\", \"targets\"]",
            "`alignment.examples[2]`: \"targets\" is repeated; name everything once",
        ),
        (
            "match_tags = [\"sample\"]",
            "match_tags = [\"sample\", \"sample\"]",
            "`collection.match_tags[1]`: \"sample\" is repeated; name everything once",
        ),
    ]);
}

#[test]
fn places_need_a_name() {
    // The path is shown as the system writes it.
    let nameless = format!(
        "`collection.output`: output path {:?} does not name a directory",
        Path::new("/work").join(".."),
    );
    assert_refused(&[
        (
            "roots = [\"data\"]",
            "roots = [\"data\", \"\"]",
            "`collection.roots[1]`: \"\" is not a path",
        ),
        (
            "output = \"collected\"",
            "output = \"\"",
            "`collection.output`: \"\" is not a path",
        ),
        ("output = \"collected\"", "output = \"..\"", &nameless),
    ]);
}

/// The file could not be created, which would be found after hours.
#[test]
fn a_table_name_fits_into_a_file_name() {
    let text = |length| {
        VALID.replace(
            "table = \"features\"",
            &format!("table = \"{}\"", "t".repeat(length)),
        )
    };

    parse(&text(242)).unwrap();
    let error = parse(&text(243))
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with(
            "`streams.features.output.parquet.table`: name has 243 characters; use at most 242"
        ),
        "{error}"
    );
}

/// The directory for building has a longer name than the output.
#[test]
fn an_output_name_leaves_room_for_the_directory_beside_it() {
    // The limit counts bytes, of which this letter takes two.
    for (letter, longest) in [("o", 242), ("\u{f6}", 121)] {
        let text = |length| {
            VALID.replace(
                "output = \"collected\"",
                &format!("output = \"{}\"", letter.repeat(length)),
            )
        };

        let configuration = parse(&text(longest)).unwrap();
        let staging = configuration.output().staging();
        assert_eq!(staging.file_name().unwrap().len(), 255);
        let error = parse(&text(longest + 1))
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("`collection.output`: ")
                && error.contains("use at most 242"),
            "{error}"
        );
    }
}

/// Rules for all streams name the key that breaks them.
#[test]
fn rules_for_all_streams_name_the_key_that_breaks_them() {
    let required = VALID.replace(
        "tags = { sample = \"unsigned\" }",
        "tags = { sample = \"unsigned\" }\njoin = \"left\"",
    );
    let one_table = VALID
        .replace(
            "format = \"npy\"",
            "format = { csv = { header = true, every_column = { type = \"f64\" } } }",
        )
        .replace(
            "{ kind = \"stack\", axis = 0 }",
            "{ kind = \"concatenate\", axis = 0 }",
        )
        .replace(
            "{ hdf5 = { dataset = \"/data/targets\" } }",
            "{ parquet = { table = \"features\" } }",
        );
    let unknown_tag = changed(
        "match_tags = [\"sample\"]",
        "match_tags = [\"run\"]",
    );
    for (text, key, detail) in [
        (required, "streams", "at least one stream must be required"),
        (one_table, "streams", "features"),
        (unknown_tag, "collection.match_tags", "run"),
    ] {
        let ConfigError::Values(problems) = parse(&text).unwrap_err()
        else {
            panic!("a problem with the values was expected");
        };
        for problem in &problems {
            assert_eq!(problem.key, key, "{problem}");
            assert!(
                problem.to_string().contains(detail),
                "{problem}"
            );
        }
    }
}

#[test]
fn a_glob_is_reported_under_the_key_that_declares_it() {
    let line = "include = [\"features-*.csv\"]";
    for (replacement, key) in [
        (
            "include = [\"[\"]\nexclude = [\"old/**\"]",
            "`streams.features.include`: ",
        ),
        (
            "include = [\"*\"]\nexclude = [\"[\"]",
            "`streams.features.exclude`: ",
        ),
    ] {
        assert_refused(&[(line, replacement, key)]);
    }
}

#[test]
fn chunks_have_the_declared_shape_or_a_size_of_one_mebibyte() {
    let chunking = |text: &str| {
        let configuration = parse(text).unwrap();
        let StreamOutput::Array { chunking, .. } =
            &definition(&configuration, "targets").output
        else {
            panic!("an array was declared");
        };
        chunking.clone()
    };
    let dataset = "dataset = \"/data/targets\"";
    let shaped = changed(
        dataset,
        &format!("{dataset}, chunk_shape = [64, 128]"),
    );
    let lengths = NonEmpty::from((
        64.try_into().unwrap(),
        vec![128.try_into().unwrap()],
    ));

    assert_eq!(
        chunking(VALID),
        Chunking::TargetSize(ByteCount::new(1_048_576))
    );
    assert_eq!(
        chunking(&shaped),
        Chunking::Shape(ChunkShape::new(lengths))
    );
}

#[test]
fn every_column_can_be_nullable_or_required() {
    for (declaration, expected) in [
        ("{ type = \"f64\" }", Nullability::Required),
        (
            "{ type = \"f64\", nullable = true }",
            Nullability::Nullable,
        ),
    ] {
        let spec = csv(&changed("{ type = \"f64\" }", declaration));

        assert_eq!(
            *spec.columns(),
            FileColumns::Uniform {
                datatype: DataType::F64,
                nullability: expected,
            }
        );
    }
}
