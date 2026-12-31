//! Arrays in NPY files.
//!
//! Planning a file reads only its header. The header fixes the size of the
//! file, so a file that was cut off is found at that time too, before
//! anything is written.

mod error;

use std::io::{self, Read};

use dass_domain::count::{ByteCount, ElementCount};
use dass_domain::datatype::DataType;
use dass_domain::payload::Payload;
use dass_domain::shape::Shape;
use ndarray::{ArrayD, IxDyn, ShapeBuilder};
use ndarray_npy::npy::header::{Header, ReadHeaderError};
use ndarray_npy::{ReadDataError, ReadableElement};

use super::error::AdapterError;
use super::excerpt::Excerpt;
use super::source_file::{SourceFile, SourceFileError};
use super::{
    Contents, Loaded, element_count, require_memory, require_within,
    shape,
};
use crate::payload::{DenseArray, LoadedArray, LoadedPayload, widen};

pub use error::NpyError;

/// The number of bytes that hold magic string, version and header length in
/// every version. The shortest valid header is longer.
const PREFIX: usize = 12;

/// The longest header that is read.
///
/// All that version 1 of the format can express is allowed. Only types with
/// very many fields need more, and those are not supported anyway. The
/// parser reserves the claimed length before it reads, so an invalid file
/// could otherwise claim gigabytes.
const LONGEST_HEADER: u32 = 0xffff;

/// How many brackets of a header may be open at the same time.
///
/// The parser tries several meanings for each bracket, so its time grows
/// exponentially with the depth. Arrays of numbers need two levels, and a
/// name of an unsupported type is still found in two more.
const DEEPEST_NESTING: usize = 4;

/// The number of characters that are kept of a message about the header,
/// since it can contain values from the file.
const LONGEST_REASON: usize = 120;

/// The memory for the fixed parts of a source file and of a parsed header.
const BASE: u64 = 16 * 1024;

/// How much larger than the header the memory for parsing it can be. The
/// parser keeps several tokens per character.
const PARSED_HEADER_FACTOR: u64 = 512;

/// What a header says about the array after it.
#[derive(Debug)]
struct Description {
    header: Header,
    header_length: u64,
    shape: Shape,
    count: usize,
    datatype: DataType,
    /// The size of the elements in the file and in memory.
    data: ByteCount,
}

impl Description {
    /// Return the most memory that loading the array takes, or [`None`] when
    /// no `u64` can hold it.
    ///
    /// Fortran order is brought into C order by a copy. The memory for
    /// parsing the header is free again before the elements are read.
    fn loading_size(&self) -> Option<ByteCount> {
        let copy = if self.header.layout.is_fortran() {
            self.data
        } else {
            ByteCount::ZERO
        };
        let header = self
            .header_length
            .checked_mul(PARSED_HEADER_FACTOR)?;
        self.data
            .checked_add(copy)?
            .max(ByteCount::new(header))
            .checked_add(ByteCount::new(BASE))
    }

    /// Read the elements after the header.
    fn load(
        &self,
        reader: &mut impl Read,
    ) -> Result<LoadedArray, AdapterError> {
        Ok(match self.datatype {
            DataType::Bool => {
                LoadedArray::Bool(self.elements(reader)?)
            }
            DataType::I8 => LoadedArray::I8(self.elements(reader)?),
            DataType::I16 => LoadedArray::I16(self.elements(reader)?),
            DataType::I32 => LoadedArray::I32(self.elements(reader)?),
            DataType::I64 => LoadedArray::I64(self.elements(reader)?),
            DataType::U8 => LoadedArray::U8(self.elements(reader)?),
            DataType::U16 => LoadedArray::U16(self.elements(reader)?),
            DataType::U32 => LoadedArray::U32(self.elements(reader)?),
            DataType::U64 => LoadedArray::U64(self.elements(reader)?),
            DataType::F32 => LoadedArray::F32(self.elements(reader)?),
            DataType::F64 => LoadedArray::F64(self.elements(reader)?),
            DataType::String => {
                return Err(unsupported(&self.header).into());
            }
        })
    }

    /// Read elements of the type `T`, which must be the declared one.
    fn elements<T: ReadableElement + Clone>(
        &self,
        reader: &mut impl Read,
    ) -> Result<DenseArray<T>, AdapterError> {
        // One byte more shows that a file has grown, without reading all
        // that was added.
        let limit = self.data.get().saturating_add(1);
        let mut reader = reader.take(limit);
        // Fortran order is converted by a copy.
        let copies = if self.header.layout.is_fortran() {
            2
        } else {
            1
        };
        require_memory::<T>(self.count.saturating_mul(copies))?;
        let elements = T::read_to_end_exact_vec(
            &mut reader,
            &self.header.type_descriptor,
            self.count,
        )
        .map_err(|error| {
            self.data_error(
                error,
                limit.saturating_sub(reader.limit()),
            )
        })?;
        let shape = IxDyn(&self.header.shape)
            .set_f(self.header.layout.is_fortran());
        ArrayD::from_shape_vec(shape, elements)
            .map(DenseArray::from)
            .map_err(|_| AdapterError::Dimensions {
                shape: Excerpt::new(&self.shape.to_string()),
            })
    }

