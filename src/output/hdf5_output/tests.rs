use std::fmt::Debug;
use std::path::PathBuf;

use dass_domain::datatype::{DataType, DatatypePolicy};
use dass_domain::operation::CollectionOperation;
use dass_domain::plan::ValidatedPlan;
use dass_domain::planned_output::PlannedOutput;
use dass_domain::shape::Axis;
use dass_domain::tag::TagKind;
use dass_domain::tags::TagName;
use hdf5::filters::Filter;
use hdf5::types::FixedUnicode;
use ndarray::{ArrayD, Axis as ArrayAxis, concatenate, stack};
use tempfile::TempDir;

use super::*;
use crate::output::digest::ValuesDigest;
use crate::output::inventory::{compare, planned_inventory};
use crate::output::schedule::{Released, Schedule};
use crate::output::test_support::{
    DEFLATE, SMALL_CACHE, Synthetic, array_stream, compressed,
    dataset_stream, labelled, placements, with_companion,
};
use crate::payload::{LoadedPayload, widen};

/// A finished file with one array dataset, `/data/a`.
struct Written {
    _directory: TempDir,
    path: PathBuf,
}

impl Written {
    fn try_new(
        plan: &ValidatedPlan,
        sources: Vec<LoadedArray>,
        known: &[KnownDataset],
    ) -> Result<Self, WriteError> {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("arrays.h5");
        let mut file =
            ArrayFile::create(&path, plan.chunk_cache(), known)?;
        let mut schedule = Schedule::of(plan);
        for (placement, source) in placements(plan)
            .into_iter()
            .zip(sources)
        {
            let (released, turn) = schedule
                .release(placement, LoadedPayload::Array(source))?;
            let Released::Array(released) = released else {
                panic!("{released:?}");
            };
            file.write(&released, turn)?;
        }
        schedule.require_finished()?;
        file.close()?;
        Ok(Self {
            _directory: directory,
            path,
        })
    }

    /// Collect `sources` of one type into `/data/a`.
    fn collecting(
        operation: CollectionOperation,
        sources: Vec<LoadedArray>,
        compression: ArrayCompression,
    ) -> Result<Self, WriteError> {
        let plan = plan_for(operation, &sources, compression);
        Self::try_new(&plan, sources, &[])
    }

    fn dataset(&self) -> Dataset {
        File::open(&self.path)
            .unwrap()
            .dataset("/data/a")
            .unwrap()
    }

    fn values<T: H5Type>(&self) -> ArrayD<T> {
        self.dataset().read_dyn().unwrap()
    }

    /// Require these values, and a type that stores them unconverted.
    fn assert_holds<T: H5Type + PartialEq + Debug>(
        &self,
        expected: &ArrayD<T>,
    ) {
        let reader = self.dataset();
        let found = reader
            .as_reader()
            .no_convert()
            .read_dyn::<T>()
            .unwrap();
        assert_eq!(found, expected);
    }
}

fn plan_for(
    operation: CollectionOperation,
    sources: &[LoadedArray],
    compression: ArrayCompression,
) -> ValidatedPlan {
    let stream = compressed(
        dataset_stream("a", operation, DatatypePolicy::Exact),
        compression,
    );
    (1..)
        .zip(sources)
        .fold(Synthetic::new([stream]), |files, (sample, source)| {
            files.typed(
                "a",
                sample,
                source.shape().dimensions(),
                source.datatype(),
            )
        })
        .plan()
}

/// Numbers that are all different, counted from `start`.
fn counted(shape: &[usize], start: u32) -> ArrayD<f64> {
    let count = shape.iter().product();
    let values = (start..)
        .map(f64::from)
        .take(count)
        .collect();
    ArrayD::from_shape_vec(shape, values).unwrap()
}

fn list<T: Clone>(values: &[T]) -> ArrayD<T> {
    ArrayView1::from(values)
        .into_dyn()
        .to_owned()
}

