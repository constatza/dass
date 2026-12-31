//! Threads that do the same work for many items.
//!
//! This is the only module that starts threads. What it returns does not
//! depend on them: results have the order of their items, and of several
//! failures the first in that order is returned. Which one happened first
//! would change from run to run.

use std::any::Any;
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, PoisonError};
use std::thread;

use thiserror::Error;
use tracing::dispatcher;

/// The position that stands for "nothing has failed".
const NO_FAILURE: usize = usize::MAX;

/// How many sources may be read at the same time, from one to
/// [`Self::LARGEST`].
///
/// This changes how long a run takes and nothing that it produces, so it is
/// neither a part of the configuration nor of the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Workers(NonZeroUsize);

/// More workers were asked for than are allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error(
    "{observed} workers are more than the {limit} that are allowed"
)]
pub struct TooManyWorkers {
    /// The number that was asked for.
    pub observed: NonZeroUsize,
    /// The largest number, [`Workers::LARGEST`].
    pub limit: NonZeroUsize,
}

/// Threads that wait for items, or the calling thread in their place.
///
/// The threads live as long as the crew. Starting them for every batch took
/// more time than reading the few small files of one.
pub(crate) enum Crew<'c, T, R, E> {
    /// Nothing is started.
    Caller(&'c (dyn Fn(T) -> Result<R, E> + Sync)),
    /// At least one thread waits.
    Threads {
        /// Items with their positions. The threads end when this is dropped.
        items: Sender<(usize, T)>,
        /// Exactly one outcome for each item.
        outcomes: Receiver<(usize, Outcome<R, E>)>,
        /// The lowest position that has failed in the current run.
        first_failure: &'c AtomicUsize,
    },
}

/// What became of an item.
pub(crate) enum Outcome<R, E> {
    Finished(Result<R, E>),
    /// An item before it had failed, so its result would not be used.
    Skipped,
    /// Passed on, because the caller would wait for a result forever.
    Panicked(Box<dyn Any + Send>),
}

impl Workers {
    /// One source after the other, without any threads.
    pub const SEQUENTIAL: Self = Self(NonZeroUsize::MIN);

    /// The most workers that are allowed.
    ///
    /// Every worker keeps the file open that it reads. Systems often allow a
    /// process 256 open files (macOS) or 1024 (Linux), and a run that needs
    /// more fails for some of its files, depending on the time. With this
    /// limit, the result for any number is that for one worker. Nothing is
    /// lost by it: on a processor with 12 threads, 12 workers were no faster
    /// than 8.
    pub const LARGEST: NonZeroUsize = NonZeroUsize::new(64).unwrap();

    /// Allow this many sources at once.
    ///
    /// # Errors
    ///
    /// Returns [`TooManyWorkers`] for more than [`Self::LARGEST`]. Using
    /// fewer than were asked for would hide that the number has no effect.
    pub const fn try_new(
        count: NonZeroUsize,
    ) -> Result<Self, TooManyWorkers> {
        if count.get() <= Self::LARGEST.get() {
            Ok(Self(count))
        } else {
            Err(TooManyWorkers {
                observed: count,
                limit: Self::LARGEST,
            })
        }
    }

    /// Return the most sources that may be read at once.
    #[must_use]
    pub const fn get(self) -> NonZeroUsize {
        self.0
    }
}

impl<T, R, E> Crew<'_, T, R, E> {
    /// Do the work for all `items` and return the results in their order.
    ///
    /// No work of this call is going on any more when it returns.
    ///
    /// # Errors
    ///
    /// Returns the failure of the first item, in the order of `items`, that
    /// failed. Items after it may have been left out.
    pub(crate) fn run(
        &self,
        items: impl IntoIterator<Item = T>,
    ) -> Result<Vec<R>, E> {
        let (sender, outcomes, first_failure) = match self {
            Self::Caller(work) => {
                return items.into_iter().map(work).collect();
            }
            Self::Threads {
                items,
                outcomes,
                first_failure,
            } => (items, outcomes, first_failure),
        };
        // All outcomes of an earlier run were received, so no thread looks
        // at this now.
        first_failure.store(NO_FAILURE, Ordering::Relaxed);
        let count = items
            .into_iter()
            .enumerate()
            .map_while(|item| sender.send(item).ok())
            .count();
        let mut outcomes: Vec<_> =
            outcomes.iter().take(count).collect();
        outcomes.sort_unstable_by_key(|(position, _)| *position);
        outcomes
            .into_iter()
            .filter_map(|(_, outcome)| match outcome {
                Outcome::Finished(result) => Some(result),
                Outcome::Skipped => None,
                Outcome::Panicked(panic) => resume_unwind(panic),
            })
            .collect()
    }
}

