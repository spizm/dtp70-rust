//! Reading charts and writing results.
//!
//! The only code in this part of the library that touches the file system.
//! A result is written to a new temporary file next to it (`NAME.XXXXXX.tmp`,
//! a random name created by `tempfile` so that no existing file is touched),
//! flushed to the disk, and then renamed to `NAME`, so the result file is
//! either absent, the previous file, or complete. A temporary file that is
//! not renamed is removed when it is dropped, on every way out.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;
use thiserror::Error;

/// Appended, after a random part, to a path while its file is being written.
const TEMPORARY_SUFFIX: &str = ".tmp";

/// Appended to the output path for the sheets of a stopped read.
const PARTIAL_SUFFIX: &str = ".partial";

/// How many names [`write_new`] tries before giving up: a sanity limit, far
/// above the files one run could have left.
const MAX_NAME_ATTEMPTS: u32 = 1000;

/// The largest text file read: a sanity limit, far above any chart (a chart
/// of 10 000 patches is about 1 MiB) or partial file.
pub(crate) const MAX_TEXT_BYTES: u64 = 64 * 1024 * 1024;

/// A file could not be read or written.
#[derive(Debug, Error)]
#[error("{}: {source}", path.display())]
pub struct FileError {
    /// The file.
    pub(crate) path: PathBuf,
    /// What the operating system said, or [`TooLarge`] (kind
    /// [`io::ErrorKind::FileTooLarge`]).
    #[source]
    pub(crate) source: io::Error,
}

impl FileError {
    fn new(path: &Path, source: io::Error) -> Self {
        Self { path: path.to_owned(), source }
    }
}

/// A file larger than [`MAX_TEXT_BYTES`], refused unread; the source of a
/// [`FileError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the file is larger than {} MiB, which no chart or partial file is", .limit_bytes / (1024 * 1024))]
pub(crate) struct TooLarge {
    /// The limit, bytes.
    pub(crate) limit_bytes: u64,
}

/// A path with a suffix appended to its file name.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name: OsString = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// The path of the partial file next to an output file: `out.ti3` gives
/// `out.ti3.partial`.
#[must_use]
pub(crate) fn partial_path(output: &Path) -> PathBuf {
    with_suffix(output, PARTIAL_SUFFIX)
}

/// Creates a new temporary file next to `path` (`path.XXXXXX.tmp`), so that
/// no other file is opened. It is removed when dropped unless it is renamed
/// with [`persist`].
///
/// On Unix it is created with the mode a new file gets (0666 less the umask),
/// not `tempfile`'s 0600, since it becomes the result file.
fn create_temporary(path: &Path) -> Result<NamedTempFile, FileError> {
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mut prefix = path.file_name().unwrap_or_default().to_owned();
    prefix.push(".");
    let mut builder = tempfile::Builder::new();
    builder.prefix(&prefix).suffix(TEMPORARY_SUFFIX);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    // tempfile's error names the temporary file it tried.
    builder.tempfile_in(directory).map_err(|source| FileError::new(path, source))
}

/// Writes `contents` to a temporary file and flushes it to the disk.
fn write_temporary(temporary: &mut NamedTempFile, contents: &[u8]) -> Result<(), FileError> {
    temporary
        .write_all(contents)
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|source| FileError::new(temporary.path(), source))
}

/// Renames a written temporary file over `path`. On failure the temporary
/// file is removed.
fn persist(temporary: NamedTempFile, path: &Path) -> Result<(), FileError> {
    temporary.persist(path).map(drop).map_err(|error| FileError::new(path, error.error))
}

