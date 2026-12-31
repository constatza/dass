#[cfg(unix)]
mod unix;

use dass_domain::diagnostic::DiagnosticCause;
use tempfile::TempDir;

use super::*;

/// A new directory with these empty files, given with `/` as separator.
fn tree(files: &[&str]) -> TempDir {
    let directory = TempDir::new().unwrap();
    for file in files {
        write(&directory.path().join(file), "");
    }
    directory
}

/// Write a file and the directories that lead to it.
fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn spec(path: impl Into<PathBuf>, policy: WalkPolicy) -> RootSpec {
    RootSpec {
        path: path.into(),
        policy,
    }
}

/// Walk one root and return the relative paths found, with `/`.
fn found(root: &Path, policy: WalkPolicy) -> Vec<String> {
    relative(&walk_one(root, policy).unwrap())
}

fn walk_one(
    root: &Path,
    policy: WalkPolicy,
) -> Result<Walked, NonEmpty<WalkError>> {
    walk(&NonEmpty::new(spec(root, policy)), &[])
}

fn relative(walked: &Walked) -> Vec<String> {
    names(&walked.files)
}

/// The paths below their roots, with `/` as separator.
fn names(paths: &[SourcePath]) -> Vec<String> {
    paths
        .iter()
        .map(|file| {
            let parts: Vec<_> = file
                .relative()
                .iter()
                .map(|part| part.to_str().unwrap())
                .collect();
            parts.join("/")
        })
        .collect()
}

fn codes(
    result: Result<Walked, NonEmpty<WalkError>>,
) -> Vec<&'static str> {
    result
        .unwrap_err()
        .iter()
        .map(DiagnosticCause::code)
        .collect()
}

fn defaults() -> WalkPolicy {
    WalkPolicy::default()
}

#[test]
fn files_of_all_directories_are_sorted_by_path() {
    let root =
        tree(&["b.csv", "a/2.csv", "a/1.csv", "a/x/0.csv", "0"]);

    assert_eq!(
        found(root.path(), defaults()),
        ["0", "a/1.csv", "a/2.csv", "a/x/0.csv", "b.csv"]
    );
}

#[test]
fn depth_counts_levels_of_directories() {
    let root = tree(&["0.csv", "a/1.csv", "a/b/2.csv"]);
    let at_depth = |depth| {
        found(
            root.path(),
            WalkPolicy {
                depth,
                ..defaults()
            },
        )
    };

    assert_eq!(at_depth(TraversalDepth::ROOT_ONLY), ["0.csv"]);
    assert_eq!(
        at_depth(TraversalDepth::AtMost(
            NonZeroUsize::new(2).unwrap()
        )),
        ["0.csv", "a/1.csv"]
    );
}

#[test]
fn hidden_entries_are_found_only_on_request() {
    let root = tree(&[".hidden.csv", ".cache/a.csv", "b.csv"]);

    assert_eq!(found(root.path(), defaults()), ["b.csv"]);
    assert_eq!(
        found(
            root.path(),
            WalkPolicy {
                hidden: HiddenFiles::Include,
                ..defaults()
            }
        ),
        [".cache/a.csv", ".hidden.csv", "b.csv"]
    );
}

#[test]
fn hidden_root_is_walked() {
    let parent = tree(&[".data/a.csv"]);

    assert_eq!(
        found(&parent.path().join(".data"), defaults()),
        ["a.csv"]
    );
}

#[test]
fn ignore_files_of_other_tools_change_nothing() {
    let parent = tree(&["data/a.csv", "data/b/c.csv"]);
    fs::create_dir(parent.path().join(".git")).unwrap();
    write(&parent.path().join(".git/info/exclude"), "*.csv\n");
    for file in
        [".gitignore", ".ignore", "data/.gitignore", "data/.ignore"]
    {
        write(&parent.path().join(file), "*.csv\n");
    }

    assert_eq!(
        found(&parent.path().join("data"), defaults()),
        ["a.csv", "b/c.csv"]
    );
}

#[test]
fn roots_keep_their_order_and_their_own_policy() {
    let (first, second) =
        (tree(&["z.csv", "a/z.csv"]), tree(&["a.csv", "b/a.csv"]));
    let shallow = WalkPolicy {
        depth: TraversalDepth::ROOT_ONLY,
        ..defaults()
    };
    let mut roots = NonEmpty::new(spec(first.path(), shallow));
    roots.push(spec(second.path(), defaults()));

    let walked = walk(&roots, &[]).unwrap();

    assert_eq!(relative(&walked), ["z.csv", "a.csv", "b/a.csv"]);
    assert_eq!(
        walked
            .files
            .iter()
            .map(|file| file.root().id().index())
            .collect::<Vec<_>>(),
        [0, 1, 1]
    );
    assert_eq!(walked.files[0].full(), first.path().join("z.csv"));
}

