//! Where a collection appears, and the directory it is built in.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use dass_domain::diagnostic::{
    Comparison, DiagnosticCause, Severity,
};

use super::error::WriteError;

/// What is appended to the name of the destination while it is built.
const STAGING_SUFFIX: &str = ".dass-staging";

/// The most bytes in the name of a file, on all usual file systems.
const LONGEST_FILE_NAME: usize = 255;

/// The most bytes in the name of an output, so that the directory in which
/// it is built can have its longer name.
const LONGEST_OUTPUT_NAME: usize =
    LONGEST_FILE_NAME.saturating_sub(STAGING_SUFFIX.len());

/// Why no collection can ever have a path.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OutputPathError {
    /// The path does not end in a name, such as `/` or `..`, so nothing can
    /// be created there.
    #[error("output path {path:?} does not name a directory")]
    Unnamed {
        /// The refused path.
        path: PathBuf,
    },
    /// The name is that of a directory for building, so the finished
    /// collection could not be told from one that was interrupted.
    #[error(
        "output name {name:?} ends in `{STAGING_SUFFIX}`; that is reserved for the directory in which an output is built"
    )]
    Reserved {
        /// The refused name.
        name: OsString,
    },
    /// The name leaves no room for what is appended to it while the output
    /// is built. File systems count bytes and not characters.
    #[error(
        "output name {name:?} has {observed} bytes; use at most {limit}, because `{STAGING_SUFFIX}` is appended to it for a while"
    )]
    NameTooLong {
        /// The refused name.
        name: OsString,
        /// Its number of bytes.
        observed: usize,
        /// The largest legal number.
        limit: usize,
    },
}

/// Why a collection cannot be written to a path.
#[derive(Debug, thiserror::Error)]
pub enum DestinationError {
    /// Something is at the path. It is never removed, and replaced only if it
    /// is an empty directory that appears in the very last moment on a file
    /// system that cannot rename without replacing.
    #[error("output {path:?} already exists")]
    Exists {
        /// The path.
        path: PathBuf,
    },
    /// Another run is writing this output, or one was interrupted. The two
    /// cannot be told apart, so the directory is never removed automatically.
    /// It may even hold a verified collection that was not renamed, so nobody
    /// is told to remove it either.
    #[error(
        "{path:?} exists, so another run is writing this output or stopped before the end; nothing can be written until that run ends or the directory is moved away"
    )]
    Unfinished {
        /// The directory in which the output is built.
        path: PathBuf,
    },
    /// The directory that shall contain the output does not exist or is no
    /// directory.
    #[error("{path:?} is no directory that could contain the output")]
    NoParent {
        /// The path of the parent.
        path: PathBuf,
    },
    /// The file system does not tell what is at the path.
    #[error("cannot examine {path:?}: {cause}")]
    Unknown {
        /// The path.
        path: PathBuf,
        /// The failure of the operating system.
        cause: io::Error,
    },
}

/// The two paths that belong to a collection. Whether something is there is
/// not known.
///
/// The collection is built in a directory with a fixed name beside its final
/// path. A sibling is on the same file system, so it can be renamed.
/// Because the name is fixed, a second run or the rest of an interrupted one
/// is noticed instead of being mixed up with this run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputPaths {
    path: PathBuf,
    staging: PathBuf,
}

/// A place for a new collection, which was free when it was examined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    paths: OutputPaths,
}

impl OutputPathError {
    /// Return the stable identifier of this failure for machine readers.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unnamed { .. } => "output-unnamed",
            Self::Reserved { .. } => "output-name-reserved",
            Self::NameTooLong { .. } => "output-name-too-long",
        }
    }

    /// Return what the rule asks for and what was found instead, if this
    /// failure is a difference between two values.
    #[must_use]
    pub fn comparison(&self) -> Option<Comparison> {
        match self {
            Self::NameTooLong {
                observed, limit, ..
            } => Some(Comparison::at_most(
                format_args!("{limit} bytes"),
                format_args!("{observed} bytes"),
            )),
            Self::Unnamed { .. } | Self::Reserved { .. } => None,
        }
    }
}

