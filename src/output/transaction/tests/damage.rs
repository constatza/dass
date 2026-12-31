//! Files that are damaged after they were written.

use std::sync::Arc;

use dass_domain::compression::ArrayCompression;
use dass_domain::plan::PlannedStream;
use dass_domain::planned_output::{PlannedOutput, ROW_GROUP_ROWS};
use hdf5::filters::Filter;
use polars::prelude::{ParquetReader, SerReader};

use super::*;
use crate::output::portable::portable;
use crate::output::test_support::columns_stream;

/// Longer than the steps in which a file system may count time.
const CLOCK_STEP: Duration = Duration::from_millis(20);

impl OutputInProgress<'_> {
    /// Finish the open files, as verification would do first.
    fn finish_files(&mut self) {
        if let Some(table) = self.table.take() {
            table.finish().unwrap();
        }
        if let Some(arrays) = self.arrays.take() {
            arrays.close().unwrap();
        }
    }
}

/// Write the output of `plan`, let `damage` change its files, and return
/// what verification says.
fn messages(
    plan: &ValidatedPlan,
    damage: impl FnOnce(&Path),
) -> Vec<String> {
    let place = Place::new();
    let mut output = place.written(plan);
    output.finish_files();
    damage(&place.staging());

    let found = mismatches(output.verify());

    assert!(!place.path().exists());
    found.iter().map(portable).collect()
}

/// Two sources in one dataset, with each source in its own chunk or both in
/// one, compressed or not.
fn array_plans() -> Vec<ValidatedPlan> {
    let mut plans = Vec::new();
    for streams in [array_stream, stacked_stream] {
        for shape in [[2, 1], [2, 4]] {
            let stream = streams("a");
            for stream in
                [stream.clone(), compressed(stream, DEFLATE)]
            {
                plans.push(
                    Synthetic::new([stream])
                        .array("a", 1, &shape)
                        .array("a", 2, &shape)
                        .plan(),
                );
            }
        }
    }
    plans
}

/// Change all values of `/data/a`, which are given in C order.
fn change_values(directory: &Path, change: impl FnOnce(&mut [f64])) {
    let file = File::open_rw(directory.join("arrays.h5")).unwrap();
    let dataset = file.dataset("/data/a").unwrap();
    let mut values = dataset.read_dyn::<f64>().unwrap();
    change(values.as_slice_mut().unwrap());
    dataset.write(&values).unwrap();
}

/// What is said about the source of `sample` when its values are others.
fn different(plan: &ValidatedPlan, sample: usize) -> String {
    let range = placements(plan)[sample.strict_sub(1)].range();
    format!(
        "arrays.h5: /data0/in/a{sample} of stream \"a\", at positions {}..{} of axis 0, has other values than were written",
        range.offset(),
        range.end()
    )
}

#[test]
fn an_array_source_of_zeros_is_noticed() {
    for plan in array_plans() {
        let found = messages(&plan, |directory| {
            change_values(directory, |values| {
                let half = values.len() / 2;
                values[half..].fill(0.0);
            });
        });

        assert_eq!(found, [different(&plan, 2)]);
    }
}

#[test]
fn a_single_changed_value_is_noticed() {
    for plan in array_plans() {
        let found = messages(&plan, |directory| {
            change_values(directory, |values| values[1] = 0.5);
        });

        assert_eq!(found, [different(&plan, 1)]);
    }
}

#[test]
fn exchanged_array_sources_are_noticed() {
    for plan in array_plans() {
        let found = messages(&plan, |directory| {
            change_values(directory, |values| {
                let half = values.len() / 2;
                values.rotate_left(half);
            });
        });

        assert_eq!(found, [different(&plan, 1), different(&plan, 2)]);
    }
}

/// The sources share the last axis here, so their elements alternate in the
/// file.
#[test]
fn a_source_along_another_axis_is_compared_at_its_place() {
    let plan = Synthetic::new([columns_stream("a")])
        .array("a", 1, &[2, 1])
        .array("a", 2, &[2, 2])
        .plan();
    let found = messages(&plan, |directory| {
        change_values(directory, |values| {
            assert_eq!(
                values,
                [1.0, 101.0, 102.0, 2.0, 103.0, 104.0]
            );
            values[5] = 0.0;
        });
    });

    assert_eq!(
        found,
        [
            "arrays.h5: /data0/in/a2 of stream \"a\", at positions 1..3 of axis 1, has other values than were written"
        ]
    );
}

