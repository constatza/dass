//! Dense arrays with one variant per element type.

use dass_domain::datatype::{Conversion, DataType, DatatypeError};
use dass_domain::shape::Shape;
use ndarray::{ArrayD, ArrayViewD};

use super::widen;

/// Convert an array to a type that is only known at run time.
///
/// Both lists together must name every type. The compiler then points here
/// when a type is added, and refuses a conversion that could lose a value.
macro_rules! cast_into {
    ($array:ident, $target:ident,
     lossless: $($lossless:ident)+, lossy: $($lossy:ident)+) => {
        match $target {
            $(DataType::$lossless => {
                Some(LoadedArray::$lossless($array.cast()))
            })+
            $(DataType::$lossy)|+ => None,
        }
    };
}

/// Apply one expression to the array inside any variant.
macro_rules! for_each_type {
    ($loaded:expr, $array:ident => $result:expr) => {
        match $loaded {
            LoadedArray::Bool($array) => $result,
            LoadedArray::I8($array) => $result,
            LoadedArray::I16($array) => $result,
            LoadedArray::I32($array) => $result,
            LoadedArray::I64($array) => $result,
            LoadedArray::U8($array) => $result,
            LoadedArray::U16($array) => $result,
            LoadedArray::U32($array) => $result,
            LoadedArray::U64($array) => $result,
            LoadedArray::F32($array) => $result,
            LoadedArray::F64($array) => $result,
            LoadedArray::String($array) => $result,
        }
    };
}

/// An array of any rank whose elements lie in C order without gaps.
///
/// Files may store another order, and the output library accepts only this
/// one. Making it a property of the type means that no writer has to check
/// the layout or can write transposed data.
#[derive(Debug, Clone, PartialEq)]
pub struct DenseArray<T>(ArrayD<T>);

/// A loaded array of any supported element type.
#[derive(Debug, Clone, PartialEq)]
pub enum LoadedArray {
    /// See [`DataType::Bool`].
    Bool(DenseArray<bool>),
    /// See [`DataType::I8`].
    I8(DenseArray<i8>),
    /// See [`DataType::I16`].
    I16(DenseArray<i16>),
    /// See [`DataType::I32`].
    I32(DenseArray<i32>),
    /// See [`DataType::I64`].
    I64(DenseArray<i64>),
    /// See [`DataType::U8`].
    U8(DenseArray<u8>),
    /// See [`DataType::U16`].
    U16(DenseArray<u16>),
    /// See [`DataType::U32`].
    U32(DenseArray<u32>),
    /// See [`DataType::U64`].
    U64(DenseArray<u64>),
    /// See [`DataType::F32`].
    F32(DenseArray<f32>),
    /// See [`DataType::F64`].
    F64(DenseArray<f64>),
    /// See [`DataType::String`].
    String(DenseArray<String>),
}

impl<T> DenseArray<T> {
    /// Return the elements with their dimensions, in C order.
    #[must_use]
    pub fn view(&self) -> ArrayViewD<'_, T> {
        self.0.view()
    }

    /// Return the dimensions.
    fn shape(&self) -> Shape {
        Shape::new(
            self.0
                .shape()
                .iter()
                .copied()
                .map(widen)
                .collect(),
        )
    }

    /// Convert every element to a type that has an equal value for it.
    ///
    /// The standard library implements `From` between number types only
    /// where no value is lost, so a lossy call does not compile.
    fn cast<U: From<T>>(&self) -> DenseArray<U>
    where
        T: Copy,
    {
        DenseArray(self.0.mapv(U::from))
    }
}

impl LoadedArray {
    /// Return the dimensions.
    #[must_use]
    pub fn shape(&self) -> Shape {
        for_each_type!(self, array => array.shape())
    }

    /// Return the element type.
    #[must_use]
    pub fn datatype(&self) -> DataType {
        match self {
            Self::Bool(_) => DataType::Bool,
            Self::I8(_) => DataType::I8,
            Self::I16(_) => DataType::I16,
            Self::I32(_) => DataType::I32,
            Self::I64(_) => DataType::I64,
            Self::U8(_) => DataType::U8,
            Self::U16(_) => DataType::U16,
            Self::U32(_) => DataType::U32,
            Self::U64(_) => DataType::U64,
            Self::F32(_) => DataType::F32,
            Self::F64(_) => DataType::F64,
            Self::String(_) => DataType::String,
        }
    }

    /// Convert the elements as the plan decided for this source.
    ///
    /// # Errors
    ///
    /// Returns [`DatatypeError::Mixed`] when the conversion was planned for
    /// another element type than this array has, and
    /// [`DatatypeError::Lossy`] for a pair of types that the domain never
    /// plans.
    pub fn converted(
        self,
        conversion: Conversion,
    ) -> Result<Self, DatatypeError> {
        let cast = match conversion {
            Conversion::Unchanged => return Ok(self),
            Conversion::Lossless(cast) => cast,
        };
        if cast.from() == self.datatype() {
            self.widened(cast.to())
        } else {
            Err(DatatypeError::Mixed {
                expected: cast.from(),
                observed: self.datatype(),
            })
        }
    }

