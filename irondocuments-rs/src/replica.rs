// SPDX-License-Identifier: AGPL-3.0-or-later
//! Replica identity: which copy of a document an edit was made on.
//!
//! An operation id is `{counter, actor}`, and a merge of two copies is a set
//! union by id. That is lossless only while ids are unique across copies. Every
//! surface used to edit as actor 1 (the person) or actor 2 (the agent), so two
//! copies edited apart minted the same ids for different edits; `sync` now
//! refuses such merges, and frontier sync could not even see them.
//!
//! The fix is a distinct actor per replica. An actor id carries both:
//!
//! ```text
//! actor = (replica << 2) | role        role 1 = person, 2 = agent
//! ```
//!
//! Replica 0 is exactly the old shared ids, 1 and 2, so files written before
//! replicas existed keep their meaning, the library's [`crate::editing::USER_ACTOR`]
//! and [`crate::editing::AGENT_ACTOR`] are replica 0, and the import seed (actor
//! 1, timestamp 0, so every client derives the same base) is unchanged: a shared
//! base is a genuine common history, not a collision.
//!
//! Replicas are at most 48 bits, so an actor id stays below 2^50 and survives a
//! JSON round trip through JavaScript, whose numbers are exact only below 2^53.
//! Random 48-bit replicas collide with even odds only around 16 million copies.
//!
//! A host (the CLI, the MCP server, an app) edits as [`local`]: a replica minted
//! once per device and kept in a local, non-roaming state folder. It must be
//! stable across processes, because a keyed retry is matched by its author and
//! only a proposal's own proposer may withdraw it, and every CLI run is a new
//! process. It must not roam, or two machines would share it.

/// The role bits of an actor id.
pub const ROLE_MASK: u64 = 0b11;
/// Role of a person's edits.
pub const ROLE_PERSON: u64 = 1;
/// Role of an agent's edits.
pub const ROLE_AGENT: u64 = 2;
/// The largest replica id: 48 bits, so actor ids stay exact in JSON.
pub const MAX_REPLICA: u64 = (1 << 48) - 1;
/// The replica of documents and builds from before replicas existed.
pub const LEGACY: u64 = 0;

/// Environment variable that pins the replica, as a decimal id. `0` is the
/// legacy shared replica, which tests use so goldens stay deterministic.
pub const REPLICA_ENV: &str = "IRONDOC_REPLICA";
/// Environment variable naming the folder that holds the persisted replica,
/// in place of the platform's local state folder.
pub const STATE_DIR_ENV: &str = "IRONDOC_STATE_DIR";

/// The person's actor id on `replica`.
pub const fn person(replica: u64) -> u64 {
    (replica << 2) | ROLE_PERSON
}

/// The agent's actor id on `replica`.
pub const fn agent(replica: u64) -> u64 {
    (replica << 2) | ROLE_AGENT
}

/// The replica an actor id belongs to.
pub const fn replica_of(actor: u64) -> u64 {
    actor >> 2
}

/// Whether `actor` is a person's id on some replica. An id with other role
/// bits (tests and older tools used small ids such as 3 or 7) is neither; ask
/// the log's actor record (`Actor::is_agent`) about those.
pub const fn is_person(actor: u64) -> bool {
    actor & ROLE_MASK == ROLE_PERSON
}

/// Whether `actor` is an agent's id on some replica.
pub const fn is_agent(actor: u64) -> bool {
    actor & ROLE_MASK == ROLE_AGENT
}

/// A new random replica id in `1..=MAX_REPLICA`.
///
/// Not cryptographic: uniqueness among a document's copies is all it needs.
/// The process id, the time, a process counter and the standard library's
/// per-process random hash seed are hashed together.
pub fn mint() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);

    let mut seed = std::collections::hash_map::RandomState::new().build_hasher();
    seed.write_u64(NEXT.fetch_add(1, Ordering::Relaxed));
    let mut material = Vec::with_capacity(32);
    material.extend_from_slice(&seed.finish().to_le_bytes());
    material.extend_from_slice(&std::process::id().to_le_bytes());
    #[cfg(not(target_arch = "wasm32"))]
    if let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        material.extend_from_slice(&now.as_nanos().to_le_bytes());
    }
    let digest = crate::adf::sha256::sha256(&material);
    let mut word = [0u8; 8];
    word.copy_from_slice(&digest[..8]);
    match u64::from_le_bytes(word) & MAX_REPLICA {
        0 => 1,
        replica => replica,
    }
}

/// Parse a replica id as [`REPLICA_ENV`] and the state file hold it.
pub fn parse(text: &str) -> Result<u64, String> {
    let replica: u64 = text
        .trim()
        .parse()
        .map_err(|_| format!("a replica id is a decimal number, not {:?}", text.trim()))?;
    if replica > MAX_REPLICA {
        return Err(format!(
            "a replica id is at most {MAX_REPLICA} (48 bits), not {replica}"
        ));
    }
    Ok(replica)
}

