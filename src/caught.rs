//! Panics of libraries as values.
//!
//! The libraries for Parquet and HDF5 panic for some damaged files instead of
//! returning an error. The program shall name the file and stop in order, as
//! for every other failure.

use std::any::Any;
use std::cell::Cell;
use std::fmt;
use std::panic::{
    AssertUnwindSafe, catch_unwind, set_hook, take_hook,
};

thread_local! {
    /// Whether this thread is inside of [`caught`]. A panic in a thread that
    /// a library starts is therefore still printed, even if the library
    /// passes it on and it becomes an error as well.
    static IS_CAUGHT: Cell<bool> = const { Cell::new(false) };

    /// Where the last panic inside of [`caught`] happened, from the hook to
    /// that function. A panic itself does not tell.
    static PLACE: Cell<Option<String>> = const { Cell::new(None) };
}

/// What is known about a panic that was caught.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Panic {
    /// Its message.
    pub(crate) text: String,
    /// The file and line that panicked, if the hook of
    /// [`silence_caught_panics`] is installed.
    pub(crate) place: Option<String>,
}

/// Displays the place of a panic in brackets after its message, or nothing if
/// it is unknown.
pub(crate) struct Place<'a>(pub(crate) Option<&'a str>);

impl fmt::Display for Panic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let place = Place(self.place.as_deref());
        write!(formatter, "{}{place}", self.text)
    }
}

impl fmt::Display for Place<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(place) => write!(formatter, " ({place})"),
            None => Ok(()),
        }
    }
}

/// Let a panic that becomes an error say nothing on its own.
///
/// Such a panic is reported as an error with the file, once and in order. The
/// message that Rust prints for it at once would be the same thing again, and
/// no line of JSON where those are expected. Any other panic is a mistake in
/// this program and is still printed.
///
/// If such a panic ends the program at once, its message is lost, since there
/// is no error then. This happens when a destructor panics
/// as well, or when C code would have to pass the panic on. Rust only prints
/// that it stops. No file is known that causes this.
///
/// This changes the whole process, so it is for the start of a program and
/// not for a library.
pub fn silence_caught_panics() {
    let print = take_hook();
    set_hook(Box::new(move |panic| {
        if IS_CAUGHT.get() {
            PLACE.set(panic.location().map(|place| {
                format!("{}:{}", place.file(), place.line())
            }));
        } else {
            print(panic);
        }
    }));
}

/// Return the result of `action`, or what is known about its panic.
///
/// Nothing that `action` changes may be used after a panic, since it can be
/// half done.
pub(crate) fn caught<T>(
    action: impl FnOnce() -> T,
) -> Result<T, Panic> {
    let outer = IS_CAUGHT.replace(true);
    let result = catch_unwind(AssertUnwindSafe(action));
    IS_CAUGHT.set(outer);
    // Also taken after a success, because the library can have caught a panic
    // of its own. The next error would get the place of that one.
    let place = PLACE.take();
    result.map_err(|panic| Panic {
        text: message(panic.as_ref()),
        place,
    })
}

/// Return the text of a panic.
fn message(panic: &(dyn Any + Send)) -> String {
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| {
            panic
                .downcast_ref::<&str>()
                .map(|text| (*text).to_owned())
        })
        .unwrap_or_else(|| "the library gave up".to_owned())
}

#[cfg(test)]
mod tests {
    use std::panic::panic_any;
    use std::thread;

    use super::*;

    #[test]
    fn a_panic_becomes_its_text() {
        let number = 3;

        assert_eq!(caught(|| number), Ok(3));
        for (panic, expected) in [
            (caught::<()>(|| panic!("word")), "word"),
            (caught(|| panic!("no {number}")), "no 3"),
            (caught(|| panic_any(number)), "the library gave up"),
        ] {
            assert_eq!(panic.unwrap_err().text, expected);
        }
    }

    #[test]
    fn the_place_follows_the_text_if_it_is_known() {
        let panic = |place: Option<&str>| Panic {
            text: "no page".to_owned(),
            place: place.map(str::to_owned),
        };

        assert_eq!(panic(None).to_string(), "no page");
        assert_eq!(
            panic(Some("a.rs:3")).to_string(),
            "no page (a.rs:3)"
        );
    }

    /// The hook is one for all tests of this program. This one only counts
    /// for its own thread and leaves everything else as it was.
    #[test]
    fn a_caught_panic_tells_its_place_and_any_other_is_printed() {
        thread_local! {
            static PRINTED: Cell<u32> = const { Cell::new(0) };
        }
        let usual = take_hook();
        set_hook(Box::new(move |panic| {
            PRINTED.set(PRINTED.get().strict_add(1));
            usual(panic);
        }));
        silence_caught_panics();

        let line = line!().strict_add(1);
        let panic = caught(|| panic!("caught")).unwrap_err();
        assert_eq!(PRINTED.get(), 0);
        assert_eq!(panic.place, Some(format!("{}:{line}", file!())));

        // A panic that the library deals with leaves nothing for the next.
        caught(|| catch_unwind(|| panic!("inside")).unwrap_err())
            .unwrap();
        assert_eq!(PLACE.take(), None);

        catch_unwind(|| panic!("a mistake")).unwrap_err();
        assert_eq!(PRINTED.get(), 1);
    }

    /// The mark must end with the action, or later panics would be hidden.
    #[test]
    fn only_the_thread_of_the_action_is_marked_and_only_during_it() {
        assert!(!IS_CAUGHT.get());

        caught(|| {
            assert!(IS_CAUGHT.get());
            caught(|| panic!("inner")).unwrap_err();
            assert!(IS_CAUGHT.get());
            let other = thread::spawn(|| IS_CAUGHT.get());
            assert!(!other.join().unwrap());
        })
        .unwrap();
        assert!(!IS_CAUGHT.get());

        caught(|| panic!("outer")).unwrap_err();
        assert!(!IS_CAUGHT.get());
    }
}
