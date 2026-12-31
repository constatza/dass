use std::fs;
use std::path::PathBuf;

use dass_domain::datatype::DataType;
use dass_domain::shape::Shape;
use hdf5::datatype::{
    ByteOrder, FloatLayout, Normalization, StringPadding,
};
use hdf5::types::{
    CompoundField, CompoundType, EnumMember, EnumType, FixedAscii,
    FixedUnicode, FloatSize, IntSize, Reference, TypeDescriptor,
    VarLenAscii, VarLenUnicode,
};
use hdf5::{Datatype, Extents, Group};
use tempfile::TempDir;

use super::super::damaged;
use super::*;

/// The messages that describe element types in a file, as far as they are
/// changed here: class and version, order of the bytes and place of the
/// sign, size, and the layout of the bits.
const LITTLE_ENDIAN_F64: [u8; 8] = [0x11, 0x20, 0x3f, 0, 8, 0, 0, 0];
const BIG_ENDIAN_F64: [u8; 8] = [0x11, 0x21, 0x3f, 0, 8, 0, 0, 0];
const F32: [u8; 20] = [
    0x11, 0x20, 0x1f, 0, 4, 0, 0, 0, 0, 0, 32, 0, 23, 8, 0, 23, 127,
    0, 0, 0,
];
const HALF_FLOAT: [u8; 20] = [
    0x11, 0x20, 0x0f, 0, 2, 0, 0, 0, 0, 0, 16, 0, 10, 5, 0, 10, 15,
    0, 0, 0,
];

/// An HDF5 file in a directory of its own.
struct Fixture {
    directory: TempDir,
    file: PathBuf,
}

impl Fixture {
    /// Create a file whose bytes can be changed.
    fn new(write: impl FnOnce(&Group) -> hdf5::Result<()>) -> Self {
        let directory = TempDir::new().unwrap();
        let file = directory.path().join("data.h5");
        damaged::hdf5(&file, write);
        Self { directory, file }
    }

    /// Replace the only occurrence of some bytes in the file.
    fn patched(self, old: &[u8], new: &[u8]) -> Self {
        damaged::patch(&self.file, old, new);
        self
    }

    /// Load `/x`, and require that the inspection agrees.
    fn load(&self) -> Result<LoadedArray, AdapterError> {
        let loaded = read(&self.file, &path("/x"), None)?;
        let contents = inspect(&self.file, &path("/x"), None)?;
        assert_eq!(contents.payload, loaded.payload.describe());
        assert_eq!(contents.loading_size, loaded.loading_size);
        let LoadedPayload::Array(array) = loaded.payload else {
            panic!("{:?}", loaded.payload);
        };
        Ok(array)
    }

    fn error(&self, dataset: &str) -> Hdf5Error {
        hdf5_error(
            inspect(&self.file, &path(dataset), None).unwrap_err(),
        )
    }
}

fn hdf5_error(error: AdapterError) -> Hdf5Error {
    let AdapterError::Hdf5(error) = error else {
        panic!("{error}");
    };
    error
}

fn path(path: &str) -> SourceDatasetPath {
    SourceDatasetPath::try_new(path).unwrap()
}

fn array<T>(dimensions: &[usize], values: Vec<T>) -> ArrayD<T> {
    ArrayD::from_shape_vec(IxDyn(dimensions), values).unwrap()
}

/// A file with the array `/x`.
fn holding<T: H5Type>(values: &ArrayD<T>) -> Fixture {
    Fixture::new(|file| {
        file.new_dataset_builder()
            .with_data(values)
            .create("x")
            .map(drop)
    })
}

/// A file whose dataset `/x` of this type was created but never written.
fn declaring(descriptor: &TypeDescriptor) -> Fixture {
    Fixture::new(|file| {
        file.new_dataset_builder()
            .empty_as(descriptor)
            .shape([1])
            .create("x")
            .map(drop)
    })
}

#[test]
fn every_type_is_loaded_with_its_extreme_values() {
    macro_rules! check {
        ($($variant:ident: $values:expr),+ $(,)?) => {$(
            let expected = array(&[2, 1], $values.to_vec());
            assert_eq!(
                holding(&expected).load().unwrap(),
                LoadedArray::$variant(expected.into())
            );
        )+};
    }
    check!(
        Bool: [true, false],
        I8: [i8::MIN, i8::MAX],
        I16: [i16::MIN, i16::MAX],
        I32: [i32::MIN, i32::MAX],
        I64: [i64::MIN, i64::MAX],
        U8: [0, u8::MAX],
        U16: [0, u16::MAX],
        U32: [0, u32::MAX],
        U64: [0, u64::MAX],
        F32: [f32::MIN, f32::INFINITY],
        F64: [f64::MIN_POSITIVE, f64::MAX],
    );
}

