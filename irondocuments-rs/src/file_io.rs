// SPDX-License-Identifier: AGPL-3.0-or-later
//! Atomic replacement for explicitly authorized local output paths.
//!
//! Every document write goes through one pipeline, in two steps:
//!
//! 1. **Stage.** Create a uniquely named hidden temporary in the destination
//!    directory, copy the existing target's permissions onto it when there is
//!    one, write the bytes and `sync_all` the file. When verification is
//!    requested, read the temporary back from disk and run the verifier over
//!    what was read. Nothing has touched the target yet.
//! 2. **Commit.** Run the caller's final check (a guarded write compares the
//!    target with the baseline it was opened from), then replace the target
//!    with `rename`, or with a `hard_link` for create-only writes, which refuses
//!    an existing target. On unix the parent directory is fsynced so the new
//!    name is durable. Windows offers no directory fsync through `std`, so the
//!    rename there relies on the filesystem's journaling.
//!
//! Any failure before the rename removes the temporary and leaves the target
//! byte-identical. A process killed between the two steps leaves a hidden
//! `.<name>.<pid>.<n>.tmp` sibling. No reader opens it, and
//! [`staging_leftovers`] lists it for a person to inspect.
//!
//! Links are not followed by the replacement: `rename` replaces a symbolic link
//! at the target with a regular file, as it always has. Guarded writes refuse
//! links outright. This module grants no path authority; hosts enforce their
//! own output policy before calling it.
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// A check run over the bytes read back from a staged temporary, before any
/// rename. For native ADF this is the container's own verification.
pub type Verifier<'a> = &'a dyn Fn(&[u8]) -> io::Result<()>;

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
        self.commit(bytes, None)
    }

    /// As [`Self::write`], but the staged bytes must pass `verify` when read
    /// back from disk. Native ADF saves use this.
    pub fn write_checked(self, bytes: &[u8], verify: Verifier<'_>) -> io::Result<()> {
        self.commit(bytes, Some(verify))
    }

    /// Save native edits without replacing a PDF with its annotation overlay.
    pub fn write_adf(self, bytes: &[u8]) -> io::Result<()> {
        if self.original != FileVersion::absent() {
            let mut header = Vec::with_capacity(1024);
            File::open(&self.path)?
                .take(1024)
                .read_to_end(&mut header)?;
            if matches!(
                crate::detect::detect(&header, None),
                Ok(crate::detect::Format::Pdf)
            ) {
                let adf = crate::adf::AdfDoc::open(bytes).map_err(io::Error::other)?;
                if adf.pdf_source().map_err(io::Error::other)?.is_some() {
                    return Err(io::Error::other(
                        "choose a separate ADF output for PDF annotations",
                    ));
                }
            }
        }
        self.write_checked(bytes, &verify_adf)
    }

    fn commit(self, bytes: &[u8], verify: Option<Verifier<'_>>) -> io::Result<()> {
        let staged = stage(&self.path, bytes, &write_all, verify, false)?;
        staged.commit(|| {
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

/// Replace `path` with `bytes`, staged and synced first. A failed write leaves
/// the existing target unchanged. The bytes are not read back; callers that
/// need that use [`write_atomic_checked`]. This function does not grant path
/// authority: hosts must enforce their own output-path policy.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    stage(path, bytes, &write_all, None, false)?.commit(|| Ok(()))
}

/// As [`write_atomic`], but the bytes read back from the staged temporary must
/// pass `verify` before the target is replaced.
pub fn write_atomic_checked(path: &Path, bytes: &[u8], verify: Verifier<'_>) -> io::Result<()> {
    stage(path, bytes, &write_all, Some(verify), false)?.commit(|| Ok(()))
}

/// Create `path` with `bytes`, verified as [`write_atomic_checked`] does. An
/// existing `path` is refused, including one that appears during staging, so a
/// recovery or conversion can never replace a file it was not asked to replace.
pub fn create_atomic_checked(path: &Path, bytes: &[u8], verify: Verifier<'_>) -> io::Result<()> {
    stage(path, bytes, &write_all, Some(verify), true)?.commit(|| Ok(()))
}

fn write_all(file: &mut File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)
}

/// The verifier for native ADF output: the container's own open and decode
/// checks, as [`crate::adf::verify`] defines them.
pub fn verify_adf(bytes: &[u8]) -> io::Result<()> {
    crate::adf::verify(bytes)
        .map_err(|error| io::Error::other(format!("staged ADF failed verification: {error}")))
}

/// A staged replacement that has not been committed. Dropping it removes the
/// temporary; committing replaces the target.
///
/// This is the seam that fault-injection tests and crash simulation use. Its
/// `write` step is supplied by the caller so a test can fail after N bytes.
/// Production code uses the `write_atomic*` and `create_atomic_checked`
/// functions instead.
#[doc(hidden)]
#[must_use = "a staged write leaves its temporary behind until committed or dropped"]
pub struct StagedWrite {
    temporary: PathBuf,
    target: PathBuf,
    create_only: bool,
    armed: bool,
}

impl StagedWrite {
    /// The hidden sibling holding the staged bytes.
    pub fn temporary(&self) -> &Path {
        &self.temporary
    }

    /// Run `check`, then replace the target. A failing check or rename leaves
    /// the target as it was and removes the temporary.
    pub fn commit(mut self, check: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        check()?;
        if self.create_only {
            // The link fails if the target exists. The temporary is removed
            // when `self` drops, whether or not the link succeeded.
            std::fs::hard_link(&self.temporary, &self.target)?;
        } else {
            std::fs::rename(&self.temporary, &self.target)?;
            self.armed = false;
        }
        sync_parent(&self.target)
    }
}

impl Drop for StagedWrite {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.temporary);
        }
    }
}