    /// Describe a failure after `consumed` bytes of the elements.
    ///
    /// The length was right when the file was opened, so a wrong one here
    /// means that the file is being changed.
    fn data_error(
        &self,
        error: ReadDataError,
        consumed: u64,
    ) -> AdapterError {
        let total =
            |data: u64| self.header_length.saturating_add(data);
        match error {
            ReadDataError::Io(cause) => {
                SourceFileError::Unreadable(cause).into()
            }
            ReadDataError::WrongDescriptor(_) => {
                unsupported(&self.header).into()
            }
            ReadDataError::MissingData
            | ReadDataError::ExtraBytes(_) => NpyError::Length {
                expected: ByteCount::new(total(self.data.get())),
                observed: ByteCount::new(total(consumed)),
            }
            .into(),
            ReadDataError::ParseData(cause) => {
                NpyError::InvalidElement {
                    reason: cause.to_string(),
                }
                .into()
            }
        }
    }
}

/// Return the most memory that [`inspect`] takes for any file of `length`
/// bytes, of which it only parses the header.
pub(super) fn largest_inspection_size(
    length: ByteCount,
) -> ByteCount {
    let header = length
        .get()
        .min(widen(PREFIX).saturating_add(LONGEST_HEADER.into()));
    ByteCount::new(
        header
            .saturating_mul(PARSED_HEADER_FACTOR)
            .saturating_add(BASE),
    )
}

/// Describe the array in `file` without reading its elements.
///
/// # Errors
///
/// Returns an [`AdapterError`] when the file is no NPY file with a supported
/// element type, has another length than its header says, or needs more than
/// `limit` to be loaded.
pub(super) fn inspect(
    file: &mut SourceFile,
    limit: Option<ByteCount>,
) -> Result<Contents, AdapterError> {
    let length = file.length();
    let description = describe(file, length)?;
    let loading_size = description
        .loading_size()
        .ok_or(AdapterError::SizeOverflow)?;
    require_within(limit, loading_size)?;
    Ok(Contents {
        payload: Payload::Array {
            shape: description.shape,
            datatype: description.datatype,
        },
        loading_size,
    })
}

/// Load the array in `file`.
///
/// # Errors
///
/// Returns the errors of [`inspect`], and an [`AdapterError`] when the
/// elements cannot be read or are invalid.
pub(super) fn read(
    file: &mut SourceFile,
    limit: Option<ByteCount>,
) -> Result<Loaded, AdapterError> {
    let length = file.length();
    let description = describe(file, length)?;
    let loading_size = description
        .loading_size()
        .ok_or(AdapterError::SizeOverflow)?;
    // The memory is reserved before the elements are read.
    require_within(limit, loading_size)?;
    Ok(Loaded {
        payload: LoadedPayload::Array(description.load(file)?),
        loading_size,
    })
}

/// Read a header and require that a file of `length` can belong to it.
fn describe(
    reader: &mut impl Read,
    length: ByteCount,
) -> Result<Description, AdapterError> {
    let (header, header_length) = read_header(reader)?;
    let datatype = datatype(&header)?;
    let shape = shape(&header.shape);
    let count = element_count(&header.shape)?;
    let data = datatype
        .width()
        .and_then(|width| {
            let count = ElementCount::new(widen(count));
            ByteCount::of_elements(count, width)
        })
        .ok_or(AdapterError::SizeOverflow)?;
    let expected = data
        .checked_add(ByteCount::new(header_length))
        .ok_or(AdapterError::SizeOverflow)?;
    if expected != length {
        return Err(NpyError::Length {
            expected,
            observed: length,
        }
        .into());
    }
    Ok(Description {
        header,
        header_length,
        shape,
        count,
        datatype,
        data,
    })
}

/// Read a header and return it with the number of its bytes.
fn read_header(
    reader: &mut impl Read,
) -> Result<(Header, u64), AdapterError> {
    let mut bytes = Vec::with_capacity(PREFIX);
    reader
        .take(widen(PREFIX))
        .read_to_end(&mut bytes)
        .map_err(SourceFileError::Unreadable)?;
    // What is wrong with other first bytes is left to the parser.
    if let Some((start, length)) = text_place(&bytes) {
        require_supported_length(length)?;
        let end = start.saturating_add(length.into());
        reader
            .take(end.saturating_sub(widen(bytes.len())))
            .read_to_end(&mut bytes)
            .map_err(SourceFileError::Unreadable)?;
        require_supported_nesting(&bytes)?;
    }
    let header = Header::from_reader(&mut bytes.as_slice())
        .map_err(header_error)?;
    Ok((header, widen(bytes.len())))
}

