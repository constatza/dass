//! What must not change the output: the format of the sources, the batches,
//! and the order in which the files were made.

#![cfg(test)]

mod common;

use std::fmt::Debug;
use std::fs;

use common::project::{
    CSV, NPY, Project, ROWS, STACK, collection, stream,
};
use dass::domain::planned_output::PlannedOutput;
use hdf5::H5Type;
use ndarray::{Array2, arr2};
use ndarray_npy::WritableElement;

const TWO_FILES: &str = "max_files = 2";
const HDF5: &str = "{ hdf5 = { dataset = \"/x\" } }";

/// The columns of the tables below, one for each type.
const COLUMNS: &str = "\
    { name = \"flag\", type = \"bool\" }, \
    { name = \"a\", type = \"i8\" }, \
    { name = \"b\", type = \"i16\" }, \
    { name = \"c\", type = \"i32\" }, \
    { name = \"d\", type = \"i64\" }, \
    { name = \"e\", type = \"u8\" }, \
    { name = \"f\", type = \"u16\" }, \
    { name = \"g\", type = \"u32\" }, \
    { name = \"h\", type = \"u64\" }, \
    { name = \"x\", type = \"f32\" }, \
    { name = \"y\", type = \"f64\", nullable = true }, \
    { name = \"note\", type = \"string\", nullable = true }";

/// The records of two files with these columns.
const TABLES: [&[[&str; 12]]; 2] = [
    &[
        [
            "true",
            "-128",
            "-32768",
            "-2147483648",
            "-9223372036854775808",
            "255",
            "65535",
            "4294967295",
            "18446744073709551615",
            "0.1",
            "0.1",
            "first",
        ],
        [
            "false", "0", "0", "0", "0", "0", "0", "0", "0", "inf",
            "NA", "",
        ],
    ],
    &[[
        "true",
        "127",
        "1",
        "2",
        "3",
        "4",
        "5",
        "6",
        "7",
        "-1e-30",
        "1e300",
        "\"a, \tb\n\"\"c\"\"\"",
    ]],
];

/// Write the same arrays as NPY and as HDF5 files, collect both, and require
/// one result. The second files are stored in another way than the first.
fn assert_equal_arrays<T>(operation: &str, values: [Array2<T>; 2])
where
    T: H5Type + WritableElement + Clone + PartialEq + Debug,
{
    let project = Project::new();
    let [first, second] = values;
    project.npy("n-1.x", &first);
    let mut fortran = Array2::from_elem(
        ndarray::ShapeBuilder::f(second.dim()),
        second[[0, 0]].clone(),
    );
    fortran.assign(&second);
    project.npy("n-2.x", &fortran);
    for (name, values, chunk) in
        [("h-1.x", &first, None), ("h-2.x", &second, Some((1, 2)))]
    {
        let file = hdf5::File::create(project.source(name)).unwrap();
        let dataset = file
            .new_dataset_builder()
            .with_data(values);
        match chunk {
            Some(chunk) => dataset
                .chunk(chunk)
                .shuffle()
                .deflate(1),
            None => dataset,
        }
        .create("x")
        .unwrap();
    }

    let streams = [("n", NPY), ("h", HDF5)]
        .map(|(name, format)| stream(name, format, operation));
    project
        .collect(&collection(TWO_FILES, &streams))
        .unwrap();

    let [npy, hdf5] = ["/data/n", "/data/h"]
        .map(|dataset| project.dataset::<T>(dataset));
    assert_eq!(npy, hdf5);
    let expected = first.into_iter().chain(second);
    assert!(npy.into_iter().eq(expected));
    let file =
        hdf5::File::open(project.output().join("arrays.h5")).unwrap();
    let [npy, hdf5] = ["/data/n", "/data/h"].map(|dataset| {
        let dtype = file.dataset(dataset).unwrap().dtype();
        dtype.unwrap().to_descriptor().unwrap()
    });
    assert_eq!(npy, hdf5);
}

#[test]
fn the_same_numbers_give_equal_arrays_from_npy_and_hdf5() {
    macro_rules! check {
        ($($lowest:expr, $highest:expr, $other:expr);+ $(;)?) => {$(
            assert_equal_arrays(STACK, [
                arr2(&[[$lowest, $highest, $other], [$other; 3]]),
                arr2(&[[$other, $other, $lowest], [$highest; 3]]),
            ]);
        )+};
    }
    check!(
        false, true, true;
        i8::MIN, i8::MAX, 1;
        i16::MIN, i16::MAX, 1;
        i32::MIN, i32::MAX, 1;
        i64::MIN, i64::MAX, 1;
        0, u8::MAX, 1;
        0, u16::MAX, 1;
        0, u32::MAX, 1;
        0, u64::MAX, 1;
        f32::MIN, f32::INFINITY, f32::MIN_POSITIVE;
        f64::MIN, f64::INFINITY, 0.1;
    );
    assert_equal_arrays(
        ROWS,
        [arr2(&[[1, 2]]), arr2(&[[3, 4], [5, 6], [7, 8]])],
    );
}

