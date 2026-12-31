//! The commands of the program.
//!
//! A command is a sequence of the library's stages. Results go to one
//! writer and everything else to another, so that a result can be processed
//! by a program while a person reads the warnings.

mod explanation;
mod failure;
mod report;
mod reporter;

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{
    ArgAction, Args, CommandFactory, FromArgMatches, Parser,
    Subcommand, ValueEnum,
};
use dass::adapter::SourceFormat;
use dass::config::Configuration;
use dass::discovery::SkippedEntries;
use dass::document::{
    DocumentError, Finding, Level, Location, ManifestDocument,
    PlanDocument,
};
use dass::orchestration::{
    PlannedCollection, discover, execute, explain, plan, verify,
};
use dass::output::{
    CreationTime, Destination, DestinationError, StoredCollection,
    inspect,
};
use dass::parallel::Workers;

pub(crate) use failure::Exit;
use failure::Failure;
use reporter::Reporter;
pub(crate) use reporter::{Format, Verbosity};

/// Collect related scientific data files into one validated dataset.
///
/// Files are matched by the tags in their names. Everything is checked
/// before anything is written, and the output appears only when it is
/// complete.
#[derive(Debug, Parser)]
#[command(
    name = "dass",
    after_help = "Exit codes:\n  \
        0  success\n  \
        1  the sources or the plan break a rule, whenever this is found\n  \
        2  the arguments or the configuration are wrong, or the place for\n     \
           the output is taken or does not exist\n  \
        3  reading or writing failed\n\n\
        A wrong command line is always answered as text."
)]
struct Arguments {
    /// The form of results, warnings and errors
    #[arg(long, global = true, value_enum, default_value_t)]
    format: Format,
    /// Show errors only, and no warnings
    #[arg(long, short, global = true, conflicts_with = "verbose")]
    quiet: bool,
    /// Show the steps of the run; twice shows every file too
    ///
    /// With several workers, the lines about single files have no fixed order,
    /// and after a failure their number can differ from run to run.
    #[arg(long, short, global = true, action = ArgAction::Count)]
    verbose: u8,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Show what `collect` would do, without writing anything
    Plan {
        #[command(flatten)]
        sources: Sources,
    },
    /// Check the names, tags, shapes, types and sizes of the sources
    ///
    /// Not every value is read, so `collect` can still find a damaged one.
    /// Nothing is written, and the output may exist already.
    Validate {
        #[command(flatten)]
        sources: Sources,
    },
    /// Write the collection
    ///
    /// The files are written to a directory beside the output, which is
    /// named like it with `.dass-staging` appended. This directory gets the
    /// name of the output when everything is written and verified. A run that
    /// is stopped, for example with Ctrl-C, leaves it behind and says nothing
    /// about it. The next run then refuses to start until the directory is
    /// moved away.
    Collect {
        #[command(flatten)]
        sources: Sources,
        /// Do the same as `plan`
        #[arg(long)]
        dry_run: bool,
    },
    /// Say what becomes of one file, and at which step it is left out
    ///
    /// This shows for each stream whether the globs select the file, which
    /// tags its path has, and where its values will be in the output. Nothing
    /// is written, and the file does not have to exist.
    Explain {
        #[command(flatten)]
        sources: Sources,
        /// The file, as seen from the current directory
        file: PathBuf,
    },
    /// Print the plan or the list of its sources as a JSON document
    ///
    /// The document is for inspection and for other programs. A collection
    /// cannot be made from it. It is JSON for either `--format`.
    Export {
        /// What to print
        #[arg(value_enum)]
        document: Exported,
        #[command(flatten)]
        sources: Sources,
    },
    /// Say what a finished collection contains, and whether it is intact
    ///
    /// The files are compared with what the collection says about itself:
    /// which files, tables and datasets there are and how long they are.
    /// Other files in the directory are only named in a warning. Changed values are not found. No configuration is needed.
    Inspect {
        /// The directory of the collection
        directory: PathBuf,
    },
}

/// Which sources a command reads, and how.
#[derive(Debug, Args)]
struct Sources {
    /// The configuration, a TOML file
    configuration: PathBuf,
    /// How many files may be read at the same time
    ///
    /// The result is always the same. `[batch]` limits the files in memory, so
    /// a higher number than its `max_files` has no effect. HDF5 files are read
    /// one after the other in any case.
    #[arg(
        long,
        value_name = "NUMBER",
        default_value = "1",
        value_parser = workers
    )]
    workers: Workers,
}

