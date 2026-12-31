//! The commands of the real program, from the outside: exit codes, the two
//! output channels, and what is left on disk.
//!
//! These tests start other processes, which inherit the open files of this
//! one. The HDF5 library locks the files it has open, so nothing here may
//! use that library. `cli_formats.rs` does.

mod common;

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use common::portable::portable;
use common::project::{
    CSV, NPY, Project, ROWS, STACK, collection, numbers, stream,
};
use dass::document::{
    Finding, Level, ManifestDocument, PlanDocument,
};

const TWO_FILES: &str = "max_files = 2";
const CONFIG: &str = "dass.toml";
const COMMANDS: [&[&str]; 4] = [
    &["plan"],
    &["validate"],
    &["collect", "--dry-run"],
    &["collect"],
];
/// The commands that need a free place for the output.
const WRITING: [&[&str]; 3] =
    [&["plan"], &["collect", "--dry-run"], &["collect"]];

fn dass() -> Command {
    Command::new(env!("CARGO_BIN_EXE_dass"))
}

/// Run the program in `directory`.
fn run<A: AsRef<OsStr>>(
    directory: &Path,
    arguments: impl IntoIterator<Item = A>,
) -> Output {
    dass()
        .args(arguments)
        .current_dir(directory)
        .output()
        .unwrap()
}

/// Run `command` with the configuration of `project`, in its directory.
fn run_in(project: &Project, command: &[&str]) -> Output {
    run(project.root(), command.iter().chain([&CONFIG]))
}

fn results(output: &Output) -> &str {
    str::from_utf8(&output.stdout).unwrap()
}

fn diagnostics(output: &Output) -> &str {
    str::from_utf8(&output.stderr).unwrap()
}

/// Require the exit code `code`, and a result only for success.
fn assert_exit(output: &Output, code: i32) {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert_eq!(output.stdout.is_empty(), code != 0, "{output:?}");
}

/// Return the path of everything below `directory`.
fn tree(directory: &Path) -> BTreeSet<PathBuf> {
    let mut found = BTreeSet::new();
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(tree(&path));
        }
        found.insert(path);
    }
    found
}

fn configure(project: &Project, text: &str) {
    fs::write(project.root().join(CONFIG), text).unwrap();
}

fn one_stream() -> String {
    collection(TWO_FILES, &[stream("a", CSV, ROWS)])
}

/// Three files of one stream, and their configuration.
fn valid_project() -> Project {
    let project = Project::new();
    for (sample, first) in [(1, 0), (2, 2), (10, 4)] {
        project.table(&format!("a-{sample}.x"), ",", [2, 1], first);
    }
    configure(&project, &one_stream());
    project
}

/// Files of two streams that must match, of which `b` has fewer.
fn unmatched_project(join: &str) -> Project {
    let project = Project::new();
    for name in ["a-1.x", "a-2.x", "a-3.x", "b-1.x"] {
        project.table(name, ",", [2, 1], 0);
    }
    let settings = format!("{ROWS}\njoin = \"{join}\"");
    let streams = ["a", "b"].map(|name| stream(name, CSV, &settings));
    configure(&project, &collection(TWO_FILES, &streams));
    project
}

#[test]
fn collect_writes_the_collection_and_names_it() {
    let project = valid_project();

    let output = run_in(&project, &["collect"]);

    assert_exit(&output, 0);
    assert_eq!(diagnostics(&output), "");
    assert_eq!(
        portable(results(&output)),
        "collection \"test\" is complete: streams: 1, records: 3, sources: 3\n./out\n"
    );
    assert_eq!(
        numbers(&project.frame("tables/a.parquet"), "c0"),
        [0.0, 1.0, 2.0, 3.0, 4.0, 5.0]
    );
}

#[test]
fn everything_but_collect_writes_nothing() {
    let project = valid_project();
    let before = tree(project.root());

    let [plan, again, dry_run, validate] = [
        &["plan"][..],
        &["plan"],
        &["collect", "--dry-run"],
        &["validate"],
    ]
    .map(|command| {
        let output = run_in(&project, command);
        assert_exit(&output, 0);
        assert_eq!(diagnostics(&output), "");
        output.stdout
    });

    assert_eq!(tree(project.root()), before);
    assert_eq!(plan, again);
    assert_eq!(plan, dry_run);
    assert_eq!(
        String::from_utf8(validate).unwrap(),
        "collection \"test\" is valid: streams: 1, records: 3, sources: 3\n"
    );
}

#[test]
fn the_plan_shows_order_positions_and_batches() {
    let project = valid_project();
    // No stream claims this file.
    fs::write(project.source("notes.txt"), "").unwrap();

    let output = run_in(&project, &["plan"]);

    let plan = portable(results(&output));
    for expected in [
        "collection \"test\" into ./out\n",
        "files found: 4, sources: 3\n",
        "source check: no\n",
        "records: 3\n  0: (sample=1)\n  1: (sample=2)\n  2: (sample=10)\n",
        "stream \"a\": concatenate along axis 0\n",
        "table a: 6 rows of [c0: f64]\n",
        "    record 0, positions 0..2: data/a-1.x\n    record 1, positions 2..4: data/a-2.x\n",
        "    record 2, positions 4..6: data/a-10.x\n",
    ] {
        assert!(plan.contains(expected), "{expected}\n{plan}");
    }
    let batches = plan
        .lines()
        .filter(|line| line.starts_with("  batch "));
    assert_eq!(batches.count(), 2);
}