#[test]
fn all_kinds_of_text_are_loaded() {
    let expected = |texts: [&str; 2]| {
        LoadedArray::String(
            array(&[2], texts.map(str::to_owned).to_vec()).into(),
        )
    };
    let words = ["ab", ""];
    let greek = ["\u{3b1}\u{3b2}", "long enough to be no short text"];

    assert_eq!(
        holding(
            &array(
                &[2],
                words
                    .map(|text| FixedAscii::<4>::from_ascii(text)
                        .unwrap())
                    .to_vec()
            )
        )
        .load()
        .unwrap(),
        expected(words)
    );
    assert_eq!(
        holding(&array(
            &[2],
            words
                .map(|text| VarLenAscii::from_ascii(text).unwrap())
                .to_vec()
        ))
        .load()
        .unwrap(),
        expected(words)
    );
    assert_eq!(
        holding(&array(
            &[2],
            greek
                .map(|text| text
                    .parse::<FixedUnicode<40>>()
                    .unwrap())
                .to_vec()
        ))
        .load()
        .unwrap(),
        expected(greek)
    );
    assert_eq!(
        holding(&array(
            &[2],
            greek
                .map(|text| text.parse::<VarLenUnicode>().unwrap())
                .to_vec()
        ))
        .load()
        .unwrap(),
        expected(greek)
    );
}

#[test]
fn scalars_and_empty_arrays_keep_their_shape() {
    for (dimensions, values) in
        [(vec![], vec![1.5]), (vec![3, 0, 2], vec![])]
    {
        let expected = array(&dimensions, values);
        let fixture = Fixture::new(|file| {
            let dataset = file
                .new_dataset::<f64>()
                .shape(dimensions.clone())
                .create("x")?;
            if dimensions.is_empty() {
                dataset.write_scalar(&1.5)?;
            }
            Ok(())
        });

        assert_eq!(
            fixture.load().unwrap(),
            LoadedArray::F64(expected.into())
        );
    }
}

#[test]
fn big_endian_numbers_are_converted() {
    let stored = f64::from_bits(1.5_f64.to_bits().swap_bytes());

    let fixture = holding(&array(&[1], vec![stored]))
        .patched(&LITTLE_ENDIAN_F64, &BIG_ENDIAN_F64);

    assert_eq!(
        fixture.load().unwrap(),
        LoadedArray::F64(array(&[1], vec![1.5]).into())
    );
}

#[test]
fn compressed_chunks_are_loaded_and_counted() {
    let values = array(&[100], (0..100_i64).collect());
    let fixture = Fixture::new(|file| {
        file.new_dataset_builder()
            .with_data(&values)
            .chunk([50])
            .shuffle()
            .deflate(4)
            .create("x")
            .map(drop)
    });

    let loaded = read(&fixture.file, &path("/x"), None).unwrap();

    assert!(loaded.loading_size.get() > 2 * 800 + 2 * 400);
    assert_eq!(
        fixture.load().unwrap(),
        LoadedArray::I64(values.into())
    );
}

#[test]
fn a_filter_that_is_not_available_is_named() {
    let fixture = Fixture::new(|file| {
        file.new_dataset_builder()
            .with_data(&array(&[4], vec![1_i64; 4]))
            .chunk([4])
            .deflate(4)
            .create("x")
            .map(drop)
    })
    // The number of the filter, the length of its name, flags, the number
    // of its parameters and its name.
    .patched(
        b"\x01\0\x08\0\x01\0\x01\0deflate\0",
        b"\x0f\x7d\x08\0\x01\0\x01\0",
    );

    let error = fixture.error("/x");

    assert!(
        matches!(&error, Hdf5Error::FilterUnavailable { filter, .. }
            if filter.contains("32015")),
        "{error}"
    );
}

#[test]
fn unsupported_types_are_refused_by_name() {
    let number = || Box::new(TypeDescriptor::Float(FloatSize::U8));
    for (descriptor, name) in [
        (
            TypeDescriptor::Enum(EnumType {
                size: IntSize::U1,
                signed: true,
                members: vec![EnumMember {
                    name: "RED".to_owned(),
                    value: 0,
                }],
            }),
            "enumeration",
        ),
        (
            TypeDescriptor::Compound(CompoundType {
                fields: vec![CompoundField::new(
                    "a",
                    *number(),
                    0,
                    0,
                )],
                size: 8,
            }),
            "compound type",
        ),
        (
            TypeDescriptor::FixedArray(number(), 3),
            "arrays of 3 values",
        ),
        (
            TypeDescriptor::VarLenArray(number()),
            "arrays of variable length",
        ),
        (TypeDescriptor::Reference(Reference::Object), "references"),
        (
            TypeDescriptor::FixedAscii(257),
            "texts of 257 bytes, longer than 256",
        ),
    ] {
        assert_eq!(
            declaring(&descriptor).error("/x"),
            Hdf5Error::UnsupportedType {
                dataset: path("/x"),
                observed: name.to_owned(),
            }
        );
    }
}