/// This device's replica: [`REPLICA_ENV`] when set; otherwise the id kept in
/// `replica` under [`STATE_DIR_ENV`] or the platform's local state folder,
/// minted and written there the first time.
///
/// Fails rather than falling back to the legacy replica, because a silent
/// fallback would bring back the collisions this exists to prevent.
#[cfg(not(target_arch = "wasm32"))]
pub fn local() -> Result<u64, String> {
    if let Ok(pinned) = std::env::var(REPLICA_ENV) {
        return parse(&pinned).map_err(|why| format!("{REPLICA_ENV}: {why}"));
    }
    let dir = state_dir().ok_or_else(|| {
        format!(
            "cannot find a local state folder for this device's replica id; \
             set {STATE_DIR_ENV} to a folder, or {REPLICA_ENV} to an id"
        )
    })?;
    load_or_mint(&dir.join("replica"))
}

/// A browser has no local state folder or environment: its page keeps the
/// replica in `localStorage` and hands it to the reader. Anything asking for
/// it here is refused, never given replica 0.
#[cfg(target_arch = "wasm32")]
pub fn local() -> Result<u64, String> {
    Err("a browser has no local state folder; the page supplies the replica id".into())
}

/// The folder the replica file lives in: local and per device, never roaming.
/// [`STATE_DIR_ENV`] when set; otherwise `IronDocuments` under `%LOCALAPPDATA%`,
/// `~/Library/Application Support` or `$XDG_STATE_HOME` (`~/.local/state`).
/// Usage telemetry keeps its install id beside the replica, in `telemetry/`.
#[cfg(not(target_arch = "wasm32"))]
pub fn state_dir() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    if let Some(dir) = std::env::var_os(STATE_DIR_ENV) {
        return Some(PathBuf::from(dir));
    }
    let root = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
            })
    }?;
    Some(root.join("IronDocuments"))
}

/// Read the replica in `path`, or mint one and create the file. Creation is
/// exclusive, so two processes starting at once agree on whichever won.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_or_mint(path: &std::path::Path) -> Result<u64, String> {
    use std::io::Write;
    let shown = path.display();
    match std::fs::read_to_string(path) {
        Ok(text) => return parse(&text).map_err(|why| format!("{shown}: {why}")),
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("{shown}: {error}"));
        }
        Err(_) => {}
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let replica = mint();
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => {
            file.write_all(format!("{replica}\n").as_bytes())
                .and_then(|()| file.sync_all())
                .map_err(|error| format!("{shown}: {error}"))?;
            Ok(replica)
        }
        // Another process created it first: use its id.
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let text =
                std::fs::read_to_string(path).map_err(|error| format!("{shown}: {error}"))?;
            parse(&text).map_err(|why| format!("{shown}: {why}"))
        }
        Err(error) => Err(format!("{shown}: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replica_zero_is_the_legacy_shared_ids() {
        assert_eq!(person(LEGACY), crate::editing::USER_ACTOR);
        assert_eq!(agent(LEGACY), crate::editing::AGENT_ACTOR);
    }

    #[test]
    fn an_actor_id_carries_its_replica_and_role() {
        let replica = MAX_REPLICA;
        assert_eq!(replica_of(person(replica)), replica);
        assert_eq!(replica_of(agent(replica)), replica);
        assert!(is_person(person(replica)) && !is_agent(person(replica)));
        assert!(is_agent(agent(replica)) && !is_person(agent(replica)));
        // Exact in JavaScript, whose integers are safe below 2^53.
        assert!(agent(MAX_REPLICA) < 1 << 53);
        assert!(!is_person(7) && !is_agent(7));
    }

    #[test]
    fn minted_replicas_are_in_range_and_differ() {
        let ids: std::collections::BTreeSet<u64> = (0..64).map(|_| mint()).collect();
        assert_eq!(ids.len(), 64);
        assert!(ids.iter().all(|&id| (1..=MAX_REPLICA).contains(&id)));
    }

    #[test]
    fn parse_refuses_what_is_not_a_replica() {
        assert_eq!(parse(" 42\n"), Ok(42));
        assert!(parse("forty-two").is_err());
        assert!(parse(&(MAX_REPLICA + 1).to_string()).is_err());
    }

    #[test]
    fn the_persisted_replica_is_minted_once_and_kept() {
        let dir = std::env::temp_dir().join(format!("irondoc-replica-{}", mint()));
        let path = dir.join("replica");
        let first = load_or_mint(&path).unwrap();
        assert_eq!(load_or_mint(&path).unwrap(), first);
        std::fs::write(&path, "not a number").unwrap();
        assert!(
            load_or_mint(&path).is_err(),
            "a corrupt replica file is reported, not replaced"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