/// Stage `bytes` for `path`: write with `write`, fsync, and when `verify` is
/// given, read the file back and check it. See the module documentation.
#[doc(hidden)]
pub fn stage_atomic(
    path: &Path,
    bytes: &[u8],
    write: &dyn Fn(&mut File, &[u8]) -> io::Result<()>,
    verify: Option<Verifier<'_>>,
    create_only: bool,
) -> io::Result<StagedWrite> {
    stage(path, bytes, write, verify, create_only)
}

fn stage(
    path: &Path,
    bytes: &[u8],
    write: &dyn Fn(&mut File, &[u8]) -> io::Result<()>,
    verify: Option<Verifier<'_>>,
    create_only: bool,
) -> io::Result<StagedWrite> {
    let name = path.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "output path has no file name")
    })?;
    let parent = parent_of(path);
    let (temporary, mut file) = create_temporary(parent, name)?;
    // Armed from the moment the file exists, so every early return below
    // removes it.
    let staged = StagedWrite {
        temporary,
        target: path.to_path_buf(),
        create_only,
        armed: true,
    };
    // Permissions are the one property a replacement can keep. Where the
    // platform cannot copy them, the new file keeps the default instead.
    if let Ok(metadata) = std::fs::metadata(path)
        && metadata.is_file()
    {
        let _ = file.set_permissions(metadata.permissions());
    }
    write(&mut file, bytes)?;
    file.sync_all()?;
    drop(file);
    if let Some(verify) = verify {
        let back = std::fs::read(&staged.temporary)?;
        if back != bytes {
            return Err(io::Error::other(
                "staged file does not match the bytes written",
            ));
        }
        verify(&back)?;
    }
    Ok(staged)
}