#[test]
fn a_damaged_chunk_names_its_source() {
    let plan =
        Synthetic::new([compressed(stacked_stream("a"), DEFLATE)])
            .array("a", 1, &[4])
            .array("a", 2, &[4])
            .plan();

    let found = messages(&plan, |directory| {
        let path = directory.join("arrays.h5");
        let chunk = {
            let file = File::open(&path).unwrap();
            let dataset = file.dataset("/data/a").unwrap();
            assert_eq!(dataset.filters(), [Filter::Deflate(1)]);
            dataset.chunk_info(1).unwrap()
        };
        assert_eq!(chunk.offset, [1, 0]);
        let mut bytes = fs::read(&path).unwrap();
        let start = usize::try_from(chunk.addr).unwrap();
        let length = usize::try_from(chunk.size).unwrap();
        bytes[start..start + length].fill(0xff);
        fs::write(path, bytes).unwrap();
    });

    let [message] = found.as_slice() else {
        panic!("{found:?}");
    };
    assert!(
        message.starts_with(
            "arrays.h5: /data0/in/a2 of stream \"a\", at positions 1..2 of axis 0, cannot be read: "
        ),
        "{message}"
    );
}

/// The library accepts any byte as a boolean.
#[test]
fn a_changed_boolean_or_text_is_noticed() {
    for datatype in [DataType::Bool, DataType::String] {
        let plan = Synthetic::new([array_stream("a")])
            .typed("a", 1, &[2], datatype)
            .typed("a", 2, &[2], datatype)
            .plan();

        let found = messages(&plan, |directory| {
            let path = directory.join("arrays.h5");
            if datatype == DataType::Bool {
                let address = {
                    let file = File::open(&path).unwrap();
                    let dataset = file.dataset("/data/a").unwrap();
                    dataset.chunk_info(0).unwrap().addr
                };
                let mut bytes = fs::read(&path).unwrap();
                bytes[usize::try_from(address).unwrap() + 3] = 7;
                fs::write(path, bytes).unwrap();
            } else {
                let file = File::open_rw(path).unwrap();
                let dataset = file.dataset("/data/a").unwrap();
                let texts = ["1", "2", "101", "10"].map(|text| {
                    text.parse::<VarLenUnicode>().unwrap()
                });
                dataset.write(&texts).unwrap();
            }
        });

        assert_eq!(found, [different(&plan, 2)]);
    }
}

/// The tag of the second source begins one position too early.
#[test]
fn shifted_companions_of_an_array_are_noticed() {
    for compression in [ArrayCompression::None, DEFLATE] {
        let stream = compressed(array_stream("a"), compression);
        let plan = Synthetic::new([with_companion(stream)])
            .array("a", 1, &[65_537])
            .array("a", 2, &[3])
            .plan();

        let found = messages(&plan, |directory| {
            let file =
                File::open_rw(directory.join("arrays.h5")).unwrap();
            let dataset = file
                .dataset("/index/materialized_tags/a/sample")
                .unwrap();
            let mut tags = dataset.read_1d::<u64>().unwrap();
            tags[65_536] = 2;
            dataset.write(&tags).unwrap();
        });

        assert_eq!(
            found,
            [
                "arrays.h5: /index/materialized_tags/a/sample, at positions 65536..65540, has other values than were written"
            ]
        );
    }
}

/// Two table sources with their tags.
fn table_plan() -> ValidatedPlan {
    Synthetic::new([with_companion(table_stream("t"))])
        .table("t", 1, 3)
        .table("t", 2, 3)
        .plan()
}