/// The documents that can be exported.
#[derive(Debug, Clone, Copy, ValueEnum)]
enum Exported {
    /// What is created, and what is loaded when
    Plan,
    /// Every source with its tags, its state and its place in the output
    Manifest,
}

/// What a legal command line asks for.
#[derive(Debug)]
enum Request {
    /// Run a command, answer in this format and say this much.
    Run(Command, Format, Verbosity),
    /// Show this text, which is the help or the version.
    Show(String),
}

/// What the program is given from outside.
pub(crate) struct Invocation {
    /// The command line, starting with the name of the program.
    pub(crate) arguments: Vec<OsString>,
    /// The current time, which is recorded in the output.
    pub(crate) started: SystemTime,
    /// The version of the program, which is recorded in the output.
    pub(crate) version: &'static str,
    /// Shows the events of the library from now on. It is called at most
    /// once, before the command starts.
    pub(crate) listen: fn(Verbosity, Format),
}

/// What a command is going to do with the output.
#[derive(Debug, Clone, Copy)]
enum Purpose {
    /// Only the sources matter.
    Check,
    /// The output shall be written, now or later.
    Write,
}

/// Run the command that `invocation` asks for.
///
/// The result is written to `results`; warnings and errors are written to
/// `diagnostics`.
pub(crate) fn run(
    invocation: Invocation,
    results: &mut impl Write,
    diagnostics: &mut impl Write,
) -> Exit {
    let Invocation {
        arguments,
        started,
        version,
        listen,
    } = invocation;
    let request = match parse(arguments, version) {
        Ok(request) => request,
        Err(error) => {
            let message = error.render().to_string();
            // There is no other place to report that this one cannot be
            // written.
            writeln!(diagnostics, "{}\n", message.trim_end()).ok();
            return Exit::Usage;
        }
    };
    let (format, verbosity) = match &request {
        Request::Run(_, format, verbosity) => (*format, *verbosity),
        Request::Show(_) => (Format::default(), Verbosity::Normal),
    };
    let mut reporter = Reporter::new(diagnostics, format, verbosity);
    let outcome = match request {
        Request::Run(command, ..) => {
            listen(verbosity, format);
            perform(command, started, version, format, &mut reporter)
        }
        Request::Show(text) => Ok(text),
    }
    .and_then(|result| write_result(results, &result));
    match outcome {
        Ok(()) => Exit::Success,
        Err(failure) => {
            for finding in failure.findings() {
                reporter.report(finding);
            }
            failure.exit()
        }
    }
}

/// Run the command and return its result in the requested format.
fn perform(
    command: Command,
    started: SystemTime,
    version: &'static str,
    format: Format,
    reporter: &mut Reporter<'_, impl Write>,
) -> Result<String, Failure> {
    match command {
        Command::Plan { sources }
        | Command::Collect {
            sources,
            dry_run: true,
        } => {
            let planned =
                prepare(&sources, Purpose::Write, reporter)?;
            report::plan(&planned, format).map_err(Failure::Document)
        }
        Command::Validate { sources } => {
            let planned =
                prepare(&sources, Purpose::Check, reporter)?;
            report::valid(planned.plan(), format)
                .map_err(Failure::Document)
        }
        Command::Collect {
            sources,
            dry_run: false,
        } => {
            // A wrong clock should not be found after hours of reading.
            let created = creation_time(started)?;
            let planned =
                prepare(&sources, Purpose::Write, reporter)?;
            let complete = execute(
                &planned,
                version.to_owned(),
                created,
                sources.workers,
                SourceFormat::load,
            )
            .and_then(verify)
            .map_err(|error| Failure::Execution(Box::new(error)))?;
            report::complete(planned.plan(), complete.path(), format)
                .map_err(Failure::Document)
        }
        Command::Explain { sources, file } => {
            explain_file(&sources, &file, format, reporter)
        }
        Command::Export { document, sources } => {
            let planned =
                prepare(&sources, Purpose::Check, reporter)?;
            let plan = planned.plan();
            match document {
                Exported::Plan => PlanDocument::of(plan)
                    .map_err(DocumentError::from)
                    .and_then(|document| document.to_json()),
                Exported::Manifest => ManifestDocument::of(plan)
                    .map_err(DocumentError::from)
                    .and_then(|document| document.to_json()),
            }
            .map_err(Failure::Document)
        }
        Command::Inspect { directory } => {
            let stored = inspect(&directory)
                .map_err(|error| Failure::Read(Box::new(error)))?;
            reporter.name_collection(stored.name().to_owned());
            warn_of_foreign(&stored, reporter);
            report::stored(&stored, format).map_err(Failure::Document)
        }
    }
}