#[test]
fn every_source_is_at_its_place_for_any_rank_and_operation() {
    let rows = CollectionOperation::CONCATENATE_ROWS;
    let columns =
        CollectionOperation::Concatenate { axis: Axis::new(1) };
    for (operation, first, second) in [
        (rows, vec![3], vec![6]),
        (rows, vec![3, 3], vec![2, 3]),
        (rows, vec![0, 3], vec![2, 3]),
        (rows, vec![3, 2, 5], vec![1, 2, 5]),
        (rows, vec![2, 2, 3, 2], vec![3, 2, 3, 2]),
        (columns, vec![5, 1], vec![5, 6]),
        (columns, vec![2, 3, 3], vec![2, 1, 3]),
        (CollectionOperation::Stack, vec![], vec![]),
        (CollectionOperation::Stack, vec![5], vec![5]),
        (CollectionOperation::Stack, vec![2, 3], vec![2, 3]),
        (CollectionOperation::Stack, vec![2, 3, 2], vec![2, 3, 2]),
        // The most dimensions that a plan can have.
        (CollectionOperation::Stack, vec![1; 30], vec![1; 30]),
    ] {
        let sources = [counted(&first, 1), counted(&second, 1000)];
        let views = [sources[0].view(), sources[1].view()];
        let expected = match operation {
            CollectionOperation::Stack => stack(ArrayAxis(0), &views),
            CollectionOperation::Concatenate { axis } => {
                concatenate(ArrayAxis(axis.index()), &views)
            }
        }
        .unwrap();

        for compression in [ArrayCompression::None, DEFLATE] {
            let written = Written::collecting(
                operation,
                sources
                    .iter()
                    .map(|source| {
                        LoadedArray::F64(source.clone().into())
                    })
                    .collect(),
                compression,
            )
            .unwrap();

            assert_eq!(
                written.values::<f64>(),
                expected,
                "{operation:?} {first:?} {compression:?}"
            );
        }
    }
}

#[test]
fn nothing_but_empty_sources_makes_an_empty_dataset() {
    let empty = || LoadedArray::F64(counted(&[0, 3], 0).into());

    for compression in [ArrayCompression::None, DEFLATE] {
        let written = Written::collecting(
            CollectionOperation::CONCATENATE_ROWS,
            vec![empty(), empty()],
            compression,
        )
        .unwrap();

        assert_eq!(written.dataset().shape(), [0, 3]);
        assert_eq!(written.dataset().chunk(), None);
    }
}

#[test]
fn every_type_keeps_its_extreme_values() {
    macro_rules! check {
        ($($variant:ident: $values:expr),+ $(,)?) => {$(
            for compression in [ArrayCompression::None, DEFLATE] {
                let source = list(&$values);
                let sources = [&source, &source].map(|source| {
                    LoadedArray::$variant(source.clone().into())
                });
                let written = Written::collecting(
                    CollectionOperation::CONCATENATE_ROWS,
                    sources.to_vec(),
                    compression,
                )
                .unwrap();
                let views = [source.view(), source.view()];

                written.assert_holds(
                    &concatenate(ArrayAxis(0), &views).unwrap(),
                );
            }
        )+};
    }
    check!(
        Bool: [true, false, true],
        I8: [i8::MIN, 0, i8::MAX],
        I16: [i16::MIN, 0, i16::MAX],
        I32: [i32::MIN, 0, i32::MAX],
        I64: [i64::MIN, 0, i64::MAX],
        U8: [0, 1, u8::MAX],
        U16: [0, 1, u16::MAX],
        U32: [0, 1, u32::MAX],
        U64: [0, 1, u64::MAX],
        F32: [f32::MIN, f32::MIN_POSITIVE, f32::INFINITY],
        F64: [f64::MIN, f64::MIN_POSITIVE, f64::INFINITY],
    );
}

#[test]
fn texts_are_stored_in_full() {
    let texts =
        ["\u{3b1}\u{3b2}", "", "longer than a chunk of texts"]
            .map(str::to_owned);

    for compression in [ArrayCompression::None, DEFLATE] {
        let source = LoadedArray::String(list(&texts).into());
        let written = Written::collecting(
            CollectionOperation::CONCATENATE_ROWS,
            vec![source.clone(), source],
            compression,
        )
        .unwrap();

        let found: Vec<_> = written
            .values::<VarLenUnicode>()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(found, [texts.clone(), texts.clone()].concat());
    }
}

