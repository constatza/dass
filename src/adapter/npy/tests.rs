use ndarray::{ArrayD, IxDyn, ShapeBuilder};
use ndarray_npy::{WritableElement, WriteNpyExt};

use super::super::damaged;
use super::super::damaged::npy_of as file;
use super::*;

const BIG_NUMBER: u16 = 0x0102;

/// Counts the bytes that are taken from a reader.
struct Counting<R> {
    reader: R,
    count: usize,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.reader.read(buffer)?;
        self.count = self.count.saturating_add(count);
        Ok(count)
    }
}

/// The bytes that the library writes for `array`.
fn npy<T: WritableElement>(array: &ArrayD<T>) -> Vec<u8> {
    let mut bytes = Vec::new();
    array.write_npy(&mut bytes).unwrap();
    bytes
}

/// Describe and load a file as the adapter does.
fn load(mut bytes: &[u8]) -> Result<LoadedArray, AdapterError> {
    let length = ByteCount::new(widen(bytes.len()));
    describe(&mut bytes, length)?.load(&mut bytes)
}

fn array<T>(dimensions: &[usize], values: Vec<T>) -> ArrayD<T> {
    ArrayD::from_shape_vec(IxDyn(dimensions), values).unwrap()
}

fn error(bytes: &[u8]) -> NpyError {
    let error = load(bytes).unwrap_err();
    let AdapterError::Npy(error) = error else {
        panic!("{error}");
    };
    error
}