/// Read the command line.
///
/// Its errors stay apart from those of a command, because the format to
/// answer in is not known when the command line is wrong.
fn parse(
    arguments: Vec<OsString>,
    version: &'static str,
) -> Result<Request, clap::Error> {
    let parsed = Arguments::command()
        .version(version)
        .try_get_matches_from(arguments)
        .and_then(|matches| Arguments::from_arg_matches(&matches));
    match parsed {
        Ok(Arguments {
            format,
            quiet,
            verbose,
            command,
        }) => {
            let verbosity = match (quiet, verbose) {
                (true, _) => Verbosity::Quiet,
                (false, 0) => Verbosity::Normal,
                (false, 1) => Verbosity::Steps,
                (false, _) => Verbosity::Files,
            };
            Ok(Request::Run(command, format, verbosity))
        }
        Err(error) if error.use_stderr() => Err(error),
        // The parser returns a text that was asked for as an error.
        Err(text) => Ok(Request::Show(text.render().to_string())),
    }
}

/// Read the number of workers. The parser of the command line shows `text`
/// before the message.
fn workers(text: &str) -> Result<Workers, String> {
    text.parse()
        .ok()
        .and_then(|count| Workers::try_new(count).ok())
        .ok_or_else(|| {
            format!(
                "expected a whole number from 1 to {}",
                Workers::LARGEST
            )
        })
}

/// Return the time to record for a run that started at `started`.
fn creation_time(
    started: SystemTime,
) -> Result<CreationTime, Failure> {
    started
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| {
            CreationTime::from_unix_seconds(elapsed.as_secs())
        })
        .map_err(Failure::Clock)
}

/// Say what becomes of `file`.
///
/// The answer about the path does not need a plan. What prevents one is
/// therefore a warning here, and only the place in the output stays unknown.
fn explain_file(
    sources: &Sources,
    file: &Path,
    format: Format,
    reporter: &mut Reporter<'_, impl Write>,
) -> Result<String, Failure> {
    let configuration = configure(&sources.configuration, reporter)?;
    let explanation =
        explain(&configuration, file).map_err(Failure::Discovery)?;
    let planned = explanation::needs_plan(&explanation)
        .then(|| {
            discover(configuration)
                .map_err(Failure::Discovery)
                .and_then(|found| {
                    plan(found, sources.workers)
                        .map_err(Failure::Plan)
                })
        })
        .and_then(|planned| {
            planned
                .map_err(|failure| {
                    for finding in failure.findings() {
                        reporter.report(Finding {
                            severity: Level::Warning,
                            ..finding
                        });
                    }
                })
                .ok()
        });
    explanation::render(file, explanation, planned.as_ref(), format)
        .map_err(Failure::Document)
}

/// Read the configuration at `path`.
fn configure(
    path: &Path,
    reporter: &mut Reporter<'_, impl Write>,
) -> Result<Configuration, Failure> {
    let text = fs::read_to_string(path).map_err(|cause| {
        Failure::ConfigurationFile {
            path: path.to_owned(),
            cause,
        }
    })?;
    let directory = path.parent().unwrap_or(Path::new(""));
    let configuration = Configuration::parse(&text, directory)
        .map_err(|cause| Failure::Configuration {
            path: path.to_owned(),
            cause,
        })?;
    reporter.name_collection(configuration.collection().to_string());
    Ok(configuration)
}

