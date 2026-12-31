//! Acceptance scenarios from real files to a published collection.

mod common;

use std::fs;
use std::io::Write as _;
use std::path::Path;

use common::project::{
    CSV, NPY, Project, ROWS, STACK, TSV, collection, numbers, stream,
};
use dass::config::Configuration;
use dass::domain::planned_output::PlannedOutput;
use ndarray::{Array, Array1, Array2, Axis, arr1};
use polars::prelude::DataFrame;

const TWO_FILES: &str = "max_files = 2";

const EXAMPLES: &str =
    "[alignment]\nexamples = [\"features\", \"targets\"]\n";

/// Return how often each planned batch loads a file.
fn batch_sizes(output: &PlannedOutput) -> Vec<usize> {
    match output {
        PlannedOutput::Array(array) => array
            .batches()
            .iter()
            .map(|batch| batch.contributions().len())
            .collect(),
        PlannedOutput::Table(table) => table
            .batches()
            .iter()
            .map(|batch| batch.contributions().len())
            .collect(),
    }
}

fn squares(first: f64) -> Array2<f64> {
    Array::range(first, first + 200.0, 1.0)
        .into_shape_with_order((10, 20))
        .unwrap()
}

fn features_and_targets() -> String {
    collection(
        TWO_FILES,
        &[
            stream("features", CSV, ROWS),
            stream("targets", CSV, ROWS),
            EXAMPLES.to_owned(),
        ],
    )
}

/// Return a column of numbers of the provenance table.
fn offsets(provenance: &DataFrame, column: &str) -> Vec<u64> {
    provenance
        .column(column)
        .unwrap()
        .u64()
        .unwrap()
        .into_no_null_iter()
        .collect()
}

/// Return the stream and the tags of each row of the provenance table.
fn sources(provenance: &DataFrame) -> Vec<(String, String)> {
    let texts = |column: &str| -> Vec<String> {
        provenance
            .column(column)
            .unwrap()
            .str()
            .unwrap()
            .iter()
            .map(|text| text.unwrap().to_owned())
            .collect()
    };
    texts("stream")
        .into_iter()
        .zip(texts("tags"))
        .collect()
}

#[test]
fn a_ordered_csv_shards() {
    let project = Project::new();
    // Sorted as text, 0010 would come before 002.
    for (sample, rows, first) in
        [("002", 250, 100), ("0010", 50, 350), ("001", 100, 0)]
    {
        project.table(
            &format!("features-{sample}.x"),
            ",",
            [rows, 64],
            first * 64,
        );
        project.table(
            &format!("targets-{sample}.x"),
            ",",
            [rows, 1],
            first,
        );
    }
    let text = features_and_targets();
    for stream in project
        .plan(&text)
        .unwrap()
        .plan()
        .planned()
    {
        assert_eq!(batch_sizes(stream.output()), [2, 1]);
    }

    project.collect(&text).unwrap();

    let features = project.frame("tables/features.parquet");
    assert_eq!(features.shape(), (400, 64));
    let expected: Vec<f64> = (0..400)
        .map(|row| f64::from(row * 64 + 3))
        .collect();
    assert_eq!(numbers(&features, "c3"), expected);
    let targets = project.frame("tables/targets.parquet");
    assert_eq!(targets.shape(), (400, 1));
    assert_eq!(
        numbers(&targets, "c0"),
        (0..400)
            .map(f64::from)
            .collect::<Vec<_>>()
    );
    let provenance = project.frame("index/provenance.parquet");
    assert_eq!(
        sources(&provenance),
        ["features", "targets"]
            .into_iter()
            .flat_map(|stream| [1, 2, 10].map(|sample| (
                stream.to_owned(),
                format!("{{\"sample\":{sample}}}")
            )))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        offsets(&provenance, "output_offset"),
        [0, 100, 350, 0, 100, 350]
    );
    assert_eq!(
        offsets(&provenance, "output_length"),
        [100, 250, 50, 100, 250, 50]
    );
}

