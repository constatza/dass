use proptest::prelude::*;

use super::*;

const DOT: UnmatchableGlob =
    UnmatchableGlob::RelativeComponent { component: "." };
const DOT_DOT: UnmatchableGlob =
    UnmatchableGlob::RelativeComponent { component: ".." };

/// Write out all alternatives of a glob without brackets.
fn expand(glob: &str) -> Vec<String> {
    let Some((head, after)) = glob.split_once('}') else {
        return vec![glob.to_owned()];
    };
    let (before, members) = head.rsplit_once('{').unwrap();
    members
        .split(',')
        .flat_map(|member| {
            expand(&format!("{before}{member}{after}"))
        })
        .collect()
}

/// Globs with nested braces. Commas occur only in braces.
fn glob() -> impl Strategy<Value = String> {
    let leaf = prop::sample::select(vec!["a", ".", "/", "*", ""])
        .prop_map(str::to_owned);
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 1..4)
                .prop_map(|parts| parts.concat()),
            prop::collection::vec(inner, 1..4).prop_map(
                |members| format!("{{{}}}", members.join(","))
            ),
        ]
    })
}

#[test]
fn globs_of_names_are_accepted() {
    for glob in [
        "a",
        "*",
        "**",
        "**/*.csv",
        "a/**",
        "a/**/b",
        "a/?/b",
        ".hidden",
        "..a",
        "...",
        ".*/a",
        "a,b",
        "a{,/**}",
        "{**/,}a",
        "{a/,}{b/,}c",
        "{a,{b,c/d}}/e",
        "[.]a",
        "{\u{e4},\u{f6}}*",
    ] {
        assert_eq!(require_matchable(glob), Ok(()), "{glob}");
    }
}

#[test]
fn parts_that_are_no_names_are_refused() {
    for (glob, expected) in [
        ("", UnmatchableGlob::Empty),
        ("{}", UnmatchableGlob::Empty),
        ("/", UnmatchableGlob::LeadingSeparator),
        ("/a", UnmatchableGlob::LeadingSeparator),
        ("a/", UnmatchableGlob::TrailingSeparator),
        ("**/", UnmatchableGlob::TrailingSeparator),
        ("a//b", UnmatchableGlob::EmptyComponent),
        (".", DOT),
        ("./a", DOT),
        ("a/./b", DOT),
        ("a/.", DOT),
        ("..", DOT_DOT),
        ("../a", DOT_DOT),
        ("a/../b", DOT_DOT),
    ] {
        assert_eq!(require_matchable(glob), Err(expected), "{glob}");
    }
}

#[test]
fn every_alternative_must_be_able_to_match() {
    for (glob, expected) in [
        ("{a,}", UnmatchableGlob::Empty),
        ("{a,b/}", UnmatchableGlob::TrailingSeparator),
        ("{a,}/b", UnmatchableGlob::LeadingSeparator),
        ("a/{,b/}/c", UnmatchableGlob::EmptyComponent),
        ("{a,.{b,.}}/c", DOT_DOT),
    ] {
        assert_eq!(require_matchable(glob), Err(expected), "{glob}");
    }
}

#[test]
fn class_ends_where_the_glob_library_ends_it() {
    for class in [
        "[a//b]",
        "[]/]",
        "[!]//]",
        "[^]//]",
        "[[:digit:]//]",
        "[[//]",
        "[{,}]",
    ] {
        // A misread end would leave an empty part or an open brace.
        assert_eq!(require_matchable(class), Ok(()), "{class}");
        assert_eq!(
            require_matchable(&format!("{class}/")),
            Err(UnmatchableGlob::TrailingSeparator),
            "{class}"
        );
        globset::Glob::new(class).unwrap();
    }
}

#[test]
fn class_with_another_than_an_ascii_character_is_refused() {
    for class in
        ["[\u{e9}]", "[!a\u{e9}]", "[a-\u{e9}]", "[[:digit:]\u{e9}]"]
    {
        assert_eq!(
            require_matchable(&format!("a/{class}.csv")),
            Err(UnmatchableGlob::NonAsciiClass {
                character: '\u{e9}'
            }),
            "{class}"
        );
    }
}

proptest! {
    /// Following all alternatives at once gives the same answer as writing
    /// them out and looking at each part.
    #[test]
    fn alternatives_are_judged_as_if_written_out(glob in glob()) {
        let is_matchable = expand(&glob).iter().all(|expanded| {
            expanded
                .split('/')
                .all(|part| !["", ".", ".."].contains(&part))
        });

        prop_assert_eq!(
            require_matchable(&glob).is_ok(),
            is_matchable,
            "{}",
            glob
        );
    }
}
