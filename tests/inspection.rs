//! Reading a finished collection without its configuration, and every kind
//! of damage that can be seen in it.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::project::{
    CSV, NPY, Project, ROWS, collection, start, stream,
};
use dass::adapter::SourceFormat;
use dass::domain::diagnostic::{Diagnostic, DiagnosticCause};
use dass::output::{
    Artifact, Mismatch, ReadError, StoredCollection, StoredContent,
    Unfinished, inspect,
};
use hdf5::types::VarLenUnicode;
use ndarray::{Array2, arr1};
use polars::prelude::{DataFrame, ParquetWriter};

const TABLE: &str = "tables/t.parquet";
const SIDECAR: &str = "tables/t.tags.parquet";
const PROVENANCE: &str = "index/provenance.parquet";

/// Three records with 1, 2 and 3 rows, as arrays and as tables.
fn project() -> (Project, String) {
    let project = Project::new();
    for sample in 1_u8..=3 {
        let values =
            Array2::from_elem((sample.into(), 2), f64::from(sample));
        project.npy(&format!("a-{sample}.x"), &values);
        project.table(
            &format!("t-{sample}.x"),
            ",",
            [sample.into(), 1],
            0,
        );
    }
    let settings = format!("{ROWS}\ntag_output = \"companion\"");
    let text = collection(
        "max_files = 2",
        &[stream("a", NPY, &settings), stream("t", CSV, &settings)],
    );
    (project, text)
}

fn collected() -> Project {
    let (project, text) = project();
    project.collect(&text).unwrap();
    project
}

/// Return what is said about a collection that `damage` changed.
fn damaged(damage: impl FnOnce(&Project)) -> Vec<String> {
    let project = collected();
    damage(&project);
    match inspect(&project.output()) {
        Err(ReadError::Damaged(found)) => found
            .iter()
            .map(Mismatch::to_string)
            .collect(),
        other => panic!("{other:?}"),
    }
}

/// Replace a Parquet file by one with other rows.
fn rewrite(
    project: &Project,
    file: &str,
    change: impl FnOnce(DataFrame) -> DataFrame,
) {
    let mut frame = change(project.frame(file));
    let file = fs::File::create(project.output().join(file)).unwrap();
    ParquetWriter::new(file)
        .finish(&mut frame)
        .unwrap();
}

fn foreign(project: &Project) -> Vec<PathBuf> {
    inspect(&project.output())
        .unwrap()
        .foreign_files()
        .to_vec()
}

fn change_record(directory: &Path, from: &str, to: &str) {
    let path = Artifact::Record.below(directory);
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains(from), "{text}");
    fs::write(path, text.replacen(from, to, 1)).unwrap();
}

#[test]
fn a_finished_collection_describes_itself() {
    let project = collected();

    let found: StoredCollection = inspect(&project.output()).unwrap();

    assert_eq!(found.name(), "test");
    assert_eq!(found.tool_version(), "test");
    assert_eq!(found.created().unix_seconds(), 1);
    assert_eq!(found.records(), 3);
    let [array, table] = found.streams() else {
        panic!("{found:?}");
    };
    assert_eq!([array.sources, table.sources], [3, 3]);
    assert_eq!(array.object, "/data/a");
    assert_eq!(
        array.tags.as_deref(),
        Some("/index/materialized_tags/a")
    );
    assert_eq!(table.artifact.to_string(), TABLE);
    assert_eq!(table.tags.as_deref(), Some(SIDECAR));
    let StoredContent::Array { shape, datatype } = &array.content
    else {
        panic!("{array:?}");
    };
    assert_eq!(shape.to_string(), "[6, 2]");
    assert_eq!(datatype, "f64");
    let StoredContent::Table { rows, columns } = &table.content
    else {
        panic!("{table:?}");
    };
    assert_eq!(*rows, 6);
    assert_eq!(columns[0].name, "c0");
    assert_eq!(columns[0].datatype, "f64");
}