/// Reads a text file of at most `MAX_TEXT_BYTES`. Bytes that are not UTF-8
/// become U+FFFD; CGATS files are ASCII, and only free text such as a
/// description could be affected.
///
/// # Errors
///
/// [`FileError`] if the file cannot be read, or is larger than the limit
/// (`TooLarge`).
pub fn read_text(path: &Path) -> Result<String, FileError> {
    let error = |source| FileError::new(path, source);
    let file = File::open(path).map_err(error)?;
    let mut bytes = Vec::new();
    file.take(MAX_TEXT_BYTES + 1).read_to_end(&mut bytes).map_err(error)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_TEXT_BYTES {
        let too_large = TooLarge { limit_bytes: MAX_TEXT_BYTES };
        return Err(error(io::Error::new(io::ErrorKind::FileTooLarge, too_large)));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Makes a written file's directory entry durable (a rename or a creation).
/// Only Unix can open a directory to flush it; elsewhere the rename is left
/// to the file system.
#[cfg_attr(
    not(unix),
    expect(clippy::unnecessary_wraps, reason = "the Unix form of this function can fail")
)]
fn sync_directory_of(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let directory = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        File::open(directory)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Writes a file so that it never holds part of its contents: to a new
/// temporary file next to it first, flushed to the disk, then renamed over
/// `path`, and the directory flushed. On failure the temporary file is
/// removed and `path` is unchanged.
///
/// # Errors
///
/// [`FileError`] naming the file that could not be written or renamed.
pub(crate) fn write_atomically(path: &Path, contents: &[u8]) -> Result<(), FileError> {
    let mut temporary = create_temporary(path)?;
    write_temporary(&mut temporary, contents)?;
    persist(temporary, path)?;
    sync_directory_of(path).map_err(|source| FileError::new(path, source))
}

/// Writes several files that belong together, each as [`write_atomically`]
/// does, but none is renamed into place before all are written and flushed:
/// if one cannot be written, the temporary files are removed and no file is
/// changed. (A rename that fails after an earlier one succeeded leaves the
/// earlier file replaced; the error names the file that was not.)
///
/// # Errors
///
/// [`FileError`] naming the file that could not be written or renamed.
pub(crate) fn write_together(files: &[(&Path, &[u8])]) -> Result<(), FileError> {
    // Every temporary file not yet renamed is removed when this returns.
    let temporaries = files
        .iter()
        .map(|(path, contents)| {
            let mut temporary = create_temporary(path)?;
            write_temporary(&mut temporary, contents)?;
            Ok(temporary)
        })
        .collect::<Result<Vec<_>, FileError>>()?;
    for ((path, _), temporary) in files.iter().zip(temporaries) {
        persist(temporary, path)?;
    }
    files
        .iter()
        .try_for_each(|(path, _)| sync_directory_of(path).map_err(|e| FileError::new(path, e)))
}

/// Writes a new file in `directory` named `STEM.EXTENSION`, or
/// `STEM-2.EXTENSION` and so on, the first name not taken, and flushes it to
/// the disk. Nothing that exists is touched. Returns the path written.
///
/// # Errors
///
/// [`FileError`] if no file can be created there or it cannot be written.
pub(crate) fn write_new(
    directory: &Path,
    stem: &str,
    extension: &str,
    contents: &[u8],
) -> Result<PathBuf, FileError> {
    let mut last = None;
    for attempt in 1..=MAX_NAME_ATTEMPTS {
        let name = if attempt == 1 {
            format!("{stem}.{extension}")
        } else {
            format!("{stem}-{attempt}.{extension}")
        };
        let path = directory.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let written = file.write_all(contents).and_then(|()| file.sync_all());
                drop(file);
                return match written {
                    Ok(()) => {
                        let _ = sync_directory_of(&path);
                        Ok(path)
                    }
                    Err(source) => {
                        let _ = fs::remove_file(&path);
                        Err(FileError::new(&path, source))
                    }
                };
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                last = Some((path, error));
            }
            Err(error) => return Err(FileError::new(&path, error)),
        }
    }
    let (path, error) = last
        .unwrap_or_else(|| (directory.join(stem), io::Error::from(io::ErrorKind::AlreadyExists)));
    Err(FileError::new(&path, error))
}

/// A path with its directory resolved, for comparing two files that may not
/// exist yet: the canonical directory and the file name in lower case.
fn resolved(path: &Path) -> Option<(PathBuf, String)> {
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    Some((fs::canonicalize(directory).ok()?, name))
}

/// Whether two paths name the same file: the same path, or the same file once
/// both exist. If neither exists yet, whether they would be one file in one
/// directory; names that differ only in the case of their letters count as
/// one, since on many file systems they are.
#[must_use]
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        (Err(_), Err(_)) => resolved(a).zip(resolved(b)).is_some_and(|(a, b)| a == b),
        _ => false,
    }
}

/// Whether something exists at `path`. A symbolic link is followed; a path
/// whose metadata cannot be read counts as nothing there.
#[must_use]
pub(crate) fn exists(path: &Path) -> bool {
    path.exists()
}

/// Removes the file at `path` if there is one; returns whether there was.
///
/// # Errors
///
/// [`FileError`] if there is a file and it cannot be removed.
pub(crate) fn remove_if_present(path: &Path) -> Result<bool, FileError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(FileError::new(path, error)),
    }
}

/// Whether `path` names something that exists and is not a regular file (a
/// directory, a device, a socket), which a result must not replace. A
/// symbolic link is followed.
#[must_use]
pub(crate) fn is_other_than_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| !metadata.is_file())
}

