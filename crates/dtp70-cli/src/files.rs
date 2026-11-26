//! Reading charts and writing results.
//!
//! The only code in this part of the library that touches the file system.
//! A result is written to a new temporary file next to it (`NAME.PID-N.tmp`,
//! created so that no existing file is touched), flushed to the disk, and
//! then renamed to `NAME`, so the result file is either absent, the previous
//! file, or complete.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use thiserror::Error;

/// Appended, after the process id and a number, to a path while its file is
/// being written.
const TEMPORARY_SUFFIX: &str = ".tmp";

/// Appended to the output path for the sheets of a stopped read.
const PARTIAL_SUFFIX: &str = ".partial";

/// How many names are tried for a new file before giving up: a sanity limit,
/// far above the files one run could have left.
const MAX_NAME_ATTEMPTS: u32 = 1000;

/// The largest text file read: a sanity limit, far above any chart (a chart
/// of 10 000 patches is about 1 MiB) or partial file.
pub const MAX_TEXT_BYTES: u64 = 64 * 1024 * 1024;

/// A file could not be read or written.
#[derive(Debug, Error)]
#[error("{}: {source}", path.display())]
pub struct FileError {
    /// The file.
    pub path: PathBuf,
    /// What the operating system said, or [`TooLarge`] (kind
    /// [`io::ErrorKind::FileTooLarge`]).
    #[source]
    pub source: io::Error,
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
pub struct TooLarge {
    /// The limit, bytes.
    pub limit_bytes: u64,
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
pub fn partial_path(output: &Path) -> PathBuf {
    with_suffix(output, PARTIAL_SUFFIX)
}

/// Creates a new temporary file next to `path` (`path.PID-N.tmp`, the first
/// `N` whose file does not exist yet), so that no other file is opened.
fn create_temporary(path: &Path) -> Result<(PathBuf, File), FileError> {
    let process = std::process::id();
    let mut last_error = None;
    for attempt in 1..=MAX_NAME_ATTEMPTS {
        let temporary = with_suffix(path, &format!(".{process}-{attempt}{TEMPORARY_SUFFIX}"));
        match OpenOptions::new().write(true).create_new(true).open(&temporary) {
            Ok(file) => return Ok((temporary, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                last_error = Some((temporary, error));
            }
            Err(error) => return Err(FileError::new(&temporary, error)),
        }
    }
    let (temporary, error) = last_error.unwrap_or_else(|| {
        (with_suffix(path, TEMPORARY_SUFFIX), io::Error::from(io::ErrorKind::AlreadyExists))
    });
    Err(FileError::new(&temporary, error))
}

/// Reads a text file of at most [`MAX_TEXT_BYTES`]. Bytes that are not UTF-8
/// become U+FFFD; CGATS files are ASCII, and only free text such as a
/// description could be affected.
///
/// # Errors
///
/// [`FileError`] if the file cannot be read, or is larger than the limit
/// ([`TooLarge`]).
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
pub fn write_atomically(path: &Path, contents: &[u8]) -> Result<(), FileError> {
    let (temporary, mut file) = create_temporary(path)?;
    let written = file
        .write_all(contents)
        .and_then(|()| file.sync_all())
        .map_err(|source| FileError::new(&temporary, source));
    drop(file);
    let result = written
        .and_then(|()| fs::rename(&temporary, path).map_err(|source| FileError::new(path, source)));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
        return result;
    }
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
pub fn write_together(files: &[(&Path, &[u8])]) -> Result<(), FileError> {
    let mut temporaries: Vec<PathBuf> = Vec::with_capacity(files.len());
    let remove = |temporaries: &[PathBuf]| {
        for temporary in temporaries {
            let _ = fs::remove_file(temporary);
        }
    };
    for (path, contents) in files {
        let created = create_temporary(path).and_then(|(temporary, mut file)| {
            temporaries.push(temporary.clone());
            file.write_all(contents)
                .and_then(|()| file.sync_all())
                .map_err(|source| FileError::new(&temporary, source))
        });
        if let Err(error) = created {
            remove(&temporaries);
            return Err(error);
        }
    }
    for (index, ((path, _), temporary)) in files.iter().zip(&temporaries).enumerate() {
        if let Err(source) = fs::rename(temporary, path) {
            remove(temporaries.get(index..).unwrap_or_default());
            return Err(FileError::new(path, source));
        }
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
pub fn write_new(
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
pub fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        (Err(_), Err(_)) => resolved(a).zip(resolved(b)).is_some_and(|(a, b)| a == b),
        _ => false,
    }
}

/// Whether `path` names something that exists and is not a regular file (a
/// directory, a device, a socket), which a result must not replace. A
/// symbolic link is followed.
#[must_use]
pub fn is_other_than_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| !metadata.is_file())
}

/// Checks that a file can be created next to `path` (where the result and
/// the partial file are written): creates a new temporary file and removes
/// it again. No existing file is opened. Done before the instrument is
/// touched, so a read is not wasted on an unwritable output path.
///
/// # Errors
///
/// [`FileError`] naming the temporary file that could not be created.
pub fn check_writable(path: &Path) -> Result<(), FileError> {
    let (temporary, file) = create_temporary(path)?;
    drop(file);
    fs::remove_file(&temporary).map_err(|source| FileError::new(&temporary, source))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dtp70-files-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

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
        let dir = scratch("atomic");
        let path = dir.join("out.ti3");
        write_atomically(&path, b"first").unwrap();
        write_atomically(&path, b"second").unwrap();
        assert_eq!(read_text(&path).unwrap(), "second");
        check_writable(&path).unwrap();
        assert_eq!(leftovers(&dir), ["out.ti3"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_with_the_old_temporary_name_is_left_alone() {
        let dir = scratch("temporary");
        let path = dir.join("out.ti3");
        let other = dir.join("out.ti3.tmp");
        fs::write(&other, "not ours").unwrap();
        check_writable(&path).unwrap();
        write_atomically(&path, b"result").unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "not ours");
        assert_eq!(leftovers(&dir), ["out.ti3", "out.ti3.tmp"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_rename_onto_a_directory_fails_and_cleans_up() {
        let dir = scratch("directory");
        let path = dir.join("out.ti3");
        fs::create_dir_all(path.join("inside")).unwrap();
        assert!(is_other_than_file(&path));
        assert!(!is_other_than_file(&dir.join("absent")));
        let error = write_atomically(&path, b"x").unwrap_err();
        assert_eq!(error.path, path);
        assert_eq!(leftovers(&dir), ["out.ti3"], "no temporary file left");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn new_files_take_the_first_free_name() {
        let dir = scratch("new");
        assert_eq!(write_new(&dir, "out", "ti3", b"a").unwrap(), dir.join("out.ti3"));
        assert_eq!(write_new(&dir, "out", "ti3", b"b").unwrap(), dir.join("out-2.ti3"));
        assert_eq!(fs::read_to_string(dir.join("out.ti3")).unwrap(), "a");
        assert!(write_new(&dir.join("absent"), "out", "ti3", b"c").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_text_file_beyond_the_limit_is_refused() {
        let dir = scratch("large");
        let path = dir.join("big.ti2");
        let file = File::create(&path).unwrap();
        file.set_len(MAX_TEXT_BYTES + 1).unwrap();
        let error = read_text(&path).unwrap_err();
        assert_eq!(error.source.kind(), io::ErrorKind::FileTooLarge);
        assert!(error.to_string().contains("larger than 64 MiB"), "{error}");
        fs::remove_dir_all(&dir).unwrap();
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