#[test]
fn help_and_version_are_results() {
    let directory = Project::new();
    let usage =
        format!("Usage: dass{} plan", std::env::consts::EXE_SUFFIX);
    for (arguments, expected) in [
        (&["--version"][..], env!("CARGO_PKG_VERSION")),
        (&["--help"], "Exit codes:"),
        (&["help", "plan"], &usage),
        (&["collect", "--help"], "--dry-run"),
        // A stopped run cannot say what it left.
        (&["collect", "--help"], "Ctrl-C"),
        (&["collect", "--help"], "[default: 1]"),
        (&["validate", "--help"], "the output may exist already"),
    ] {
        let output = run(directory.root(), arguments);

        assert_exit(&output, 0);
        assert_eq!(diagnostics(&output), "");
        let text = results(&output);
        assert!(text.contains(expected), "{text}");
        assert!(text.ends_with('\n') && !text.ends_with("\n\n"));
    }
}

/// The number of workers is no fact about the collection, so nothing of what
/// is written or printed tells it.
#[test]
fn workers_change_nothing_that_can_be_seen() {
    let seen = |arguments: &[&str]| {
        let project = valid_project();
        let output = run_in(&project, arguments);
        assert_exit(&output, 0);
        assert_eq!(diagnostics(&output), "");
        let files = project.output().exists().then(|| {
            let mut files = project.contents();
            // It has the time of the run.
            let record = files.remove("collection.json").unwrap();
            let mut record: serde_json::Value =
                serde_json::from_slice(&record).unwrap();
            record["creation_time"] = 0.into();
            (files, record)
        });
        (results(&output).to_owned(), files)
    };

    for command in [
        &["plan"][..],
        &["validate"],
        &["export", "manifest"],
        &["collect"],
    ] {
        let expected = seen(command);
        for count in ["1", "8"] {
            let arguments = [command, &["--workers", count]].concat();
            assert_eq!(seen(&arguments), expected, "{arguments:?}");
        }
    }
}

#[test]
fn several_workers_report_all_unreadable_files_in_order() {
    let project = valid_project();
    for name in ["a-1.x", "a-10.x"] {
        fs::write(project.source(name), "c0\nword\n").unwrap();
    }

    let expected = run_in(&project, &["validate"]);
    let output = run_in(&project, &["validate", "--workers", "3"]);

    assert_exit(&output, 1);
    assert_eq!(diagnostics(&output), diagnostics(&expected));
}

#[test]
fn a_wrong_command_line_is_code_2() {
    let project = valid_project();
    for arguments in [
        &[][..],
        &["publish", CONFIG],
        &["plan"],
        &["plan", CONFIG, CONFIG],
        &["plan", "--dry-run", CONFIG],
    ] {
        let output = run(project.root(), arguments);

        assert_exit(&output, 2);
        assert!(diagnostics(&output).contains("Usage: dass"));
    }
    for count in
        ["0", "-1", "many", "65", "3000", "1e99", &"9".repeat(30)]
    {
        let option = format!("--workers={count}");
        let output = run(project.root(), ["plan", CONFIG, &option]);

        assert_exit(&output, 2);
        let text = diagnostics(&output);
        let expected = format!(
            "invalid value '{count}' for '--workers <NUMBER>': \
             expected a whole number from 1 to 64"
        );
        assert!(text.contains(&expected), "{text}");
    }
    project.assert_only_sources_and(&[CONFIG]);
}

#[test]
fn an_unusable_configuration_is_code_2_and_named() {
    let project = valid_project();
    let text = one_stream();
    let mut latin1 = text.clone().into_bytes();
    latin1.extend(b"# \xe9\n");
    for (content, code, detail) in [
        (
            text.replace("name =", "title ="),
            "config-structure",
            "`collection.title`",
        ),
        (
            text.replace("max_files = 2", "max_files = 0"),
            "config-number",
            "`batch.max_files`",
        ),
        ("[".to_owned(), "config-structure", "line 1"),
        (
            text.replace("parquet = { table", "hdf5 = { dataset")
                .replace("\"data\"", "\"missing\""),
            "config-output-of-tables",
            "`streams.a.output`",
        ),
        (
            text.replace("\"data\"", "\"missing\""),
            "root-unavailable",
            "missing",
        ),
    ]
    .map(|(text, code, detail)| (text.into_bytes(), code, detail))
    .into_iter()
    .chain([(latin1, "configuration-unreadable", "UTF-8")])
    {
        fs::write(project.root().join(CONFIG), content).unwrap();
        for command in COMMANDS {
            let output = run_in(&project, command);

            assert_exit(&output, 2);
            let message = diagnostics(&output);
            assert!(
                message.starts_with(&format!("error[{code}]: ")),
                "{message}"
            );
            assert!(message.contains(detail), "{message}");
        }
    }

    let output = run(project.root(), ["plan", "absent.toml"]);

    assert_exit(&output, 2);
    assert!(diagnostics(&output).contains("cannot read absent.toml"));
}

#[test]
fn an_existing_output_is_code_2_and_stays_as_it_is() {
    let project = valid_project();
    fs::create_dir(project.output()).unwrap();
    fs::write(project.output().join("notes"), "mine").unwrap();
    for command in WRITING {
        let output = run_in(&project, command);

        assert_exit(&output, 2);
        let message = diagnostics(&output);
        assert!(
            message.starts_with("error[output-exists]: "),
            "{message}"
        );
    }
    // The sources can still be checked.
    let output = run_in(&project, &["validate"]);
    assert_exit(&output, 0);
    assert_eq!(
        portable(diagnostics(&output)),
        "warning[output-exists]: output \"./out\" already exists\n\n"
    );
    let notes = project.output().join("notes");
    assert_eq!(tree(&project.output()), [notes.clone()].into());
    assert_eq!(fs::read(notes).unwrap(), b"mine");
}