/// Replace a finished table by one with these `rows`.
fn rewrite(
    directory: &Path,
    stream: &PlannedStream,
    rows: &[LoadedPayload],
) {
    let PlannedOutput::Table(table) = stream.output() else {
        panic!("{stream:?}");
    };
    let artifact = Artifact::Table(table.table().clone());
    fs::remove_file(artifact.below(directory)).unwrap();
    let mut file = StreamTable::create(directory, table).unwrap();
    for rows in rows {
        let LoadedPayload::Table(rows) = rows else {
            panic!("{rows:?}");
        };
        file.write(rows).unwrap();
    }
    file.finish().unwrap();
}

#[test]
fn exchanged_table_sources_are_noticed() {
    let plan = table_plan();
    let placements = placements(&plan);

    let found = messages(&plan, |directory| {
        rewrite(
            directory,
            &plan.planned()[0],
            &[content(placements[1]), content(placements[0])],
        );
    });

    assert_eq!(
        found,
        [(1, "0..3"), (2, "3..6")].map(|(sample, range)| format!(
            "tables/t.parquet: /data0/in/t{sample} of stream \"t\", at positions {range} of axis 0, has other values than were written"
        ))
    );
}

/// Bytes all over the pages of each column are damaged, one at a time. Some
/// say nothing about the values, so the file may still be read as planned.
/// Other values may never be accepted.
///
/// The lowest bit always stays, since it is the sign of numbers in the header
/// of a page. For a negative number of values the library asks for more
/// memory than there can be, which ends the process.
#[test]
fn a_damaged_page_names_the_source_of_its_group() {
    /// How many bytes of a column are damaged in each group. The first
    /// group is large, and all of it is read each time.
    const BYTES_PER_COLUMN: [usize; 2] = [5, 50];
    const DAMAGE: u8 = 0b0101_0100;
    let plan = Synthetic::new([table_stream("t")])
        .table("t", 1, ROW_GROUP_ROWS.get())
        .table("t", 2, 400)
        .plan();
    let place = Place::new();
    let mut output = place.written(&plan);
    output.finish_files();
    let written = output.schedule.finish().unwrap();
    let path = place.staging().join("tables/t.parquet");
    let intact = fs::read(&path).unwrap();
    let mut reader =
        ParquetReader::new(fs::File::open(&path).unwrap());
    let metadata = Arc::clone(reader.get_metadata().unwrap());
    let expected = reader.finish().unwrap();
    let mut noticed = 0;

    assert_eq!(metadata.row_groups.len(), 2);
    for ((group, sample), bytes) in metadata
        .row_groups
        .iter()
        .zip([1, 2])
        .zip(BYTES_PER_COLUMN)
    {
        for column in group.byte_ranges_iter() {
            let start = usize::try_from(column.start).unwrap();
            let end = usize::try_from(column.end).unwrap();
            let step = ((end - start) / bytes).max(1);
            for position in (start..end).step_by(step) {
                let mut bytes = intact.clone();
                bytes[position] ^= DAMAGE;
                fs::write(&path, bytes).unwrap();

                let result = verify(
                    &place.staging(),
                    &plan,
                    &output.description,
                    &written,
                );

                let Err(error) = result else {
                    let file = fs::File::open(&path).unwrap();
                    let found = ParquetReader::new(file)
                        .finish()
                        .unwrap();
                    assert!(
                        found.equals_missing(&expected),
                        "byte {position}"
                    );
                    continue;
                };
                noticed += 1;
                let message = portable(&error);
                let source = format!(
                    "tables/t.parquet: /data0/in/t{sample} of stream \"t\", at positions "
                );
                assert_eq!(
                    message.matches("\n- ").count(),
                    1,
                    "{message}"
                );
                assert!(message.contains(&source), "{message}");
            }
        }
    }

    assert!(noticed > BYTES_PER_COLUMN[1], "{noticed}");
}

#[test]
fn a_file_that_nobody_planned_prevents_verification() {
    let found = messages(&mixed(), |directory| {
        fs::write(directory.join("tables/notes.txt"), "").unwrap();
        fs::remove_file(directory.join("tables/u.parquet")).unwrap();
    });

    assert_eq!(
        found,
        [
            r#""tables/u.parquet" is missing"#,
            r#""tables/notes.txt" is not part of the collection"#,
        ]
    );
}

