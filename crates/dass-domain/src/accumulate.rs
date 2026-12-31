//! Collecting every failure of independent checks.
//!
//! `Iterator::collect` into a `Result` stops at the first error. A user who
//! has three broken files should learn about all three in one run, so stages
//! collect through these functions instead. [`collect_all`] and [`both`] are public,
//! because the code around this crate, which reads the settings and those
//! files, has to do the same.

use std::collections::BTreeMap;

use nonempty::NonEmpty;

/// Keys that several items share, each with all of those items.
pub(crate) type SharedKeys<K, V> = NonEmpty<(K, NonEmpty<V>)>;

/// Collect all successes, or all failures when there is at least one.
///
/// # Errors
///
/// Returns every error in input order. The non-empty type means that an
/// empty error list can never be mistaken for a failure or a success.
///
/// # Examples
///
/// ```
/// use dass_domain::accumulate::collect_all;
/// use nonempty::nonempty;
///
/// let numbers = |texts: [&'static str; 3]| {
///     collect_all::<Vec<u8>, _, _>(
///         texts.map(|text| text.parse().map_err(|_| text)),
///     )
/// };
/// assert_eq!(numbers(["1", "2", "3"]), Ok(vec![1, 2, 3]));
/// assert_eq!(numbers(["1", "x", "y"]), Err(nonempty!["x", "y"]));
/// ```
pub fn collect_all<C: FromIterator<T>, T, E>(
    results: impl IntoIterator<Item = Result<T, E>>,
) -> Result<C, NonEmpty<E>> {
    let mut errors = Vec::new();
    let successes = results
        .into_iter()
        .filter_map(|result| match result {
            Ok(value) => Some(value),
            Err(error) => {
                errors.push(error);
                None
            }
        })
        .collect();
    match NonEmpty::from_vec(errors) {
        Some(errors) => Err(errors),
        None => Ok(successes),
    }
}

/// Transform every item, returning all results or all failures.
///
/// Unlike [`collect_all`], the result stays non-empty by type.
///
/// # Errors
///
/// Returns the error of every item that `transform` refuses, in input order.
pub(crate) fn try_map_all<S, T, E>(
    items: NonEmpty<S>,
    mut transform: impl FnMut(S) -> Result<T, E>,
) -> Result<NonEmpty<T>, NonEmpty<E>> {
    let first = transform(items.head)
        .map(NonEmpty::new)
        .map_err(NonEmpty::new);
    items
        .tail
        .into_iter()
        .fold(first, |collected, item| {
            match (collected, transform(item)) {
                (Ok(mut values), Ok(value)) => {
                    values.push(value);
                    Ok(values)
                }
                (Ok(_), Err(error)) => Err(NonEmpty::new(error)),
                (Err(errors), Ok(_)) => Err(errors),
                (Err(mut errors), Err(error)) => {
                    errors.push(error);
                    Err(errors)
                }
            }
        })
}

/// Combine two independent results, keeping the failures of both.
///
/// # Errors
///
/// Returns the errors of `left` followed by those of `right`.
pub fn both<A, B, E>(
    left: Result<A, NonEmpty<E>>,
    right: Result<B, NonEmpty<E>>,
) -> Result<(A, B), NonEmpty<E>> {
    match (left, right) {
        (Ok(left), Ok(right)) => Ok((left, right)),
        (Err(errors), Ok(_)) | (Ok(_), Err(errors)) => Err(errors),
        (Err(mut errors), Err(more)) => {
            errors.extend(more);
            Err(errors)
        }
    }
}

/// Pair the items of two lists of equal length by position.
pub(crate) fn zip<A, B>(
    left: NonEmpty<A>,
    right: NonEmpty<B>,
) -> NonEmpty<(A, B)> {
    NonEmpty {
        head: (left.head, right.head),
        tail: left
            .tail
            .into_iter()
            .zip(right.tail)
            .collect(),
    }
}

/// Index `items` by key, refusing every key that several items share.
///
/// # Errors
///
/// Returns each shared key in ascending order with all of its items, two or
/// more, in input order. None of them is preferred silently.
pub(crate) fn index_unique<K: Ord, V>(
    items: impl IntoIterator<Item = (K, V)>,
) -> Result<BTreeMap<K, V>, SharedKeys<K, V>> {
    let mut groups: BTreeMap<K, NonEmpty<V>> = BTreeMap::new();
    for (key, item) in items {
        match groups.get_mut(&key) {
            Some(group) => group.push(item),
            None => {
                groups.insert(key, NonEmpty::new(item));
            }
        }
    }
    collect_all(groups.into_iter().map(|(key, group)| {
        if group.tail.is_empty() {
            Ok((key, group.head))
        } else {
            Err((key, group))
        }
    }))
}

#[cfg(test)]
mod tests {
    use nonempty::nonempty;

    use super::*;

    #[test]
    fn every_error_is_kept_and_successes_need_no_error() {
        assert_eq!(
            collect_all::<Vec<u8>, _, _>([Err("a"), Ok(1), Err("b")]),
            Err(nonempty!["a", "b"])
        );
        assert_eq!(
            collect_all::<Vec<u8>, _, &str>([Ok(1), Ok(2)]),
            Ok(vec![1, 2])
        );
    }

    #[test]
    fn mapping_all_keeps_every_error_and_every_value() {
        let even =
            |n: u8| if n.is_multiple_of(2) { Ok(n) } else { Err(n) };

        assert_eq!(
            try_map_all(nonempty![2, 1, 4, 3], even),
            Err(nonempty![1, 3])
        );
        assert_eq!(
            try_map_all(nonempty![1, 2], even),
            Err(nonempty![1])
        );
        assert_eq!(
            try_map_all(nonempty![2, 4], even),
            Ok(nonempty![2, 4])
        );
    }

    #[test]
    fn every_shared_key_is_reported_with_all_of_its_items() {
        assert_eq!(
            index_unique([(2, 'a'), (1, 'b')]),
            Ok(BTreeMap::from([(1, 'b'), (2, 'a')]))
        );
        assert_eq!(
            index_unique([
                (3, 'a'),
                (1, 'b'),
                (2, 'c'),
                (3, 'd'),
                (1, 'e'),
                (3, 'f'),
            ]),
            Err(nonempty![
                (1, nonempty!['b', 'e']),
                (3, nonempty!['a', 'd', 'f']),
            ])
        );
    }

    #[test]
    fn combining_two_results_keeps_the_errors_of_both() {
        let failed = |e| Err::<u8, _>(nonempty![e]);

        assert_eq!(
            both(failed("a"), failed("b")),
            Err(nonempty!["a", "b"])
        );
        assert_eq!(
            both(Ok::<u8, _>(1), failed("b")),
            Err(nonempty!["b"])
        );
        assert_eq!(
            both(Ok::<_, NonEmpty<&str>>(1), Ok(2)),
            Ok((1, 2))
        );
    }
}