#[test]
fn every_broken_rule_is_code_1_and_reported() {
    let project = unmatched_project("exact");
    for command in COMMANDS {
        let output = run_in(&project, command);

        assert_exit(&output, 1);
        let message = diagnostics(&output);
        for sample in [2, 3] {
            let expected = format!(
                "Missing tags (sample={sample}) from stream \"b\"."
            );
            assert!(message.contains(&expected), "{message}");
        }
        assert_eq!(message.matches("error[").count(), 2);
        project.assert_only_sources_and(&[CONFIG]);
    }
}

/// What `examples/all-settings` says about `join`. Two streams each have a
/// record that the other one lacks.
#[test]
fn join_says_what_becomes_of_a_record_that_a_stream_lacks() {
    for (a, b, expected) in [
        // One stream allows that its own record is lost, but not the other.
        (
            "inner",
            "exact",
            Err("Missing tags (sample=2) from stream \"a\"."),
        ),
        ("inner", "inner", Ok(["1"].as_slice())),
        // This stream may lack records, and those that only it has are lost.
        ("left", "exact", Ok(&["1", "2"])),
        ("left", "inner", Ok(&["1", "2"])),
        (
            "exact",
            "exact",
            Err("Missing tags (sample=3) from stream \"b\"."),
        ),
    ] {
        let project = Project::new();
        for name in ["a-1.x", "a-3.x", "b-1.x", "b-2.x"] {
            project.table(name, ",", [2, 1], 0);
        }
        let streams = [("a", a), ("b", b)].map(|(name, join)| {
            let settings = format!("{ROWS}\njoin = \"{join}\"");
            stream(name, CSV, &settings)
        });
        configure(&project, &collection(TWO_FILES, &streams));

        let output = run_in(&project, &["export", "plan"]);

        match expected {
            Ok(samples) => {
                assert_exit(&output, 0);
                let plan = PlanDocument::from_json(results(&output))
                    .unwrap();
                let records: Vec<_> = plan
                    .records
                    .iter()
                    .map(|tags| tags["sample"].as_str())
                    .collect();
                assert_eq!(records, samples, "{a} and {b}");
                assert!(
                    diagnostics(&output).contains("(sample=3)"),
                    "{output:?}"
                );
            }
            Err(message) => {
                assert_exit(&output, 1);
                assert!(
                    diagnostics(&output).contains(message),
                    "{a} and {b}: {output:?}"
                );
            }
        }
    }
}

#[test]
fn malformed_sources_are_code_1_and_all_reported() {
    let project = valid_project();
    for name in ["a-2.x", "a-10.x"] {
        fs::write(project.source(name), "c0\n1\nx\n").unwrap();
    }
    fs::write(project.source("a-none.x"), "").unwrap();

    let output = run_in(&project, &["collect"]);

    assert_exit(&output, 1);
    let message = diagnostics(&output);
    for name in ["a-2.x", "a-10.x", "a-none.x"] {
        assert!(message.contains(name), "{message}");
    }
    assert_eq!(message.matches("error[").count(), 3, "{message}");
    project.assert_only_sources_and(&[CONFIG]);
}

/// One document as the result, and one object in each line for the rest.
#[test]
fn programs_get_json_for_results_and_findings() {
    let json = |text: &str| -> serde_json::Value {
        serde_json::from_str(text).unwrap()
    };
    let project = valid_project();
    fs::write(project.source("notes.txt"), "").unwrap();
    let plan = run_in(&project, &["plan", "--format", "json"]);
    assert_exit(&plan, 0);
    let planned = json(results(&plan));
    assert_eq!(planned["schema_version"], 1);
    // The file that no stream uses counts too.
    assert_eq!(planned["files_found"], 4);
    PlanDocument::from_json(&planned["plan"].to_string()).unwrap();
    let valid = run_in(&project, &["--format", "json", "validate"]);
    assert_eq!(json(results(&valid))["output"], json("null"));
    let collected = run_in(&project, &["collect", "--format=json"]);
    assert_exit(&collected, 0);
    let result = json(results(&collected));
    assert_eq!(result["schema_version"], 1);
    assert_eq!(result["output"], planned["output"]);
    assert!(
        result["output"]
            .as_str()
            .unwrap()
            .ends_with("out")
    );

    let taken = run_in(&project, &["collect", "--format", "json"]);
    assert_exit(&taken, 2);
    assert_eq!(json(diagnostics(&taken))["code"], "output-exists");

    let project = unmatched_project("exact");
    let output = run_in(&project, &["plan", "--format", "json"]);
    assert_exit(&output, 1);
    assert_eq!(results(&output), "");
    let findings: Vec<Finding> = diagnostics(&output)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let texts: Vec<_> = findings
        .iter()
        .map(|finding| {
            assert_eq!(finding.collection.as_deref(), Some("test"));
            format!("{finding}\n\n")
        })
        .collect();
    let text = run_in(&project, &["plan"]);
    assert_eq!(texts.concat(), diagnostics(&text));
}

/// Only the channel for diagnostics gets more, and only when it is asked to.
#[test]
fn quiet_and_verbose_do_not_change_the_result() {
    let project = unmatched_project("inner");
    let plan = |arguments: &[&str]| {
        let output =
            run_in(&project, &[&["plan"], arguments].concat());
        assert_exit(&output, 0);
        output
    };
    let normal = plan(&[]);
    assert!(diagnostics(&normal).starts_with("warning["));
    assert!(!diagnostics(&normal).contains("INFO"));

    let quiet = plan(&["-q"]);
    let steps = plan(&["-v"]);
    let files = plan(&["-vv"]);

    for output in [&quiet, &steps, &files] {
        assert_eq!(results(output), results(&normal));
    }
    assert_eq!(diagnostics(&quiet), "");
    let steps = diagnostics(&steps);
    assert!(steps.contains("found=4 accepted=4"), "{steps}");
    assert!(steps.contains("warning["), "{steps}");
    assert!(!steps.contains("a-1.x"), "{steps}");
    assert!(diagnostics(&files).contains("a-1.x"));

    // Every line is JSON then, also those of events.
    let json = plan(&["-v", "--format", "json"]);
    for line in diagnostics(&json).lines() {
        serde_json::from_str::<serde_json::Value>(line).unwrap();
    }
    fs::remove_file(project.source("a-1.x")).unwrap();
    fs::remove_file(project.source("b-1.x")).unwrap();
    let failed = run_in(&project, &["plan", "--quiet"]);
    assert_exit(&failed, 1);
    assert!(diagnostics(&failed).starts_with("error["));
    let both = run_in(&project, &["plan", "-q", "-v"]);
    assert_exit(&both, 2);
}

