//! The examples work as they are, and `README.md` tells the truth about them.

#![cfg(test)]

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::portable::portable;
use tempfile::TempDir;

const CONFIG: &str = "dass.toml";
/// The output of every example.
const OUTPUT: &str = "collected";

/// Each example with the objects that `dass inspect` has to find.
const EXAMPLES: [(&str, &[&str]); 3] = [
    (
        "all-settings",
        &[
            "table tables/readings.parquet: 3 rows of (time f64, count i64)",
            "tags: tables/readings.tags.parquet",
            "dataset /data/spectra in arrays.h5: f64 [3, 4]",
        ],
    ),
    (
        "first-run",
        &[
            "table tables/temperature.parquet: 6 rows of (time f64, kelvin f64)",
        ],
    ),
    (
        "matched-arrays",
        &[
            "dataset /data/features in arrays.h5: f64 [6, 3]",
            "tags: /index/materialized_tags/features",
            "dataset /data/targets in arrays.h5: f64 [6]",
            "dataset /data/images in arrays.h5: f32 [3, 2, 2]",
        ],
    ),
];

fn repository() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn readme() -> String {
    text(&repository().join("README.md"))
}

/// Return a text file with the same line ends on every system.
fn text(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap()
        .replace("\r\n", "\n")
}

/// Copy the configuration and the data of an example, but no output that
/// somebody made there.
fn copy_of(example: &str) -> TempDir {
    let directory = TempDir::new().unwrap();
    let original = repository()
        .join("examples")
        .join(example);
    fs::copy(original.join(CONFIG), directory.path().join(CONFIG))
        .unwrap();
    copy_tree(&original.join("data"), &directory.path().join("data"));
    directory
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Run the program in `directory`, and return its exit code, its results and
/// its messages.
fn run(
    directory: &Path,
    arguments: &[&str],
) -> (Option<i32>, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_dass"))
        .args(arguments)
        .current_dir(directory)
        .output()
        .unwrap();
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

/// Run the program and return what it prints, which must be no message.
fn succeed(directory: &Path, arguments: &[&str]) -> String {
    let (code, results, messages) = run(directory, arguments);
    assert_eq!(messages, "", "{arguments:?}");
    assert_eq!(code, Some(0), "{arguments:?}");
    results
}

#[test]
fn every_example_is_collected_without_a_warning() {
    let found: BTreeSet<_> =
        fs::read_dir(repository().join("examples"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
    let known = EXAMPLES.map(|(example, _)| example.into());
    assert_eq!(found, known.into(), "each example needs a test");

    for (example, objects) in EXAMPLES {
        let copy = copy_of(example);

        succeed(copy.path(), &["collect", CONFIG]);

        let contents = succeed(copy.path(), &["inspect", OUTPUT]);
        for object in objects {
            assert!(
                contents.contains(object),
                "{object} not in {contents}"
            );
        }
    }
}

#[test]
fn the_readme_shows_the_first_example_and_its_answer() {
    let readme = readme();
    let original = repository().join("examples/first-run");
    for file in [CONFIG, "data/run-1.csv"] {
        let shown = text(&original.join(file));
        assert!(readme.contains(&shown), "{file} differs");
    }
    let copy = copy_of("first-run");

    let answer = portable(succeed(copy.path(), &["collect", CONFIG]));

    assert!(answer.contains("is complete"), "{answer}");
    assert!(readme.contains(&answer), "{answer}");
}

#[test]
fn the_readme_shows_real_messages() {
    let readme = readme();
    let invalid = copy_of("first-run");
    fs::write(
        invalid.path().join("data/run-3.csv"),
        "time,kelvin\n0.0,warm\n",
    )
    .unwrap();
    let missing = copy_of("matched-arrays");
    fs::remove_file(
        missing
            .path()
            .join("data/s2_t0.5/targets.h5"),
    )
    .unwrap();

    for copy in [invalid, missing] {
        let (code, _, message) =
            run(copy.path(), &["collect", CONFIG]);
        let message = portable(message);

        assert_eq!(code, Some(1));
        assert!(message.starts_with("error["), "{message}");
        assert!(readme.contains(message.trim_end()), "{message}");
    }
}

#[test]
fn every_file_that_the_readme_links_to_exists() {
    let readme = readme();
    let links: Vec<PathBuf> = readme
        .split("](")
        .skip(1)
        .filter_map(|rest| rest.split(')').next())
        .filter(|link| !link.starts_with("https://"))
        .map(|link| repository().join(link))
        .collect();

    assert!(links.len() >= EXAMPLES.len());
    for link in links {
        assert!(link.exists(), "{}", link.display());
    }
}