    /// Convert the elements to `target`, another type with an equal value
    /// for each of them.
    fn widened(
        &self,
        target: DataType,
    ) -> Result<Self, DatatypeError> {
        match self {
            Self::Bool(_)
            | Self::I64(_)
            | Self::U64(_)
            | Self::F64(_)
            | Self::String(_) => None,
            Self::I8(array) => cast_into!(array, target,
                lossless: I16 I32 I64 F32 F64,
                lossy: Bool I8 U8 U16 U32 U64 String),
            Self::I16(array) => cast_into!(array, target,
                lossless: I32 I64 F32 F64,
                lossy: Bool I8 I16 U8 U16 U32 U64 String),
            Self::I32(array) => cast_into!(array, target,
                lossless: I64 F64,
                lossy: Bool I8 I16 I32 U8 U16 U32 U64 F32 String),
            Self::U8(array) => cast_into!(array, target,
                lossless: I16 I32 I64 U16 U32 U64 F32 F64,
                lossy: Bool I8 U8 String),
            Self::U16(array) => cast_into!(array, target,
                lossless: I32 I64 U32 U64 F32 F64,
                lossy: Bool I8 I16 U8 U16 String),
            Self::U32(array) => cast_into!(array, target,
                lossless: I64 U64 F64,
                lossy: Bool I8 I16 I32 U8 U16 U32 F32 String),
            Self::F32(array) => cast_into!(array, target,
                lossless: F64,
                lossy: Bool I8 I16 I32 I64 U8 U16 U32 U64 F32 String),
        }
        .ok_or_else(|| DatatypeError::Lossy {
            from: self.datatype(),
            to: target,
        })
    }
}

/// Take over an array of any memory layout.
///
/// Elements are copied only when they are not in C order yet.
impl<T: Clone> From<ArrayD<T>> for DenseArray<T> {
    fn from(array: ArrayD<T>) -> Self {
        if array.is_standard_layout() {
            Self(array)
        } else {
            Self(array.as_standard_layout().into_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use ndarray::{IxDyn, ShapeBuilder};

    use super::*;

    const ALL: [DataType; 12] = [
        DataType::Bool,
        DataType::I8,
        DataType::I16,
        DataType::I32,
        DataType::I64,
        DataType::U8,
        DataType::U16,
        DataType::U32,
        DataType::U64,
        DataType::F32,
        DataType::F64,
        DataType::String,
    ];

    /// Two positive elements of the given type, which every number type
    /// can hold.
    fn sample(datatype: DataType) -> LoadedArray {
        fn pair<T: Clone>(first: T, second: T) -> DenseArray<T> {
            ArrayD::from_shape_vec(IxDyn(&[2]), vec![first, second])
                .unwrap()
                .into()
        }
        match datatype {
            DataType::Bool => LoadedArray::Bool(pair(true, false)),
            DataType::I8 => LoadedArray::I8(pair(1, 2)),
            DataType::I16 => LoadedArray::I16(pair(1, 2)),
            DataType::I32 => LoadedArray::I32(pair(1, 2)),
            DataType::I64 => LoadedArray::I64(pair(1, 2)),
            DataType::U8 => LoadedArray::U8(pair(1, 2)),
            DataType::U16 => LoadedArray::U16(pair(1, 2)),
            DataType::U32 => LoadedArray::U32(pair(1, 2)),
            DataType::U64 => LoadedArray::U64(pair(1, 2)),
            DataType::F32 => LoadedArray::F32(pair(1.0, 2.0)),
            DataType::F64 => LoadedArray::F64(pair(1.0, 2.0)),
            DataType::String => LoadedArray::String(pair(
                "ab".to_owned(),
                String::new(),
            )),
        }
    }

    #[test]
    fn every_variant_describes_itself() {
        for datatype in ALL {
            let array = sample(datatype);

            assert_eq!(array.datatype(), datatype);
            assert_eq!(array.shape(), Shape::new(vec![2]));
        }
    }

    #[test]
    fn elements_are_brought_into_c_order() {
        let fortran = ArrayD::from_shape_vec(
            IxDyn(&[2, 3]).f(),
            vec![1, 4, 2, 5, 3, 6],
        )
        .unwrap();

        let dense = DenseArray::from(fortran);

        assert_eq!(
            dense.view().as_slice(),
            Some([1, 2, 3, 4, 5, 6].as_slice())
        );
    }

    #[test]
    fn every_planned_conversion_keeps_the_values() {
        for from in ALL {
            for to in ALL {
                let Ok(conversion) = Conversion::between(from, to)
                else {
                    assert_eq!(
                        sample(from).widened(to),
                        Err(DatatypeError::Lossy { from, to })
                    );
                    continue;
                };
                assert_eq!(
                    sample(from).converted(conversion),
                    Ok(sample(to)),
                    "{from} to {to}"
                );
            }
        }
    }

    #[test]
    fn a_conversion_for_another_type_is_refused() {
        let conversion =
            Conversion::between(DataType::U8, DataType::U16).unwrap();

        assert_eq!(
            sample(DataType::I8).converted(conversion),
            Err(DatatypeError::Mixed {
                expected: DataType::U8,
                observed: DataType::I8,
            })
        );
    }
}