/// Three streams that use the same files: `a` needs a number, `b` wants
/// another form, and `c` excludes one file.
fn explained_project() -> Project {
    let project = valid_project();
    let a = stream("a", CSV, ROWS);
    let c = a
        .replace("[streams.a]", "[streams.c]")
        .replace("\"a\" }", "\"c\" }")
        .replace("include", "exclude = [\"a-2.x\"]\ninclude")
        + "join = \"left\"\n";
    let b = a
        .replace("[streams.a]", "[streams.b]")
        .replace("\"a\" }", "\"b\" }")
        .replace("a-", "b-")
        + "join = \"left\"\n";
    configure(&project, &collection(TWO_FILES, &[a, b, c]));
    project
}

fn explain(project: &Project, arguments: &[&str]) -> Output {
    run(
        project.root(),
        ["explain", CONFIG]
            .iter()
            .chain(arguments),
    )
}

#[test]
fn explain_shows_the_place_or_the_step_that_a_file_fails() {
    let project = explained_project();

    let output = explain(&project, &["data/a-10.x"]);
    assert_exit(&output, 0);
    assert_eq!(diagnostics(&output), "");
    assert_eq!(
        results(&output),
        "a-10.x below source root data\nsearch: found\n\n\
         stream \"a\": accepted\n  tag sample: \"10\" is 10\n  \
         place: record 2, positions 4..6 on axis 0 of a\n\n\
         stream \"b\": no include glob selects it\n\n\
         stream \"c\": accepted\n  tag sample: \"10\" is 10\n  \
         place: record 2, positions 2..4 on axis 0 of c\n"
    );
    let output = explain(&project, &["data/a-2.x"]);
    assert!(
        results(&output).ends_with(
            "stream \"c\": selected, but an exclude glob removes it\n"
        ),
        "{output:?}"
    );

    // Names are judged without a file. The second one has a tag that is no
    // number, and the third one lacks the form of the pattern.
    for (file, expected) in [
        ("data/a-011.x", "tag sample: \"011\" is 11\n  place: none"),
        ("data/a-99999999999999999999.x", "rejected [tag-"),
        ("data/a-1.y", "rejected [candidate-pattern-mismatch]"),
    ] {
        let output = explain(&project, &[file]);
        assert_exit(&output, 0);
        let text = results(&output);
        assert!(text.contains("search: nothing is there"), "{text}");
        assert!(text.contains(expected), "{text}");
    }
    for file in [CONFIG, "../elsewhere.x", "/a-1.x"] {
        let output = explain(&project, &[file]);
        assert_exit(&output, 0);
        assert_eq!(
            results(&output),
            format!(
                "{file} is not below a source root as it is written; a file that is reached through a link has to be named by the path of the link\n"
            )
        );
    }
}

/// The root is given by a path with `..`, so it can be compared only after
/// that is resolved, which the system refuses for a path that is not there.
#[test]
fn explain_finds_the_root_of_a_file_whose_directory_is_missing() {
    let project = valid_project();
    let folder = project.root().join("conf");
    fs::create_dir(&folder).unwrap();
    let text = one_stream().replace("\"data\"", "\"../data\"");
    fs::write(folder.join(CONFIG), text).unwrap();
    let explained = |file: &str| {
        let output =
            run(project.root(), ["explain", "conf/dass.toml", file]);
        assert_exit(&output, 0);
        results(&output).to_owned()
    };

    for (file, place) in [
        ("data/a-7.x", "a-7.x"),
        ("data/new/a-7.x", "new/a-7.x"),
        ("data/new/deep/a-7.x", "new/deep/a-7.x"),
    ] {
        let text = explained(file);
        assert!(
            text.starts_with(&format!("{place} below source root ")),
            "{text}"
        );
        assert!(text.contains("search: nothing is there"), "{text}");
        assert!(text.contains("stream \"a\": "), "{text}");
    }
    // A missing directory beside the root is not below it.
    assert!(explained("new/a-7.x").contains("is not below"));
}