#[test]
fn a_text_with_a_null_character_is_refused() {
    let texts = ["fine", "a\0b"].map(str::to_owned);
    let plan = plan_for(
        CollectionOperation::Stack,
        &[LoadedArray::F64(counted(&[1], 0).into())],
        ArrayCompression::None,
    );
    let known = KnownDataset {
        path: "/meta/x".to_owned(),
        shape: Shape::new(Vec::new()),
        cells: Cells::text([texts[1].clone()]),
    };

    let in_source = Written::collecting(
        CollectionOperation::Stack,
        vec![LoadedArray::String(list(&texts).into())],
        ArrayCompression::None,
    );
    let in_description =
        Written::try_new(&plan, Vec::new(), &[known]);

    for (result, expected_object, expected_index) in
        [(in_source, "/data/a", 1), (in_description, "/meta/x", 0)]
    {
        let error = result.err().unwrap();
        assert!(
            matches!(
                &error,
                WriteError::NullCharacter { object, index }
                    if object == expected_object
                        && *index == expected_index
            ),
            "{error:?}"
        );
    }
}

#[test]
fn chunks_are_compressed_when_asked_for() {
    let filters = |compression| {
        Written::collecting(
            CollectionOperation::CONCATENATE_ROWS,
            vec![LoadedArray::F64(counted(&[9], 0).into())],
            compression,
        )
        .unwrap()
        .dataset()
        .filters()
    };

    assert_eq!(filters(ArrayCompression::None), []);
    assert_eq!(filters(DEFLATE), [Filter::Deflate(1)]);
}

#[test]
fn a_file_with_another_compression_is_not_as_planned() {
    let source = LoadedArray::F64(counted(&[2], 0).into());
    let planned = plan_for(
        CollectionOperation::CONCATENATE_ROWS,
        std::slice::from_ref(&source),
        DEFLATE,
    );
    let written = Written::collecting(
        CollectionOperation::CONCATENATE_ROWS,
        vec![source],
        ArrayCompression::None,
    )
    .unwrap();

    let observed = WrittenArrays::open(&written.path, SMALL_CACHE)
        .unwrap()
        .inventory()
        .unwrap();

    let messages: Vec<_> =
        compare(&planned_inventory(&planned, []), &observed)
            .iter()
            .map(ToString::to_string)
            .collect();
    assert_eq!(
        messages,
        [
            "arrays.h5: dataset /data/a is float64 [2] in chunks of [2], but float64 [2] in chunks of [2] through [Deflate(1)] is planned"
        ]
    );
}

#[test]
fn only_compressed_datasets_use_the_chunk_cache_of_the_plan() {
    let sources = [LoadedArray::F64(counted(&[2], 0).into())];
    for (compression, expected) in
        [(ArrayCompression::None, 0), (DEFLATE, SMALL_CACHE.get())]
    {
        let plan = plan_for(
            CollectionOperation::CONCATENATE_ROWS,
            &sources,
            compression,
        );
        let PlannedOutput::Array(array) = plan.planned()[0].output()
        else {
            panic!("{plan:?}");
        };
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("arrays.h5");
        let file = ArrayFile::create(&path, plan.chunk_cache(), &[])
            .unwrap();

        let dataset = file
            .dataset("/data/a", &DatasetFacts::of_array(array))
            .unwrap();

        let cache = dataset
            .dapl()
            .unwrap()
            .get_chunk_cache()
            .unwrap();
        assert_eq!(widen(cache.nbytes), expected);
    }
}

