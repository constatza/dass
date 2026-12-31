//! Steps shared by all conversions of declared values.
//!
//! Every step returns all problems it finds, each with its key, so that they
//! can be put together with those of other steps.

use std::num::{NonZeroU64, NonZeroUsize};

use dass_domain::accumulate::collect_all;
use nonempty::NonEmpty;

use super::error::{ConfigCause, ConfigProblem};

/// A converted value, or everything that is wrong with it.
pub(super) type Checked<T> = Result<T, NonEmpty<ConfigProblem>>;

/// Report `cause` as the only problem.
pub(super) fn problem(
    key: impl Into<String>,
    cause: impl Into<ConfigCause>,
) -> NonEmpty<ConfigProblem> {
    NonEmpty::new(ConfigProblem {
        key: key.into(),
        cause: Box::new(cause.into()),
    })
}

/// Add the key to the failure of a conversion that knows only the value.
pub(super) fn at<T, E: Into<ConfigCause>>(
    key: impl Into<String>,
    result: Result<T, E>,
) -> Checked<T> {
    result.map_err(|cause| problem(key, cause))
}

/// Require a number of at least one.
pub(super) fn positive(
    key: &str,
    observed: i64,
) -> Checked<NonZeroU64> {
    u64::try_from(observed)
        .ok()
        .and_then(NonZeroU64::new)
        .ok_or_else(|| number(key, observed, "a whole number from 1"))
}

/// Require a number of at least one that can count things in memory.
pub(super) fn count(
    key: &str,
    observed: i64,
) -> Checked<NonZeroUsize> {
    positive(key, observed)?
        .try_into()
        .map_err(|_| {
            number(
                key,
                observed,
                "a whole number from 1 that this computer can address",
            )
        })
}

/// Report a number outside of the `legal` ones.
pub(super) fn number(
    key: &str,
    observed: i64,
    legal: &'static str,
) -> NonEmpty<ConfigProblem> {
    problem(key, ConfigCause::Number { observed, legal })
}

/// Require at least one item.
pub(super) fn listed<T>(
    key: &str,
    item: &'static str,
    items: Vec<T>,
) -> Checked<NonEmpty<T>> {
    NonEmpty::from_vec(items)
        .ok_or_else(|| problem(key, ConfigCause::EmptyList { item }))
}

/// Report that not exactly one of `keys` is present below `key`. Each is
/// given with whether it is.
pub(super) fn choice(
    key: &str,
    keys: &[(&'static str, bool)],
) -> NonEmpty<ConfigProblem> {
    problem(
        key,
        ConfigCause::Choice {
            observed: keys
                .iter()
                .filter(|(_, is_present)| *is_present)
                .map(|(name, _)| *name)
                .collect(),
            legal: keys
                .iter()
                .map(|(name, _)| *name)
                .collect(),
        },
    )
}

/// Require that no name is in the list at `key` twice.
///
/// A repeated name is usually meant to be another one, which would be missing
/// without a word if the repetition was ignored.
pub(super) fn distinct(key: &str, names: &[String]) -> Checked<()> {
    collect_all(
        names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                if names
                    .iter()
                    .take(index)
                    .any(|other| other == name)
                {
                    Err(problem(
                        item(key, index),
                        ConfigCause::Repeated {
                            observed: name.clone(),
                        },
                    ))
                } else {
                    Ok(())
                }
            }),
    )
    .map(|_: Vec<()>| ())
    .map_err(NonEmpty::flatten)
}

/// Return the key of the item at `index` of the list at `key`.
pub(super) fn item(key: &str, index: usize) -> String {
    format!("{key}[{index}]")
}