impl DiagnosticCause for DestinationError {
    fn code(&self) -> &'static str {
        match self {
            Self::Exists { .. } => "output-exists",
            Self::Unfinished { .. } => "output-unfinished",
            Self::NoParent { .. } => "output-parent-missing",
            Self::Unknown { .. } => "output-unknown",
        }
    }

    fn severity(&self) -> Severity {
        Severity::Error
    }

    fn system_paths(&self) -> Vec<&Path> {
        match self {
            Self::Exists { path }
            | Self::Unfinished { path }
            | Self::NoParent { path }
            | Self::Unknown { path, .. } => vec![path],
        }
    }
}

impl OutputPaths {
    /// Name the paths of a collection that shall appear at `path`.
    ///
    /// # Errors
    ///
    /// Returns an [`OutputPathError`] when `path` does not end in a name, or
    /// in one that is too long or reserved.
    pub fn try_new(path: &Path) -> Result<Self, OutputPathError> {
        let Some(name) = path.file_name() else {
            return Err(OutputPathError::Unnamed {
                path: path.to_owned(),
            });
        };
        if is_staging(path) {
            return Err(OutputPathError::Reserved {
                name: name.to_owned(),
            });
        }
        let observed = name.as_encoded_bytes().len();
        if observed > LONGEST_OUTPUT_NAME {
            return Err(OutputPathError::NameTooLong {
                name: name.to_owned(),
                observed,
                limit: LONGEST_OUTPUT_NAME,
            });
        }
        let parent = match path.parent() {
            Some(parent) if parent != Path::new("") => parent,
            Some(_) | None => Path::new("."),
        };
        let mut staging = OsString::from(name);
        staging.push(STAGING_SUFFIX);
        Ok(Self {
            // Built from its parts, because a separator at the end would
            // make the system follow a link.
            path: parent.join(name),
            staging: parent.join(staging),
        })
    }

    /// Return the path at which the finished collection appears.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Return the directory in which the collection is built.
    ///
    /// Discovery has to leave out both paths, since either could be below a
    /// source root.
    #[must_use]
    pub fn staging(&self) -> &Path {
        &self.staging
    }
}

impl Destination {
    /// Examine `paths` as the place of a new collection.
    ///
    /// This is meant to be called before any source is read. The paths are
    /// examined again before the collection is published.
    ///
    /// # Errors
    ///
    /// Returns a [`DestinationError`] when anything is at one of the paths,
    /// even a link that leads nowhere, or when the parent directory does not
    /// exist.
    pub fn try_new(
        paths: OutputPaths,
    ) -> Result<Self, DestinationError> {
        if let Some(parent) = paths.path.parent() {
            require_directory(parent)?;
        }
        let destination = Self { paths };
        destination.require_free()?;
        if exists(destination.paths.staging())? {
            return Err(destination.unfinished());
        }
        Ok(destination)
    }

    /// Return the paths that were examined.
    #[must_use]
    pub fn paths(&self) -> &OutputPaths {
        &self.paths
    }

    /// Require that nothing is at the final path.
    pub(super) fn require_free(
        &self,
    ) -> Result<(), DestinationError> {
        if exists(&self.paths.path)? {
            Err(DestinationError::Exists {
                path: self.paths.path.clone(),
            })
        } else {
            Ok(())
        }
    }

    /// Give the finished directory `staging` its final name.
    ///
    /// Nothing is replaced, not even an empty directory that appeared a
    /// moment ago: the system itself refuses the new name then.
    pub(super) fn occupy(
        &self,
        staging: &Path,
    ) -> Result<(), WriteError> {
        match rename_exclusively(staging, &self.paths.path) {
            Ok(()) => Ok(()),
            Err(cause)
                if cause.kind() == io::ErrorKind::AlreadyExists =>
            {
                Err(DestinationError::Exists {
                    path: self.paths.path.clone(),
                }
                .into())
            }
            Err(cause) if is_unavailable(&cause) => {
                self.occupy_after_test(staging)
            }
            Err(cause) => {
                Err(WriteError::file("rename", staging)(cause))
            }
        }
    }

    /// Do the same where the system has no such operation.
    ///
    /// An empty directory that appears between the two steps is replaced. On
    /// Windows, a file is replaced as well if the file system is a simple one
    /// such as FAT. Anything else makes the second step fail.
    fn occupy_after_test(
        &self,
        staging: &Path,
    ) -> Result<(), WriteError> {
        self.require_free()?;
        fs::rename(staging, &self.paths.path)
            .map_err(WriteError::file("rename", staging))
    }