fn parent_of(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn create_temporary(parent: &Path, name: &OsStr) -> io::Result<(PathBuf, File)> {
    for _ in 0..64 {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(
            ".{}.{}.{}.tmp",
            name.to_string_lossy(),
            std::process::id(),
            id
        ));
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temporary)
        {
            Ok(file) => return Ok((temporary, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "cannot allocate a temporary output file",
    ))
}

#[cfg(unix)]
fn sync_parent(target: &Path) -> io::Result<()> {
    File::open(parent_of(target))?.sync_all()
}

#[cfg(not(unix))]
fn sync_parent(_target: &Path) -> io::Result<()> {
    Ok(())
}

/// Hidden staging files left beside `path` by an interrupted write. Matched by
/// the exact pattern this module creates, so unrelated files are never listed.
/// Nothing is deleted or opened; the caller decides what to do.
pub fn staging_leftovers(path: &Path) -> io::Result<Vec<PathBuf>> {
    let Some(name) = path.file_name() else {
        return Ok(Vec::new());
    };
    let prefix = format!(".{}.", name.to_string_lossy());
    let mut found = Vec::new();
    for entry in std::fs::read_dir(parent_of(path))? {
        let entry = entry?;
        let entry_name: OsString = entry.file_name();
        let Some(text) = entry_name.to_str() else {
            continue;
        };
        if let Some(rest) = text.strip_prefix(&prefix)
            && let Some(numbers) = rest.strip_suffix(".tmp")
            && is_two_numbers(numbers)
        {
            found.push(entry.path());
        }
    }
    found.sort();
    Ok(found)
}

fn is_two_numbers(text: &str) -> bool {
    let mut parts = text.split('.');
    let digits = |part: Option<&str>| {
        part.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    digits(parts.next()) && digits(parts.next()) && parts.next().is_none()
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
    fn commit_check_runs_after_staging_and_preserves_external_work() {
        let directory = directory();
        let path = directory.join("document.adf");
        std::fs::write(&path, b"initial").unwrap();
        let original = version(&path).unwrap();
        let staged = stage(&path, b"proposed", &write_all, None, false).unwrap();
        let result = staged.commit(|| {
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

    #[test]
    fn read_back_verification_refuses_a_write_that_lied_about_its_length() {
        let directory = directory();
        let path = directory.join("document.adf");
        std::fs::write(&path, b"committed").unwrap();
        // A writer that reports success but stores only half the bytes.
        let short = |file: &mut File, bytes: &[u8]| file.write_all(&bytes[..bytes.len() / 2]);
        let staged = stage(&path, b"proposed content", &short, Some(&|_| Ok(())), false);
        assert!(staged.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"committed");
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn create_only_refuses_an_existing_target() {
        let directory = directory();
        let path = directory.join("recovered.adf");
        std::fs::write(&path, b"someone else's file").unwrap();
        let refused = create_atomic_checked(&path, b"new", &|_| Ok(()));
        assert!(refused.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"someone else's file");
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);

        let fresh = directory.join("fresh.adf");
        create_atomic_checked(&fresh, b"new", &|bytes| {
            if bytes == b"new" {
                Ok(())
            } else {
                Err(io::Error::other("unexpected"))
            }
        })
        .unwrap();
        assert_eq!(std::fs::read(&fresh).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 2);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn replacement_keeps_the_existing_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let directory = directory();
        let path = directory.join("document.adf");
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        write_atomic(&path, b"new").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn leftovers_match_only_this_modules_pattern() {
        let directory = directory();
        let path = directory.join("document.adf");
        std::fs::write(directory.join(".document.adf.1234.5.tmp"), b"x").unwrap();
        std::fs::write(directory.join(".document.adf.notes.tmp"), b"x").unwrap();
        std::fs::write(directory.join(".document.adf.1.2.tmp.bak"), b"x").unwrap();
        std::fs::write(directory.join("document.adf.1.2.tmp"), b"x").unwrap();
        let found = staging_leftovers(&path).unwrap();
        assert_eq!(found, vec![directory.join(".document.adf.1234.5.tmp")]);
        for entry in std::fs::read_dir(&directory).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        std::fs::remove_dir(directory).unwrap();
    }
}
