//! The real program collects every format, and its output is read back.
//!
//! The only test of this file starts other processes. They inherit the open
//! files of this one, and with them the locks of the HDF5 library, so no
//! other test may run beside it.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use common::project::{
    NPY, Project, ROWS, STACK, collection, numbers, stream,
};
use hdf5::types::VarLenUnicode;
use ndarray::{Array2, arr1, arr2, stack};

const TWO_FILES: &str = "max_files = 2";
const CONFIG: &str = "dass.toml";
const HDF5: &str = "{ hdf5 = { dataset = \"/run/values\" } }";
/// Two match tags, of which one is a text.
const TAGS: &str = "sample = \"unsigned\", run = \"string\"";
/// Where the program writes the text tag of the stream `h`.
const RUN_COMPANION: &str = "/index/materialized_tags/h/run";

/// Run `dass collect` for `text` and require success without a warning.
fn collect(project: &Project, text: &str) {
    let configuration = project.root().join(CONFIG);
    fs::write(&configuration, text).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_dass"))
        .arg("collect")
        .arg(&configuration)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
}

/// Declare the stream of `<name>-<sample>-<run>.x` files.
fn tagged(name: &str, format: &str, settings: &str) -> String {
    stream(name, format, settings)
        .replace("{sample}.x", "{sample}-{run}.x")
        .replace("sample = \"unsigned\"", TAGS)
}

fn write_hdf5(path: &Path, values: &Array2<i16>) {
    let file = hdf5::File::create(path).unwrap();
    file.create_group("run")
        .unwrap()
        .new_dataset_builder()
        .with_data(values)
        .create("values")
        .unwrap();
}

fn texts(project: &Project, dataset: &str) -> Vec<String> {
    project
        .dataset::<VarLenUnicode>(dataset)
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn all_formats_are_collected_by_the_program() {
    let project = Project::new();
    let source = |name: &str| project.source(name);
    // Sorted as text, sample 10 would come before sample 9.
    fs::write(source("c-9-a.x"), "x,s,b\n1.5,\"q,\n1\",true\n")
        .unwrap();
    fs::write(source("c-10-\u{3b2}b.x"), "x,s,b\n-2,,false\n")
        .unwrap();
    fs::write(source("t-9-a.x"), "# made\n1;2\n3;4\n").unwrap();
    fs::write(source("t-10-\u{3b2}b.x"), "5;6\n").unwrap();
    project.npy("n-9-a.x", &arr1(&[1.0_f32, f32::MIN]));
    project.npy("n-10-\u{3b2}b.x", &arr1(&[f32::MAX, f32::INFINITY]));
    let first = arr2(&[[1, 2, 3], [4, 5, i16::MIN]]);
    let second = arr2(&[[7, 8, 9], [10, 11, i16::MAX]]);
    write_hdf5(&source("h-9-a.x"), &first);
    write_hdf5(&source("h-10-\u{3b2}b.x"), &second);

    let csv = "{ csv = { header = true, columns = [\
        { name = \"x\", type = \"f64\" }, \
        { name = \"s\", type = \"string\", nullable = true }, \
        { name = \"b\", type = \"bool\" }] } }";
    let txt = "{ txt = { delimiter = \";\", comment = \"#\", \
        header = false, columns = [\
        { name = \"u\", type = \"i32\" }, \
        { name = \"v\", type = \"f64\" }] } }";
    let companion = format!("{STACK}\ntag_output = \"companion\"");
    let declared = collection(
        TWO_FILES,
        &[
            tagged("c", csv, ROWS),
            tagged("t", txt, ROWS),
            tagged("n", NPY, ROWS),
            tagged("h", HDF5, &companion),
        ],
    )
    .replace("[\"sample\"]", "[\"sample\", \"run\"]")
    .replace(
        "{ tag = \"sample\" }",
        "{ tag = \"sample\" }, { tag = \"run\" }",
    );

    collect(&project, &declared);

    let csv = project.frame("tables/c.parquet");
    assert_eq!(numbers(&csv, "x"), [1.5, -2.0]);
    let notes: Vec<_> = csv
        .column("s")
        .unwrap()
        .str()
        .unwrap()
        .iter()
        .collect();
    assert_eq!(notes, [Some("q,\n1"), None]);
    let flags: Vec<_> = csv
        .column("b")
        .unwrap()
        .bool()
        .unwrap()
        .iter()
        .collect();
    assert_eq!(flags, [Some(true), Some(false)]);
    let txt = project.frame("tables/t.parquet");
    let integers: Vec<_> = txt
        .column("u")
        .unwrap()
        .i32()
        .unwrap()
        .iter()
        .collect();
    assert_eq!(integers, [Some(1), Some(3), Some(5)]);
    assert_eq!(numbers(&txt, "v"), [2.0, 4.0, 6.0]);
    assert_eq!(
        project.dataset::<f32>("/data/n"),
        arr1(&[1.0, f32::MIN, f32::MAX, f32::INFINITY]).into_dyn()
    );
    assert_eq!(
        project.dataset::<i16>("/data/h"),
        stack![ndarray::Axis(0), first, second].into_dyn()
    );
    let runs = ["a", "\u{3b2}b"];
    assert_eq!(
        project
            .frame("index/provenance.parquet")
            .height(),
        8
    );

    read_companion_back(&project, &runs);
}

/// Collect the text companion that the program wrote as if it was a source.
///
/// It has a fixed length, unlike the texts of most other programs.
fn read_companion_back(written: &Project, runs: &[&str]) {
    let arrays = written.output().join("arrays.h5");
    let stored = hdf5::File::open(&arrays)
        .unwrap()
        .dataset(RUN_COMPANION)
        .unwrap()
        .dtype()
        .unwrap()
        .to_descriptor()
        .unwrap();
    assert!(
        matches!(
            stored,
            hdf5::types::TypeDescriptor::FixedUnicode(_)
        ),
        "{stored:?}"
    );
    let project = Project::new();
    fs::copy(arrays, project.source("r-1.x")).unwrap();
    let format =
        format!("{{ hdf5 = {{ dataset = \"{RUN_COMPANION}\" }} }}");

    collect(
        &project,
        &collection(TWO_FILES, &[stream("r", &format, ROWS)]),
    );

    assert_eq!(texts(&project, "/data/r"), runs);
}