    /// Report that the directory for building exists.
    pub(super) fn unfinished(&self) -> DestinationError {
        DestinationError::Unfinished {
            path: self.paths.staging.clone(),
        }
    }
}

/// Return whether the system or the file system cannot rename without
/// replacing.
///
/// Linux calls the argument invalid if only the file system cannot.
fn is_unavailable(cause: &io::Error) -> bool {
    matches!(
        cause.kind(),
        io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
    )
}

/// Rename a directory unless something has the new name already.
///
/// The error is [`io::ErrorKind::AlreadyExists`] if something has, and one
/// for which [`is_unavailable`] holds if this cannot be done here.
#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple"
))]
fn rename_exclusively(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)
        .map_err(io::Error::from)
}

/// Other systems have no safe binding for this.
#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple"
)))]
fn rename_exclusively(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Require that `path` is a directory, or a link to one.
fn require_directory(path: &Path) -> Result<(), DestinationError> {
    let is_directory = match fs::metadata(path) {
        Ok(metadata) => metadata.is_dir(),
        Err(cause)
            if matches!(
                cause.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::NotADirectory
            ) =>
        {
            false
        }
        Err(cause) => {
            return Err(DestinationError::Unknown {
                path: path.to_owned(),
                cause,
            });
        }
    };
    if is_directory {
        Ok(())
    } else {
        Err(DestinationError::NoParent {
            path: path.to_owned(),
        })
    }
}

/// Return whether anything is at `path`. Links are not followed.
fn exists(path: &Path) -> Result<bool, DestinationError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Ok(false)
        }
        Err(cause) => Err(DestinationError::Unknown {
            path: path.to_owned(),
            cause,
        }),
    }
}