/// The answer about the path stays, although nothing can be collected.
#[test]
fn explain_works_for_a_collection_that_cannot_be_planned() {
    let project = unmatched_project("exact");

    let output =
        explain(&project, &["data/a-2.x", "--format", "json"]);

    assert_exit(&output, 0);
    let found: serde_json::Value =
        serde_json::from_str(results(&output)).unwrap();
    assert_eq!(found["source"]["root"], "data");
    let stream = &found["streams"][0];
    assert_eq!(stream["verdict"], "accepted");
    assert_eq!(stream["tags"]["sample"]["value"], "2");
    assert_eq!(stream["place"]["kind"], "no-plan");
    let finding: Finding = serde_json::from_str(
        diagnostics(&output)
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(finding.severity, Level::Warning);

    let project = unmatched_project("inner");
    let output = explain(&project, &["data/a-2.x"]);
    assert!(
        results(&output)
            .contains("place: none, because another stream lacks"),
        "{output:?}"
    );
}

/// A collection that exists already can still be described.
#[test]
fn exports_are_the_versioned_documents() {
    let project = valid_project();
    assert_exit(&run_in(&project, &["collect"]), 0);

    let plan = run_in(&project, &["export", "plan"]);
    assert_exit(&plan, 0);
    let plan = PlanDocument::from_json(results(&plan)).unwrap();
    let manifest = run_in(&project, &["export", "manifest"]);
    assert_exit(&manifest, 0);
    let manifest =
        ManifestDocument::from_json(results(&manifest)).unwrap();

    assert_eq!(plan.records.len(), 3);
    let paths: Vec<_> = manifest
        .sources
        .iter()
        .map(|source| source.source.path.as_str())
        .collect();
    assert_eq!(paths, ["a-1.x", "a-2.x", "a-10.x"]);
}

#[test]
fn inspect_tells_what_a_collection_contains() {
    let project = valid_project();
    assert_exit(&run_in(&project, &["collect"]), 0);
    let inspect = |arguments: &[&str]| {
        run(project.root(), ["inspect"].iter().chain(arguments))
    };

    let output = inspect(&["out"]);
    assert_exit(&output, 0);
    assert_eq!(diagnostics(&output), "");
    let text = results(&output);
    assert!(
        text.starts_with("collection \"test\" in out is complete\n"),
        "{text}"
    );
    assert!(
        text.ends_with(
            "records: 3\n\nstream \"a\": 3 sources\n  table tables/a.parquet: 6 rows of (c0 f64)\n"
        ),
        "{text}"
    );
    let output = inspect(&["out", "--format", "json"]);
    let found: serde_json::Value =
        serde_json::from_str(results(&output)).unwrap();
    assert_eq!(found["schema_version"], 1);
    assert_eq!(found["streams"][0]["sources"], 3);
    assert_eq!(found["streams"][0]["content"]["rows"], 6);

    for wrong in ["elsewhere", CONFIG] {
        let output = inspect(&[wrong]);
        assert_exit(&output, 2);
        assert!(
            diagnostics(&output).starts_with("error[output-file]: ")
        );
    }
    let foreign = inspect(&["data"]);
    assert_exit(&foreign, 1);
    assert_eq!(
        diagnostics(&foreign),
        "error[collection-absent]: data is no collection: it has no collection.json\n\n"
    );
    fs::remove_file(
        project
            .output()
            .join("tables/a.parquet"),
    )
    .unwrap();
    let damaged = inspect(&["out"]);
    assert_exit(&damaged, 1);
    assert_eq!(
        diagnostics(&damaged),
        "error[collection-damaged]: the collection is damaged:\n- \"tables/a.parquet\" is missing\n\n"
    );
}

/// File managers and people put files of their own into a directory. That
/// changes nothing in the collection.
#[test]
fn inspect_warns_of_foreign_files_and_goes_on() {
    let project = valid_project();
    assert_exit(&run_in(&project, &["collect"]), 0);
    let inspect = |arguments: &[&str]| {
        let output =
            run(project.root(), ["inspect"].iter().chain(arguments));
        assert_exit(&output, 0);
        output
    };
    let intact = inspect(&["out"]);
    fs::write(project.output().join(".DS_Store"), "").unwrap();
    fs::write(project.output().join("tables/notes"), "").unwrap();

    let text = inspect(&["out"]);
    let json = inspect(&["out", "--format", "json"]);
    let quiet = inspect(&["out", "-q"]);

    assert_eq!(results(&text), results(&intact));
    assert_eq!(
        portable(diagnostics(&text)),
        "warning[foreign-files]: not part of the collection:\n- .DS_Store\n- tables/notes\n\n"
    );
    let finding: Finding =
        serde_json::from_str(diagnostics(&json)).unwrap();
    assert_eq!(finding.severity, Level::Warning);
    assert_eq!(finding.collection.as_deref(), Some("test"));
    let paths: Vec<_> = finding
        .paths
        .iter()
        .map(|location| Path::new(&location.path))
        .collect();
    assert_eq!(
        paths,
        [Path::new("out/.DS_Store"), Path::new("out/tables/notes")]
    );
    assert_eq!(diagnostics(&quiet), "");
}

/// The run stopped right before the last step, so only the name of the
/// directory tells that something is missing.
#[test]
fn inspect_knows_an_unnamed_collection_from_inside() {
    let project = valid_project();
    assert_exit(&run_in(&project, &["collect"]), 0);
    let staging = project.root().join("out.dass-staging");
    fs::rename(project.output(), &staging).unwrap();

    for (directory, path) in [
        (project.root(), "out.dass-staging"),
        (&staging, "."),
        (&staging, "tables/.."),
    ] {
        let output = run(directory, ["inspect", path]);

        assert_exit(&output, 1);
        assert_eq!(
            diagnostics(&output),
            format!(
                "error[collection-incomplete]: the collection in {path} is incomplete: everything is written, but the directory did not get its final name\n\n"
            )
        );
    }
}

#[test]
fn inspect_shows_where_the_tags_are() {
    let project = valid_project();
    let settings = format!("{ROWS}\ntag_output = \"companion\"");
    let streams = [stream("a", CSV, &settings)];
    configure(&project, &collection(TWO_FILES, &streams));
    assert_exit(&run_in(&project, &["collect"]), 0);
    let place = "tables/a.tags.parquet";

    let text = run(project.root(), ["inspect", "out"]);
    let json =
        run(project.root(), ["inspect", "out", "--format", "json"]);

    assert!(results(&text).ends_with(&format!("  tags: {place}\n")));
    let found: serde_json::Value =
        serde_json::from_str(results(&json)).unwrap();
    assert_eq!(found["streams"][0]["tags"], place);
}

/// Such a value is found only when the array is loaded, but it is the same
/// kind of fault as a wrong number in a table, which planning finds.
#[test]
fn a_wrong_value_is_code_1_whenever_it_is_found() {
    let project = Project::new();
    project.npy("a-1.x", &ndarray::arr1(&[true, false]));
    let source = project.source("a-1.x");
    let mut content = fs::read(&source).unwrap();
    *content.last_mut().unwrap() = 2;
    fs::write(source, content).unwrap();
    configure(
        &project,
        &collection(TWO_FILES, &[stream("a", NPY, STACK)]),
    );

    assert_exit(&run_in(&project, &["plan"]), 0);
    let output = run_in(&project, &["collect"]);

    assert_exit(&output, 1);
    let message = portable(diagnostics(&output));
    assert!(message.contains("data/a-1.x"), "{message}");
    assert!(message.contains("note: no collection was made"));
}

#[test]
fn the_plan_describes_datasets_and_companions() {
    let project = Project::new();
    for sample in [1, 2, 3] {
        let values = ndarray::Array2::<f64>::zeros((4, 8));
        project.npy(&format!("a-{sample}.x"), &values);
        let empty = ndarray::Array1::<f64>::zeros(0);
        project.npy(&format!("c-{sample}.x"), &empty);
    }
    let packed = stream(
        "a",
        NPY,
        &format!("{STACK}\ntag_output = \"companion\""),
    )
    .replace(
        "\"/data/a\"",
        "\"/data/a\", chunk_shape = [1, 2, 8], compression = { deflate = 4 }",
    );
    let direct = stream("b", NPY, STACK).replace("\"b-", "\"a-");
    let streams = [packed, direct, stream("c", NPY, STACK)];
    configure(&project, &collection(TWO_FILES, &streams));

    let output = run_in(&project, &["plan"]);

    assert_exit(&output, 0);
    let plan = results(&output);
    for expected in [
        "  dataset /data/a: f64 [3, 4, 8], chunks [1, 2, 8], deflate 4\n  tags are written beside it\n  batch 0, at most 163840 bytes to load\n",
        "  dataset /data/b: f64 [3, 4, 8], chunks [3, 4, 8], not compressed\n  batch 0, at most 163840 bytes to load\n",
        "  dataset /data/c: f64 [3, 0], not chunked, not compressed\n",
        "  batch 1, at most 81920 bytes to load\n",
    ] {
        assert!(plan.contains(expected), "{expected}\n{plan}");
    }
    // The arrays take 768 bytes for each stream, and the tags 24.
    let size = |name: &str| {
        plan.lines()
            .find_map(|line| line.strip_prefix(name))
            .unwrap()
            .to_owned()
    };
    assert_eq!(size("estimated output size: "), "1560 bytes");
}

#[test]
fn a_collection_records_when_it_was_made() {
    let now = || {
        std::time::UNIX_EPOCH
            .elapsed()
            .unwrap()
            .as_secs()
    };
    let project = valid_project();
    let before = now();

    assert_exit(&run_in(&project, &["collect"]), 0);

    let record =
        fs::read(project.output().join("collection.json")).unwrap();
    let record: serde_json::Value =
        serde_json::from_slice(&record).unwrap();
    let created = record["creation_time"]
        .as_u64()
        .unwrap();
    assert!((before..=now()).contains(&created), "{created}");
    assert_eq!(record["tool_version"], env!("CARGO_PKG_VERSION"));
}

/// Unlike an output that exists, a place that cannot be used is a mistake
/// in the configuration, whatever the command.
#[test]
fn an_output_without_a_parent_is_code_2_for_every_command() {
    let project = valid_project();
    let text = one_stream()
        .replace("output = \"out\"", "output = \"no/out\"");
    configure(&project, &text);
    for command in COMMANDS {
        let output = run_in(&project, command);

        assert_exit(&output, 2);
        let message = diagnostics(&output);
        assert!(
            message.starts_with("error[output-parent-missing]: "),
            "{message}"
        );
    }
}

#[cfg(unix)]
#[test]
fn entries_that_are_no_files_are_named() {
    let project = valid_project();
    let link = project.source("a-3.x");
    std::os::unix::fs::symlink("a-1.x", link).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(
        project.source("a-4.x"),
    )
    .unwrap();

    let output = run_in(&project, &["validate"]);

    assert_exit(&output, 0);
    assert_eq!(
        diagnostics(&output),
        "warning[link-skipped]: symbolic link not followed: data/a-3.x\n\n\
         warning[special-file-skipped]: not a regular file: data/a-4.x\n\n"
    );
}

#[test]
fn warnings_are_no_part_of_the_result() {
    let project = unmatched_project("inner");

    let output = run_in(&project, &["plan"]);

    assert_exit(&output, 0);
    assert!(results(&output).contains("records left out: 2\n"));
    assert!(!results(&output).contains("warning"));
    let warnings = portable(diagnostics(&output));
    assert_eq!(warnings.matches("warning[").count(), 2);
    assert!(warnings.contains("data/a-3.x"), "{warnings}");
}

/// The place of the configuration decides where files are, and neither its
/// spelling nor the working directory changes the output.
#[test]
fn a_configuration_means_the_same_from_everywhere() {
    let elsewhere = Project::new();
    let project = valid_project();
    let root = project.root();
    let name = root.file_name().unwrap();
    let data = root.join("data");
    let mut collected = Vec::new();
    for (directory, path) in [
        (root, PathBuf::from(CONFIG)),
        (root, Path::new(".").join(CONFIG)),
        (&data, Path::new("..").join(CONFIG)),
        (root.parent().unwrap(), Path::new(name).join(CONFIG)),
        (elsewhere.root(), root.join(CONFIG)),
    ] {
        let output =
            run(directory, [OsStr::new("collect"), path.as_ref()]);

        assert_exit(&output, 0);
        // The last line is the path for the next program.
        let printed = results(&output).lines().last().unwrap();
        assert_eq!(
            directory
                .join(printed)
                .canonicalize()
                .unwrap(),
            project.output().canonicalize().unwrap()
        );
        collected.push(
            ["tables/a.parquet", "index/provenance.parquet"].map(
                |file| fs::read(project.output().join(file)).unwrap(),
            ),
        );
        fs::remove_dir_all(project.output()).unwrap();
    }
    assert!(
        collected
            .iter()
            .all(|files| *files == collected[0])
    );
    elsewhere.assert_nothing_written();
}

#[test]
fn a_reader_that_stops_early_is_no_failure() {
    let project = valid_project();
    for command in COMMANDS {
        let (reader, writer) = io::pipe().unwrap();
        drop(reader);

        let output = dass()
            .args(command)
            .arg(CONFIG)
            .current_dir(project.root())
            .stdout(writer)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
            .wait_with_output()
            .unwrap();

        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(diagnostics(&output), "");
    }
    assert!(project.output().is_dir());
}

#[test]
fn unread_diagnostics_do_not_change_the_exit_code() {
    let project = unmatched_project("exact");
    let (reader, writer) = io::pipe().unwrap();
    drop(reader);

    let status = dass()
        .args(["plan", CONFIG])
        .current_dir(project.root())
        .stderr(writer)
        .status()
        .unwrap();

    assert_eq!(status.code(), Some(1));
}

/// Require that the run does its work although its events have no place.
fn assert_collects_without_events(events: impl Fn() -> Stdio) {
    for format in ["text", "json"] {
        let project = valid_project();

        let status = dass()
            .args(["collect", "-vv", "--format", format, CONFIG])
            .current_dir(project.root())
            .stdout(Stdio::null())
            .stderr(events())
            .status()
            .unwrap();

        assert_eq!(status.code(), Some(0), "{format}");
        project.assert_only_sources_and(&[CONFIG, "out"]);
        let output = run(project.root(), ["inspect", "out"]);
        assert_exit(&output, 0);
    }
}

#[test]
fn a_reader_that_leaves_does_not_stop_a_verbose_run() {
    assert_collects_without_events(|| {
        let (reader, writer) = io::pipe().unwrap();
        drop(reader);
        writer.into()
    });
}

#[cfg(target_os = "linux")]
#[test]
fn a_full_disk_for_the_events_does_not_stop_a_verbose_run() {
    assert_collects_without_events(|| {
        fs::File::create("/dev/full")
            .unwrap()
            .into()
    });
}

#[cfg(target_os = "linux")]
#[test]
fn a_result_that_cannot_be_written_is_code_3() {
    let project = valid_project();
    for command in COMMANDS {
        let output = dass()
            .args(command)
            .arg(CONFIG)
            .current_dir(project.root())
            .stdout(fs::File::create("/dev/full").unwrap())
            .output()
            .unwrap();

        assert_exit_without_result(
            &output,
            "error[result]: the command succeeded, ",
        );
    }
    // The collection is complete all the same, and the message says so.
    assert!(
        project
            .output()
            .join("collection.json")
            .is_file()
    );
}

#[cfg(target_os = "linux")]
fn assert_exit_without_result(output: &Output, start: &str) {
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let message = diagnostics(output);
    assert!(message.starts_with(start), "{message}");
}

#[cfg(unix)]
mod unix {
    use std::io::Read as _;
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::os::unix::net::UnixListener;

    use super::*;

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .unwrap();
    }

    #[test]
    fn explain_says_why_the_search_passes_a_file_by() {
        let project = valid_project();
        let data = project.root().join("data");
        fs::write(data.join(".a-3.x"), "").unwrap();
        fs::create_dir(data.join("a-4.x")).unwrap();
        symlink("a-1.x", data.join("a-5.x")).unwrap();
        let _socket = UnixListener::bind(data.join("a-6.x")).unwrap();
        symlink(&data, project.root().join("d")).unwrap();

        for (file, expected) in [
            ("data/.a-3.x", "search: not looked at"),
            ("data/a-4.x", "search: it is a directory"),
            ("data/a-5.x", "search: it is a symbolic link"),
            ("data/a-6.x", "search: it is no regular file"),
            // Another way to the same place.
            ("d/a-1.x", "search: found"),
        ] {
            let output = explain(&project, &[file]);

            assert_exit(&output, 0);
            let text = results(&output);
            assert!(text.contains(expected), "{file}: {text}");
            let place = match file {
                "data/.a-3.x" => "no include glob selects it",
                "d/a-1.x" => "place: record 0, ",
                _ => "place: none, because the search does not find",
            };
            assert!(text.contains(place), "{file}: {text}");
        }
    }

    /// A link has a name of its own, which says nothing about the state of
    /// the directory behind it.
    #[test]
    fn inspect_judges_the_directory_and_not_the_link_to_it() {
        let project = valid_project();
        assert_exit(&run_in(&project, &["collect"]), 0);
        let named = project.root().join("link.dass-staging");
        symlink("out", &named).unwrap();
        let inspect = |path| run(project.root(), ["inspect", path]);
        assert_exit(&inspect("link.dass-staging"), 0);

        fs::rename(
            project.output(),
            project.root().join("x.dass-staging"),
        )
        .unwrap();
        symlink("x.dass-staging", project.output()).unwrap();

        let output = inspect("out");
        assert_exit(&output, 1);
        assert!(
            diagnostics(&output).contains("in out is incomplete: "),
            "{output:?}"
        );
    }

    #[test]
    fn a_skipped_link_is_a_warning() {
        let project = valid_project();
        symlink("a-1.x", project.source("a-3.x")).unwrap();

        let output = run_in(&project, &["validate"]);

        assert_exit(&output, 0);
        assert_eq!(
            diagnostics(&output),
            "warning[link-skipped]: symbolic link not followed: data/a-3.x\n\n"
        );
    }

    /// One finding that is worth code 1 stands beside the unreadable file.
    #[test]
    fn an_unreadable_source_is_code_3() {
        let project = valid_project();
        fs::write(project.source("a-2.x"), "c0\nx\n").unwrap();
        let locked = project.source("a-1.x");
        set_mode(&locked, 0o000);
        // The superuser can read everything, so there is nothing to test.
        if fs::File::open(&locked).is_ok() {
            return;
        }
        for command in COMMANDS {
            let output = run_in(&project, command);

            assert_exit(&output, 3);
            let message = diagnostics(&output);
            assert_eq!(message.matches("error[").count(), 2);
            assert!(message.contains("a-1.x"), "{message}");
            project.assert_only_sources_and(&[CONFIG]);
        }
    }

    /// The program waits until somebody reads its many warnings, and by then
    /// another run has started.
    #[test]
    fn the_directory_of_another_run_is_not_offered_for_removal() {
        const PIPE_CAPACITY: usize = 1 << 16;
        const LINKS: usize = 600;
        let project = valid_project();
        let long = "l".repeat(200);
        assert!(LINKS * long.len() > PIPE_CAPACITY);
        for link in 0..LINKS {
            symlink(
                "a-1.x",
                project.source(&format!("{long}{link}")),
            )
            .unwrap();
        }
        let mut late = dass()
            .args(["collect", CONFIG])
            .current_dir(project.root())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The first warning comes after the place was found to be free.
        let mut warnings = late.stderr.take().unwrap();
        let mut first = [0];
        warnings.read_exact(&mut first).unwrap();
        let staging = project.root().join("out.dass-staging");
        fs::create_dir(&staging).unwrap();

        let mut message = String::new();
        warnings
            .read_to_string(&mut message)
            .unwrap();

        assert_eq!(late.wait().unwrap().code(), Some(2));
        assert!(
            message.contains("error[output-unfinished]: "),
            "{message}"
        );
        assert!(!message.contains("note: "), "{message}");
        assert!(!message.contains("remove"), "{message}");
        assert!(staging.is_dir());
    }

    #[test]
    fn a_failed_run_names_what_it_left_behind() {
        let project = valid_project();
        // An ignored signal stays ignored in the program that replaces the
        // shell, so that every write to a file returns an error instead.
        let output = Command::new("sh")
            .args([
                "-c",
                "trap '' XFSZ; ulimit -f 0; exec \"$0\" collect \"$1\"",
            ])
            .args([env!("CARGO_BIN_EXE_dass"), CONFIG])
            .current_dir(project.root())
            .output()
            .unwrap();

        assert_exit(&output, 3);
        assert!(!project.output().exists());
        let left: Vec<_> = fs::read_dir(project.root())
            .unwrap()
            .map(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .into_string()
                    .unwrap()
            })
            .filter(|name| name != "data" && name != CONFIG)
            .collect();
        let [staging] = &left[..] else {
            panic!("{left:?}");
        };
        let message = diagnostics(&output);
        assert!(message.starts_with("error["), "{message}");
        assert!(
            message.contains(&format!(
                "note: no collection was made; ./{staging} contains"
            )),
            "{message}"
        );

        // The next run does not touch it, and says how to go on.
        for command in WRITING {
            let output = run_in(&project, command);

            assert_exit(&output, 2);
            let message = diagnostics(&output);
            assert!(
                message.starts_with("error[output-unfinished]: "),
                "{message}"
            );
            assert!(message.contains(staging), "{message}");
        }
        let output = run_in(&project, &["validate"]);
        assert_exit(&output, 0);
        assert!(
            diagnostics(&output)
                .starts_with("warning[output-unfinished]: ")
        );
        fs::remove_dir_all(project.root().join(staging)).unwrap();
        assert_exit(&run_in(&project, &["collect"]), 0);
    }
}