#[test]
fn b_tag_matched_streams_of_two_formats() {
    let project = Project::new();
    let declare = |name: &str, format| {
        stream(name, format, ROWS)
            .replace("{sample}", "E1_{E1}_E2_{E2}")
            .replace(
                "sample = \"unsigned\"",
                "E1 = \"unsigned\", E2 = \"unsigned\"",
            )
    };
    // Sorted as text, 1000 would come before 190.
    for (index, tags) in
        ["E1_100_E2_300", "E1_190_E2_390", "E1_1000_E2_30"]
            .into_iter()
            .enumerate()
    {
        let first = u32::try_from(index).unwrap() * 10;
        project.table(&format!("var1-{tags}.x"), "\t", [2, 1], first);
        let values = arr1(&[f64::from(first), f64::from(first + 1)]);
        project.npy(&format!("var2-{tags}.x"), &values);
    }
    let companion =
        declare("var2", NPY) + "tag_output = \"companion\"\n";
    let text =
        collection(TWO_FILES, &[declare("var1", TSV), companion])
            .replace("[\"sample\"]", "[\"E1\", \"E2\"]")
            .replace(
                "{ tag = \"sample\" }",
                "{ tag = \"E1\" }, { tag = \"E2\" }",
            );

    project.collect(&text).unwrap();

    let expected = [0.0, 1.0, 10.0, 11.0, 20.0, 21.0];
    let table = project.frame("tables/var1.parquet");
    assert_eq!(numbers(&table, "c0"), expected);
    assert_eq!(
        project.dataset::<f64>("/data/var2"),
        arr1(&expected).into_dyn()
    );
    for (tag, values) in
        [("E1", [100, 190, 1000]), ("E2", [300, 390, 30])]
    {
        assert_eq!(
            project
                .dataset::<u64>(&format!("/index/tags/var2/{tag}")),
            arr1(&values).into_dyn()
        );
    }
    let provenance =
        sources(&project.frame("index/provenance.parquet"));
    let tags = [
        "{\"E1\":100,\"E2\":300}",
        "{\"E1\":190,\"E2\":390}",
        "{\"E1\":1000,\"E2\":30}",
    ];
    assert_eq!(
        provenance,
        ["var1", "var2"]
            .into_iter()
            .flat_map(|stream| tags
                .map(|tags| (stream.to_owned(), tags.to_owned())))
            .collect::<Vec<_>>()
    );
    for (tag, values) in [
        ("E1", [100, 100, 190, 190, 1000, 1000]),
        ("E2", [300, 300, 390, 390, 30, 30]),
    ] {
        assert_eq!(
            project.dataset::<u64>(&format!(
                "/index/materialized_tags/var2/{tag}"
            )),
            arr1(&values).into_dyn()
        );
    }
}

#[test]
fn c_missing_target_prevents_any_output() {
    let project = Project::new();
    for name in ["features-001.x", "features-002.x", "targets-001.x"]
    {
        project.table(name, ",", [3, 1], 0);
    }

    let error = project
        .collect(&features_and_targets())
        .unwrap_err();

    assert_eq!(
        error.to_string(),
        "Missing tags (sample=2) from stream \"targets\"."
    );
    project.assert_nothing_written();
}

#[test]
fn d_equal_totals_do_not_replace_equal_records() {
    let project = Project::new();
    project.table("features-001.x", ",", [100, 2], 0);
    project.table("features-002.x", ",", [200, 2], 0);
    project.table("targets-001.x", ",", [150, 1], 0);
    project.table("targets-002.x", ",", [150, 1], 0);

    let error = project
        .collect(&features_and_targets())
        .unwrap_err()
        .to_string();

    assert!(
        error.starts_with(
            "Shape mismatch for tags (sample=1):\n\n    \
             features: [100, 2]\n    targets:  [150, 1]\n"
        ),
        "{error}"
    );
    assert!(error.contains("(sample=2)"), "{error}");
    project.assert_nothing_written();
}