/// Do everything that comes before writing, and report warnings.
fn prepare(
    sources: &Sources,
    purpose: Purpose,
    reporter: &mut Reporter<'_, impl Write>,
) -> Result<PlannedCollection, Failure> {
    let configuration = configure(&sources.configuration, reporter)?;
    // Reading may take hours, so a place that is taken is found before.
    if let Err(error) =
        Destination::try_new(configuration.output().clone())
    {
        match purpose {
            Purpose::Check if is_taken(&error) => {
                reporter.report(Finding {
                    severity: Level::Warning,
                    ..Finding::of_cause(&error)
                });
            }
            Purpose::Check | Purpose::Write => {
                return Err(Failure::Destination(error));
            }
        }
    }

    let discovered =
        discover(configuration).map_err(Failure::Discovery)?;
    warn_of_skipped(discovered.skipped(), reporter);
    let planned =
        plan(discovered, sources.workers).map_err(Failure::Plan)?;
    for warning in planned.plan().warnings() {
        reporter.report(Finding::of(warning));
    }
    Ok(planned)
}

/// Return whether something is where the output shall appear. The sources can
/// be checked all the same.
fn is_taken(error: &DestinationError) -> bool {
    match error {
        DestinationError::Exists { .. }
        | DestinationError::Unfinished { .. } => true,
        DestinationError::NoParent { .. }
        | DestinationError::Unknown { .. } => false,
    }
}

/// Say which entries of the source tree are no sources because of their
/// kind. They could be missed otherwise.
fn warn_of_skipped(
    skipped: &SkippedEntries,
    reporter: &mut Reporter<'_, impl Write>,
) {
    let links = skipped.links.iter().map(|path| {
        (path, "link-skipped", "symbolic link not followed")
    });
    let special = skipped.special.iter().map(|path| {
        (path, "special-file-skipped", "not a regular file")
    });
    for (path, code, message) in links.chain(special) {
        reporter.report(Finding {
            paths: vec![Location::of_source(path)],
            ..Finding::new(
                Level::Warning,
                code,
                format_args!("{message}: {path}"),
            )
        });
    }
}

/// Name the files in the directory of a collection that somebody else put
/// there. They could be taken for a part of it otherwise.
fn warn_of_foreign(
    collection: &StoredCollection,
    reporter: &mut Reporter<'_, impl Write>,
) {
    let files = collection.foreign_files();
    if files.is_empty() {
        return;
    }
    let names: Vec<_> = files
        .iter()
        .map(|file| format!("\n- {}", file.display()))
        .collect();
    reporter.report(Finding {
        paths: files
            .iter()
            .map(|file| {
                Location::of_system(
                    &collection.directory().join(file),
                )
            })
            .collect(),
        ..Finding::new(
            Level::Warning,
            "foreign-files",
            format_args!(
                "not part of the collection:{}",
                names.concat()
            ),
        )
    });
}

fn write_result(
    results: &mut impl Write,
    text: &str,
) -> Result<(), Failure> {
    match results
        .write_all(text.as_bytes())
        .and_then(|()| results.flush())
    {
        // The reader has seen enough, as `head` does.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
            Ok(())
        }
        written => written.map_err(Failure::Result),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// No result would tell that the option is ignored.
    #[test]
    fn the_number_of_workers_is_the_one_of_the_option() {
        let workers = |arguments: &[&str]| {
            let arguments = Arguments::parse_from(
                [&["dass", "plan", "a.toml"], arguments].concat(),
            );
            let Command::Plan { sources } = arguments.command else {
                panic!("{arguments:?}");
            };
            sources.workers.get().get()
        };

        assert_eq!(workers(&[]), 1);
        assert_eq!(workers(&["--workers", "3"]), 3);
        assert_eq!(workers(&["--workers", "64"]), 64);
    }

    /// The clock is tested first, so nobody waits for the sources in vain.
    #[test]
    fn a_wrong_clock_is_found_before_anything_is_read() {
        let started = UNIX_EPOCH
            .checked_sub(Duration::from_secs(1))
            .unwrap();
        let mut results = Vec::new();
        let mut diagnostics = Vec::new();

        let exit = run(
            Invocation {
                arguments: ["dass", "collect", "absent.toml"]
                    .map(OsString::from)
                    .to_vec(),
                started,
                version: "1",
                listen: |_, _| {},
            },
            &mut results,
            &mut diagnostics,
        );

        assert_eq!(exit, Exit::Failed);
        assert_eq!(results, b"");
        let message = String::from_utf8(diagnostics).unwrap();
        assert!(message.starts_with("error[clock]: "), "{message}");
    }
}
