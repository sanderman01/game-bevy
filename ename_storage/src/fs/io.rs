//! The file operations the journal is built from, with each OS's rules in one place.

use crate::StorageError;
use std::{
    fs::{self, File},
    io::{self, Write},
    path::Path,
};

pub(super) fn err(what: &str, path: &Path) -> impl FnOnce(io::Error) -> StorageError + use<> {
    let context = format!("could not {what} {}", path.display());
    move |source| StorageError::io(context, source)
}

/// Whether an error from opening or removing a path means there is nothing there: it, or a
/// directory above it, does not exist, or a file is where a directory above it should be.
pub(super) fn is_absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// Writes a new file and flushes it to the device before returning.
pub(super) fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    let mut file = File::create_new(path).map_err(err("create", path))?;
    file.write_all(bytes).map_err(err("write", path))?;
    file.sync_all().map_err(err("flush", path))
}

/// Makes the entries of `dir` (creations, renames, removals) durable.
///
/// Unix: `fsync` on the directory; on macOS Rust's `sync_all` is `F_FULLFSYNC`, which also flushes
/// the drive's cache. A filesystem that cannot sync a directory says so with `EINVAL`, and then
/// there is nothing more to do. Windows has no directory sync: NTFS logs metadata changes in
/// order, so a rename is never half done, but the last ones before a power cut may be undone.
#[cfg(unix)]
pub(super) fn sync_dir(dir: &Path) -> Result<(), StorageError> {
    match File::open(dir).and_then(|dir| dir.sync_all()) {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
            ) =>
        {
            Ok(())
        }
        result => result.map_err(err("flush the directory", dir)),
    }
}

#[cfg(not(unix))]
pub(super) fn sync_dir(_dir: &Path) -> Result<(), StorageError> {
    Ok(())
}

/// Moves `from` to `to`, replacing a file there. On Windows too, where `std::fs::rename` replaces
/// an existing file atomically on NTFS.
pub(super) fn rename(from: &Path, to: &Path) -> Result<(), StorageError> {
    retrying(|| fs::rename(from, to)).map_err(|source| {
        StorageError::io(
            format!("could not move {} to {}", from.display(), to.display()),
            source,
        )
    })
}

/// Removes a directory tree; one that is already gone is fine.
pub(super) fn remove_dir_all(dir: &Path) -> Result<(), StorageError> {
    match retrying(|| fs::remove_dir_all(dir)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result.map_err(err("remove", dir)),
    }
}

/// Removes a file; whether it was there.
pub(super) fn remove_file(path: &Path) -> Result<bool, StorageError> {
    match retrying(|| fs::remove_file(path)) {
        Ok(()) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(err("remove", path)(error)),
    }
}

pub(super) fn is_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// Whether a commit can replace or remove `target` when it `exists`, or create it in `dir`, the
/// nearest directory above it that exists, as far as the OS can tell beforehand.
///
/// Unix: `dir` is writable, which is all a rename or an unlink needs.
#[cfg(unix)]
#[allow(unsafe_code, reason = "access(2) has no safe std wrapper")]
pub(super) fn check_writable(dir: &Path, target: &Path, _exists: bool) -> Result<(), StorageError> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let refused = |source| {
        StorageError::io(
            format!(
                "cannot write {}: {} is not writable",
                target.display(),
                dir.display()
            ),
            source,
        )
    };
    let path = CString::new(dir.as_os_str().as_bytes())
        .map_err(|_| refused(io::Error::from(io::ErrorKind::InvalidInput)))?;
    // SAFETY: `path` is a NUL-terminated string that outlives the call.
    if unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0 {
        Ok(())
    } else {
        Err(refused(io::Error::last_os_error()))
    }
}

/// Windows: the file has no read-only attribute, and it opens with `DELETE` access while sharing
/// everything, which fails when another program holds it open without `FILE_SHARE_DELETE`, as a
/// rename over it would.
#[cfg(windows)]
pub(super) fn check_writable(_dir: &Path, file: &Path, exists: bool) -> Result<(), StorageError> {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE: u32 = 0x0001_0000;
    const FILE_SHARE_READ_WRITE_DELETE: u32 = 0x1 | 0x2 | 0x4;
    if !exists {
        return Ok(());
    }
    let refused = |source| StorageError::io(format!("cannot replace {}", file.display()), source);
    let meta = fs::metadata(file).map_err(refused)?;
    if meta.permissions().readonly() {
        return Err(refused(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the file is read-only",
        )));
    }
    retrying(|| {
        fs::OpenOptions::new()
            .access_mode(DELETE)
            .share_mode(FILE_SHARE_READ_WRITE_DELETE)
            .open(file)
    })
    .map(drop)
    .map_err(refused)
}

#[cfg(not(any(unix, windows)))]
pub(super) fn check_writable(
    _dir: &Path,
    _target: &Path,
    _exists: bool,
) -> Result<(), StorageError> {
    Ok(())
}

/// Retries an operation another process can block for a moment. On Windows a virus scanner,
/// the search indexer or a backup tool briefly opening a file makes renaming or removing it, or a
/// directory holding it, fail with a sharing or access error. Elsewhere it runs once.
fn retrying<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    if cfg!(windows) {
        let mut delay = std::time::Duration::from_millis(5);
        for _ in 0..8 {
            match op() {
                Err(error) if is_transient(&error) => std::thread::sleep(delay),
                result => return result,
            }
            delay *= 2;
        }
    }
    op()
}

/// `ERROR_ACCESS_DENIED`, `ERROR_SHARING_VIOLATION` and `ERROR_LOCK_VIOLATION`.
fn is_transient(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(5 | 32 | 33))
}
