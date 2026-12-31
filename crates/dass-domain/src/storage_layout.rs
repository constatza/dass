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
use super::destination::DestinationRange;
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

/// The most dimensions of a dataset that every build of HDF5 can write.
///
/// The library documents a limit of 32, but it checks its index of chunks
/// against one less. A build with assertions, which every debug build has,
/// ends the whole process when it writes a chunk with 32 dimensions.
const MAX_RANK: usize = 31;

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

    /// Return the size of one chunk of values of `width` bytes, or [`None`]
    /// on overflow.
    pub(super) fn size(&self, width: ByteCount) -> Option<ByteCount> {
        self.0
            .iter()
            .try_fold(width, |size, length| {
                size.checked_mul(length.get())
            })
    }

    /// Return whether one chunk of values of `width` bytes needs at most
    /// `limit`. A size beyond `u64` never fits.
    fn fits_in(&self, limit: ByteCount, width: ByteCount) -> bool {
        self.size(width)
            .is_some_and(|size| size <= limit)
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
/// says. For a target size, the chunk starts as the whole dataset and is
/// halved until it fits, one dimension at a time:
///
/// - the collection axis, while the chunk is longer there than `longest`,
///   the longest range that one source fills;
/// - then the largest dimension, the first of equal ones, whether it is the
///   collection axis or not.
///
/// A source that filled a small part of many chunks would have each of them
/// compressed again for the next source, so a chunk is divided between
/// sources first. A source that is still too large fills several chunks in
/// any case. Dividing it along the collection axis too leaves at most one
/// layer of chunks at each border between sources that both fill in part,
/// while dividing only the other axes would make the chunks of a long source
/// one value wide. If a single element exceeds the target, the chunk is that
/// element.
///
/// # Errors
///
/// Returns [`StorageLayoutError::TooManyDimensions`] for more than 31
/// dimensions, [`StorageLayoutError::Rank`] when a declared chunk
/// shape has another number of dimensions than the dataset, and
/// [`StorageLayoutError::ChunkTooLarge`] when a declared chunk, cut to the
/// dataset, is larger than HDF5 allows.
pub(super) fn plan_layout(
    shape: &Shape,
    datatype: DataType,
    chunking: &Chunking,
    longest: &DestinationRange,
) -> Result<StorageLayout, StorageLayoutError> {
    if shape.rank() > MAX_RANK {
        return Err(StorageLayoutError::TooManyDimensions {
            shape: shape.clone(),
            limit: MAX_RANK,
        });
    }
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
            halve_until_fitting(extent, target, width, longest)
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

/// Halve one dimension after the other until `chunk` fits or is a single
/// element.
///
/// Halves are rounded up, so two chunks always cover the previous one and
/// no dimension becomes zero.
fn halve_until_fitting(
    mut chunk: ChunkShape,
    target: ByteCount,
    width: ByteCount,
    longest: &DestinationRange,
) -> ChunkShape {
    while !chunk.fits_in(target, width) {
        let Some(length) = next_to_halve(&mut chunk, longest) else {
            break;
        };
        *length = length.div_ceil(TWO);
    }
    chunk
}

/// Choose the dimension of `chunk` to halve next, or return [`None`] when all
/// of them are one.
///
/// This is the collection axis while the chunk spans more than the `longest`
/// source, and the largest dimension after that.
fn next_to_halve<'c>(
    chunk: &'c mut ChunkShape,
    longest: &DestinationRange,
) -> Option<&'c mut NonZeroU64> {
    let axis = longest.axis().index();
    // A dimension of one cannot be divided, even for a source of no length.
    let longest = longest.length().get().max(1);
    if chunk
        .0
        .get(axis)
        .is_some_and(|length| length.get() > longest)
    {
        return chunk.0.get_mut(axis);
    }
    chunk
        .0
        .iter_mut()
        .filter(|length| **length > NonZeroU64::MIN)
        .reduce(
            |largest, length| {
                if *length > *largest { length } else { largest }
            },
        )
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
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;
    use crate::count::ElementCount;
    use crate::destination::consecutive_ranges;
    use crate::shape::Axis;

    const MIB: ByteCount = ByteCount::new(1 << 20);

    /// Dimensions of ordinary, extreme and empty datasets.
    fn extents() -> impl Strategy<Value = u64> {
        prop_oneof![
            1 => Just(0_u64),
            8 => 1_u64..5000,
            2 => any::<u64>(),
        ]
    }

    fn chunk(dimensions: &[u64]) -> ChunkShape {
        divisible_extent(&Shape::new(dimensions.to_vec())).unwrap()
    }

    /// The range of a source with `length` positions along `axis`.
    fn along(axis: usize, length: u64) -> DestinationRange {
        let length = NonEmpty::new(ElementCount::new(length));
        consecutive_ranges(Axis::new(axis), length)
            .unwrap()
            .head
    }

    /// Plan the layout for sources that add one position to axis 0.
    fn layout(
        shape: &[u64],
        datatype: DataType,
        chunking: &Chunking,
    ) -> StorageLayout {
        plan_layout(
            &Shape::new(shape.to_vec()),
            datatype,
            chunking,
            &along(0, 1),
        )
        .unwrap()
    }

    #[test]
    fn chunks_are_divided_between_sources_before_within_them() {
        let target = Chunking::TargetSize(MIB);
        for (shape, datatype, longest, expected) in [
            // Everything fits into one chunk.
            (
                vec![425, 64],
                DataType::F64,
                along(0, 425),
                vec![425, 64],
            ),
            // 27 200 rows of 512 bytes are 13 MiB: four halvings.
            (
                vec![27_200, 64],
                DataType::F64,
                along(0, 425),
                vec![1700, 64],
            ),
            // One stacked source of 800 kB is one chunk.
            (
                vec![100, 100_000],
                DataType::F64,
                along(0, 1),
                vec![1, 100_000],
            ),
            // The same sources beside each other.
            (
                vec![100_000, 100],
                DataType::F64,
                along(1, 1),
                vec![100_000, 1],
            ),
            // Many small sources share long chunks.
            (
                vec![1_000_000],
                DataType::F64,
                along(0, 1),
                vec![125_000],
            ),
            // One source larger than the target fills several chunks of
            // whole rows.
            (
                vec![128_000, 100],
                DataType::F64,
                along(0, 128_000),
                vec![1000, 100],
            ),
            // A source of one position is divided at its largest dimension.
            (
                vec![2, 1 << 10, 1 << 11],
                DataType::F32,
                along(0, 1),
                vec![1, 1 << 9, 1 << 9],
            ),
            // A chunk as long as a source is divided like any other block.
            (
                vec![2048, 1024],
                DataType::F64,
                along(0, 1024),
                vec![256, 512],
            ),
            // Long sources do not make chunks one value wide.
            (
                vec![1 << 20, 4],
                DataType::F64,
                along(0, 1 << 19),
                vec![1 << 15, 4],
            ),
            // Texts count as 16-byte references.
            (
                vec![1 << 17],
                DataType::String,
                along(0, 1 << 17),
                vec![1 << 16],
            ),
        ] {
            assert_eq!(
                plan_layout(
                    &Shape::new(shape.clone()),
                    datatype,
                    &target,
                    &longest,
                ),
                Ok(StorageLayout::Chunked(chunk(&expected))),
                "{shape:?}"
            );
        }
    }

    #[test]
    fn equal_dimensions_are_halved_from_the_first_one_on() {
        let target = Chunking::TargetSize(MIB);

        assert_eq!(
            layout(&[1, 2048, 2048], DataType::U8, &target),
            StorageLayout::Chunked(chunk(&[1, 1024, 1024]))
        );
        assert_eq!(
            layout(&[1, 2048, 2048], DataType::I16, &target),
            StorageLayout::Chunked(chunk(&[1, 512, 1024]))
        );
    }

    #[test]
    fn a_dataset_has_at_most_31_dimensions() {
        let declared = Chunking::Shape(chunk(&[1]));
        let target = Chunking::TargetSize(MIB);

        assert_eq!(
            layout(&[1; 31], DataType::F64, &target),
            StorageLayout::Chunked(chunk(&[1; 31]))
        );
        for (dimensions, chunking) in [
            (vec![1; 32], &target),
            (vec![0; 32], &target),
            (vec![1; 32], &declared),
        ] {
            let shape = Shape::new(dimensions);
            assert_eq!(
                plan_layout(
                    &shape,
                    DataType::F64,
                    chunking,
                    &along(0, 1),
                ),
                Err(StorageLayoutError::TooManyDimensions {
                    shape,
                    limit: 31,
                })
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
                    &Chunking::Shape(declared.clone()),
                    &along(0, 1),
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
                &along(0, 1),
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

    proptest! {
        #![proptest_config(ProptestConfig {
            // Failures are reproduced from the printed input; writing a
            // regression file would make the tests touch the source tree.
            failure_persistence: None,
            rng_seed: proptest::test_runner::RngSeed::Fixed(17),
            ..ProptestConfig::default()
        })]

        #[test]
        fn chunks_stay_within_the_extent_and_the_target(
            dimensions in vec(extents(), 0..5),
            target in 0_u64..10_000_000,
            axis in 0_usize..5,
            longest in extents(),
        ) {
            const WIDTH: u64 = 8;
            let layout = plan_layout(
                &Shape::new(dimensions.clone()),
                DataType::F64,
                &Chunking::TargetSize(ByteCount::new(target)),
                &along(axis, longest),
            )
            .unwrap();

            let chunk: Vec<u64> = match layout {
                StorageLayout::Contiguous => {
                    prop_assert!(
                        dimensions.is_empty() || dimensions.contains(&0)
                    );
                    return Ok(());
                }
                StorageLayout::Chunked(chunk) => {
                    chunk.dimensions().iter().map(|d| d.get()).collect()
                }
            };
            let size = |dimensions: &[u64]| {
                dimensions
                    .iter()
                    .try_fold(WIDTH, |size, d| size.checked_mul(*d))
            };
            let fits = |dimensions: &[u64]| {
                size(dimensions).is_some_and(|size| size <= target)
            };
            prop_assert_eq!(chunk.len(), dimensions.len());
            for (chunk, extent) in chunk.iter().zip(&dimensions) {
                prop_assert!((1..=*extent).contains(chunk));
            }
            prop_assert!(
                fits(&chunk) || chunk.iter().all(|length| *length == 1)
            );
            prop_assert!(chunk == dimensions || !fits(&dimensions));
            // No other dimension is divided while a chunk spans more than
            // the longest source.
            let spans_sources = chunk
                .get(axis)
                .is_some_and(|length| *length > longest.max(1));
            let others_are_whole = (0..)
                .zip(chunk.iter().zip(&dimensions))
                .all(|(index, (chunk, extent))| {
                    index == axis || chunk == extent
                });
            prop_assert!(!spans_sources || others_are_whole);
            // Within a source, the largest dimension is divided, so none is
            // left more than twice as long as a divided one. The collection
            // axis was divided for this reason too if a source is at least
            // two chunks long.
            let largest = chunk.iter().copied().max().unwrap_or(1);
            for (index, (length, extent)) in
                chunk.iter().zip(&dimensions).enumerate()
            {
                let divided = length < extent
                    && (index != axis || *length <= longest / 2);
                prop_assert!(
                    !divided || largest <= length.saturating_mul(2)
                );
            }
        }
    }
}
