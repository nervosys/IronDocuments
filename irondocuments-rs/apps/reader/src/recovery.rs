// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bounded, atomic native checkpoints, separate from confirmed document saves.
use crate::session::{MAX_RECOVERY_BYTES, Session};
use irondocuments::file_io::WriteGuard;
use serde_json::{Value, json};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);
const HEADER_LIMIT: usize = 16 * 1024;
const STORE_LIMIT: u64 = 128 * 1024 * 1024;

#[derive(Clone)]
pub struct RecoveryStore {
    root: PathBuf,
}

fn invalid(reason: impl ToString) -> io::Error {
    io::Error::other(reason.to_string())
}

impl RecoveryStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn user_default() -> io::Result<Self> {
        let root = std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("XDG_STATE_HOME"))
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/state")))
            .ok_or_else(|| invalid("No user recovery directory available"))?;
        Ok(Self::new(root.join("IronDocuments/recovery")))
    }

    pub fn new_id() -> String {
        let seed = format!(
            "{}-{:?}-{}",
            std::process::id(),
            std::time::SystemTime::now(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        irondocuments::adf::sha256::sha256(seed.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn path(&self, id: &str) -> io::Result<PathBuf> {
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid("Invalid recovery ID"));
        }
        Ok(self.root.join(format!("{id}.idrecover")))
    }

    fn lock(&self) -> io::Result<WriteGuard> {
        std::fs::create_dir_all(&self.root)?;
        if std::fs::symlink_metadata(&self.root)?
            .file_type()
            .is_symlink()
        {
            return Err(invalid("Recovery directory must not be a symbolic link"));
        }
        WriteGuard::acquire(&self.root.join("registry"))
    }

    fn header(path: &Path) -> io::Result<(Value, std::fs::File)> {
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_file()
            || metadata.file_type().is_symlink()
            || metadata.len() > (MAX_RECOVERY_BYTES + HEADER_LIMIT + 4) as u64
        {
            return Err(invalid("Invalid recovery file"));
        }
        let mut file = std::fs::File::open(path)?;
        let mut length = [0; 4];
        file.read_exact(&mut length)?;
        let length = u32::from_le_bytes(length) as usize;
        if length > HEADER_LIMIT {
            return Err(invalid("Recovery header exceeds limit"));
        }
        let mut bytes = vec![0; length];
        file.read_exact(&mut bytes)?;
        let header: Value = serde_json::from_slice(&bytes).map_err(invalid)?;
        let size = header["bytes"]
            .as_u64()
            .ok_or_else(|| invalid("Missing recovery size"))?;
        if header["schema"] != 1
            || size > MAX_RECOVERY_BYTES as u64
            || metadata.len() != size + length as u64 + 4
        {
            return Err(invalid("Recovery schema or size mismatch"));
        }
        Ok((header, file))
    }

    fn entries(&self) -> io::Result<Vec<Value>> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&self.root)? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "idrecover") {
                let mut header = match Self::header(&path) {
                    Ok((header, _)) => header,
                    Err(error) => {
                        json!({"title":"Unreadable checkpoint","updated":0,"error":error.to_string()})
                    }
                };
                header["id"] = json!(path.file_stem().unwrap().to_string_lossy());
                entries.push(header);
            }
        }
        entries.sort_by_key(|e| std::cmp::Reverse(e["updated"].as_u64().unwrap_or(0)));
        Ok(entries)
    }

    pub fn list(&self) -> io::Result<Vec<Value>> {
        let _lock = self.lock()?;
        self.entries()
    }

    pub fn checkpoint(&self, id: &str, session: &Session) -> io::Result<()> {
        let path = self.path(id)?;
        let snapshot = session.recovery_snapshot().map_err(invalid)?;
        let header = serde_json::to_vec(&json!({"schema":1,"title":session.title(),"updated":crate::now_millis(),"revision":snapshot.revision,"sha256":snapshot.sha256,"bytes":snapshot.bytes.len()})).map_err(invalid)?;
        if header.len() > HEADER_LIMIT {
            return Err(invalid("Recovery header exceeds limit"));
        }
        let _lock = self.lock()?;
        let entries = self.entries()?;
        if entries.iter().any(|entry| entry.get("error").is_some()) {
            return Err(invalid(
                "A recovery record has an unreadable header; inspect and explicitly discard it before checkpointing",
            ));
        }
        let others: Vec<_> = entries.iter().filter(|e| e["id"] != id).collect();
        let total: u64 = others
            .iter()
            .map(|e| e["bytes"].as_u64().unwrap_or(0) + HEADER_LIMIT as u64 + 4)
            .sum();
        if others.len() >= 64
            || total + snapshot.bytes.len() as u64 + header.len() as u64 + 4 > STORE_LIMIT
        {
            return Err(invalid(
                "Recovery storage limit reached; previous checkpoints retained",
            ));
        }
        let mut bytes = Vec::with_capacity(4 + header.len() + snapshot.bytes.len());
        bytes.extend_from_slice(&(header.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&header);
        bytes.extend_from_slice(&snapshot.bytes);
        WriteGuard::acquire(&path)?.write(&bytes)
    }

    pub fn restore(&self, id: &str) -> io::Result<Session> {
        let _lock = self.lock()?;
        let (header, file) = Self::header(&self.path(id)?)?;
        let mut bytes = Vec::new();
        file.take(MAX_RECOVERY_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        let checksum = serde_json::from_value(header["sha256"].clone()).map_err(invalid)?;
        let revision = serde_json::from_value(header["revision"].clone()).map_err(invalid)?;
        Session::restore_recovery(bytes, checksum, revision).map_err(invalid)
    }

    pub fn remove(&self, id: &str) -> io::Result<()> {
        let path = self.path(id)?;
        let _lock = self.lock()?;
        let _record_lock = WriteGuard::acquire(&path)?;
        match std::fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checkpoint_reopens_dirty_history_and_refuses_corruption_and_lock_contention() {
        let root = std::env::temp_dir().join(RecoveryStore::new_id());
        let store = RecoveryStore::new(root.clone());
        let session = Session::create("document").unwrap();
        let id = RecoveryStore::new_id();
        store.checkpoint(&id, &session).unwrap();
        let restored = store.restore(&id).unwrap();
        assert!(restored.is_dirty());
        assert_eq!(
            restored.recovery_snapshot().unwrap().revision,
            session.recovery_snapshot().unwrap().revision
        );
        assert_eq!(store.list().unwrap().len(), 1);
        let lock = store.lock().unwrap();
        assert!(store.checkpoint(&id, &session).is_err());
        drop(lock);
        assert!(store.remove("../outside").is_err());
        let path = store.path(&id).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        assert!(store.restore(&id).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        store.remove(&id).unwrap();
        for entry in std::fs::read_dir(&root).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn record_budget_retains_previous_checkpoints_and_allows_owned_updates() {
        let root = std::env::temp_dir().join(RecoveryStore::new_id());
        let store = RecoveryStore::new(root.clone());
        let session = Session::create("document").unwrap();
        let first = RecoveryStore::new_id();
        store.checkpoint(&first, &session).unwrap();
        let original = std::fs::read(store.path(&first).unwrap()).unwrap();
        for _ in 1..64 {
            std::fs::write(store.path(&RecoveryStore::new_id()).unwrap(), &original).unwrap();
        }
        assert!(
            store
                .checkpoint(&RecoveryStore::new_id(), &session)
                .is_err()
        );
        assert_eq!(
            std::fs::read(store.path(&first).unwrap()).unwrap(),
            original
        );
        store.checkpoint(&first, &session).unwrap();
        assert_eq!(store.list().unwrap().len(), 64);
        for entry in std::fs::read_dir(&root).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }
}