#[test]
fn half_floats_are_refused() {
    let error = declaring(&TypeDescriptor::Float(FloatSize::U4))
        .patched(&F32, &HALF_FLOAT)
        .error("/x");

    assert!(
        matches!(&error, Hdf5Error::UnsupportedType { observed, .. }
            if observed.starts_with("type of 2 bytes")),
        "{error}"
    );
}

/// The library would convert the numbers, and those that do not fit would
/// become infinite.
#[test]
fn floats_that_do_not_follow_the_standard_are_refused() {
    let standard = |order| {
        Datatype::from_type::<f32>()?
            .with_byte_order(order)?
            .float_layout()
    };
    let little = standard(ByteOrder::LittleEndian).unwrap();
    let wide: FloatLayout = little
        .to_builder()
        .exponent_position(20)
        .exponent_size(11)
        .mantissa_size(20)
        .exponent_bias(1023)
        .build()
        .unwrap();
    let biased = little
        .to_builder()
        .exponent_bias(100)
        .build()
        .unwrap();
    let explicit = little
        .to_builder()
        .normalization(Normalization::None)
        .build()
        .unwrap();
    let load = |layout: &FloatLayout| {
        let stored = Datatype::from_float_layout(layout).unwrap();
        let values = array(&[1], vec![1.5_f64]);
        Fixture::new(|file| {
            file.new_dataset_builder()
                .with_data_as(&values, stored)
                .create("x")
                .map(drop)
        })
        .load()
    };

    for layout in [little, standard(ByteOrder::BigEndian).unwrap()] {
        assert_eq!(
            load(&layout).unwrap(),
            LoadedArray::F32(array(&[1], vec![1.5]).into())
        );
    }
    for layout in [wide, biased, explicit] {
        let error = hdf5_error(load(&layout).unwrap_err());
        assert!(
            matches!(
                &error,
                Hdf5Error::UnsupportedType { observed, .. }
                    if observed.contains("IEEE 754")
            ),
            "{layout:?}: {error}"
        );
    }
}

#[test]
fn a_dataset_must_exist() {
    let fixture = Fixture::new(|file| {
        file.create_group("group").map(drop)?;
        file.link_soft("/nowhere", "dangling")
    });

    for (dataset, missing) in [
        ("/x", "/x"),
        ("/group/x", "/group/x"),
        ("/other/group/x", "/other"),
    ] {
        assert_eq!(
            fixture.error(dataset),
            Hdf5Error::Missing {
                dataset: path(dataset),
                missing: missing.to_owned(),
            }
        );
    }
    assert_eq!(
        fixture.error("/group"),
        Hdf5Error::NotADataset {
            dataset: path("/group"),
            observed: "group",
        }
    );
    assert!(matches!(
        fixture.error("/dangling"),
        Hdf5Error::Library { .. }
    ));
}

/// The library would return zeros, which nobody wrote.
#[test]
fn a_dataset_that_was_never_written_is_refused() {
    let chunked = Fixture::new(|file| {
        file.new_dataset::<f64>()
            .shape([4])
            .chunk([2])
            .create("x")
            .map(drop)
    });

    for fixture in
        [declaring(&TypeDescriptor::Float(FloatSize::U8)), chunked]
    {
        assert_eq!(
            fixture.error("/x"),
            Hdf5Error::NeverWritten {
                dataset: path("/x")
            }
        );
    }
}

/// The chunks that are not there would read as zeros.
#[test]
fn a_dataset_with_missing_chunks_is_refused() {
    let writing = |rows| {
        Fixture::new(|file| {
            file.new_dataset::<f64>()
                .shape([3, 5])
                .chunk([2, 2])
                .create("x")?
                .write_slice(
                    &array(&[rows, 5], vec![1.5; rows * 5]),
                    (0..rows, ..),
                )
        })
    };

    assert_eq!(
        writing(2).error("/x"),
        Hdf5Error::PartlyWritten {
            dataset: path("/x"),
            allocated: 3,
            expected: 6,
        }
    );
    // The chunks at the end are only partly inside the dataset.
    writing(3).load().unwrap();
}