/// The run stops at each point where it can leave something behind.
#[test]
fn the_directory_of_a_run_is_reported_as_incomplete() {
    let (project, text) = project();
    let planned = project.plan(&text).unwrap();
    let output = start(&planned, SourceFormat::load).unwrap();
    let staging = output.paths().staging().to_owned();
    let reason = || match inspect(&staging) {
        Err(ReadError::Unfinished { path, reason }) => {
            assert_eq!(path, staging);
            reason
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(reason(), Unfinished::NotWritten);

    let record = Artifact::Record.below(&staging);
    let described = fs::read(&record).unwrap();
    fs::remove_file(&record).unwrap();
    assert_eq!(reason(), Unfinished::NotDescribed);

    fs::write(&record, described).unwrap();
    change_record(&staging, "\"writing\"", "\"complete\"");
    assert_eq!(reason(), Unfinished::NotNamed);

    // The name alone does not make a collection complete.
    change_record(&staging, "\"complete\"", "\"writing\"");
    // Windows renames no directory in which a run has open files.
    drop(output);
    fs::rename(&staging, project.output()).unwrap();
    assert!(matches!(
        inspect(&project.output()),
        Err(ReadError::Unfinished {
            reason: Unfinished::NotWritten,
            ..
        })
    ));
}

#[test]
fn missing_files_are_named() {
    for file in ["arrays.h5", TABLE, SIDECAR, PROVENANCE] {
        let messages = damaged(|project| {
            fs::remove_file(project.output().join(file)).unwrap();
        });
        assert_eq!(messages, [format!("{file:?} is missing")]);
    }
}

/// Nobody else is to blame for a file that is missing, so the message is
/// about that one alone.
#[test]
fn foreign_files_are_no_damage() {
    let project = collected();
    assert_eq!(foreign(&project), Vec::<&Path>::new());
    let folder = project.output().join("later");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("notes"), "").unwrap();
    fs::write(project.output().join("index/x"), "").unwrap();
    assert_eq!(
        foreign(&project),
        ["index/x", "later", "later/notes"].map(Path::new)
    );

    let messages = damaged(|project| {
        fs::write(project.output().join("notes"), "").unwrap();
        fs::remove_file(project.output().join(TABLE)).unwrap();
    });
    assert_eq!(messages, [format!("{TABLE:?} is missing")]);
}

#[test]
fn a_table_of_another_length_is_noticed() {
    for (file, rows) in [(TABLE, 6), (SIDECAR, 6)] {
        let messages = damaged(|project| {
            rewrite(project, file, |frame| frame.head(Some(4)));
        });
        assert_eq!(
            messages,
            [format!("{file} has 4 rows, but {rows} are planned")]
        );
    }
    // Rows that nobody planned are as wrong as missing ones.
    let messages = damaged(|project| {
        rewrite(project, TABLE, |frame| {
            frame.vstack(&frame).unwrap()
        });
    });
    assert_eq!(
        messages,
        [format!("{TABLE} has 12 rows, but 6 are planned")]
    );
}

/// Without its last row the list has no gap, but fewer sources than the
/// record of the collection counts.
#[test]
fn a_list_without_all_sources_is_noticed() {
    let messages = damaged(|project| {
        rewrite(project, PROVENANCE, |frame| frame.head(Some(5)));
    });
    assert_eq!(
        messages,
        [format!("{PROVENANCE} has 5 rows, but 6 are planned")]
    );

    let messages = damaged(|project| {
        rewrite(project, PROVENANCE, |frame| frame.slice(1, 5));
    });
    assert_eq!(
        messages[0],
        format!(
            "{PROVENANCE}: a source of stream \"a\" starts at position 1, but 0 is planned"
        )
    );

    let messages = damaged(|project| {
        rewrite(project, PROVENANCE, |frame| {
            frame.drop("record").unwrap()
        });
    });
    assert!(
        messages[0].starts_with(&format!("{PROVENANCE}: table has")),
        "{messages:?}"
    );
}

/// Change the HDF5 file of a collection.
fn change_arrays(
    project: &Project,
    change: impl FnOnce(&hdf5::File) -> hdf5::Result<()>,
) {
    let path = project.output().join("arrays.h5");
    let file = hdf5::File::open_rw(path).unwrap();
    change(&file).unwrap();
    file.close().unwrap();
}

#[test]
fn datasets_that_do_not_fit_the_list_are_noticed() {
    let companion = "/index/materialized_tags/a/sample";
    for (path, length) in [("/data/a", 5), (companion, 7)] {
        let messages = damaged(|project| {
            change_arrays(project, |file| {
                file.unlink(path)?;
                file.new_dataset_builder()
                    .with_data(&arr1(&vec![1.0; length]))
                    .create(path)
                    .map(drop)
            });
        });
        assert_eq!(
            messages,
            [format!(
                "arrays.h5: dataset {path} is float64 [{length}] without chunks, but a length of 6 on axis 0 is planned"
            )]
        );
    }
    let messages = damaged(|project| {
        change_arrays(project, |file| {
            file.unlink("/data/a")?;
            file.unlink(companion)
        });
    });
    assert_eq!(
        messages,
        [
            "arrays.h5 lacks dataset /data/a",
            "arrays.h5 lacks dataset /index/materialized_tags/a"
        ]
    );
}

/// A group can contain itself, and then its paths have no end.
#[test]
fn groups_that_lead_back_are_listed_once() {
    let project = collected();
    let expected = inspect(&project.output()).unwrap();
    change_arrays(&project, |file| {
        file.link_hard("/index", "/index/self")?;
        file.link_soft("/", "/meta/root")?;
        // The other name of this group comes before its own one, or behind.
        file.link_hard("/index", "/a")?;
        file.link_hard("/index", "/z")
    });

    assert_eq!(inspect(&project.output()).unwrap(), expected);
}

/// Both descriptions are written from one value, so a difference means that
/// one of them was changed.
#[test]
fn the_record_and_its_copy_must_agree() {
    let messages = damaged(|project| {
        change_record(&project.output(), "\"test\"", "\"other\"");
    });
    assert_eq!(
        messages,
        ["arrays.h5: values of /meta/collection are not as planned"]
    );
    let messages = damaged(|project| {
        change_arrays(project, |file| {
            let text: VarLenUnicode = "x".parse().unwrap();
            file.unlink("/meta/creation_time")?;
            file.new_dataset::<VarLenUnicode>()
                .create("/meta/creation_time")?
                .write_scalar(&text)
        });
    });
    assert!(
        messages[0]
            .starts_with("arrays.h5: dataset /meta/creation_time is"),
        "{messages:?}"
    );
}

fn refused(damage: impl FnOnce(&Path)) -> (String, &'static str) {
    let project = collected();
    damage(&project.output());
    let error = inspect(&project.output()).unwrap_err();
    let code = error.code();
    (Diagnostic::<ReadError>::new(error).to_string(), code)
}

#[test]
fn another_version_is_refused_and_named() {
    let (message, code) = refused(|output| {
        change_record(
            output,
            "\"schema_version\": 1",
            "\"later\": 0, \"schema_version\": 2",
        );
    });
    assert_eq!(code, "document-schema-version");
    assert!(
        message.ends_with(
            "collection.json: schema version 2 is not supported; this program reads version 1."
        ),
        "{message}"
    );
}

#[test]
fn a_damaged_record_is_refused() {
    let write = |content: &'static [u8]| {
        move |output: &Path| {
            fs::write(Artifact::Record.below(output), content)
                .unwrap();
        }
    };
    let unknown = |output: &Path| {
        change_record(output, "\"streams\"", "\"x\": 1, \"streams\"");
    };
    for (message, code) in [
        refused(write(b"")),
        refused(write(b"{\"schema_version\": 1")),
        refused(write(b"{\"schema_version\": 1}")),
        refused(write(b"\xff")),
        refused(unknown),
    ] {
        assert_eq!(code, "document-malformed");
        assert!(message.contains("collection.json: "), "{message}");
    }
}

