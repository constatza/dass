//! Which HDF5 element types can be loaded, and as what.

use dass_domain::datatype::DataType;
use hdf5::Datatype;
use hdf5::datatype::{ByteOrder, FloatLayout, Normalization};
use hdf5::types::{FloatSize, IntSize, TypeDescriptor};

/// The length of the longest fixed-length text that can be read. The binding
/// needs the size of its buffer at compile time and would cut longer texts.
pub(super) const LONGEST_FIXED_TEXT: usize = 256;

/// The type of the elements in the file, as far as it can be loaded.
///
/// The texts are told apart because the library refuses to read one kind as
/// another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StoredType {
    Bool,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    /// ASCII texts that all take this many bytes.
    FixedAscii(usize),
    /// UTF-8 texts that all take this many bytes.
    FixedUnicode(usize),
    VariableAscii,
    VariableUnicode,
}

impl StoredType {
    /// Return the type that `datatype` of a file stands for.
    ///
    /// # Errors
    ///
    /// Returns the name of the type when it cannot be loaded.
    pub(super) fn of(datatype: &Datatype) -> Result<Self, String> {
        let unknown = |error: hdf5::Error| {
            // The binding has no descriptor for some types, among them half
            // floats, and says so in its message.
            format!("type of {} bytes ({error})", datatype.size())
        };
        let descriptor = datatype
            .to_descriptor()
            .map_err(unknown)?;
        // The descriptor of a float only tells its size.
        if let TypeDescriptor::Float(_) = descriptor {
            let layout = datatype
                .float_layout()
                .map_err(unknown)?;
            if !follows_ieee_754(&layout) {
                return Err(format!(
                    "floats of {} bytes that do not follow IEEE 754",
                    layout.size()
                ));
            }
        }
        Self::try_new(&descriptor)
    }

    /// Return the type that `descriptor` stands for. Whether a float has the
    /// usual layout must be checked before.
    ///
    /// # Errors
    ///
    /// Returns the name of the type when it cannot be loaded.
    fn try_new(descriptor: &TypeDescriptor) -> Result<Self, String> {
        Ok(match descriptor {
            TypeDescriptor::Boolean => Self::Bool,
            TypeDescriptor::Integer(IntSize::U1) => Self::I8,
            TypeDescriptor::Integer(IntSize::U2) => Self::I16,
            TypeDescriptor::Integer(IntSize::U4) => Self::I32,
            TypeDescriptor::Integer(IntSize::U8) => Self::I64,
            TypeDescriptor::Unsigned(IntSize::U1) => Self::U8,
            TypeDescriptor::Unsigned(IntSize::U2) => Self::U16,
            TypeDescriptor::Unsigned(IntSize::U4) => Self::U32,
            TypeDescriptor::Unsigned(IntSize::U8) => Self::U64,
            TypeDescriptor::Float(FloatSize::U4) => Self::F32,
            TypeDescriptor::Float(FloatSize::U8) => Self::F64,
            TypeDescriptor::VarLenAscii => Self::VariableAscii,
            TypeDescriptor::VarLenUnicode => Self::VariableUnicode,
            TypeDescriptor::FixedAscii(length)
                if *length <= LONGEST_FIXED_TEXT =>
            {
                Self::FixedAscii(*length)
            }
            TypeDescriptor::FixedUnicode(length)
                if *length <= LONGEST_FIXED_TEXT =>
            {
                Self::FixedUnicode(*length)
            }
            TypeDescriptor::FixedAscii(length)
            | TypeDescriptor::FixedUnicode(length) => {
                return Err(format!(
                    "texts of {length} bytes, longer than {LONGEST_FIXED_TEXT}"
                ));
            }
            TypeDescriptor::Enum(_) => {
                return Err("enumeration".to_owned());
            }
            TypeDescriptor::Compound(_) => {
                return Err("compound type".to_owned());
            }
            TypeDescriptor::FixedArray(_, length) => {
                return Err(format!("arrays of {length} values"));
            }
            TypeDescriptor::VarLenArray(_) => {
                return Err("arrays of variable length".to_owned());
            }
            TypeDescriptor::Reference(_) => {
                return Err("references".to_owned());
            }
        })
    }

    /// Return whether only the values show how long they are.
    pub(super) fn has_variable_length(self) -> bool {
        match self {
            Self::VariableAscii | Self::VariableUnicode => true,
            Self::Bool
            | Self::I8
            | Self::I16
            | Self::I32
            | Self::I64
            | Self::U8
            | Self::U16
            | Self::U32
            | Self::U64
            | Self::F32
            | Self::F64
            | Self::FixedAscii(_)
            | Self::FixedUnicode(_) => false,
        }
    }

    /// Return the element type of the loaded array.
    pub(super) fn datatype(self) -> DataType {
        match self {
            Self::Bool => DataType::Bool,
            Self::I8 => DataType::I8,
            Self::I16 => DataType::I16,
            Self::I32 => DataType::I32,
            Self::I64 => DataType::I64,
            Self::U8 => DataType::U8,
            Self::U16 => DataType::U16,
            Self::U32 => DataType::U32,
            Self::U64 => DataType::U64,
            Self::F32 => DataType::F32,
            Self::F64 => DataType::F64,
            Self::FixedAscii(_)
            | Self::FixedUnicode(_)
            | Self::VariableAscii
            | Self::VariableUnicode => DataType::String,
        }
    }
}

