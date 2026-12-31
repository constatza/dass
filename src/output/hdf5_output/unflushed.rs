//! Handles whose data may still be in the memory of the library.
//!
//! The library reports a failed write only to a caller that asks for the
//! data to be written. When it has to write because the last handle is
//! closed, the binding cannot return the error, and the values are lost
//! without a trace.

use std::mem;
use std::ops::Deref;

use hdf5::{Dataset, File};

/// An HDF5 object that keeps data in memory until it is told to write.
pub(super) trait Flush: Clone {
    /// Write everything that is only in memory.
    fn flush(&self) -> hdf5::Result<()>;
}

impl Flush for Dataset {
    fn flush(&self) -> hdf5::Result<()> {
        Self::flush(self)
    }
}

impl Flush for File {
    fn flush(&self) -> hdf5::Result<()> {
        Self::flush(self)
    }
}

/// The only handle of an object that is being written.
///
/// An object that cannot be written stays open until the program ends. If it
/// were closed, the library would drop the object, keep a broken entry for it
/// in its list of open ones, and crash at the next flush of the file.
#[derive(Debug)]
pub(super) struct Unflushed<T: Flush>(T);

impl<T: Flush> Unflushed<T> {
    pub(super) fn new(handle: T) -> Self {
        Self(handle)
    }

    /// Write everything, and only then give up the handle.
    ///
    /// # Errors
    ///
    /// Returns the failure of the library when something cannot be written.
    pub(super) fn release(self) -> hdf5::Result<()> {
        self.0.flush()
    }
}

impl Unflushed<File> {
    /// Write everything and close the file.
    ///
    /// # Errors
    ///
    /// Returns the failure of the library when something cannot be written.
    pub(super) fn close(self) -> hdf5::Result<()> {
        let last = self.0.clone();
        self.release()?;
        last.close()
    }
}

impl<T: Flush> Deref for Unflushed<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

/// Give up the handle without a report, after another failure.
impl<T: Flush> Drop for Unflushed<T> {
    fn drop(&mut self) {
        if self.0.flush().is_err() {
            // One more reference, which nobody gives back, keeps it open.
            mem::forget(self.0.clone());
        }
    }
}
