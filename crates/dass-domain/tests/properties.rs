//! Properties that hold for any set of files in any order of discovery.

mod common;

use common::{
    Collection, ROWS, array_output, array_stream, matching,
    output_shape, ranges,
};
use dass_domain::batch::BatchLimits;
use dass_domain::count::ByteCount;
use dass_domain::datatype::DataType;
use dass_domain::shape::Shape;
use dass_domain::storage_layout::{
    Chunking, StorageLayout, plan_layout,
};
use dass_domain::stream::{StreamDef, StreamMatching};
use dass_domain::tag_output::TagOutput;
use proptest::collection::{btree_map, vec};
use proptest::prelude::*;

/// The largest generated length, so byte limits can always admit a file.
const MAX_ROWS: u64 = 50;

/// Sizes of the files in both streams by sample number.
///
/// `None` leaves the file of the inner stream out.
fn samples() -> impl Strategy<Value = Vec<(u64, u64, Option<u64>)>> {
    btree_map(
        0_u64..1000,
        (0..=MAX_ROWS, proptest::option::of(0..=MAX_ROWS)),
        1..20,
    )
    .prop_map(|samples| {
        samples
            .into_iter()
            .map(|(sample, (a, b))| (sample, a, b))
            .collect()
    })
}

fn limits() -> impl Strategy<Value = BatchLimits> {
    prop_oneof![
        (1_usize..5).prop_map(common::files_limit),
        (MAX_ROWS * 8..1000).prop_map(|size| BatchLimits::Bytes(
            ByteCount::new(size)
        )),
    ]
}

/// Dimensions of ordinary, extreme and empty datasets.
fn extents() -> impl Strategy<Value = u64> {
    prop_oneof![
        1 => Just(0_u64),
        8 => 1_u64..5000,
        2 => any::<u64>(),
    ]
}

fn collection(
    samples: &[(u64, u64, Option<u64>)],
    limits: BatchLimits,
) -> Collection {
    let inner = |name| {
        matching(
            array_stream(name, ROWS),
            StreamMatching::RequiredInner,
        )
    };
    let with_tags = StreamDef {
        tag_output: TagOutput::Companion,
        ..inner("a")
    };
    samples.iter().fold(
        Collection::new([with_tags, inner("b")]).limits(limits),
        |collection, (sample, a, b)| {
            let sample = sample.to_string();
            let collection = collection.array("a", &sample, &[*a, 2]);
            match b {
                Some(b) => collection.array("b", &sample, &[*b]),
                None => collection,
            }
        },
    )
}

/// One stream with a vector of each length.
fn one_stream(lengths: &[u64], limits: BatchLimits) -> Collection {
    lengths.iter().enumerate().fold(
        Collection::new([array_stream("a", ROWS)]).limits(limits),
        |collection, (index, length)| {
            collection.array("a", &index.to_string(), &[*length])
        },
    )
}

/// A collection and the same one with files and streams rearranged.
fn rearranged() -> impl Strategy<Value = (Collection, Collection)> {
    (samples(), limits()).prop_flat_map(|(samples, limits)| {
        let original = collection(&samples, limits);
        let files = Just(original.files.clone()).prop_shuffle();
        (Just(original), files).prop_map(|(original, files)| {
            let mut other = original.clone();
            other.files = files;
            other.streams.reverse();
            (original, other)
        })
    })
}

proptest! {
    #![proptest_config(ProptestConfig {
        // Failures are reproduced from the printed input; writing a
        // regression file would make the tests touch the source tree.
        failure_persistence: None,
        rng_seed: proptest::test_runner::RngSeed::Fixed(17),
        ..ProptestConfig::default()
    })]

    /// Covers joins, order, placement, companion tags and batches at once,
    /// as well as the errors when no plan exists.
    #[test]
    fn input_order_never_changes_the_result(
        (original, other) in rearranged()
    ) {
        prop_assert_eq!(original.plan(), other.plan());
    }

    #[test]
    fn placement_is_contiguous_and_complete(
        lengths in vec(0..=MAX_ROWS, 1..20),
        limits in limits(),
    ) {
        let plan = one_stream(&lengths, limits).plan().unwrap();

        let mut next = 0;
        for (offset, length) in ranges(&plan, "a") {
            prop_assert_eq!(offset, next);
            next = length.strict_add(next);
        }
        prop_assert_eq!(output_shape(&plan, "a"), [next]);
    }

    #[test]
    fn batches_respect_the_limits_and_lose_nothing(
        lengths in vec(0..=MAX_ROWS, 1..20),
        limits in limits(),
    ) {
        let plan = one_stream(&lengths, limits).plan().unwrap();

        for batch in array_output(&plan, "a").batches() {
            let files = batch.contributions().len();
            let bytes = batch.decoded_size();
            prop_assert!(
                limits.files().is_none_or(|most| files <= most.get())
            );
            prop_assert!(
                limits.bytes().is_none_or(|most| bytes <= most)
            );
        }
        prop_assert_eq!(ranges(&plan, "a").len(), lengths.len());
    }

    #[test]
    fn chunks_stay_within_the_extent_and_the_target(
        dimensions in vec(extents(), 0..5),
        target in 0_u64..10_000_000,
    ) {
        const WIDTH: u64 = 8;
        let layout = plan_layout(
            &Shape::new(dimensions.clone()),
            DataType::F64,
            &Chunking::TargetSize(ByteCount::new(target)),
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
    }
}