/// The first source ends shortly before a chunk of companions does.
#[test]
fn companions_are_correct_across_a_chunk_edge() {
    let before: usize = 65_530;
    let lengths = [before, 10];
    let plan = lengths
        .iter()
        .zip([7, 8])
        .fold(
            Synthetic::new([with_companion(array_stream("a"))]),
            |files, (length, sample)| {
                files.typed(
                    "a",
                    sample,
                    &[widen(*length)],
                    DataType::U8,
                )
            },
        )
        .plan();
    let sources = lengths.map(|length| {
        LoadedArray::U8(ArrayD::zeros(vec![length]).into())
    });

    let written =
        Written::try_new(&plan, sources.to_vec(), &[]).unwrap();

    let companion = File::open(&written.path)
        .unwrap()
        .dataset("/index/materialized_tags/a/sample")
        .unwrap();
    assert_eq!(companion.chunk(), Some(vec![65_536]));
    let expected = [vec![7_u64; before], vec![8; 10]].concat();
    assert_eq!(companion.read_raw::<u64>().unwrap(), expected);
}

/// All lengths at which the type in memory changes, and their neighbors.
#[test]
fn text_companions_have_the_length_of_the_longest_one() {
    let lengths = [1, 32, 33, 64, 65, 96, 97, 128, 129, 160]
        .into_iter()
        .chain([161, 192, 193, 224, 225, 255, 256]);
    for (length, compression) in
        lengths.zip([ArrayCompression::None, DEFLATE].repeat(9))
    {
        // The last character of the longest text must not get lost.
        let longest = format!("{}z", "x".repeat(length - 1));
        let (values, stored) =
            written_labels([&longest, "y"], compression);

        assert_eq!(stored, TypeDescriptor::FixedUnicode(length));
        assert_eq!(values, [longest.as_str(), &longest, "y"]);
    }
}

#[test]
fn texts_beside_an_array_are_utf_8_and_can_be_long() {
    let greek = "\u{3b1}\u{3b2}";
    let long = "x".repeat(257);

    let (values, stored) =
        written_labels([greek, "y"], ArrayCompression::None);
    assert_eq!(stored, TypeDescriptor::FixedUnicode(4));
    assert_eq!(values, [greek, greek, "y"]);

    // Nothing at the end of a text is taken for filling.
    let (values, _) =
        written_labels(["y \t\n", " "], ArrayCompression::None);
    assert_eq!(values, ["y \t\n", "y \t\n", " "]);

    let (values, stored) = written_labels([&long, "y"], DEFLATE);
    assert_eq!(stored, TypeDescriptor::VarLenUnicode);
    assert_eq!(values, [long.as_str(), &long, "y"]);

    let spaced = format!("{long} ");
    let (values, _) = written_labels([&spaced, "y"], DEFLATE);
    assert_eq!(values, [spaced.as_str(), &spaced, "y"]);
}

/// Write two sources of two rows and one row with these labels. Return the
/// labels of all rows, and the type that stores them.
///
/// The labels are compared with the plan as well, as verification does it.
fn written_labels(
    labels: [&str; 2],
    compression: ArrayCompression,
) -> (Vec<String>, TypeDescriptor) {
    let stream = compressed(array_stream("a"), compression);
    let plan = Synthetic::new([with_companion(labelled(stream))])
        .label(labels[0])
        .array("a", 1, &[2])
        .label(labels[1])
        .array("a", 2, &[1])
        .plan();
    let sources = [2, 1]
        .map(|length| LoadedArray::F64(counted(&[length], 0).into()));
    let written =
        Written::try_new(&plan, sources.to_vec(), &[]).unwrap();
    let path = "/index/materialized_tags/a/label";

    let companion = plan.planned()[0]
        .companion_tags()
        .unwrap();
    let tag = TagName::try_new("label").unwrap();
    let stored =
        StoredType::of_companion(&companion, &tag, TagKind::String);
    let runs = labels.map(str::to_owned);
    let expected = Cells::text([
        runs[0].clone(),
        runs[0].clone(),
        runs[1].clone(),
    ]);
    let everything = 0..3;
    let digest = WrittenArrays::open(&written.path, SMALL_CACHE)
        .unwrap()
        .dataset(path)
        .unwrap()
        .digest(stored, &[vec![everything]])
        .unwrap();
    assert_eq!(digest, ValuesDigest::of_cells(&expected));

    let dataset = File::open(&written.path)
        .unwrap()
        .dataset(path)
        .unwrap();
    let found = dataset
        .dtype()
        .unwrap()
        .to_descriptor()
        .unwrap();
    assert_eq!(found, stored.descriptor());
    let values = if found == TypeDescriptor::VarLenUnicode {
        texts_of::<VarLenUnicode>(&dataset)
    } else {
        texts_of::<FixedUnicode<256>>(&dataset)
    };
    (values, found)
}