#[test]
fn e_equal_shapes_do_not_choose_an_operation() {
    let project = Project::new();
    project.npy("a-1.x", &squares(0.0));
    project.npy("a-2.x", &squares(200.0));

    let error = Configuration::parse(
        &collection(TWO_FILES, &[stream("a", NPY, "")]),
        project.root(),
    )
    .unwrap_err()
    .to_string();

    assert!(
        error.contains("aggregation operation is unspecified"),
        "{error}"
    );
    assert!(error.contains("concatenate along an existing axis"));
    assert!(error.contains("stack along a new axis"));
}

#[test]
fn f_explicit_concatenate() {
    let project = Project::new();
    project.npy("a-2.x", &squares(200.0));
    project.npy("a-1.x", &squares(0.0));

    project
        .collect(&collection(TWO_FILES, &[stream("a", NPY, ROWS)]))
        .unwrap();

    let expected = Array::range(0.0, 400.0, 1.0)
        .into_shape_with_order((20, 20))
        .unwrap();
    assert_eq!(
        project.dataset::<f64>("/data/a"),
        expected.into_dyn()
    );
}

#[test]
fn g_explicit_stack() {
    let project = Project::new();
    project.npy("a-2.x", &squares(200.0));
    project.npy("a-1.x", &squares(0.0));

    project
        .collect(&collection(TWO_FILES, &[stream("a", NPY, STACK)]))
        .unwrap();

    let stacked = project.dataset::<f64>("/data/a");
    assert_eq!(stacked.shape(), [2, 10, 20]);
    for (record, first) in [(0, 0.0), (1, 200.0)] {
        assert_eq!(
            stacked.index_axis(Axis(0), record),
            squares(first).into_dyn()
        );
    }
}

#[test]
fn h_normalized_duplicate_prevents_any_output() {
    let project = Project::new();
    project.npy("a-01.x", &squares(0.0));
    project.npy("a-1.x", &squares(0.0));

    let error = project
        .collect(&collection(TWO_FILES, &[stream("a", NPY, STACK)]))
        .unwrap_err()
        .to_string();

    assert!(
        error.starts_with("Duplicate tags (sample=1)"),
        "{error}"
    );
    for name in ["a-01.x", "a-1.x"] {
        let path = project.source(name);
        assert!(error.contains(path.to_str().unwrap()), "{error}");
    }
    project.assert_nothing_written();
}

// That the batches are also loaded like this is tested with a counting
// loader in `orchestration.rs`.
#[test]
fn i_batches_hold_whole_files() {
    let project = Project::new();
    for sample in 1..=5_u32 {
        project.table(
            &format!("features-{sample}.x"),
            ",",
            [2, 1],
            sample * 2,
        );
    }
    let text =
        collection(TWO_FILES, &[stream("features", CSV, ROWS)]);
    let planned = project.plan(&text).unwrap();
    let stream = &planned.plan().planned()[0];

    assert_eq!(batch_sizes(stream.output()), [2, 2, 1]);
    project.collect(&text).unwrap();
    assert_eq!(
        numbers(&project.frame("tables/features.parquet"), "c0"),
        (2..12)
            .map(f64::from)
            .collect::<Vec<_>>()
    );
}

#[test]
fn j_oversized_source_is_refused_before_it_is_read() {
    const GIB: u64 = 1 << 30;
    let project = Project::new();
    let path = project.source("a-1.x");
    let mut header = format!(
        "{{'descr': '<f8', 'fortran_order': False, 'shape': ({},), }}",
        12 * GIB / 8
    );
    // The length of the complete header is 128.
    header = format!("{header:<117}\n");
    let mut file = fs::File::create(&path).unwrap();
    file.write_all(b"\x93NUMPY\x01\x00\x76\x00")
        .unwrap();
    file.write_all(header.as_bytes())
        .unwrap();
    // The values are a hole in the file and take no space.
    file.set_len(128 + 12 * GIB).unwrap();

    let limit = format!("max_bytes = {}", 4 * GIB);
    let error = project
        .collect(&collection(&limit, &[stream("a", NPY, ROWS)]))
        .unwrap_err()
        .to_string();

    assert!(error.contains(path.to_str().unwrap()), "{error}");
    assert!(error.contains("at most 4294967296 bytes"), "{error}");
    let observed: u64 = error
        .split_whitespace()
        .find_map(|word| word.parse().ok())
        .unwrap();
    assert!(observed >= 12 * GIB, "{error}");
    project.assert_nothing_written();
}

