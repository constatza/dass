use std::num::NonZeroUsize;

use dass_domain::schema::TagSpec::{
    self, Decimal, Signed, String as Text, Unsigned,
};
use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::RngSeed;

use super::super::test_support::{UNSIGNED, schema, tag};
use super::*;

const SIGNED: TagSpec = Signed { digits: None };
const DECIMAL: TagSpec = Decimal { digits: None };

/// Part of a generated pattern, with the text it has in a generated path.
#[derive(Debug, Clone)]
enum Piece {
    Literal(&'static str),
    Field(TagSpec, String),
}

fn digits(count: usize) -> Option<NonZeroUsize> {
    NonZeroUsize::new(count)
}

fn compile(
    text: &str,
    declarations: &[(&str, TagSpec)],
) -> CompiledPattern {
    CompiledPattern::try_new(text, &schema(declarations)).unwrap()
}

/// The captured texts in the order of the fields.
fn captured(
    pattern: &CompiledPattern,
    path: &str,
) -> Option<Vec<String>> {
    pattern.captures(path).map(|captures| {
        captures
            .into_iter()
            .map(|(_, raw)| raw)
            .collect()
    })
}

/// The position and kind of doubt for which a pattern is refused.
fn doubt(
    text: &str,
    declarations: &[(&str, TagSpec)],
) -> (usize, AmbiguousBoundary) {
    match CompiledPattern::try_new(text, &schema(declarations)) {
        Err(PatternError::AmbiguousBoundary { token, boundary }) => {
            (token, boundary)
        }
        other => panic!("{text}: {other:?}"),
    }
}

#[test]
fn the_end_of_the_path_ends_a_variable_field() {
    let pattern = compile("u{sample}.npy", &[("sample", UNSIGNED)]);

    assert_eq!(
        pattern.captures("u1.npy"),
        Some(vec![(tag("sample"), "1".to_owned())])
    );
    assert_eq!(
        pattern.captures("u10.npy"),
        Some(vec![(tag("sample"), "10".to_owned())])
    );
}

#[test]
fn digit_counts_separate_neighbouring_fields() {
    let pattern = compile(
        "measurement_{temperature}{trial}.npy",
        &[
            ("temperature", Decimal { digits: digits(3) }),
            ("trial", Unsigned { digits: digits(2) }),
        ],
    );

    assert_eq!(
        captured(&pattern, "measurement_0.2910.npy"),
        Some(vec!["0.29".to_owned(), "10".to_owned()])
    );
    assert_eq!(captured(&pattern, "measurement_0.291.npy"), None);
}

#[test]
fn two_variable_neighbours_are_refused() {
    for spec in [UNSIGNED, SIGNED, DECIMAL, Text] {
        let declarations = [
            ("first", UNSIGNED),
            ("second", spec),
            ("fixed", Unsigned { digits: digits(1) }),
        ];
        let boundary = AmbiguousBoundary::TwoVariableFields {
            left: tag("first"),
            right: tag("second"),
        };

        assert_eq!(
            doubt("{first}{second}.npy", &declarations[..2]),
            (2, boundary.clone())
        );
        assert_eq!(
            doubt("{first}{fixed}{second}.npy", &declarations),
            (3, boundary)
        );
    }
}

#[test]
fn literal_that_text_can_contain_is_no_boundary() {
    assert_eq!(
        doubt(
            "u{left}d{right}.npy",
            &[("left", Text), ("right", Text)]
        ),
        (
            3,
            AmbiguousBoundary::LiteralWithinField {
                field: tag("left"),
                literal: "d".to_owned(),
            }
        )
    );
}

#[test]
fn neighbours_that_share_an_optional_character_are_refused() {
    let one = digits(1);
    for (left, right) in [
        (Decimal { digits: one }, Decimal { digits: one }),
        (Decimal { digits: one }, Text),
        (Text, Signed { digits: one }),
        (Text, Decimal { digits: one }),
    ] {
        assert_eq!(
            doubt("{a}{b}.npy", &[("a", left), ("b", right)]),
            (
                2,
                AmbiguousBoundary::SharedCharacter {
                    left: tag("a"),
                    right: tag("b"),
                }
            )
        );
    }
}

/// The literal is outside the alphabet of the last field in each run, but an
/// earlier field can still move the end of the run:
///
/// - `{a}{b}.{c}` could read `111.11.5` as `1`, `11`, `11.5` or as `111.`,
///   `11`, `5` if `a` is a decimal.
/// - `{a}{b}{c}.{d}` could read `111.1.5` as `1`, `1`, `1`, `1.5` or as `11`,
///   `1.`, `1`, `5` if `b` is a decimal with one digit.
#[test]
fn literal_must_also_be_outside_earlier_fields_of_a_run() {
    let one = digits(1);
    let two = Unsigned { digits: digits(2) };
    for (variable, literal) in [(DECIMAL, "."), (Text, "_")] {
        assert_eq!(
            doubt(
                &format!("{{a}}{{b}}{literal}{{c}}"),
                &[("a", variable), ("b", two.clone()), ("c", Text)],
            ),
            (
                3,
                AmbiguousBoundary::LiteralWithinField {
                    field: tag("a"),
                    literal: literal.to_owned(),
                }
            )
        );
    }
    assert_eq!(
        doubt(
            "{a}{b}{c}.{d}",
            &[
                ("a", UNSIGNED),
                ("b", Decimal { digits: one }),
                ("c", Unsigned { digits: one }),
                ("d", Text),
            ],
        ),
        (
            4,
            AmbiguousBoundary::LiteralWithinField {
                field: tag("b"),
                literal: ".".to_owned(),
            }
        )
    );
}

#[test]
fn digits_find_the_end_of_a_run_without_a_variable_field() {
    let pattern = compile(
        "{a}{b}.{c}",
        &[
            ("a", Decimal { digits: digits(2) }),
            ("b", Unsigned { digits: digits(2) }),
            ("c", Text),
        ],
    );
    assert_eq!(
        captured(&pattern, "1.111.11.5"),
        Some(
            ["1.1", "11", "11.5"]
                .map(str::to_owned)
                .to_vec()
        )
    );
}

#[test]
fn separator_ends_every_field() {
    let pattern = compile(
        "{subject}/{session}.npy",
        &[("subject", Text), ("session", Text)],
    );

    assert_eq!(
        captured(&pattern, "s 01.x/b.npy.npy"),
        Some(vec!["s 01.x".to_owned(), "b.npy".to_owned()])
    );
    assert_eq!(captured(&pattern, "x/s01/b.npy"), None);
}

#[test]
fn directories_provide_tags() {
    let pattern = compile(
        "run_{run}/features/sample_{sample}.csv",
        &[("run", UNSIGNED), ("sample", UNSIGNED)],
    );

    assert_eq!(
        captured(&pattern, "run_002/features/sample_7.csv"),
        Some(vec!["002".to_owned(), "7".to_owned()])
    );
}

#[test]
fn pattern_without_separator_describes_names_in_any_directory() {
    let pattern = compile("u{sample}.npy", &[("sample", UNSIGNED)]);

    assert_eq!(
        captured(&pattern, "deep/er/u3.npy"),
        Some(vec!["3".to_owned()])
    );
}

#[test]
fn only_a_complete_match_counts() {
    let pattern = compile("u{sample}.npy", &[("sample", UNSIGNED)]);

    for path in [
        "xu1.npy", "u1.npyx", "u1.npy\n", "u1xnpy", "U1.npy", "u.npy",
    ] {
        assert_eq!(captured(&pattern, path), None, "{path:?}");
    }
}

#[test]
fn only_ascii_digits_are_digits() {
    for spec in [UNSIGNED, Unsigned { digits: digits(1) }, DECIMAL] {
        let pattern = compile("u{sample}.npy", &[("sample", spec)]);

        assert_eq!(captured(&pattern, "u\u{661}.npy"), None);
    }
}

#[test]
fn decomposed_literal_matches_a_composed_path() {
    let pattern =
        compile("e\u{301}{sample}.npy", &[("sample", UNSIGNED)]);

    assert_eq!(
        captured(&pattern, "\u{e9}1.npy"),
        Some(vec!["1".to_owned()])
    );
}

#[test]
fn very_long_names_are_matched() {
    let pattern = compile("{a}/{b}.npy", &[("a", Text), ("b", Text)]);
    let long = "1.".repeat(4000);

    assert_eq!(
        captured(&pattern, &format!("{long}/{long}.npy")),
        Some(vec![long.clone(), long])
    );
}

#[test]
fn absurd_digit_count_is_refused() {
    for count in [10_000_000, usize::MAX] {
        assert!(matches!(
            CompiledPattern::try_new(
                "{a}",
                &schema(&[(
                    "a",
                    Unsigned {
                        digits: digits(count)
                    }
                )])
            ),
            Err(PatternError::TooComplex { .. })
        ));
    }
}

#[test]
fn ambiguity_message_names_fields_literal_and_position() {
    let message = |text, declarations: &[_]| {
        CompiledPattern::try_new(text, &schema(declarations))
            .unwrap_err()
            .to_string()
    };

    assert_eq!(
        message("{a}{b}", &[("a", UNSIGNED), ("b", UNSIGNED)]),
        "ambiguous boundary at token 2: fields \"a\" and \"b\" both have \
         variable length and no separator between them; declare the \
         digits of one of them or separate them"
    );
    assert_eq!(
        message("{a}-{b}", &[("a", Text), ("b", UNSIGNED)]),
        "ambiguous boundary at token 2: text \"-\" could also be part of \
         field \"a\", so it does not mark the end of the field"
    );
}

/// Every declaration that differs in how it is spelled.
fn specs() -> Vec<TagSpec> {
    let mut specs = vec![Text];
    for digits in [None, digits(1), digits(2)] {
        specs.push(Unsigned { digits });
        specs.push(Signed { digits });
        specs.push(Decimal { digits });
    }
    specs
}

/// Every text of up to `longest` of these characters.
fn texts(characters: &str, longest: usize) -> Vec<String> {
    let mut all = Vec::new();
    let mut previous = vec![String::new()];
    for _ in 0..longest {
        previous = previous
            .iter()
            .flat_map(|text| {
                characters
                    .chars()
                    .map(move |next| format!("{text}{next}"))
            })
            .collect();
        all.extend(previous.iter().cloned());
    }
    all
}

/// Whether normalization accepts `raw` for a tag of this kind.
fn accepts(spec: &TagSpec, raw: &str) -> bool {
    schema(&[("tag", spec.clone())])
        .extract([(tag("tag"), raw)])
        .is_ok()
}

/// The matcher must find every spelling that normalization accepts. It may
/// find more only for a decimal with a digit count and several points.
#[test]
fn expressions_agree_with_normalization() {
    for spec in specs() {
        let matcher =
            Regex::new(&format!(r"\A(?:{})\z", spelling(&spec)))
                .unwrap();
        let tolerant = matches!(spec, Decimal { digits: Some(_) });
        // One character of every kind that some tag treats differently.
        for text in texts("1-+.a/", 4) {
            let found = matcher.is_match(&text);
            let several_points = text.matches('.').count() > 1;
            if !(tolerant && several_points) {
                assert_eq!(
                    found,
                    accepts(&spec, &text),
                    "{text} as {spec:?}"
                );
            }
        }
    }
}

fn piece() -> impl Strategy<Value = Piece> {
    // Few characters, so that a wrong boundary is likely to show.
    let texts = texts("1.-", 3);
    let fields: Vec<_> = specs()
        .into_iter()
        .map(|spec| {
            let valid: Vec<_> = texts
                .iter()
                .filter(|text| accepts(&spec, text))
                .cloned()
                .collect();
            select(valid).prop_map(move |text| {
                Piece::Field(spec.clone(), text)
            })
        })
        .collect();
    let field = proptest::strategy::Union::new(fields);
    prop_oneof![
        2 => select(vec!["/", ".", "-", "1", ".-"])
            .prop_map(Piece::Literal),
        3 => field,
    ]
}

/// Count the ways to read `path` as `pieces` by trying every split.
fn readings(pieces: &[Piece], path: &str) -> usize {
    match pieces {
        [] => usize::from(path.is_empty()),
        [Piece::Literal(literal), rest @ ..] => path
            .strip_prefix(literal)
            .map_or(0, |path| readings(rest, path)),
        [Piece::Field(spec, _), rest @ ..] => (1..=path.len())
            .map(|end| path.split_at(end))
            .filter(|(raw, _)| accepts(spec, raw))
            .map(|(_, path)| readings(rest, path))
            .sum(),
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        // Failures are reproduced from the printed input; writing a
        // regression file would make the tests touch the source tree.
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(17),
        cases: 5000,
        ..ProptestConfig::default()
    })]

    #[test]
    fn proven_pattern_has_one_reading_and_finds_it(
        pieces in proptest::collection::vec(piece(), 1..7)
    ) {
        let mut text = String::new();
        let mut path = String::new();
        let mut declarations = Vec::new();
        let mut expected = Vec::new();
        for (index, piece) in pieces.iter().enumerate() {
            match piece {
                Piece::Literal(literal) => {
                    text.push_str(literal);
                    path.push_str(literal);
                }
                Piece::Field(spec, raw) => {
                    let name = format!("t{index}");
                    text.extend(["{", &name, "}"]);
                    path.push_str(raw);
                    declarations.push((tag(&name), spec.clone()));
                    expected.push((tag(&name), raw.clone()));
                }
            }
        }
        let schema = TagSchema::try_new(declarations).unwrap();

        if let Ok(pattern) = CompiledPattern::try_new(&text, &schema) {
            prop_assert_eq!(readings(&pieces, &path), 1);
            prop_assert_eq!(pattern.captures(&path), Some(expected));
        }
    }
}