/// Byte after byte of the description of a Parquet file is damaged until the
/// library panics for it. That is an error of the file like any other, so
/// the message that Rust prints for a panic must not come before it.
#[test]
fn a_panic_of_a_library_is_reported_once_and_as_json() {
    /// The text of one of the panics.
    const REASON: &str = "thrift bool field";
    /// A part of the place where the library panics.
    const LIBRARY: &str = "polars-parquet";
    /// The number of bytes that describe the file, and a mark after them.
    const END: usize = 8;
    let project = valid_project();
    assert_exit(&run_in(&project, &["collect"]), 0);
    let path = project
        .output()
        .join("tables/a.parquet");
    let intact = fs::read(&path).unwrap();
    let end = intact.len() - END;
    let length = intact[end..].first_chunk().unwrap();
    let start =
        end - usize::try_from(u32::from_le_bytes(*length)).unwrap();

    let reported = (start..end).any(|position| {
        let mut bytes = intact.clone();
        bytes[position] = 0x35;
        fs::write(&path, bytes).unwrap();
        let output = run(
            project.root(),
            ["inspect", "out", "--format", "json"],
        );
        let findings: Vec<Finding> = diagnostics(&output)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let texts: Vec<_> = findings
            .iter()
            .map(|finding| finding.message.as_str())
            .filter(|text| text.contains(REASON))
            .collect();
        if let [text, more @ ..] = &texts[..] {
            assert!(more.is_empty(), "{texts:?}");
            assert!(text.contains(LIBRARY), "{text}");
            assert!(text.contains(".rs:"), "{text}");
        }
        !texts.is_empty()
    });

    assert!(reported, "no damage makes the library panic");
}
