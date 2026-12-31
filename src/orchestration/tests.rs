//! What the inspection of a stream promises for any function that reads a
//! file. The adapters would panic for no file that is known today.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use dass_domain::stability::StabilityPolicy;
use tempfile::TempDir;

use super::*;
use crate::parallel::tests::Counter;

const NUMBER_OF_SOURCES: usize = 24;

/// Inspect small files after `read`, with this many workers and the limits
/// that `limits` returns for the format and the first file. `measure` is
/// called before the memory for a file is estimated.
fn inspected(
    workers: usize,
    limits: impl FnOnce(&SourceFormat, &AcceptedSource) -> BatchLimits,
    measure: impl Fn(&AcceptedSource),
    read: impl Fn(&AcceptedSource) -> Read<()> + Sync,
) -> Vec<Read<InspectedSource>> {
    let directory = TempDir::new().unwrap();
    fs::create_dir(directory.path().join("data")).unwrap();
    for sample in 0..NUMBER_OF_SOURCES {
        let name = format!("data/a-{sample:02}.x");
        fs::write(directory.path().join(name), "x\n1\n").unwrap();
    }
    let configuration = Configuration::parse(
        r#"
            schema_version = 1
            [collection]
            name = "test"
            roots = ["data"]
            output = "out"
            match_tags = ["sample"]
            source_check = "none"
            [batch]
            max_files = 1
            [order]
            tags = [{ tag = "sample" }]
            [streams.a]
            include = ["a-*"]
            pattern = "a-{sample}.x"
            tags = { sample = "unsigned" }
            format = { csv = { header = true, columns = [{ name = "x", type = "f64" }] } }
            output = { parquet = { table = "a" } }
            operation = { kind = "concatenate", axis = 0 }
        "#,
        directory.path(),
    )
    .unwrap();
    let discovered = discover(configuration.clone()).unwrap();
    let manifest = discovered.discovery.into_manifest();
    let (_, format) = configuration.formats().next().unwrap();
    inspect_stream(
        format,
        manifest.sources().iter().collect(),
        limits(format, &manifest.sources()[0]),
        Workers::try_new(workers.try_into().unwrap()).unwrap(),
        |source, sufficient| {
            measure(source);
            format.largest_inspection(source, sufficient)
        },
        |source| {
            read(source)?;
            format.inspect(source, StabilityPolicy::Unchecked, None)
        },
    )
}

fn files(count: usize) -> BatchLimits {
    BatchLimits::Files(count.try_into().unwrap())
}

/// Return the limit that `count` of the files fill by their bound.
fn bytes_for(
    count: u64,
    format: &SourceFormat,
    source: &AcceptedSource,
) -> BatchLimits {
    let bound = format
        .largest_inspection(source, ByteCount::ZERO)
        .unwrap();
    BatchLimits::Bytes(bound.checked_mul(count).unwrap())
}

#[test]
fn a_panic_while_inspecting_is_an_error_of_the_source() {
    for workers in [1, 8] {
        let results = inspected(
            workers,
            |_, _| files(100),
            |_| {},
            |source| {
                let path = source.path().to_string();
                assert!(!path.ends_with("a-03.x"), "no such page");
                Ok(())
            },
        );

        assert_eq!(results.len(), NUMBER_OF_SOURCES);
        for (position, result) in results.iter().enumerate() {
            let Err(finding) = result else {
                assert_ne!(position, 3);
                continue;
            };
            assert_eq!(position, 3);
            assert!(matches!(
                finding.cause(),
                AdapterError::Panicked { .. }
            ));
            let text = finding.to_string();
            assert!(text.contains("a-03.x"), "{text}");
            assert!(text.contains("no such page"), "{text}");
        }
    }
}

/// Nothing is known about the file then, and inspecting it tells more.
#[test]
fn a_panic_while_estimating_the_memory_is_left_to_the_inspection() {
    let results = inspected(
        8,
        |format, source| bytes_for(8, format, source),
        |source| {
            let path = source.path().to_string();
            assert!(!path.ends_with("a-03.x"), "no such header");
        },
        |_| Ok(()),
    );

    assert_eq!(results.len(), NUMBER_OF_SOURCES);
    assert!(results.iter().all(Result::is_ok));
}

/// A file that is inspected is in memory, like one that is loaded.
#[test]
fn every_limit_holds_for_sources_that_are_inspected() {
    type Limits = fn(&SourceFormat, &AcceptedSource) -> BatchLimits;
    let cases: [(usize, Limits); 3] = [
        (8, |_, _| files(2)),
        (2, |_, _| files(100)),
        (8, |format, source| bytes_for(2, format, source)),
    ];
    for (workers, limits) in cases {
        let started = Counter::default();
        let active = AtomicUsize::new(0);
        let most = AtomicUsize::new(0);

        let results = inspected(
            workers,
            limits,
            |_| {},
            |_| {
                let now = active
                    .fetch_add(1, Ordering::SeqCst)
                    .strict_add(1);
                most.fetch_max(now, Ordering::SeqCst);
                started.add_one();
                // The first ones meet, so the limit allows two of them.
                started.wait_for(2);
                // More of them would get the time to start.
                for _ in 0..100 {
                    thread::yield_now();
                }
                active.fetch_sub(1, Ordering::SeqCst);
                Ok(())
            },
        );

        assert!(results.iter().all(Result::is_ok));
        assert_eq!(most.into_inner(), 2);
    }
}