/// Return where the text of a header starts and the length that it claims to
/// have, or [`None`] when the first bytes belong to no known version.
fn text_place(prefix: &[u8]) -> Option<(u64, u32)> {
    match prefix.strip_prefix(b"\x93NUMPY")? {
        [1, _, a, b, _, _] => {
            Some((10, u16::from_le_bytes([*a, *b]).into()))
        }
        [2 | 3, _, a, b, c, d] => {
            Some((12, u32::from_le_bytes([*a, *b, *c, *d])))
        }
        _ => None,
    }
}

/// Require that the claimed length of a header is within the supported one.
fn require_supported_length(observed: u32) -> Result<(), NpyError> {
    if observed <= LONGEST_HEADER {
        Ok(())
    } else {
        Err(NpyError::HeaderTooLong {
            observed: ByteCount::new(observed.into()),
            limit: ByteCount::new(LONGEST_HEADER.into()),
        })
    }
}

/// Require that the brackets of a header are not nested too deeply.
///
/// Brackets in quoted names do not count. A text ends at the quote that it
/// started with, unless a backslash stands before it. An invalid header may
/// be understood in another way here than by the parser, but the parser stops
/// at the first mistake, and all brackets before it are counted.
fn require_supported_nesting(header: &[u8]) -> Result<(), NpyError> {
    let mut depth = 0_usize;
    let mut quote = None;
    let mut bytes = header.iter();
    while let Some(byte) = bytes.next() {
        match (quote, byte) {
            (Some(_), b'\\') => {
                bytes.next();
            }
            (Some(open), _) if open == byte => quote = None,
            (None, b'\'' | b'"') => quote = Some(byte),
            (None, b'(' | b'[' | b'{') => {
                depth = depth.saturating_add(1);
                if depth > DEEPEST_NESTING {
                    return Err(NpyError::HeaderTooNested {
                        limit: DEEPEST_NESTING,
                    });
                }
            }
            (None, b')' | b']' | b'}') => {
                depth = depth.saturating_sub(1);
            }
            (Some(_) | None, _) => {}
        }
    }
    Ok(())
}

/// Tell a file that ends too early from one that cannot be read.
fn header_error(error: ReadHeaderError) -> AdapterError {
    match error {
        ReadHeaderError::Io(cause)
            if cause.kind() == io::ErrorKind::UnexpectedEof =>
        {
            NpyError::Header {
                reason: "the file ends inside it".to_owned(),
            }
            .into()
        }
        ReadHeaderError::Io(cause) => {
            SourceFileError::Unreadable(cause).into()
        }
        // The other lines of the message quote the header, which can be
        // long.
        ReadHeaderError::Parse(cause) => NpyError::Header {
            reason: cause
                .to_string()
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(LONGEST_REASON)
                .collect(),
        }
        .into(),
    }
}

/// Return the element type that a header declares.
fn datatype(header: &Header) -> Result<DataType, NpyError> {
    header
        .type_descriptor
        .as_string()
        .and_then(|descriptor| datatype_named(descriptor))
        .ok_or_else(|| unsupported(header))
}

/// Return the type with this name in NPY files, or [`None`] when it has no equal.
///
/// Multi-byte types carry their byte order. Types of one byte have none, and
/// some programs leave its place out.
fn datatype_named(descriptor: &str) -> Option<DataType> {
    match descriptor {
        "|b1" => Some(DataType::Bool),
        "|i1" | "i1" | "b" => Some(DataType::I8),
        "<i2" | ">i2" => Some(DataType::I16),
        "<i4" | ">i4" => Some(DataType::I32),
        "<i8" | ">i8" => Some(DataType::I64),
        "|u1" | "u1" | "B" => Some(DataType::U8),
        "<u2" | ">u2" => Some(DataType::U16),
        "<u4" | ">u4" => Some(DataType::U32),
        "<u8" | ">u8" => Some(DataType::U64),
        "<f4" | ">f4" => Some(DataType::F32),
        "<f8" | ">f8" => Some(DataType::F64),
        _ => None,
    }
}

/// Report the element type of `header` by its name.
fn unsupported(header: &Header) -> NpyError {
    let name = match header.type_descriptor.as_string() {
        Some(name) => Excerpt::new(name),
        None => Excerpt::new(&header.type_descriptor.to_string()),
    };
    NpyError::UnsupportedType { descriptor: name }
}

#[cfg(test)]
mod tests;
