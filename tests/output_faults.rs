//! Failures of the file system while an output is written.
//!
//! The only test of this file starts other processes. They inherit the open
//! files of this one, and with them the locks of the HDF5 library, so no
//! other test may run beside it.

#![cfg(unix)]

mod common;

use std::env;
use std::path::Path;
use std::process::Command;

use common::described::{array_stream, collect, plan, table_stream};
use dass::domain::count::ElementCount;
use dass::domain::datatype::DataType;
use dass::domain::payload::{
    Column, Nullability, Payload, TableSchema,
};
use dass::domain::shape::Shape;
use dass::payload::{LoadedArray, LoadedPayload, LoadedTable};
use ndarray::Array1;
use nonempty::nonempty;
use polars::df;
use tempfile::TempDir;

/// Where the process with limited files shall write, if this is one.
const LIMITED_OUTPUT: &str = "DASS_TEST_LIMITED_OUTPUT";

/// The number of values of every source.
const LENGTH: u32 = 1000;

/// A limit for the size of files fails writes like a full disk does, at a
/// place that depends on the limit. It holds for a whole process, so this
/// test starts itself again, once for each limit.
#[test]
fn a_full_disk_is_reported_wherever_it_occurs() {
    // In blocks of 512 bytes.
    const LARGEST: u32 = 240;
    const STEP: usize = 4;
    if let Some(path) = env::var_os(LIMITED_OUTPUT) {
        publish_or_fail(Path::new(&path));
        return;
    }
    let mut published = Vec::new();
    for limit in (0..=LARGEST).step_by(STEP) {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("out");
        // An ignored signal stays ignored in the program that replaces the
        // shell, so that a write returns an error instead.
        let script = format!(
            "trap '' XFSZ; ulimit -c 0; ulimit -f {limit}; exec \"$0\""
        );
        let output = Command::new("sh")
            .args(["-c", &script])
            .arg(env::current_exe().unwrap())
            .env(LIMITED_OUTPUT, &path)
            .output()
            .unwrap();

        assert!(
            output.status.success(),
            "with files of {limit} blocks: {output:?}"
        );
        published.push(path.exists());
    }
    // The limits cover the way from the first file to a complete output.
    assert_eq!(published.first(), Some(&false));
    assert_eq!(published.last(), Some(&true));
    assert!(published.is_sorted());
}

/// Write an output to `path`. A failure must be reported and must leave
/// nothing there.
fn publish_or_fail(path: &Path) {
    let length = u64::from(LENGTH);
    let array = || Payload::Array {
        shape: Shape::new(vec![length]),
        datatype: DataType::F64,
    };
    let table = Payload::Table {
        schema: schema(),
        rows: ElementCount::new(length),
    };
    let plan = plan(
        ["a", "b"]
            .map(array_stream)
            .into_iter()
            .chain([table_stream("t")]),
        [
            ("a", 1, array()),
            ("a", 2, array()),
            ("b", 1, array()),
            ("b", 2, array()),
            ("t", 1, table.clone()),
            ("t", 2, table),
        ],
    );

    let result = collect(&plan, path, |placement| {
        match placement.source().payload() {
            Payload::Array { .. } => LoadedPayload::Array(
                LoadedArray::F64(values().into_dyn().into()),
            ),
            Payload::Table { .. } => {
                let frame = df!("x" => values().to_vec()).unwrap();
                LoadedPayload::Table(
                    LoadedTable::try_new(schema(), frame).unwrap(),
                )
            }
        }
    });

    assert_eq!(result.is_ok(), path.exists(), "{result:?}");
}

/// Values that compression hardly makes smaller.
fn values() -> Array1<f64> {
    (0..LENGTH)
        .map(|x| f64::from(x).sin())
        .collect()
}

fn schema() -> TableSchema {
    TableSchema::try_new(nonempty![Column {
        name: "x".to_owned(),
        datatype: DataType::F64,
        nullability: Nullability::Required,
    }])
    .unwrap()
}
