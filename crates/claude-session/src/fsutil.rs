//! Small filesystem helpers: atomic writes with a short retry for files that
//! Windows keeps locked for a moment after a process is killed.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::error::{Result, SessionError};

fn temp_sibling(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    path.with_file_name(format!(".{name}.cs-tmp-{}", std::process::id()))
}

fn attempts() -> u32 {
    if cfg!(windows) { 8 } else { 1 }
}

fn retry<T>(path: &Path, mut op: impl FnMut() -> std::io::Result<T>) -> Result<T> {
    let mut last = None;
    for i in 0..attempts() {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) => {
                last = Some(e);
                if i + 1 < attempts() {
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        }
    }
    Err(SessionError::io(path, last.expect("at least one attempt")))
}

/// Writes `bytes` to `path` atomically: a temporary sibling file is written,
/// flushed to disk, then renamed over the destination. A crash leaves either
/// the old file or the new one, never a half-written file. With `private`,
/// the file is created readable by the owner only (Unix).
pub fn atomic_write(path: &Path, bytes: &[u8], private: bool) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| SessionError::io(parent, e))?;
    }
    let tmp = temp_sibling(path);
    let write = || -> std::io::Result<()> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = private;
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    };
    if let Err(e) = write() {
        let _ = fs::remove_file(&tmp);
        return Err(SessionError::io(path, e));
    }
    let renamed = retry(path, || fs::rename(&tmp, path));
    if renamed.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    renamed?;
    #[cfg(unix)]
    if let Some(parent) = path.parent()
        && let Ok(dir) = fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Removes a file; a missing file is not an error.
pub fn remove_if_exists(path: &Path) -> Result<()> {
    match retry(path, || match fs::remove_file(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }) {
        Ok(()) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Reads a file, `None` when it does not exist.
pub fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(SessionError::io(path, e)),
    }
}

/// Writes `Some(bytes)` atomically, or removes the file for `None`.
pub fn write_or_remove(path: &Path, bytes: Option<&[u8]>) -> Result<()> {
    match bytes {
        Some(b) => atomic_write(path, b, false),
        None => remove_if_exists(path),
    }
}
