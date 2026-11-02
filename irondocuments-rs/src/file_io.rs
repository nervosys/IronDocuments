// SPDX-License-Identifier: AGPL-3.0-or-later
//! Atomic replacement for explicitly authorized local output paths.
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Content/existence baseline retained by a native editing session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileVersion(Option<Vec<[u8; 32]>>);

impl FileVersion {
    pub fn absent() -> Self {
        Self(None)
    }
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self(Some(
            bytes
                .chunks(64 * 1024)
                .map(crate::adf::sha256::sha256)
                .collect(),
        ))
    }
    pub fn read(path: &Path) -> io::Result<Self> {
        version(path).map(Self)
    }
}

/// A cooperative, nonblocking output lock held from before loading a source
/// through replacement. The persistent sidecar must not be removed while
/// writers may be active: unlinking it would allow locks on different files.
pub struct WriteGuard {
    path: PathBuf,
    _lock: std::fs::File,
    original: FileVersion,
}

impl WriteGuard {
    /// The caller must authorize the target and its parent first.
    pub fn acquire(path: &Path) -> io::Result<Self> {
        let name = path.file_name().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "output path has no file name")
        })?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .canonicalize()?;
        let path = parent.join(name);
        reject_link(&path)?;
        let mut lock_name = std::ffi::OsString::from(".");
        lock_name.push(name);
        lock_name.push(".irondocuments.lock");
        let lock_path = parent.join(lock_name);
        reject_link(&lock_path)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock_path)?;
        lock.try_lock().map_err(|error| {
            io::Error::other(format!(
                "cannot lock output; another writer may be active: {error}"
            ))
        })?;
        let original = FileVersion::read(&path)?;
        Ok(Self {
            path,
            _lock: lock,
            original,
        })
    }

    /// Compare against content observed when the session was opened/saved,
    /// while holding the lock and before serializing any edits.
    pub fn expect(self, expected: &FileVersion) -> io::Result<Self> {
        if self.original != *expected {
            return Err(io::Error::other(
                "output changed since open or save; preserve edits with a new save-as path",
            ));
        }
        Ok(self)
    }

    /// Refuse if content or existence changed since acquisition. The lock is
    /// released on return, including staging, conflict, or rename failures.
    pub fn write(self, bytes: &[u8]) -> io::Result<()> {
        write_staged(&self.path, bytes, || {
            reject_link(&self.path)?;
            if FileVersion::read(&self.path)? != self.original {
                return Err(io::Error::other(
                    "output changed on disk; reload before saving",
                ));
            }
            Ok(())
        })
    }
}

fn reject_link(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "guarded output and lock paths must be regular files",
            ))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

// Bounded-memory content comparison: one SHA-256 digest per 64 KiB chunk.
// Includes existence and the final chunk's length through SHA-256 padding.
fn version(path: &Path) -> io::Result<Option<Vec<[u8; 32]>>> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut buffer = [0; 64 * 1024];
    let mut chunks = Vec::new();
    let mut used = 0;
    loop {
        let count = match file.read(&mut buffer[used..]) {
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if count == 0 {
            if used != 0 {
                chunks.push(crate::adf::sha256::sha256(&buffer[..used]));
            }
            break;
        }
        used += count;
        if used == buffer.len() {
            chunks.push(crate::adf::sha256::sha256(&buffer));
            used = 0;
        }
    }
    Ok(Some(chunks))
}

/// Stage and flush in the destination directory before replacing the target.
/// A failed write leaves the existing target unchanged. This function does not
/// grant path authority: hosts must enforce their own output-path policy.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_staged(path, bytes, || Ok(()))
}

fn write_staged(
    path: &Path,
    bytes: &[u8],
    verify: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let name = path.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "output path has no file name")
    })?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    for _ in 0..64 {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(
            ".{}.{}.{}.tmp",
            name.to_string_lossy(),
            std::process::id(),
            id
        ));
        let mut file = match OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temporary)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let staged = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        let result = staged
            .and_then(|()| verify())
            .and_then(|()| std::fs::rename(&temporary, path));
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        return result;
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "cannot allocate a temporary output file",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn directory() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "irondocuments-guard-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        path
    }
    fn cleanup(directory: &Path, path: &Path) {
        if path.exists() {
            std::fs::remove_file(path).unwrap();
        }
        std::fs::remove_file(directory.join(".document.adf.irondocuments.lock")).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn guarded_writers_exclude_each_other_and_release_on_drop_and_write() {
        let directory = directory();
        let path = directory.join("document.adf");
        let first = WriteGuard::acquire(&path).unwrap();
        assert!(WriteGuard::acquire(&path).is_err());
        assert!(!path.exists());
        drop(first);
        WriteGuard::acquire(&path).unwrap().write(b"first").unwrap();
        WriteGuard::acquire(&path)
            .unwrap()
            .write(b"second")
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        cleanup(&directory, &path);
    }

    #[test]
    fn external_same_length_edit_refuses_replacement_and_cleans_staging() {
        let directory = directory();
        let path = directory.join("document.adf");
        let mut original = vec![b'a'; 64 * 1024 + 17];
        std::fs::write(&path, &original).unwrap();
        let guard = WriteGuard::acquire(&path).unwrap();
        original[64 * 1024 + 16] = b'b';
        std::fs::write(&path, &original).unwrap();
        assert!(
            guard
                .write(b"stale result")
                .unwrap_err()
                .to_string()
                .contains("changed on disk")
        );
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 2);
        drop(WriteGuard::acquire(&path).unwrap());
        cleanup(&directory, &path);
    }

    #[test]
    fn external_creation_and_deletion_are_conflicts() {
        let directory = directory();
        let path = directory.join("document.adf");
        let absent = WriteGuard::acquire(&path).unwrap();
        std::fs::write(&path, b"external").unwrap();
        assert!(absent.write(b"stale result").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"external");
        let present = WriteGuard::acquire(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(present.write(b"stale result").is_err());
        assert!(!path.exists());
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        cleanup(&directory, &path);
    }

    #[test]
    fn verification_runs_after_staging_and_preserves_external_work() {
        let directory = directory();
        let path = directory.join("document.adf");
        std::fs::write(&path, b"initial").unwrap();
        let original = version(&path).unwrap();
        let result = write_staged(&path, b"proposed", || {
            std::fs::write(&path, b"external")?;
            if version(&path)? != original {
                return Err(io::Error::other("changed"));
            }
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"external");
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn replacement_is_complete_and_failed_replacement_cleans_up() {
        let directory = std::env::temp_dir().join(format!(
            "irondocuments-atomic-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("document.adf");
        write_atomic(&path, b"old").unwrap();
        write_atomic(&path, b"replacement").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"replacement");
        let blocked = directory.join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        assert!(write_atomic(&blocked, b"must not replace directory").is_err());
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 2);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(blocked).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }
}