#[test]
fn every_type_is_loaded_with_its_extreme_values() {
    macro_rules! check {
        ($($variant:ident: $values:expr),+ $(,)?) => {$(
            let expected = array(&[2, 1], $values.to_vec());
            assert_eq!(
                load(&npy(&expected)).unwrap(),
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
fn scalars_and_empty_arrays_keep_their_shape() {
    for (dimensions, values) in [
        (vec![], vec![1.5]),
        (vec![0], vec![]),
        (vec![3, 0, 2], vec![]),
    ] {
        let expected = array(&dimensions, values);

        assert_eq!(
            load(&npy(&expected)).unwrap(),
            LoadedArray::F64(expected.into()),
            "{dimensions:?}"
        );
    }
}

#[test]
fn fortran_order_is_converted() {
    let fortran = ArrayD::from_shape_vec(
        IxDyn(&[2, 3]).f(),
        vec![1_i32, 4, 2, 5, 3, 6],
    )
    .unwrap();
    let bytes = npy(&fortran);
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("'fortran_order': True"));

    assert_eq!(
        load(&bytes).unwrap(),
        LoadedArray::I32(
            array(&[2, 3], vec![1, 2, 3, 4, 5, 6]).into()
        )
    );
}

#[test]
fn both_byte_orders_give_the_same_values() {
    for (descriptor, data) in [
        ("'<u2'", BIG_NUMBER.to_le_bytes()),
        ("'>u2'", BIG_NUMBER.to_be_bytes()),
    ] {
        assert_eq!(
            load(&file(descriptor, "(1,)", &data)).unwrap(),
            LoadedArray::U16(array(&[1], vec![BIG_NUMBER]).into())
        );
    }
}

#[test]
fn every_descriptor_is_either_mapped_or_refused_by_name() {
    for (descriptor, expected) in [
        ("|b1", DataType::Bool),
        ("|i1", DataType::I8),
        ("i1", DataType::I8),
        ("b", DataType::I8),
        ("|u1", DataType::U8),
        ("u1", DataType::U8),
        ("B", DataType::U8),
        ("<i2", DataType::I16),
        (">i4", DataType::I32),
        ("<i8", DataType::I64),
        (">u2", DataType::U16),
        ("<u4", DataType::U32),
        (">u8", DataType::U64),
        ("<f4", DataType::F32),
        (">f8", DataType::F64),
    ] {
        assert_eq!(
            datatype_named(descriptor),
            Some(expected),
            "{descriptor}"
        );
    }
    for (descriptor, name) in [
        ("'|S3'", "|S3"),
        ("'<U5'", "<U5"),
        ("'<f2'", "<f2"),
        ("'<f16'", "<f16"),
        ("'<c16'", "<c16"),
        ("'<M8[ns]'", "<M8[ns]"),
        ("'|O'", "|O"),
        ("'|V8'", "|V8"),
        ("[('x', '<f8')]", "[('x', '<f8')]"),
    ] {
        assert_eq!(
            error(&file(descriptor, "(1,)", &[0; 8])),
            NpyError::UnsupportedType {
                descriptor: Excerpt::new(name)
            }
        );
    }
}

/// The library accepts a type name in more than one form. All that is mapped
/// here must be readable there.
#[test]
fn types_without_a_byte_order_mark_are_loaded() {
    for descriptor in ["'i1'", "'b'"] {
        assert_eq!(
            load(&file(descriptor, "(1,)", &[0xff])).unwrap(),
            LoadedArray::I8(array(&[1], vec![-1]).into())
        );
    }
    for descriptor in ["'u1'", "'B'"] {
        assert_eq!(
            load(&file(descriptor, "(1,)", &[0xff])).unwrap(),
            LoadedArray::U8(array(&[1], vec![255]).into())
        );
    }
}

#[test]
fn the_length_must_follow_from_the_header() {
    let complete = npy(&array(&[2], vec![1.0, 2.0]));
    let expected = ByteCount::new(widen(complete.len()));
    let cut = &complete[..complete.len() - 1];
    let longer = [complete.as_slice(), &[0]].concat();

    for bytes in [cut, &longer] {
        assert_eq!(
            error(bytes),
            NpyError::Length {
                expected,
                observed: ByteCount::new(widen(bytes.len())),
            }
        );
    }
}

/// A file can change after its length was compared.
#[test]
fn a_length_that_changes_while_reading_is_noticed() {
    let complete = npy(&array(&[2], vec![1.0, 2.0]));
    let claimed = ByteCount::new(widen(complete.len()));
    let longer = [complete.as_slice(), &[0; 100]].concat();

    for bytes in [&complete[..complete.len() - 1], &longer] {
        let mut reader = bytes;
        let error = describe(&mut reader, claimed)
            .unwrap()
            .load(&mut reader)
            .unwrap_err();

        assert!(
            matches!(
                error,
                AdapterError::Npy(NpyError::Length { .. })
            ),
            "{error}"
        );
    }
}

#[test]
fn a_file_without_a_valid_header_is_refused() {
    let complete = npy(&array(&[1], vec![1.0]));
    let mut version = complete.clone();
    version[6] = 9;

    for bytes in [
        b"".as_slice(),
        b"a,b\n1,2\n3,4\n5,6\n",
        &complete[..20],
        &version,
        &damaged::npy("{'descr': '<f8'}\n", &[]),
        &damaged::npy("no dictionary\n", &[]),
        &file("'<f8'", "(-1,)", &[]),
    ] {
        let error = error(bytes);
        assert!(matches!(error, NpyError::Header { .. }), "{error}");
        assert!(error.to_string().len() < 200, "{error}");
    }
}

/// Each level multiplies the time that the parser takes, so a header of 100
/// bytes could keep it busy for years.
#[test]
fn deeply_nested_headers_are_refused_before_they_are_parsed() {
    let nested = |open: &str, close: &str, depth: usize| {
        let descriptor =
            format!("{}1{}", open.repeat(depth), close.repeat(depth));
        file(&descriptor, "(1,)", &[0; 8])
    };
    let refused = NpyError::HeaderTooNested { limit: 4 };

    // The dictionary itself is the first level.
    for (open, close) in [("[", "]"), ("{", "}"), ("(", ",)")] {
        assert_eq!(error(&nested(open, close, 4)), refused);
        assert_ne!(error(&nested(open, close, 3)), refused);
    }
    let open = "[".repeat(60_000) + "\n";
    assert_eq!(error(&damaged::npy(&open, &[])), refused);
}

#[test]
fn brackets_inside_of_quotes_are_no_nesting() {
    for name in
        ["'(((((((('", "\"'((((((((\"", r"'\'(((((((('", "'[[[[ns]'"]
    {
        let error = error(&file(name, "(1,)", &[0; 8]));

        assert!(
            matches!(error, NpyError::UnsupportedType { .. }),
            "{error}"
        );
    }
}

/// A sparse file can have the size that its header asks for. The size is
/// above every address space, because macOS grants 8 TiB without having them.
#[test]
fn memory_that_is_not_available_is_an_error() {
    let bytes = file("'<f8'", "(576460752303423488,)", &[]);
    let header = widen(bytes.len());
    let mut reader = bytes.as_slice();

    let error =
        describe(&mut reader, ByteCount::new(header + (1 << 62)))
            .unwrap()
            .load(&mut reader)
            .unwrap_err();

    assert!(
        matches!(
            &error,
            AdapterError::File(SourceFileError::Unreadable(cause))
                if cause.kind() == io::ErrorKind::OutOfMemory
        ),
        "{error}"
    );
}

#[test]
fn a_claimed_header_length_is_checked_before_it_is_reserved() {
    let bytes = b"\x93NUMPY\x02\x00\xff\xff\xff\xff{}";

    assert_eq!(
        error(bytes),
        NpyError::HeaderTooLong {
            observed: ByteCount::new(u32::MAX.into()),
            limit: ByteCount::new(0xffff),
        }
    );
}

#[test]
fn booleans_are_zero_or_one() {
    let error = error(&file("'|b1'", "(2,)", &[1, 2]));

    assert!(
        matches!(error, NpyError::InvalidElement { .. }),
        "{error}"
    );
}

#[test]
fn impossible_dimensions_are_refused_without_reserving_memory() {
    // The last three have no elements, but the library counts the other
    // dimensions all the same.
    for dimensions in [
        "(4294967296, 4294967296, 4294967296)",
        "(4294967296, 4294967296, 0)",
        "(0, 4294967296, 4294967296)",
        "(4294967296, 0, 4294967296)",
    ] {
        let bytes = file("'<f8'", dimensions, &[]);
        let length = ByteCount::new(widen(bytes.len()));

        let error =
            describe(&mut bytes.as_slice(), length).unwrap_err();

        assert!(
            matches!(error, AdapterError::Dimensions { .. }),
            "{error}"
        );
    }
    let large = "(1099511627776,)";
    assert!(matches!(
        error(&file("'<f8'", large, &[])),
        NpyError::Length { .. }
    ));
}

#[test]
fn describing_a_file_reads_only_its_header() {
    let bytes = npy(&array(&[1000], vec![1.5; 1000]));
    let mut reader = Counting {
        reader: bytes.as_slice(),
        count: 0,
    };

    describe(&mut reader, ByteCount::new(widen(bytes.len())))
        .unwrap();

    assert_eq!(reader.count, bytes.len() - 8000);
}