/// Publish the mixed collection after `change`, which must prevent it.
fn refused(change: impl FnOnce(&Path)) -> Vec<Mismatch> {
    let place = Place::new();
    let plan = mixed();
    let verified = place.written(&plan).verify().unwrap();
    change(&place.staging());

    let error = verified.publish().unwrap_err();

    assert!(!place.path().exists());
    assert!(place.staging().exists());
    let PublishError::Unconfirmed(cause) = error else {
        panic!("{error:?}");
    };
    mismatches(Err(cause))
}

#[test]
fn a_change_after_verification_prevents_publication() {
    // The HDF5 file and the record are also changed by the mark.
    for artifact in
        ["arrays.h5", "collection.json", "tables/t.parquet"]
    {
        let found = refused(|directory| {
            let path = directory.join(artifact);
            let bytes = fs::read(&path).unwrap();
            thread::sleep(CLOCK_STEP);
            fs::write(path, bytes).unwrap();
        });

        assert_eq!(
            found,
            [Mismatch::ChangedFile {
                path: artifact.into()
            }]
        );
    }
    let found = refused(|directory| {
        fs::write(directory.join("notes.txt"), "").unwrap();
    });
    assert_eq!(
        found,
        [Mismatch::UnplannedFile {
            path: "notes.txt".into()
        }]
    );
}

/// Change the files of a collection that already says it is complete, right
/// before they are stored safely.
fn refused_when_marked(change: impl FnOnce(&Path)) -> Vec<Mismatch> {
    refused_when(change, |_| {})
}

/// Change the files of a collection that already says it is complete, before
/// and after they are stored safely.
fn refused_when(
    before: impl FnOnce(&Path),
    after: impl FnOnce(&Path),
) -> Vec<Mismatch> {
    let place = Place::new();
    let plan = mixed();
    let marked = place
        .written(&plan)
        .verify()
        .unwrap()
        .mark()
        .unwrap();
    before(&place.staging());
    let stored = marked.store().unwrap();
    after(&place.staging());

    let error = stored.confirm().unwrap_err();

    assert!(!place.path().exists());
    mismatches(Err(error))
}

#[test]
fn a_change_after_the_mark_prevents_publication() {
    for artifact in
        ["arrays.h5", "collection.json", "tables/u.parquet"]
    {
        let change = |directory: &Path| {
            let path = directory.join(artifact);
            let bytes = fs::read(&path).unwrap();
            thread::sleep(CLOCK_STEP);
            fs::write(path, bytes).unwrap();
        };
        let expected = [Mismatch::ChangedFile {
            path: artifact.into(),
        }];

        assert_eq!(refused_when(change, |_| {}), expected);
        assert_eq!(refused_when(|_| {}, change), expected);
    }
}

/// Something that is no file can appear there at the last moment. It must
/// not be read, and is as wrong as another record.
#[test]
fn a_record_that_is_no_file_prevents_publication() {
    let found = refused_when(
        |_| {},
        |directory| {
            let path = directory.join("collection.json");
            fs::remove_file(&path).unwrap();
            fs::create_dir(path).unwrap();
        },
    );

    assert_eq!(
        found,
        [Mismatch::Values {
            artifact: Artifact::Record,
            object: "the collection".to_owned()
        }]
    );
}

#[test]
fn a_mark_that_did_not_arrive_prevents_publication() {
    let undone = refused_when_marked(|directory| {
        let path = directory.join("collection.json");
        let text = fs::read_to_string(&path)
            .unwrap()
            .replace(r#""complete""#, r#""writing""#);
        fs::write(path, text).unwrap();
        let file =
            File::open_rw(directory.join("arrays.h5")).unwrap();
        let state: VarLenUnicode = "writing".parse().unwrap();
        file.dataset("/meta/completion_state")
            .unwrap()
            .write_scalar(&state)
            .unwrap();
    });

    assert_eq!(
        undone,
        [
            Mismatch::Values {
                artifact: Artifact::Arrays,
                object: "/meta/completion_state".to_owned()
            },
            Mismatch::Values {
                artifact: Artifact::Record,
                object: "the collection".to_owned()
            },
        ]
    );
}
