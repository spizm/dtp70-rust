//! Reading charts and writing results.
//!
//! The only code in this part of the library that touches the file system.
//! A result is written to `NAME.tmp` and then renamed to `NAME`, so the
//! result file is either absent, the previous file, or complete.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::{fs, io};

use thiserror::Error;

/// Appended to a path while its file is being written.
const TEMPORARY_SUFFIX: &str = ".tmp";

/// Appended to the output path for the sheets of a stopped read.
const PARTIAL_SUFFIX: &str = ".partial";

/// A file could not be read or written.
#[derive(Debug, Error)]
#[error("{}: {source}", path.display())]
pub struct FileError {
    /// The file.
    pub path: PathBuf,
    /// What the operating system said.
    #[source]
    pub source: io::Error,
}

impl FileError {
    fn new(path: &Path, source: io::Error) -> Self {
        Self { path: path.to_owned(), source }
    }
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

/// The path a file is written to before it is renamed: `out.ti3` gives
/// `out.ti3.tmp`.
#[must_use]
pub fn temporary_path(output: &Path) -> PathBuf {
    with_suffix(output, TEMPORARY_SUFFIX)
}

/// Reads a text file. Bytes that are not UTF-8 become U+FFFD; CGATS files
/// are ASCII, and only free text such as a description could be affected.
///
/// # Errors
///
/// [`FileError`] if the file cannot be read.
pub fn read_text(path: &Path) -> Result<String, FileError> {
    let bytes = fs::read(path).map_err(|source| FileError::new(path, source))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Writes a file so that it never holds part of its contents: to the
/// temporary path first, then renamed over `path`. On failure the temporary
/// file is removed and `path` is unchanged.
///
/// # Errors
///
/// [`FileError`] naming the file that could not be written or renamed.
pub fn write_atomically(path: &Path, contents: &[u8]) -> Result<(), FileError> {
    let temporary = temporary_path(path);
    let result = fs::write(&temporary, contents)
        .map_err(|source| FileError::new(&temporary, source))
        .and_then(|()| fs::rename(&temporary, path).map_err(|source| FileError::new(path, source)));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Checks that a file can be created next to `path` (where the result and
/// the partial file are written): creates the temporary file and removes it
/// again. Done before the instrument is touched, so a read is not wasted on
/// an unwritable output path.
///
/// # Errors
///
/// [`FileError`] naming the temporary file that could not be created.
pub fn check_writable(path: &Path) -> Result<(), FileError> {
    let temporary = temporary_path(path);
    fs::File::create(&temporary).map_err(|source| FileError::new(&temporary, source))?;
    fs::remove_file(&temporary).map_err(|source| FileError::new(&temporary, source))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffixes() {
        assert_eq!(partial_path(Path::new("dir/out.ti3")), Path::new("dir/out.ti3.partial"));
        assert_eq!(temporary_path(Path::new("out.ti3")), Path::new("out.ti3.tmp"));
    }

    #[test]
    fn atomic_write_replaces_and_leaves_no_temporary() {
        let dir = std::env::temp_dir().join(format!("dtp70-files-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.ti3");
        write_atomically(&path, b"first").unwrap();
        write_atomically(&path, b"second").unwrap();
        assert_eq!(read_text(&path).unwrap(), "second");
        assert!(!temporary_path(&path).exists());
        check_writable(&path).unwrap();
        assert!(!temporary_path(&path).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn errors_name_the_file() {
        let missing = Path::new("/nonexistent-dir-for-dtp70/none.ti2");
        let error = read_text(missing).unwrap_err();
        assert!(error.to_string().starts_with("/nonexistent-dir-for-dtp70/none.ti2: "), "{error}");
        let error = write_atomically(missing, b"x").unwrap_err();
        assert!(error.to_string().contains("none.ti2.tmp"), "{error}");
        assert!(check_writable(missing).is_err());
    }
}