#[test]
fn root_must_be_a_directory() {
    let directory = tree(&["a.csv"]);
    let file = directory.path().join("a.csv");

    let errors = walk_one(&file, defaults()).unwrap_err();

    assert!(matches!(
        &errors.head,
        WalkError::RootNotDirectory { path } if *path == file
    ));
}

#[test]
fn every_unusable_root_is_reported() {
    let directory = tree(&["a.csv"]);
    let missing = directory.path().join("missing");
    let mut roots = NonEmpty::new(spec(&missing, defaults()));
    roots.push(spec(directory.path().join("a.csv"), defaults()));

    let errors = walk(&roots, &[]).unwrap_err();

    assert!(matches!(
        &errors.head,
        WalkError::RootUnavailable { path, cause }
            if *path == missing
                && cause.kind() == io::ErrorKind::NotFound
    ));
    assert_eq!(
        codes(Err(errors)),
        ["root-unavailable", "root-not-directory"]
    );
}

#[test]
fn equal_and_nested_roots_are_refused() {
    let directory = tree(&["a/b/c.csv", "ab/d.csv"]);
    let pair = |first: &str, second: &str| {
        let root =
            |name| spec(directory.path().join(name), defaults());
        let mut roots = NonEmpty::new(root(first));
        roots.push(root(second));
        walk(&roots, &[])
    };

    for (first, second) in
        [("a", "a/b"), ("a/b", "a"), ("a", "a/b/..")]
    {
        assert_eq!(codes(pair(first, second)), ["roots-overlap"]);
    }
    assert_eq!(codes(pair("a", "a")), ["root-repeated"]);
    assert_eq!(
        relative(&pair("a", "ab").unwrap()),
        ["b/c.csv", "d.csv"]
    );
}

#[test]
fn outputs_are_pruned_even_if_hidden_files_are_wanted() {
    let root = tree(&[
        "a.csv",
        "out/b.csv",
        "out/deep/c.csv",
        "output/d.csv",
        ".out.partial/e.csv",
    ]);
    let everything = WalkPolicy {
        hidden: HiddenFiles::Include,
        ..defaults()
    };
    let outputs = ["a/../out", ".out.partial", "not/there"]
        .map(|path| root.path().join(path));
    // Needed for the first path to exist, which is spelled indirectly.
    fs::create_dir(root.path().join("a")).unwrap();

    let walked =
        walk(&NonEmpty::new(spec(root.path(), everything)), &outputs)
            .unwrap();

    assert_eq!(relative(&walked), ["a.csv", "output/d.csv"]);
}

#[test]
fn root_inside_an_output_is_refused() {
    let directory = tree(&["out/tables/a.csv"]);
    let output = directory.path().join("out");

    for root in ["out", "out/tables"] {
        assert_eq!(
            codes(walk(
                &NonEmpty::new(spec(
                    directory.path().join(root),
                    defaults()
                )),
                std::slice::from_ref(&output)
            )),
            ["root-inside-output"]
        );
    }
}

/// Another run can create an output after this one resolved its path.
#[test]
fn outputs_that_appear_during_the_walk_are_pruned() {
    let root = tree(&["a.csv", "sub/b.csv"]);
    let output = resolve_output(&root.path().join("sub/../out"))
        .unwrap()
        .unwrap();
    write(&root.path().join("out/c.csv"), "");
    let source =
        SourceRoots::try_new([root.path().to_owned()]).unwrap();
    let resolved =
        [resolve_root(source.iter().next().unwrap()).unwrap()];

    let entries =
        walk_root(&resolved[0], defaults(), &resolved, &[output])
            .filter(|entry| matches!(entry, Ok(Entry::File(_))));

    assert_eq!(entries.count(), 2);
}

#[test]
fn an_output_without_a_parent_in_its_path_is_in_the_working_directory()
 {
    let here = std::env::current_dir()
        .unwrap()
        .canonicalize()
        .unwrap();

    let output = resolve_output(Path::new("no-such-output")).unwrap();

    assert_eq!(output, Some(here.join("no-such-output")));
}