/// Return whether numbers with this layout are what the standard calls
/// `binary32` or `binary64`, in either byte order.
///
/// Files can describe other floats of the same size, whose numbers do not
/// all fit into these. Padding does not matter, since no bit is unused.
fn follows_ieee_754(layout: &FloatLayout) -> bool {
    let (precision, exponent_size, mantissa_size, bias) =
        match layout.size() {
            4 => (32, 8, 23, 127),
            8 => (64, 11, 52, 1023),
            _ => return false,
        };
    let has_known_order = matches!(
        layout.byte_order(),
        ByteOrder::LittleEndian | ByteOrder::BigEndian
    );
    has_known_order
        && layout.bit_offset() == 0
        && layout.bit_precision() == precision
        && u16::from(layout.sign_position()).checked_add(1)
            == Some(precision)
        && layout.exponent_position() == mantissa_size
        && layout.exponent_size() == exponent_size
        && layout.mantissa_position() == 0
        && layout.mantissa_size() == mantissa_size
        && layout.exponent_bias() == bias
        && layout.normalization() == Normalization::Implied
}

#[cfg(test)]
mod tests {
    use hdf5::types::{
        CompoundType, EnumType, Reference, TypeDescriptor as TD,
    };

    use super::*;

    #[test]
    fn every_supported_type_has_its_equal() {
        for (descriptor, stored, datatype) in [
            (TD::Boolean, StoredType::Bool, DataType::Bool),
            (TD::Integer(IntSize::U1), StoredType::I8, DataType::I8),
            (
                TD::Integer(IntSize::U2),
                StoredType::I16,
                DataType::I16,
            ),
            (
                TD::Integer(IntSize::U4),
                StoredType::I32,
                DataType::I32,
            ),
            (
                TD::Integer(IntSize::U8),
                StoredType::I64,
                DataType::I64,
            ),
            (TD::Unsigned(IntSize::U1), StoredType::U8, DataType::U8),
            (
                TD::Unsigned(IntSize::U2),
                StoredType::U16,
                DataType::U16,
            ),
            (
                TD::Unsigned(IntSize::U4),
                StoredType::U32,
                DataType::U32,
            ),
            (
                TD::Unsigned(IntSize::U8),
                StoredType::U64,
                DataType::U64,
            ),
            (
                TD::Float(FloatSize::U4),
                StoredType::F32,
                DataType::F32,
            ),
            (
                TD::Float(FloatSize::U8),
                StoredType::F64,
                DataType::F64,
            ),
            (
                TD::FixedAscii(256),
                StoredType::FixedAscii(256),
                DataType::String,
            ),
            (
                TD::FixedUnicode(3),
                StoredType::FixedUnicode(3),
                DataType::String,
            ),
            (
                TD::VarLenAscii,
                StoredType::VariableAscii,
                DataType::String,
            ),
            (
                TD::VarLenUnicode,
                StoredType::VariableUnicode,
                DataType::String,
            ),
        ] {
            assert_eq!(StoredType::try_new(&descriptor), Ok(stored));
            assert_eq!(stored.datatype(), datatype);
        }
    }

    #[test]
    fn a_float_follows_the_standard_in_every_field() {
        let layout = |datatype: hdf5::Result<Datatype>| {
            datatype
                .unwrap()
                .float_layout()
                .unwrap()
        };
        let single = layout(Datatype::from_type::<f32>());
        let double = layout(Datatype::from_type::<f64>());
        for standard in [single, double] {
            for order in
                [ByteOrder::LittleEndian, ByteOrder::BigEndian]
            {
                let layout = standard
                    .to_builder()
                    .byte_order(order)
                    .build();
                assert!(follows_ieee_754(&layout.unwrap()));
            }
        }

        let mut one_mantissa_bit_less = single.to_builder();
        one_mantissa_bit_less.mantissa_size(22);
        let mut fields_moved = single.to_builder();
        fields_moved
            .mantissa_position(8)
            .exponent_position(0);
        let mut exponent_too_short = single.to_builder();
        exponent_too_short.exponent_size(7);
        let mut sign_moved = single.to_builder();
        sign_moved
            .sign_position(0)
            .mantissa_position(1)
            .exponent_position(24);
        let mut other_bias = double.to_builder();
        other_bias.exponent_bias(1022);
        let mut vax = double.to_builder();
        vax.byte_order(ByteOrder::Vax);
        let mut explicit = double.to_builder();
        explicit.normalization(Normalization::None);
        for changed in [
            one_mantissa_bit_less,
            fields_moved,
            exponent_too_short,
            sign_moved,
            other_bias,
            vax,
            explicit,
        ] {
            let layout = changed.build().unwrap();
            assert!(!follows_ieee_754(&layout), "{layout:?}");
        }
    }

    #[test]
    fn every_other_type_is_refused_by_name() {
        let number = || Box::new(TD::Float(FloatSize::U8));
        for (descriptor, name) in [
            (
                TD::FixedAscii(257),
                "texts of 257 bytes, longer than 256",
            ),
            (
                TD::FixedUnicode(257),
                "texts of 257 bytes, longer than 256",
            ),
            (
                TD::Enum(EnumType {
                    size: IntSize::U1,
                    signed: true,
                    members: vec![],
                }),
                "enumeration",
            ),
            (
                TD::Compound(CompoundType {
                    fields: vec![],
                    size: 0,
                }),
                "compound type",
            ),
            (TD::FixedArray(number(), 3), "arrays of 3 values"),
            (TD::VarLenArray(number()), "arrays of variable length"),
            (TD::Reference(Reference::Object), "references"),
        ] {
            assert_eq!(
                StoredType::try_new(&descriptor),
                Err(name.to_owned())
            );
        }
    }
}