/// Reading a pipe would wait for a writer that never comes, and reading a
/// file of any size would take as much memory.
#[test]
fn only_a_small_regular_file_is_read_as_the_record() {
    let replaced = |by: fn(&Path)| {
        refused(|output| {
            let path = Artifact::Record.below(output);
            fs::remove_file(&path).unwrap();
            by(&path);
        })
    };
    let folder = replaced(|path| fs::create_dir(path).unwrap());
    // It has a length, but takes no space on the disk.
    let large = replaced(|path| {
        fs::File::create(path)
            .unwrap()
            .set_len((64 << 20) + 1)
            .unwrap();
    });
    #[cfg(unix)]
    let socket = replaced(|path| {
        std::os::unix::net::UnixListener::bind(path).unwrap();
    });
    let cases = [
        (folder, "it is no regular file"),
        (large, "it is larger than 67108864 bytes"),
        #[cfg(unix)]
        (socket, "it is no regular file"),
    ];
    for ((message, code), expected) in cases {
        assert_eq!(code, "document-malformed");
        assert!(message.contains("collection.json: "), "{message}");
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn a_file_that_no_longer_opens_is_named() {
    for (file, expected) in [
        ("arrays.h5", "output-hdf5"),
        (TABLE, "output-parquet"),
        (PROVENANCE, "output-parquet"),
    ] {
        let (message, code) = refused(|output| {
            fs::write(output.join(file), "no data").unwrap();
        });
        assert_eq!(code, expected);
        assert!(message.starts_with(file), "{message}");
    }
}

#[test]
fn a_directory_without_a_record_is_no_collection() {
    let (_, code) = refused(|output| {
        fs::remove_file(Artifact::Record.below(output)).unwrap();
    });
    assert_eq!(code, "collection-absent");

    let project = Project::new();
    let error = inspect(&project.output()).unwrap_err();
    assert_eq!(error.code(), "output-file");
    assert_eq!(error.system_paths(), [project.output()]);
}
