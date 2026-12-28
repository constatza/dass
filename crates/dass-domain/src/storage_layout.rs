//! How the values of one array dataset are arranged in the output file.
//!
//! A chunk is the unit in which HDF5 stores, compresses and reads values. Its
//! shape is independent of how many source files are loaded at once, and it
//! is part of the plan, so it can be inspected before anything is written.

mod error;

use std::fmt;
use std::num::NonZeroU64;

use nonempty::NonEmpty;

use super::count::ByteCount;
use super::datatype::DataType;
use super::shape::Shape;

pub use error::StorageLayoutError;

/// What one text occupies in a chunk: a reference to characters that HDF5
/// stores elsewhere in the file.
const TEXT_REFERENCE_SIZE: ByteCount = ByteCount::new(16);

/// The largest chunk that every reader of an HDF5 file accepts.
///
/// The file format of the 1.x libraries stores the size of a chunk in 32
/// bits, so a chunk of 4 GiB cannot be written in a form they can read.
const MAX_CHUNK_SIZE: ByteCount = ByteCount::new(0xFFFF_FFFF);

const TWO: NonZeroU64 = NonZeroU64::MIN.saturating_add(1);

/// How the chunk shape of one dataset is chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Chunking {
    /// Derive a shape whose uncompressed size is at most this, and never
    /// more than HDF5 allows.
    TargetSize(ByteCount),
    /// Use this shape, cut to the extent of the dataset.
    ///
    /// Cutting is not an error, because the extent along the collection axis
    /// depends on the files found and is unknown when the shape is declared.
    Shape(ChunkShape),
}

/// The shape of one chunk: at least one dimension, and none of them empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkShape(NonEmpty<NonZeroU64>);

/// The arrangement of one dataset in the output file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageLayout {
    /// One block without chunks, for datasets that cannot be divided: a
    /// single value, or no values at all.
    Contiguous,
    /// Equal chunks, none of whose dimensions exceeds the dataset's.
    Chunked(ChunkShape),
}

impl ChunkShape {
    /// Declare a chunk shape from its dimensions.
    #[must_use]
    pub fn new(dimensions: NonEmpty<NonZeroU64>) -> Self {
        Self(dimensions)
    }

    /// Return the dimensions in the order of the dataset's axes.
    #[must_use]
    pub fn dimensions(&self) -> &NonEmpty<NonZeroU64> {
        &self.0
    }

    /// Return whether one chunk of values of `width` bytes needs at most
    /// `limit`. A size beyond `u64` never fits.
    fn fits_in(&self, limit: ByteCount, width: ByteCount) -> bool {
        self.0
            .iter()
            .try_fold(width.get(), |size, length| {
                size.checked_mul(length.get())
            })
            .is_some_and(|size| size <= limit.get())
    }
}

/// Write the dimensions as `[100, 64]`.
impl fmt::Display for ChunkShape {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_list()
            .entries(&self.0)
            .finish()
    }
}

/// Choose the layout of a dataset of `shape` with elements of `datatype`.
///
/// Scalars and datasets without values are contiguous, whatever `chunking`
/// says. For a target size, the chunk starts as the whole dataset and its
/// largest dimension, the first of equal ones, is halved until it fits. That
/// keeps chunks close to a cube, which serves reads along every axis. If a
/// single element exceeds the target, the chunk is that element.
///
/// # Errors
///
/// Returns [`StorageLayoutError::Rank`] when a declared chunk shape has
/// another number of dimensions than the dataset, and
/// [`StorageLayoutError::ChunkTooLarge`] when a declared chunk, cut to the
/// dataset, is larger than HDF5 allows.
pub fn plan_layout(
    shape: &Shape,
    datatype: DataType,
    chunking: &Chunking,
) -> Result<StorageLayout, StorageLayoutError> {
    if let Chunking::Shape(declared) = chunking
        && declared.0.len() != shape.rank()
    {
        return Err(StorageLayoutError::Rank {
            shape: shape.clone(),
            chunk: declared.clone(),
        });
    }
    let Some(extent) = divisible_extent(shape) else {
        return Ok(StorageLayout::Contiguous);
    };
    let width = datatype
        .width()
        .unwrap_or(TEXT_REFERENCE_SIZE);
    let chunk = match chunking {
        Chunking::TargetSize(target) => {
            let target = (*target).min(MAX_CHUNK_SIZE);
            halve_until_fitting(extent, target, width)
        }
        Chunking::Shape(declared) => cut_to(declared, extent),
    };
    if !chunk.fits_in(MAX_CHUNK_SIZE, width) {
        return Err(StorageLayoutError::ChunkTooLarge {
            chunk,
            datatype,
            limit: MAX_CHUNK_SIZE,
        });
    }
    Ok(StorageLayout::Chunked(chunk))
}

/// Return the whole of `shape` as one chunk, or [`None`] when it is a scalar
/// or has an empty dimension.
fn divisible_extent(shape: &Shape) -> Option<ChunkShape> {
    let dimensions = shape
        .dimensions()
        .iter()
        .map(|&length| NonZeroU64::new(length))
        .collect::<Option<Vec<_>>>()?;
    NonEmpty::from_vec(dimensions).map(ChunkShape)
}

/// Halve the largest dimension until `chunk` fits or is a single element.
///
/// Halves are rounded up, so two chunks always cover the previous one and
/// no dimension becomes zero.
fn halve_until_fitting(
    mut chunk: ChunkShape,
    target: ByteCount,
    width: ByteCount,
) -> ChunkShape {
    while !chunk.fits_in(target, width) {
        let mut largest = &mut chunk.0.head;
        for length in &mut chunk.0.tail {
            if *length > *largest {
                largest = length;
            }
        }
        if *largest == NonZeroU64::MIN {
            break;
        }
        *largest = largest.div_ceil(TWO);
    }
    chunk
}