#[test]
fn k_creation_order_of_files_changes_no_byte_of_the_output() {
    let samples: Vec<u32> = (1..=12).collect();
    let collected = |samples: &[u32]| {
        let project = Project::new();
        for sample in samples {
            project.table(
                &format!("features-{sample}.x"),
                ",",
                [3, 2],
                *sample,
            );
            let values = Array1::from_elem(3, f64::from(*sample));
            project.npy(&format!("targets-{sample}.x"), &values);
        }
        let text = collection(
            TWO_FILES,
            &[
                stream("features", CSV, ROWS),
                stream("targets", NPY, ROWS),
                EXAMPLES.to_owned(),
            ],
        );
        project.collect(&text).unwrap();
        project.contents()
    };
    let reversed: Vec<_> = samples.iter().rev().copied().collect();

    let first = collected(&samples);
    assert_eq!(first.len(), 4, "{:?}", first.keys());
    assert_eq!(first, collected(&reversed));
}

#[test]
fn o_gap_of_an_aligned_optional_stream_is_an_error() {
    let project = Project::new();
    for name in ["features-001.x", "features-002.x", "weights-001.x"]
    {
        project.table(name, ",", [3, 1], 0);
    }
    let optional = format!("{ROWS}\njoin = \"left\"");
    let streams = [
        stream("features", CSV, ROWS),
        stream("weights", CSV, &optional),
    ];
    let group =
        "[alignment]\nexamples = [\"features\", \"weights\"]\n";
    let aligned =
        collection(TWO_FILES, &[streams.concat(), group.to_owned()]);

    let error = project.collect(&aligned).unwrap_err();

    assert_eq!(
        error.to_string(),
        "Missing tags (sample=2) from stream \"weights\" in alignment group \"examples\"."
    );
    project.assert_nothing_written();

    // Outside a group the gap is legal, and no value is filled in.
    project
        .collect(&collection(TWO_FILES, &streams))
        .unwrap();
    let height = |file| project.frame(file).height();
    assert_eq!(height("tables/features.parquet"), 6);
    assert_eq!(height("tables/weights.parquet"), 3);
}

#[test]
fn p_boundaries_are_proven_before_files_are_searched() {
    let project = Project::new();
    let tags = "sample = \"unsigned\"";
    let declared = |pattern: &str, specs: &str| {
        collection(TWO_FILES, &[stream("a", NPY, STACK)])
            .replace("a-{sample}.x", pattern)
            .replace(tags, specs)
            .replace("[\"a-*\"]", "[\"*\"]")
    };
    let accepted = declared(
        "a_{sample}{trial}.x",
        "sample = { type = \"decimal\", digits = 3 }, trial = { type = \"unsigned\", digits = 2 }",
    )
    .replace(STACK, &format!("{STACK}\ntag_output = \"companion\""));
    project.npy("a_0.2910.x", &arr1(&[1.0]));

    project.collect(&accepted).unwrap();

    assert_eq!(
        project.dataset::<u64>("/index/materialized_tags/a/trial"),
        arr1(&[10]).into_dyn()
    );
    for (pattern, specs) in [
        (
            "{sample}{second}.x",
            "sample = \"unsigned\", second = \"unsigned\"",
        ),
        (
            "u{sample}d{second}.x",
            "sample = \"string\", second = \"string\"",
        ),
        (
            "{sample}{second}.x",
            "sample = { type = \"decimal\", digits = 1 }, second = { type = \"decimal\", digits = 1 }",
        ),
    ] {
        // The configuration alone is refused: this directory is missing.
        let error = Configuration::parse(
            &declared(pattern, specs),
            Path::new("/missing"),
        )
        .unwrap_err()
        .to_string();

        assert!(
            error.starts_with("`streams.a.pattern`: "),
            "{error}"
        );
    }
}
