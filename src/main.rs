//! The `dass` program: it supplies the library with everything that comes
//! from outside.
//!
//! The clock, the arguments and the version are read here and nowhere else,
//! so that the rest of the program is a function of its input. Only here is
//! decided where the events of the library go and which panics are printed.

#![warn(clippy::arbitrary_source_item_ordering)]

mod cli;

use std::env;
use std::io;
use std::process::ExitCode;
use std::time::SystemTime;

use cli::{Format, Invocation, Verbosity};
use tracing::Level;

fn main() -> ExitCode {
    dass::silence_caught_panics();
    let invocation = Invocation {
        arguments: env::args_os().collect(),
        started: SystemTime::now(),
        version: env!("CARGO_PKG_VERSION"),
        listen,
    };
    cli::run(invocation, &mut io::stdout(), &mut io::stderr()).into()
}

/// Show the events that `verbosity` asks for on the standard error output, so
/// that results stay alone on the other one.
fn listen(verbosity: Verbosity, format: Format) {
    let level = match verbosity {
        // The library reports no problems as events, but returns them.
        Verbosity::Quiet | Verbosity::Normal => return,
        Verbosity::Steps => Level::INFO,
        Verbosity::Files => Level::DEBUG,
    };
    let events = tracing_subscriber::fmt()
        .with_max_level(level)
        // Otherwise an event that cannot be written is reported on the same
        // output, and the failure of that ends the program in the middle of
        // a run. Nobody reads the events then, so they can be lost.
        .log_internal_errors(false)
        .with_writer(io::stderr);
    match format {
        Format::Text => events.with_target(false).init(),
        Format::Json => events.json().init(),
    }
}