/// Checks that a file can be created next to `path` (where the result and
/// the partial file are written): creates a new temporary file and removes
/// it again. No existing file is opened. Done before the instrument is
/// touched, so a read is not wasted on an unwritable output path.
///
/// # Errors
///
/// [`FileError`] for `path`, whose message names the temporary file that
/// could not be created or removed.
pub(crate) fn check_writable(path: &Path) -> Result<(), FileError> {
    create_temporary(path)?.close().map_err(|source| FileError::new(path, source))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leftovers(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn suffixes() {
        assert_eq!(partial_path(Path::new("dir/out.ti3")), Path::new("dir/out.ti3.partial"));
    }

    #[test]
    fn atomic_write_replaces_and_leaves_no_temporary() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        let path = dir.join("out.ti3");
        write_atomically(&path, b"first").unwrap();
        write_atomically(&path, b"second").unwrap();
        assert_eq!(read_text(&path).unwrap(), "second");
        check_writable(&path).unwrap();
        assert_eq!(leftovers(dir), ["out.ti3"]);
    }

    #[test]
    fn a_tmp_file_that_is_not_ours_is_left_alone() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        let path = dir.join("out.ti3");
        let other = dir.join("out.ti3.tmp");
        fs::write(&other, "not ours").unwrap();
        check_writable(&path).unwrap();
        write_atomically(&path, b"result").unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "not ours");
        assert_eq!(leftovers(dir), ["out.ti3", "out.ti3.tmp"]);
    }

    #[test]
    fn a_rename_onto_a_directory_fails_and_cleans_up() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        let path = dir.join("out.ti3");
        fs::create_dir_all(path.join("inside")).unwrap();
        assert!(is_other_than_file(&path));
        assert!(!is_other_than_file(&dir.join("absent")));
        let error = write_atomically(&path, b"x").unwrap_err();
        assert_eq!(error.path, path);
        assert_eq!(leftovers(dir), ["out.ti3"], "no temporary file left");
    }

    #[test]
    #[cfg(unix)]
    fn a_result_gets_the_mode_of_a_new_file() {
        use std::os::unix::fs::PermissionsExt;
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        fs::write(dir.join("plain"), "x").unwrap();
        write_atomically(&dir.join("out.ti3"), b"x").unwrap();
        write_together(&[(&dir.join("c.pdf"), b"x"), (&dir.join("c.ti2"), b"x")]).unwrap();
        // 0666 less the umask, not tempfile's 0600.
        for name in ["out.ti3", "c.pdf", "c.ti2"] {
            assert_eq!(mode(&dir.join(name)), mode(&dir.join("plain")), "{name}");
        }
    }

    #[test]
    fn files_written_together_are_all_or_nothing() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        let first = dir.join("c.pdf");
        fs::write(&first, "old").unwrap();
        let second = dir.join("absent").join("c.ti2");
        let error = write_together(&[(&first, b"new"), (&second, b"new")]).unwrap_err();
        assert_eq!(error.path, second);
        assert_eq!(fs::read_to_string(&first).unwrap(), "old");
        assert_eq!(leftovers(dir), ["c.pdf"], "no temporary file left");
    }

    #[test]
    fn new_files_take_the_first_free_name() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        assert_eq!(write_new(dir, "out", "ti3", b"a").unwrap(), dir.join("out.ti3"));
        assert_eq!(write_new(dir, "out", "ti3", b"b").unwrap(), dir.join("out-2.ti3"));
        assert_eq!(fs::read_to_string(dir.join("out.ti3")).unwrap(), "a");
        assert!(write_new(&dir.join("absent"), "out", "ti3", b"c").is_err());
    }

    #[test]
    fn a_text_file_beyond_the_limit_is_refused() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        let path = dir.join("big.ti2");
        let file = File::create(&path).unwrap();
        file.set_len(MAX_TEXT_BYTES + 1).unwrap();
        let error = read_text(&path).unwrap_err();
        assert_eq!(error.source.kind(), io::ErrorKind::FileTooLarge);
        assert!(error.to_string().contains("larger than 64 MiB"), "{error}");
    }

    #[test]
    fn errors_name_the_file() {
        let missing = Path::new("/nonexistent-dir-for-dtp70/none.ti2");
        let error = read_text(missing).unwrap_err();
        assert!(error.to_string().starts_with("/nonexistent-dir-for-dtp70/none.ti2: "), "{error}");
        let error = write_atomically(missing, b"x").unwrap_err();
        assert!(error.to_string().contains("none.ti2."), "{error}");
        assert!(error.to_string().contains(".tmp"), "{error}");
        assert!(check_writable(missing).is_err());
    }
}