/// Limit each dimension of `declared` to that of `extent`.
fn cut_to(declared: &ChunkShape, extent: ChunkShape) -> ChunkShape {
    let mut declared = declared.0.iter().copied();
    ChunkShape(extent.0.map(|length| {
        declared
            .next()
            .map_or(length, |declared| declared.min(length))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: ByteCount = ByteCount::new(1 << 20);

    fn chunk(dimensions: &[u64]) -> ChunkShape {
        divisible_extent(&Shape::new(dimensions.to_vec())).unwrap()
    }

    fn layout(
        shape: &[u64],
        datatype: DataType,
        chunking: &Chunking,
    ) -> StorageLayout {
        plan_layout(&Shape::new(shape.to_vec()), datatype, chunking)
            .unwrap()
    }

    #[test]
    fn largest_dimension_is_halved_until_the_target_is_met() {
        let target = Chunking::TargetSize(MIB);
        for (shape, datatype, expected) in [
            // 27 200 rows of 512 bytes are 13 MiB: four halvings.
            (vec![27_200, 64], DataType::F64, vec![1700, 64]),
            // Everything fits into one chunk.
            (vec![425, 64], DataType::F64, vec![425, 64]),
            // The wide axis is divided, not the collection axis.
            (vec![2, 1 << 20], DataType::F32, vec![2, 1 << 17]),
            // Equal dimensions are halved from the first one on.
            (vec![2048, 2048], DataType::U8, vec![1024, 1024]),
            (vec![2048, 2048], DataType::I16, vec![512, 1024]),
            // Texts count as 16-byte references.
            (vec![1 << 17], DataType::String, vec![1 << 16]),
        ] {
            assert_eq!(
                layout(&shape, datatype, &target),
                StorageLayout::Chunked(chunk(&expected)),
                "{shape:?}"
            );
        }
    }

    #[test]
    fn halves_are_rounded_up() {
        let target = Chunking::TargetSize(ByteCount::new(3));

        assert_eq!(
            layout(&[5], DataType::U8, &target),
            StorageLayout::Chunked(chunk(&[3]))
        );
    }

    #[test]
    fn unreachable_target_ends_at_single_elements() {
        let target = Chunking::TargetSize(ByteCount::ZERO);

        assert_eq!(
            layout(&[u64::MAX, 7], DataType::F64, &target),
            StorageLayout::Chunked(chunk(&[1, 1]))
        );
    }

    #[test]
    fn declared_shape_is_cut_to_the_extent() {
        let declared = Chunking::Shape(chunk(&[1024, 16]));

        assert_eq!(
            layout(&[425, 64], DataType::F64, &declared),
            StorageLayout::Chunked(chunk(&[425, 16]))
        );
    }

    #[test]
    fn declared_shape_must_have_the_rank_of_the_dataset() {
        let declared = chunk(&[1024]);
        for shape in [vec![], vec![0, 64], vec![425, 64]] {
            let shape = Shape::new(shape);
            assert_eq!(
                plan_layout(
                    &shape,
                    DataType::F64,
                    &Chunking::Shape(declared.clone())
                ),
                Err(StorageLayoutError::Rank {
                    shape,
                    chunk: declared.clone(),
                })
            );
        }
    }

    #[test]
    fn a_chunk_of_4_gib_is_refused_when_declared() {
        let shape = Shape::new(vec![1 << 40]);
        let declare = |length| {
            plan_layout(
                &shape,
                DataType::F64,
                &Chunking::Shape(chunk(&[length])),
            )
        };

        let largest = (1 << 29) - 1;
        assert_eq!(
            declare(largest),
            Ok(StorageLayout::Chunked(chunk(&[largest])))
        );
        for length in [1 << 29, 1 << 40, u64::MAX] {
            assert_eq!(
                declare(length),
                Err(StorageLayoutError::ChunkTooLarge {
                    chunk: chunk(&[length.min(1 << 40)]),
                    datatype: DataType::F64,
                    limit: ByteCount::new(u64::from(u32::MAX)),
                })
            );
        }
    }

    #[test]
    fn a_target_beyond_the_limit_of_hdf5_is_lowered_to_it() {
        let target = Chunking::TargetSize(ByteCount::new(u64::MAX));

        assert_eq!(
            layout(&[1 << 40], DataType::F64, &target),
            StorageLayout::Chunked(chunk(&[1 << 28]))
        );
    }

    #[test]
    fn a_large_declared_chunk_counts_only_up_to_the_extent() {
        let declared = Chunking::Shape(chunk(&[1 << 40]));

        assert_eq!(
            layout(&[100], DataType::F64, &declared),
            StorageLayout::Chunked(chunk(&[100]))
        );
    }

    #[test]
    fn scalars_and_empty_datasets_are_contiguous() {
        let target = Chunking::TargetSize(MIB);
        for shape in [vec![], vec![0], vec![0, 64], vec![64, 0]] {
            assert_eq!(
                layout(&shape, DataType::F64, &target),
                StorageLayout::Contiguous
            );
        }
        let declared = Chunking::Shape(chunk(&[8, 8]));
        assert_eq!(
            layout(&[0, 64], DataType::F64, &declared),
            StorageLayout::Contiguous
        );
    }
}