/// The library calls such an array empty, but it multiplies the other
/// dimensions all the same.
#[test]
fn dimensions_that_cannot_be_counted_are_refused() {
    let small = [54321_u64, 12345, 0];
    let huge = [1_u64 << 32, 1 << 32, 0];
    // The file has the largest dimensions after the current ones.
    let bytes = |dimensions: [u64; 3]| {
        dimensions
            .map(u64::to_le_bytes)
            .concat()
            .repeat(2)
    };
    let fixture = Fixture::new(|file| {
        file.new_dataset::<f64>()
            .shape(
                small.map(|length| usize::try_from(length).unwrap()),
            )
            .create("x")
            .map(drop)
    })
    .patched(&bytes(small), &bytes(huge));

    let error =
        inspect(&fixture.file, &path("/x"), None).unwrap_err();

    assert!(
        matches!(error, AdapterError::Dimensions { .. }),
        "{error}"
    );
}

#[test]
fn a_null_dataspace_is_refused() {
    let fixture = Fixture::new(|file| {
        file.new_dataset::<f64>()
            .shape(Extents::Null)
            .create("x")
            .map(drop)
    });

    assert_eq!(
        fixture.error("/x"),
        Hdf5Error::NullDataspace {
            dataset: path("/x")
        }
    );
}

/// The fingerprint covers one file only.
#[test]
fn values_outside_the_file_are_refused() {
    let elsewhere = |place| Hdf5Error::StoredElsewhere {
        dataset: path("/x"),
        place,
    };
    let external = Fixture::new(|file| {
        file.new_dataset::<f64>()
            .shape([2])
            .external("values.bin", 0, 16)
            .create("x")
            .map(drop)
    });
    let virtual_dataset = Fixture::new(|file| {
        file.new_dataset::<f64>()
            .shape([2])
            .virtual_map("other.h5", "y", [2], .., [2], ..)
            .create("x")
            .map(drop)
    });
    let linked = holding(&array(&[1], vec![1.5]));
    let link = linked.directory.path().join("link.h5");
    File::create(&link)
        .and_then(|file| file.link_external("data.h5", "/x", "x"))
        .unwrap();

    assert_eq!(
        external.error("/x"),
        elsewhere(ForeignStorage::ExternalFiles)
    );
    assert_eq!(
        virtual_dataset.error("/x"),
        elsewhere(ForeignStorage::VirtualDataset)
    );
    assert_eq!(
        hdf5_error(inspect(&link, &path("/x"), None).unwrap_err()),
        elsewhere(ForeignStorage::ExternalLink)
    );
}

#[test]
fn a_number_that_is_no_boolean_is_found() {
    let stored = [1, 0, 1, 1, 0, 0, 1, 0, 1, 1, 1, 0, 1];
    let mut changed = stored;
    changed[3] = 2;
    let fixture = holding(&array(
        &[13],
        stored.map(|value| value == 1).to_vec(),
    ))
    .patched(&stored, &changed);

    let error = read(&fixture.file, &path("/x"), None).unwrap_err();

    assert_eq!(
        hdf5_error(error),
        Hdf5Error::InvalidBoolean {
            dataset: path("/x"),
            index: 3,
            observed: 2,
        }
    );
}

#[test]
fn text_that_is_not_utf8_is_found() {
    let variable: VarLenUnicode = "some words".parse().unwrap();
    let variable = holding(&array(&[1], vec![variable]));
    let fixed = FixedAscii::<10>::from_ascii("some words").unwrap();
    let fixed = holding(&array(&[1], vec![fixed]));

    for fixture in [variable, fixed] {
        let fixture = fixture.patched(b"some words", b"some\xffword");
        let error =
            read(&fixture.file, &path("/x"), None).unwrap_err();

        assert_eq!(
            hdf5_error(error),
            Hdf5Error::NotUtf8 {
                dataset: path("/x"),
                index: 0,
            }
        );
    }
}

/// A file whose texts `/x` of five bytes are padded in this way.
fn padded(padding: StringPadding, texts: [&str; 2]) -> Fixture {
    let values = texts
        .map(|text| FixedAscii::<5>::from_ascii(text).unwrap())
        .to_vec();
    let stored = Datatype::from_type::<FixedAscii<5>>()
        .and_then(|datatype| datatype.with_string_padding(padding))
        .unwrap();
    Fixture::new(|file| {
        file.new_dataset_builder()
            .with_data_as(&array(&[2], values), stored)
            .create("x")
            .map(drop)
    })
}

