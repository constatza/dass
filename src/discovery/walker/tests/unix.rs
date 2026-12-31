//! Links, permissions and special files, which every Unix user can set up.

use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;

use super::*;

const FOLLOW: WalkPolicy = WalkPolicy {
    depth: TraversalDepth::Unlimited,
    hidden: HiddenFiles::Skip,
    links: SymbolicLinks::Follow,
};

#[test]
fn links_are_listed_or_followed() {
    let elsewhere = tree(&["b.csv"]);
    let root = tree(&["a.csv"]);
    symlink("a.csv", root.path().join("link.csv")).unwrap();
    symlink(elsewhere.path(), root.path().join("more")).unwrap();

    let walked = walk_one(root.path(), defaults()).unwrap();
    assert_eq!(relative(&walked), ["a.csv"]);
    assert_eq!(names(&walked.skipped.links), ["link.csv", "more"]);
    assert_eq!(walked.skipped.special, []);

    let walked = walk_one(root.path(), FOLLOW).unwrap();
    assert_eq!(
        relative(&walked),
        ["a.csv", "link.csv", "more/b.csv"]
    );
    assert_eq!(walked.skipped, SkippedEntries::default());
}

#[test]
fn root_that_is_a_link_is_followed_and_keeps_its_path() {
    let data = tree(&["a.csv"]);
    let directory = tree(&[]);
    let link = directory.path().join("data");
    symlink(data.path(), &link).unwrap();

    let walked = walk_one(&link, defaults()).unwrap();

    assert_eq!(walked.files[0].full(), link.join("a.csv"));
}

#[test]
fn two_links_to_one_directory_are_equal_roots() {
    let data = tree(&["a.csv"]);
    let directory = tree(&[]);
    let link = directory.path().join("data");
    symlink(data.path(), &link).unwrap();
    let mut roots = NonEmpty::new(spec(data.path(), defaults()));
    roots.push(spec(link, defaults()));

    assert_eq!(codes(walk(&roots, &[])), ["roots-overlap"]);
}

#[test]
fn link_loop_is_an_error() {
    let root = tree(&["sub/a.csv"]);
    symlink("..", root.path().join("sub/loop")).unwrap();

    let errors = walk_one(root.path(), FOLLOW).unwrap_err();

    assert!(matches!(
        &errors.head,
        WalkError::LinkLoop { ancestor, link }
            if link.ends_with("sub/loop")
                && link.starts_with(ancestor)
                && link != ancestor
    ));
    assert_eq!(errors.len(), 1);
}

#[test]
fn hidden_link_loop_matters_only_if_hidden_files_do() {
    let root = tree(&["sub/a.csv"]);
    symlink("..", root.path().join("sub/.loop")).unwrap();

    assert_eq!(found(root.path(), FOLLOW), ["sub/a.csv"]);
    assert_eq!(
        codes(walk_one(
            root.path(),
            WalkPolicy {
                hidden: HiddenFiles::Include,
                ..FOLLOW
            }
        )),
        ["link-loop"]
    );
}

#[test]
fn link_into_another_root_is_an_error() {
    let parent = tree(&["a/1.csv", "b/deep/2.csv"]);
    let at = |name: &str| parent.path().join(name);
    symlink("../b", at("a/link")).unwrap();
    symlink("1.csv", at("a/own.csv")).unwrap();
    let both = |policy| {
        let mut roots = NonEmpty::new(spec(at("a"), policy));
        roots.push(spec(at("b"), policy));
        walk(&roots, &[])
    };

    let errors = both(FOLLOW).unwrap_err();

    assert_eq!(errors.len(), 1);
    assert!(matches!(
        &errors.head,
        WalkError::LinkIntoRoot { path, target, root }
            if *path == at("a/link/deep/2.csv")
                && *target
                    == at("b/deep/2.csv").canonicalize().unwrap()
                && *root == at("b")
    ));
    assert_eq!(
        relative(&both(defaults()).unwrap()),
        ["1.csv", "deep/2.csv"]
    );
}

#[test]
fn output_that_cannot_be_resolved_is_an_error() {
    let root = tree(&["a.csv"]);
    let output = root.path().join("a.csv/out");

    let errors = walk(
        &NonEmpty::new(spec(root.path(), defaults())),
        std::slice::from_ref(&output),
    )
    .unwrap_err();

    assert_eq!(errors.len(), 1);
    assert!(matches!(
        &errors.head,
        WalkError::OutputUnavailable { path, cause }
            if *path == output
                && cause.kind() == io::ErrorKind::NotADirectory
    ));
}

#[test]
fn link_to_nothing_is_an_error_if_links_are_followed() {
    let root = tree(&["a.csv"]);
    symlink("missing", root.path().join("b.csv")).unwrap();

    let errors = walk_one(root.path(), FOLLOW).unwrap_err();

    assert!(matches!(
        &errors.head,
        WalkError::Unreadable { path, .. }
            if path.ends_with("b.csv")
    ));
}

#[test]
fn followed_links_do_not_lead_into_an_output() {
    let root = tree(&["a.csv", "out/deep/b.csv"]);
    symlink("out", root.path().join("whole")).unwrap();
    symlink("out/deep", root.path().join("part")).unwrap();
    symlink("out/deep/b.csv", root.path().join("one.csv")).unwrap();

    let walked = walk(
        &NonEmpty::new(spec(root.path(), FOLLOW)),
        &[root.path().join("out")],
    )
    .unwrap();

    assert_eq!(relative(&walked), ["a.csv"]);
}

#[test]
fn unreadable_directories_are_errors() {
    let root = tree(&["a/1.csv", "b/2.csv", "c/3.csv"]);
    let set_mode = |name, mode| {
        fs::set_permissions(
            root.path().join(name),
            fs::Permissions::from_mode(mode),
        )
        .unwrap();
    };
    set_mode("a", 0o000);
    set_mode("c", 0o000);
    // The superuser can read everything, so there is nothing to test.
    let can_read_all = fs::read_dir(root.path().join("a")).is_ok();
    let result = walk_one(root.path(), defaults());
    set_mode("a", 0o755);
    set_mode("c", 0o755);
    if can_read_all {
        return;
    }

    let errors = result.unwrap_err();

    assert_eq!(errors.len(), 2);
    for (error, name) in errors.iter().zip(["a", "c"]) {
        assert!(matches!(
            error,
            WalkError::Unreadable { path, cause }
                if path.ends_with(name)
                    && cause.kind()
                        == io::ErrorKind::PermissionDenied
        ));
    }
}

#[test]
fn special_files_are_listed_in_order_and_never_opened() {
    let root = tree(&["a.csv", "b/c.csv"]);
    let _listeners = ["z", "b/y", "a"].map(|name| {
        UnixListener::bind(root.path().join(name)).unwrap()
    });

    let walked = walk_one(root.path(), defaults()).unwrap();

    assert_eq!(relative(&walked), ["a.csv", "b/c.csv"]);
    assert_eq!(names(&walked.skipped.special), ["a", "b/y", "z"]);
    assert_eq!(walked.skipped.links, []);
}