/// Let `action` use up to `threads` threads that do `work`.
///
/// - With one thread, `work` is done by the calling thread.
/// - If the system refuses to start all of them, fewer do the work.
///
/// All threads have ended when this returns, also after a panic.
pub(crate) fn with_crew<T: Send, R: Send, E: Send, O>(
    threads: NonZeroUsize,
    work: impl Fn(T) -> Result<R, E> + Sync,
    action: impl FnOnce(&Crew<'_, T, R, E>) -> O,
) -> O {
    if threads == NonZeroUsize::MIN {
        return action(&Crew::Caller(&work));
    }
    let (items, queue) = mpsc::channel();
    let queue = Mutex::new(queue);
    let (sender, outcomes) = mpsc::channel();
    let first_failure = AtomicUsize::new(NO_FAILURE);
    // Without this, events would only reach a listener for all threads.
    let listener = dispatcher::get_default(Clone::clone);
    thread::scope(|scope| {
        let started = (0..threads.get())
            .map_while(|_| {
                let sender = sender.clone();
                let listener = listener.clone();
                let (queue, work) = (&queue, &work);
                let first_failure = &first_failure;
                thread::Builder::new()
                    .name("worker".to_owned())
                    .spawn_scoped(scope, move || {
                        dispatcher::with_default(&listener, || {
                            serve(
                                queue,
                                &sender,
                                first_failure,
                                work,
                            );
                        });
                    })
                    .ok()
            })
            .count();
        if started == 0 {
            action(&Crew::Caller(&work))
        } else {
            action(&Crew::Threads {
                items,
                outcomes,
                first_failure: &first_failure,
            })
        }
    })
}

/// Do `work` for the items of `queue` until no more can come.
fn serve<T, R, E>(
    queue: &Mutex<Receiver<(usize, T)>>,
    outcomes: &Sender<(usize, Outcome<R, E>)>,
    first_failure: &AtomicUsize,
    work: impl Fn(T) -> Result<R, E>,
) {
    let next = || {
        queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recv()
    };
    while let Ok((position, item)) = next() {
        // Comparing positions, and not only whether something failed, makes
        // sure that the first failure of all is always found.
        let outcome =
            if first_failure.load(Ordering::Relaxed) < position {
                Outcome::Skipped
            } else {
                match catch_unwind(AssertUnwindSafe(|| work(item))) {
                    Ok(result) => Outcome::Finished(result),
                    Err(panic) => Outcome::Panicked(panic),
                }
            };
        if matches!(outcome, Outcome::Finished(Err(_))) {
            first_failure.fetch_min(position, Ordering::Relaxed);
        }
        if outcomes
            .send((position, outcome))
            .is_err()
        {
            break;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Condvar;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    use super::*;

    /// How long a test waits for something that has to happen.
    const PATIENCE: Duration = Duration::from_secs(60);

    /// A number that threads change and wait for.
    #[derive(Default)]
    pub(crate) struct Counter {
        value: Mutex<usize>,
        changed: Condvar,
    }

    impl Counter {
        pub(crate) fn add_one(&self) {
            let mut value = self.value.lock().unwrap();
            *value = value.strict_add(1);
            self.changed.notify_all();
        }

        pub(crate) fn wait_for(&self, least: usize) {
            let value = self.value.lock().unwrap();
            let waited = self
                .changed
                .wait_timeout_while(value, PATIENCE, |value| {
                    *value < least
                })
                .unwrap();
            assert!(!waited.1.timed_out(), "waited in vain");
        }

        fn get(&self) -> usize {
            *self.value.lock().unwrap()
        }
    }

    fn threads(count: usize) -> NonZeroUsize {
        NonZeroUsize::new(count).unwrap()
    }

    /// Do `work` for the numbers below `items` in one run.
    fn run<R: Send, E: Send>(
        count: usize,
        items: usize,
        work: impl Fn(usize) -> Result<R, E> + Sync,
    ) -> Result<Vec<R>, E> {
        with_crew(threads(count), work, |crew| crew.run(0..items))
    }

    #[test]
    fn results_have_the_order_of_the_items_when_the_last_is_first() {
        const ITEMS: usize = 5;
        let finished = Counter::default();

        let results = run(ITEMS, ITEMS, |item| {
            // Every item waits for all that come after it.
            finished.wait_for(ITEMS - 1 - item);
            finished.add_one();
            Ok::<_, ()>(item * 10)
        });

        assert_eq!(results, Ok(vec![0, 10, 20, 30, 40]));
    }

    #[test]
    fn as_many_threads_work_at_once_as_allowed_and_no_more() {
        for allowed in 2..=4 {
            let started = Counter::default();
            let active = AtomicUsize::new(0);
            let most = AtomicUsize::new(0);

            run(allowed, 40, |_| {
                let now = active
                    .fetch_add(1, Ordering::SeqCst)
                    .strict_add(1);
                most.fetch_max(now, Ordering::SeqCst);
                started.add_one();
                // The first ones meet, which needs all threads.
                started.wait_for(allowed);
                thread::yield_now();
                active.fetch_sub(1, Ordering::SeqCst);
                Ok::<_, ()>(())
            })
            .unwrap();

            assert_eq!(most.into_inner(), allowed);
        }
    }

    #[test]
    fn the_number_of_workers_has_a_limit() {
        for allowed in [1, 2, 64] {
            let workers = Workers::try_new(threads(allowed)).unwrap();
            assert_eq!(workers.get(), threads(allowed));
        }
        for refused in [65, 3000, usize::MAX] {
            let error =
                Workers::try_new(threads(refused)).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "{refused} workers are more than the 64 that are allowed"
                )
            );
        }
    }

    #[test]
    fn one_worker_is_the_calling_thread() {
        let caller = thread::current().id();

        let threads =
            run(1, 3, |_| Ok::<_, ()>(thread::current().id()));

        assert_eq!(threads, Ok(vec![caller; 3]));
    }

    #[test]
    fn one_worker_stops_at_a_failure() {
        let done = Counter::default();

        let result = run(1, 5, |item| {
            done.add_one();
            if item == 2 { Err(item) } else { Ok(()) }
        });

        assert_eq!(result, Err(2));
        assert_eq!(done.get(), 3);
    }

    #[test]
    fn any_failed_item_is_reported() {
        for count in [1, 2, 8] {
            for failing in 0..5 {
                let result = run(count, 5, |item| {
                    if item == failing { Err(item) } else { Ok(()) }
                });

                assert_eq!(result, Err(failing));
            }
        }
    }

    /// The third item fails before the second one does.
    #[test]
    fn of_several_failures_the_first_in_order_is_reported() {
        let failed = Counter::default();

        let result = run(3, 3, |item| match item {
            0 => Ok(()),
            1 => {
                failed.wait_for(1);
                Err(item)
            }
            _ => {
                failed.add_one();
                Err(item)
            }
        });

        assert_eq!(result, Err(1));
    }

    /// An item that has not started when a later one fails must not be left
    /// out, since it could fail as well.
    #[test]
    fn only_items_after_a_failure_are_left_out() {
        let failure = AtomicUsize::new(2);
        let (items, queue) = mpsc::channel();
        let (sender, outcomes) = mpsc::channel();
        for item in 0..5 {
            items.send((item, item)).unwrap();
        }
        drop(items);

        serve(&Mutex::new(queue), &sender, &failure, |item| {
            if item == 1 { Err(()) } else { Ok(()) }
        });

        drop(sender);
        let finished: Vec<_> = outcomes
            .iter()
            .filter(|(_, outcome)| {
                matches!(outcome, Outcome::Finished(_))
            })
            .map(|(position, _)| position)
            .collect();
        assert_eq!(finished, [0, 1]);
        assert_eq!(failure.into_inner(), 1);
    }

    #[test]
    fn work_that_was_started_is_over_after_a_failure() {
        let started = Counter::default();
        let failing = AtomicBool::new(false);
        let finished = AtomicUsize::new(0);

        let result = with_crew(
            threads(2),
            |item| {
                started.add_one();
                started.wait_for(2);
                if item == 0 {
                    failing.store(true, Ordering::SeqCst);
                    return Err(());
                }
                while !failing.load(Ordering::SeqCst) {
                    thread::yield_now();
                }
                thread::sleep(Duration::from_millis(20));
                finished.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            |crew| {
                let result = crew.run(0..2);
                (result, finished.load(Ordering::SeqCst))
            },
        );

        assert_eq!(result, (Err(()), 1));
    }

    #[test]
    fn a_crew_can_be_used_again_even_after_a_failure() {
        for count in [1, 3] {
            with_crew(
                threads(count),
                |item: usize| {
                    if item == 7 { Err(item) } else { Ok(item) }
                },
                |crew| {
                    assert_eq!(crew.run([1, 2]), Ok(vec![1, 2]));
                    assert_eq!(crew.run([3, 7, 7, 5]), Err(7));
                    assert_eq!(crew.run([]), Ok(vec![]));
                    assert_eq!(
                        crew.run([4, 5, 6, 8]),
                        Ok(vec![4, 5, 6, 8])
                    );
                },
            );
        }
    }

    #[test]
    fn there_may_be_more_threads_than_items() {
        assert_eq!(run(8, 0, Ok::<_, ()>), Ok(vec![]));
        assert_eq!(run(8, 1, Ok::<_, ()>), Ok(vec![0]));
    }

    /// Otherwise the caller would wait for its result forever.
    #[test]
    fn a_panic_reaches_the_caller() {
        for count in [1, 3] {
            let panic = catch_unwind(|| {
                run(count, 6, |item| {
                    assert!(item != 1, "at {item}");
                    Ok::<_, ()>(())
                })
            })
            .unwrap_err();

            assert_eq!(
                panic.downcast_ref::<String>().unwrap(),
                "at 1"
            );
        }
    }
}