/// Return whether `path` is the name of a directory in which a collection is
/// built.
pub(super) fn is_staging(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        name.as_encoded_bytes()
            .ends_with(STAGING_SUFFIX.as_bytes())
    })
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    /// The two ways to give the final name, of which the second is for
    /// systems and file systems that lack the first.
    const WAYS: [Occupy; 2] =
        [Destination::occupy, Destination::occupy_after_test];

    type Occupy = fn(&Destination, &Path) -> Result<(), WriteError>;

    fn examine(path: &Path) -> Result<Destination, DestinationError> {
        Destination::try_new(OutputPaths::try_new(path).unwrap())
    }

    #[test]
    fn a_free_path_has_a_sibling_for_building() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("out.d");

        let destination = examine(&path).unwrap();

        assert_eq!(destination.paths().path(), path);
        assert_eq!(
            destination.paths().staging(),
            directory
                .path()
                .join("out.d.dass-staging")
        );
        // Examining creates nothing.
        assert_eq!(
            fs::read_dir(directory.path())
                .unwrap()
                .count(),
            0
        );
    }

    #[test]
    fn a_name_alone_is_in_the_working_directory() {
        let destination =
            examine(Path::new("no-such-output")).unwrap();

        assert_eq!(
            destination.paths().path(),
            Path::new("./no-such-output")
        );
    }

    #[test]
    fn anything_at_the_path_is_refused() {
        let directory = TempDir::new().unwrap();
        let path = |name| directory.path().join(name);
        fs::write(path("file"), "").unwrap();
        fs::create_dir(path("empty")).unwrap();
        fs::create_dir_all(path("full/x")).unwrap();

        for name in ["file", "empty", "full"] {
            assert!(
                matches!(
                    examine(&path(name)),
                    Err(DestinationError::Exists { path: found })
                        if found == path(name)
                ),
                "{name}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_leads_nowhere_is_refused() {
        let directory = TempDir::new().unwrap();
        let link = directory.path().join("link");
        std::os::unix::fs::symlink("nowhere", &link).unwrap();
        let with_separator = directory.path().join("link/");

        for path in [link, with_separator] {
            assert!(matches!(
                examine(&path),
                Err(DestinationError::Exists { .. })
            ));
        }
    }

    #[test]
    fn the_rest_of_another_run_is_refused() {
        let directory = TempDir::new().unwrap();
        let staging = directory
            .path()
            .join("out.dass-staging");
        fs::create_dir(&staging).unwrap();

        let error =
            examine(&directory.path().join("out")).unwrap_err();

        assert!(
            matches!(&error, DestinationError::Unfinished { path }
                if *path == staging)
        );
    }

    /// `inspect` would call such a collection unfinished for ever.
    #[test]
    fn an_output_cannot_be_named_like_a_directory_for_building() {
        for name in ["out.dass-staging", ".dass-staging"] {
            let error = OutputPaths::try_new(Path::new(name))
                .unwrap_err()
                .to_string();

            assert_eq!(
                error,
                format!(
                    "output name {name:?} ends in `.dass-staging`; that is reserved for the directory in which an output is built"
                )
            );
        }
        for name in ["out.dass-staging.d", "dass-staging"] {
            OutputPaths::try_new(Path::new(name)).unwrap();
        }
    }

    #[test]
    fn a_path_needs_a_name_and_a_parent() {
        let directory = TempDir::new().unwrap();
        let file = directory.path().join("file");
        fs::write(&file, "").unwrap();

        for path in [directory.path().join(".."), "/".into()] {
            assert_eq!(
                OutputPaths::try_new(&path),
                Err(OutputPathError::Unnamed { path })
            );
        }
        for parent in [directory.path().join("missing"), file] {
            assert!(matches!(
                examine(&parent.join("out")),
                Err(DestinationError::NoParent { path })
                    if path == parent
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_parent_that_cannot_be_examined_keeps_its_cause() {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = TempDir::new().unwrap();
        let locked = directory.path().join("locked");
        fs::create_dir_all(locked.join("parent")).unwrap();
        let set_mode = |mode| {
            fs::set_permissions(
                &locked,
                fs::Permissions::from_mode(mode),
            )
            .unwrap();
        };
        set_mode(0o000);
        // The superuser can examine everything.
        let can_read_all = fs::read_dir(&locked).is_ok();
        let result = examine(&locked.join("parent/out"));
        set_mode(0o755);
        if can_read_all {
            return;
        }

        assert!(matches!(
            result,
            Err(DestinationError::Unknown { path, cause })
                if path == locked.join("parent")
                    && cause.kind()
                        == io::ErrorKind::PermissionDenied
        ));
    }

    #[test]
    fn a_free_name_is_given_in_both_ways() {
        for occupy in WAYS {
            let directory = TempDir::new().unwrap();
            let path = directory.path().join("out");
            let destination = examine(&path).unwrap();
            let staging = destination.paths().staging();
            fs::create_dir_all(staging.join("x")).unwrap();

            occupy(&destination, staging).unwrap();

            assert!(path.join("x").is_dir());
            assert!(!staging.exists());
        }
    }

    #[test]
    fn a_name_that_is_taken_is_not_replaced_in_either_way() {
        for occupy in WAYS {
            let directory = TempDir::new().unwrap();
            let path = directory.path().join("out");
            let destination = examine(&path).unwrap();
            let staging = destination.paths().staging();
            fs::create_dir_all(staging.join("x")).unwrap();
            // Renaming would replace an empty directory.
            fs::create_dir(&path).unwrap();

            let error = occupy(&destination, staging).unwrap_err();

            assert!(matches!(
                error,
                WriteError::Destination(DestinationError::Exists {
                    path: found
                }) if found == path
            ));
            assert!(staging.join("x").is_dir());
            assert!(!path.join("x").exists());
        }
    }

    #[test]
    fn a_directory_that_is_gone_cannot_get_a_name() {
        for occupy in WAYS {
            let directory = TempDir::new().unwrap();
            let destination =
                examine(&directory.path().join("out")).unwrap();
            let staging = destination.paths().staging();

            let error = occupy(&destination, staging).unwrap_err();

            assert!(matches!(
                error,
                WriteError::File { action: "rename", path, .. }
                    if path == staging
            ));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_missing_operation_is_told_from_other_failures() {
        use rustix::io::Errno;

        let is_unavailable =
            |code: Errno| is_unavailable(&io::Error::from(code));

        for missing in [Errno::INVAL, Errno::NOSYS, Errno::OPNOTSUPP]
        {
            assert!(is_unavailable(missing), "{missing}");
        }
        for failure in [Errno::ACCESS, Errno::EXIST, Errno::IO] {
            assert!(!is_unavailable(failure), "{failure}");
        }
    }
}