/// The library would drop what follows the null character.
#[test]
fn a_null_character_inside_a_text_is_refused() {
    let fixture = padded(StringPadding::NullPadded, ["ab", "a\0b"]);

    let error = read(&fixture.file, &path("/x"), None).unwrap_err();

    assert_eq!(
        hdf5_error(error),
        Hdf5Error::NullCharacter {
            dataset: path("/x"),
            index: 1,
        }
    );
}

#[test]
fn every_padding_is_left_out() {
    let expected = |texts: [&str; 2]| {
        LoadedArray::String(
            array(&[2], texts.map(str::to_owned).to_vec()).into(),
        )
    };
    for padding in [
        StringPadding::NullPadded,
        StringPadding::NullTerminated,
        StringPadding::SpacePadded,
    ] {
        assert_eq!(
            padded(padding, ["ab", ""])
                .load()
                .unwrap(),
            expected(["ab", ""]),
            "{padding:?}"
        );
    }
    // What follows the end of a terminated text has no meaning.
    let terminated =
        padded(StringPadding::NullTerminated, ["aXbc", "d"])
            .patched(b"aXbc", b"a\0bc");
    assert_eq!(terminated.load().unwrap(), expected(["a", "d"]));
}

/// An element that was never written has no text, not even an empty one.
#[test]
fn a_missing_text_is_refused() {
    let word: VarLenUnicode = "".parse().unwrap();
    let fixture = Fixture::new(|file| {
        file.new_dataset::<VarLenUnicode>()
            .shape([2])
            .chunk([2])
            .create("x")?
            .write_slice(&array(&[1], vec![word]), 0..1)
    });

    assert_eq!(
        fixture.error("/x"),
        Hdf5Error::MissingText {
            dataset: path("/x"),
            index: 1,
        }
    );
}

#[test]
fn texts_in_many_dimensions_keep_their_order() {
    let words: Vec<_> = (0..3 * 40 * 7)
        .map(|index| "x".repeat(index % 50) + &index.to_string())
        .collect();
    let stored = words
        .iter()
        .map(|word| word.parse::<VarLenUnicode>().unwrap())
        .collect();

    let loaded = holding(&array(&[3, 40, 7], stored)).load();

    assert_eq!(
        loaded.unwrap(),
        LoadedArray::String(array(&[3, 40, 7], words).into())
    );
}

/// The invalid text at the end shows whether all of them were read.
#[test]
fn reading_texts_ends_where_the_limit_is_reached() {
    let mut words = vec!["x".repeat(1000); 100];
    words.push("the end".to_owned());
    let words = words
        .iter()
        .map(|word| word.parse::<VarLenUnicode>().unwrap())
        .collect();
    let fixture =
        holding(&array(&[101], words)).patched(b"the end", b"\xff");
    let limit = Some(ByteCount::new(250_000));

    assert!(matches!(
        fixture.error("/x"),
        Hdf5Error::NotUtf8 { index: 100, .. }
    ));
    for result in [
        inspect(&fixture.file, &path("/x"), limit).map(drop),
        read(&fixture.file, &path("/x"), limit).map(drop),
    ] {
        let error = result.unwrap_err();
        assert!(
            matches!(error, AdapterError::TooMuchMemory { .. }),
            "{error}"
        );
    }
}

#[test]
fn a_file_that_is_not_hdf5_is_refused() {
    let directory = TempDir::new().unwrap();
    let file = directory.path().join("data.h5");
    for content in ["", "a,b\n1,2\n"] {
        fs::write(&file, content).unwrap();

        let error = inspect(&file, &path("/x"), None).unwrap_err();

        assert!(matches!(
            hdf5_error(error),
            Hdf5Error::NotOpened { .. }
        ));
    }
}

#[test]
fn a_large_dataset_is_refused_before_it_is_read() {
    let word: VarLenUnicode = "a".parse().unwrap();
    for fixture in [
        holding(&array(&[1000], vec![1.5; 1000])),
        holding(&array(&[1000], vec![word; 1000])),
    ] {
        let limit = Some(ByteCount::new(1000));

        for result in [
            inspect(&fixture.file, &path("/x"), limit).map(drop),
            read(&fixture.file, &path("/x"), limit).map(drop),
        ] {
            assert!(matches!(
                result.unwrap_err(),
                AdapterError::TooMuchMemory { .. }
            ));
        }
    }
}

#[test]
fn texts_are_known_as_such_before_they_are_read() {
    let word: FixedUnicode<3> = "abc".parse().unwrap();
    let fixture = holding(&array(&[1], vec![word]));

    let contents = inspect(&fixture.file, &path("/x"), None).unwrap();

    assert_eq!(
        contents.payload,
        Payload::Array {
            shape: Shape::new(vec![1]),
            datatype: DataType::String,
        }
    );
}