/// No number equals this one, not even itself, so its bits are compared.
#[test]
fn a_value_that_is_no_number_keeps_its_bits_in_both_formats() {
    let nan = f64::from_bits(0x7ff8_0000_0000_1234);
    let project = Project::new();
    project.npy("n-1.x", &arr2(&[[nan, -nan]]));
    hdf5::File::create(project.source("h-1.x"))
        .and_then(|file| {
            file.new_dataset_builder()
                .with_data(&arr2(&[[nan, -nan]]))
                .create("x")
        })
        .unwrap();
    let streams = [("n", NPY), ("h", HDF5)]
        .map(|(name, format)| stream(name, format, ROWS));

    project
        .collect(&collection(TWO_FILES, &streams))
        .unwrap();

    for dataset in ["/data/n", "/data/h"] {
        let bits: Vec<_> = project
            .dataset::<f64>(dataset)
            .iter()
            .map(|value| value.to_bits())
            .collect();
        assert_eq!(bits, [nan.to_bits(), (-nan).to_bits()]);
    }
}

#[test]
fn the_same_rows_give_equal_tables_from_csv_and_txt() {
    let project = Project::new();
    let formats = [
        ("c", "csv", ",", "\n"),
        ("t", "txt", "\t", "\r\n"),
        ("s", "txt", ";", "\n"),
    ];
    let streams = formats.map(|(name, format, delimiter, end)| {
        for (sample, records) in (1..).zip(TABLES) {
            let text: String = records
                .iter()
                .map(|record| record.join(delimiter) + end)
                .collect();
            let file = format!("{name}-{sample}.x");
            fs::write(project.source(&file), text).unwrap();
        }
        let format = format!(
            "{{ {format} = {{ delimiter = {delimiter:?}, header = false, \
             nulls = [\"NA\"], columns = [{COLUMNS}] }} }}"
        );
        stream(name, &format, ROWS)
    });

    project
        .collect(&collection(TWO_FILES, &streams))
        .unwrap();

    let [csv, tabs, semicolons] = formats.map(|(name, ..)| {
        project.frame(&format!("tables/{name}.parquet"))
    });
    assert_eq!(csv.shape(), (3, 12));
    let notes: Vec<_> = csv
        .column("note")
        .unwrap()
        .str()
        .unwrap()
        .iter()
        .collect();
    assert_eq!(notes, [Some("first"), None, Some("a, \tb\n\"c\"")]);
    for other in [tabs, semicolons] {
        assert_eq!(csv.schema(), other.schema());
        assert!(csv.equals_missing(&other), "{csv} {other}");
    }
}

/// Collect the same sources with these batches, and return the files of the
/// output without the recorded configuration, which has to differ.
fn collected(
    batch: &str,
    samples: impl Iterator<Item = u32>,
) -> (usize, Vec<(String, Vec<u8>)>) {
    let project = Project::new();
    for sample in samples {
        let rows = sample.strict_rem(3).strict_add(1);
        project.table(
            &format!("a-{sample}.x"),
            ",",
            [rows, 2],
            sample,
        );
        let values =
            Array2::from_elem((3, 2), f64::from(sample) / 7.0);
        project.npy(&format!("b-{sample}.x"), &values);
    }
    let companion = format!("{ROWS}\ntag_output = \"companion\"");
    // Texts of equal length leave every other byte in its place.
    let text = collection(
        &format!("{batch:<20}"),
        &[stream("a", CSV, &companion), stream("b", NPY, &companion)],
    );
    let planned = project.plan(&text).unwrap();
    let batches = planned
        .plan()
        .planned()
        .iter()
        .map(|stream| match stream.output() {
            PlannedOutput::Array(array) => array.batches().len(),
            PlannedOutput::Table(table) => table.batches().len(),
        })
        .sum();
    project.collect(&text).unwrap();
    let mut hidden = 0_usize;
    let files = project
        .contents()
        .into_iter()
        .map(|(name, bytes)| {
            let recorded = match name.as_str() {
                "collection.json" => {
                    serde_json::to_string(&text).unwrap()
                }
                _ => text.clone(),
            };
            let place = bytes
                .windows(recorded.len())
                .position(|window| window == recorded.as_bytes());
            let mut bytes = bytes;
            if let Some(place) = place {
                hidden = hidden.strict_add(1);
                let end = place.strict_add(recorded.len());
                bytes.drain(place..end);
            }
            (name, bytes)
        })
        .collect();
    // The record of the collection and that of the arrays.
    assert_eq!(hidden, 2);
    (batches, files)
}

#[test]
fn batches_and_creation_order_change_nothing_in_the_output() {
    let (single, expected) = collected("max_files = 1", 1..=9);
    assert_eq!(single, 18);
    for (batch, batches) in [
        ("max_files = 2", 10),
        ("max_files = 9", 2),
        ("max_bytes = 200000", 6),
    ] {
        let (observed, files) = collected(batch, (1..=9).rev());

        assert_eq!(observed, batches, "{batch}");
        for (expected, observed) in expected.iter().zip(&files) {
            assert_eq!(expected.0, observed.0);
            // The bytes themselves would flood the message.
            assert!(
                expected.1 == observed.1,
                "{} with {batch}",
                expected.0
            );
        }
        assert_eq!(expected.len(), files.len());
    }
}