fn texts_of<T: H5Type + ToString>(dataset: &Dataset) -> Vec<String> {
    dataset
        .read_raw::<T>()
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// They need a chunk cache, which the plan counts for their stream only.
#[test]
fn companions_are_written_with_the_first_source_of_their_stream() {
    let plan = Synthetic::new([
        with_companion(array_stream("a")),
        with_companion(compressed(array_stream("b"), DEFLATE)),
    ])
    .array("a", 1, &[1])
    .array("b", 1, &[1])
    .plan();
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("arrays.h5");
    let mut file =
        ArrayFile::create(&path, plan.chunk_cache(), &[]).unwrap();
    let mut schedule = Schedule::of(&plan);
    let mut found = Vec::new();

    for placement in placements(&plan) {
        found.push(["a", "b"].map(|stream| {
            file.file.link_exists(&format!(
                "/index/materialized_tags/{stream}/sample"
            ))
        }));
        let source = LoadedArray::F64(counted(&[1], 0).into());
        let (Released::Array(released), turn) = schedule
            .release(placement, LoadedPayload::Array(source))
            .unwrap()
        else {
            panic!("{placement:?}");
        };
        file.write(&released, turn).unwrap();
        // Each stream has one source, so nothing of it stays open.
        assert!(file.current.is_none());
    }

    assert_eq!(found, [[false, false], [true, false]]);
    file.close().unwrap();
}

#[test]
fn a_finished_file_is_read_back_as_planned() {
    let plan = Synthetic::new([
        compressed(with_companion(array_stream("a")), DEFLATE),
        array_stream("b"),
    ])
    .array("a", 1, &[3, 2])
    .array("b", 1, &[3])
    .plan();
    let dataset =
        |name: &str, length: Option<u64>, cells| KnownDataset {
            path: format!("/meta/x/{name}"),
            shape: Shape::new(length.into_iter().collect()),
            cells,
        };
    let known = [
        dataset("number", None, Cells::unsigned([u64::MAX])),
        dataset("signed", Some(2), Cells::signed([-1, 1])),
        dataset(
            "text",
            Some(2),
            Cells::text(["\u{3b1}".to_owned(), String::new()]),
        ),
    ];
    let written = Written::try_new(
        &plan,
        vec![
            LoadedArray::F64(counted(&[3, 2], 0).into()),
            LoadedArray::F64(counted(&[3], 0).into()),
        ],
        &known,
    )
    .unwrap();

    let file =
        WrittenArrays::open(&written.path, SMALL_CACHE).unwrap();

    assert_eq!(
        file.inventory().unwrap(),
        planned_inventory(&plan, &known)
    );
    for dataset in &known {
        assert!(file.holds(dataset).unwrap(), "{}", dataset.path);
    }
    let link = companion_link(&plan.planned()[0]).unwrap();
    assert!(file.holds_link(&link).unwrap());
    let other_axis = CompanionLink { axis: 1, ..link };
    assert!(!file.holds_link(&other_axis).unwrap());
}

#[test]
fn values_can_be_replaced_afterwards() {
    let plan = Synthetic::new([array_stream("a")])
        .array("a", 1, &[1])
        .plan();
    let state = |text: &str| KnownDataset {
        path: "/meta/state".to_owned(),
        shape: Shape::new(Vec::new()),
        cells: Cells::text([text.to_owned()]),
    };
    let written = Written::try_new(
        &plan,
        vec![LoadedArray::F64(counted(&[1], 0).into())],
        &[state("old")],
    )
    .unwrap();

    replace(&written.path, &[state("newer")]).unwrap();

    let file =
        WrittenArrays::open(&written.path, SMALL_CACHE).unwrap();
    assert!(file.holds(&state("newer")).unwrap());
    assert!(!file.holds(&state("old")).unwrap());
}
