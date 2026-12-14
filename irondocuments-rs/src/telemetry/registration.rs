// SPDX-License-Identifier: AGPL-3.0-or-later
//! Per-install registration: the client half of the company's registration
//! contract (`otel/REGISTRATION-CLIENT-CONTRACT.md`), adapted from Rodeo's
//! `hardware-probe` client without its dependencies.
//!
//! IronDocuments ships no shared token. An install exports only with the token
//! the server minted for it, so until registration succeeds nothing is sent,
//! and every failure here means "send nothing this time", never an error.
//!
//! # State
//!
//! In the telemetry folder (`<state dir>/telemetry`): `install-id`, a random
//! UUID written once, and `registration.json`, which holds the token and the
//! backoff deadlines. Both are re-read on every use; neither roams.
//!
//! # Rules that are easy to get wrong
//!
//! - Register once per install, never once per process, and never with an id
//!   that is not persisted: [`ensure_install_id`] reads the id back from disk
//!   before anything may use it.
//! - The backoff deadline is written to disk *before* the POST, so a process
//!   killed mid-request (a CLI exiting at its deadline) leaves a deadline, not
//!   an open door. A folder that cannot be written means nothing is sent.
//! - No refusal is permanent (contract 4c). 400, 403 and 413 back off for two
//!   to seven days. A refusal also records the build that was refused: a later
//!   release may ask again at once, since "not registrable" is exactly what a
//!   server change and a new release fix together.
//! - A 401 on export is ambiguous (contract 4b): rotate at most once per 24 h;
//!   inside that window rest the token until the next UTC day.
//! - A 403 on export means revoked: send nothing for a day, then try again.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use super::transport::{Reply, Transport};

pub const INSTALL_ID_FILE: &str = "install-id";
pub const STATE_FILE: &str = "registration.json";
const LOCK_FILE: &str = "registration.lock";
const STATE_VERSION: u32 = 1;
const MAX_STATE_BYTES: u64 = 64 * 1024;
/// The server's request limit; a larger body is a 413 we would only provoke.
const MAX_BODY_BYTES: usize = 4096;
const LOCK_STALE_SECS: u64 = 120;
const DAY: u64 = 86_400;
/// A deadline further ahead than this was written by a wrong clock (no rule
/// here asks for more than seven days and an hour), so it is ignored.
const MAX_SANE_AHEAD: u64 = 8 * DAY;
const MAX_TOKEN_LEN: usize = 1024;
/// The signal this client sends.
const SIGNAL: &str = "traces";

/// Where registration and export go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    pub register: String,
    pub traces: String,
}

/// What an export uses: the install's token and the URL to POST traces to.
#[derive(Clone, PartialEq, Eq)]
pub struct Credential {
    pub token: String,
    pub traces_url: String,
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credential")
            .field("token", &"<redacted>")
            .field("traces_url", &self.traces_url)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The install id is missing or invalid; nothing was sent.
    NoInstallId,
    /// A token is held, or the backoff has not ended.
    NotDue,
    /// Another process holds the lock.
    Busy,
    /// The telemetry folder cannot be written, so nothing was sent.
    StateUnwritable,
    /// The state file exists but cannot be read, so nothing was sent.
    StateUnreadable,
    /// The body would exceed 4096 bytes, so nothing was sent.
    BodyTooLarge,
    /// A token was stored and reads back.
    Registered,
    /// 400, 403 or 413: backed off for days.
    Refused,
    /// 429, 5xx, unreachable, an odd status or an unusable 2xx: backed off.
    Retry,
    /// The server answered 2xx but the token did not survive being written.
    NotStored,
}

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
struct State {
    version: u32,
    install_id: String,
    token: Option<String>,
    traces_url: String,
    /// Registration backoff, separate from the two export deadlines below.
    backoff_until: u64,
    failures: u32,
    refusals: u32,
    /// The build a 400/403/413 refused. A later release may ask at once.
    refused_version: String,
    /// Export got a 401 that rotation may not fix: send nothing until then,
    /// then offer the stored token again.
    rest_until: u64,
    /// Export got a 403: send nothing until then.
    stop_until: u64,
    /// The token was dropped for a 401 and its replacement has not arrived.
    rotation_pending: bool,
    /// When a token obtained by a 401-triggered re-registration was stored.
    last_401_rotation: u64,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("install_id", &self.install_id)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("backoff_until", &self.backoff_until)
            .field("refused_version", &self.refused_version)
            .field("rest_until", &self.rest_until)
            .field("stop_until", &self.stop_until)
            .finish()
    }
}

// ---------------------------------------------------------------- identity

/// Whether the server accepts `id`: `^[A-Za-z0-9-]{8,64}$`.
pub fn valid_install_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The install id as it is on disk now, if it is one the server accepts. The
/// file is hand-editable, so it is re-read on every call and never repaired.
pub fn persisted_install_id(dir: &Path) -> Option<String> {
    let path = dir.join(INSTALL_ID_FILE);
    if std::fs::metadata(&path).ok()?.len() > 1024 {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    let id = text.trim();
    valid_install_id(id).then(|| id.to_string())
}

/// This install's id: the persisted one, or a new random UUID written once.
/// `None` when the folder cannot hold it, or when the file holds something the
/// server would refuse (a person edited it; that is theirs to fix). The id is
/// returned only after it reads back from disk, so an ephemeral, unwritable
/// environment never registers.
pub fn ensure_install_id(dir: &Path) -> Option<String> {
    let path = dir.join(INSTALL_ID_FILE);
    if path.exists() {
        return persisted_install_id(dir);
    }
    std::fs::create_dir_all(dir).ok()?;
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut file) => {
            let written = file
                .write_all(format!("{}\n", super::random::uuid_v4()).as_bytes())
                .and_then(|()| file.sync_all());
            if written.is_err() {
                drop(file);
                let _ = std::fs::remove_file(&path);
                return None;
            }
        }
        // Another process won the race: use its id.
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(_) => return None,
    }
    persisted_install_id(dir)
}

// ------------------------------------------------------------------- state

/// The saved state for `id`, or a fresh one. A missing, oversized, corrupt or
/// foreign file counts as absent. `None` means the file exists but cannot be
/// read now; callers then do nothing, rather than register over a token they
/// merely cannot see.
fn load(dir: &Path, id: &str) -> Option<State> {
    let fresh = || State {
        version: STATE_VERSION,
        install_id: id.to_string(),
        ..State::default()
    };
    let path = dir.join(STATE_FILE);
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let meta = match std::fs::metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => return Some(fresh()),
            Err(_) => continue,
        };
        if !meta.is_file() || meta.len() > MAX_STATE_BYTES {
            return Some(fresh());
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Some(fresh()),
            Err(error) if error.kind() == ErrorKind::InvalidData => return Some(fresh()),
            Err(_) => continue,
        };
        return Some(match serde_json::from_str::<State>(&text) {
            Ok(state) if state.version == STATE_VERSION && state.install_id == id => state,
            _ => fresh(),
        });
    }
    None
}

fn sane(deadline: u64, now: u64) -> u64 {
    if deadline > now.saturating_add(MAX_SANE_AHEAD) {
        0
    } else {
        deadline
    }
}

fn due_state(st: &State, version: &str, now: u64) -> bool {
    st.token.is_none() && (newer_build(st, version) || now >= sane(st.backoff_until, now))
}

/// Whether `version` is a later release than the build the last refusal was
/// for. Only a later one: two builds installed side by side must not take
/// turns asking on every run.
fn newer_build(st: &State, version: &str) -> bool {
    fn parts(v: &str) -> Option<Vec<u64>> {
        v.split(['.', '-', '+'])
            .take(3)
            .map(|p| p.parse().ok())
            .collect()
    }
    match (parts(version), parts(&st.refused_version)) {
        (Some(now), Some(refused)) => now > refused,
        _ => false,
    }
}

/// Whether [`register`] would send now. Cheap: no lock, no network.
pub fn due(dir: &Path, version: &str, now: u64) -> bool {
    match persisted_install_id(dir) {
        Some(id) => load(dir, &id).is_some_and(|st| due_state(&st, version, now)),
        None => false,
    }
}

/// The credential to export with now, or `None` to send nothing: no token
/// yet, or the token is resting after a 401 or stopped after a 403.
pub fn export_auth(dir: &Path, endpoints: &Endpoints, now: u64) -> Option<Credential> {
    let id = persisted_install_id(dir)?;
    let st = load(dir, &id)?;
    let token = st.token.as_deref().filter(|t| token_ok(t))?;
    if now < sane(st.stop_until, now) || now < sane(st.rest_until, now) {
        return None;
    }
    Some(Credential {
        token: token.to_string(),
        traces_url: traces_url_for(&st.traces_url, endpoints),
    })
}

/// The stored traces URL if it is on the configured traces origin (the token
/// must never go anywhere else), otherwise the configured one.
fn traces_url_for(stored: &str, endpoints: &Endpoints) -> String {
    match (origin(stored), origin(&endpoints.traces)) {
        (Some(a), Some(b)) if a == b && stored.ends_with("/v1/traces") => stored.to_string(),
        _ => endpoints.traces.clone(),
    }
}

// ---------------------------------------------------------------- the lock

/// Removes the lock on drop, if it is still ours.
struct Lock {
    path: PathBuf,
    mine: String,
}

impl Drop for Lock {
    fn drop(&mut self) {
        let still_mine = std::fs::read_to_string(&self.path)
            .map(|t| t.split_whitespace().nth(1) == Some(self.mine.as_str()))
            .unwrap_or(false);
        if still_mine {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

enum LockError {
    Busy,
    Unwritable,
}

/// Exclusive by `create_new`. A lock left by a killed process goes stale after
/// two minutes, so it cannot wedge registration.
fn acquire(dir: &Path, now: u64) -> Result<Lock, LockError> {
    let path = dir.join(LOCK_FILE);
    for _ in 0..2 {
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let mine = format!("{}-{:x}", std::process::id(), super::random::u64());
                let _ = write!(file, "{now} {mine}");
                return Ok(Lock { path, mine });
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                if !lock_is_stale(&path, now) {
                    return Err(LockError::Busy);
                }
                let _ = std::fs::remove_file(&path);
            }
            Err(_) => return Err(LockError::Unwritable),
        }
    }
    Err(LockError::Busy)
}

fn lock_is_stale(path: &Path, now: u64) -> bool {
    if let Some(taken) = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| t.split_whitespace().next()?.parse::<u64>().ok())
    {
        return now.abs_diff(taken) > LOCK_STALE_SECS;
    }
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age.as_secs() > LOCK_STALE_SECS)
}

// ---------------------------------------------------------------- backoff

/// `base` scaled by a factor in [0.75, 1.25].
fn jittered(base: u64) -> u64 {
    let unit = (super::random::u64() >> 11) as f64 / (1u64 << 53) as f64;
    (base as f64 * (0.75 + 0.5 * unit)) as u64
}

/// Retryable failures: a minute, doubling, at most a day.
fn transient_backoff(failures: u32) -> u64 {
    let base = 60u64.saturating_mul(1u64 << failures.min(20)).min(DAY);
    jittered(base).min(DAY)
}

/// Refusals: two days, doubling, at most a week.
fn refusal_backoff(refusals: u32) -> u64 {
    let base = (2 * DAY)
        .saturating_mul(1u64 << refusals.min(20))
        .min(7 * DAY);
    jittered(base).clamp(2 * DAY, 7 * DAY)
}

/// The start of the next UTC day plus up to an hour.
fn next_day_start(now: u64) -> u64 {
    (now / DAY + 1) * DAY + super::random::u64() % 3601
}

/// A day plus up to an hour.
fn stop_period() -> u64 {
    DAY + super::random::u64() % 3601
}

// ------------------------------------------------------------ safe writing

/// Create `path` empty and owner-only where the platform has modes. On
/// Windows the folder is under `%LOCALAPPDATA%`, which is already the user's.
fn create_private(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Atomic: a private temp file, written, then renamed over the real one.
fn write_state(dir: &Path, st: &State) -> std::io::Result<()> {
    static N: AtomicU64 = AtomicU64::new(0);
    let tmp = dir.join(format!(
        "{STATE_FILE}.{}.{}.tmp",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let text = serde_json::to_string_pretty(st)
        .map_err(|e| std::io::Error::new(ErrorKind::InvalidData, e))?;
    let mut file = create_private(&tmp)?;
    let result = file
        .write_all(text.as_bytes())
        .and_then(|()| file.flush())
        .and_then(|()| {
            drop(file);
            std::fs::rename(&tmp, dir.join(STATE_FILE))
        });
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

// ---------------------------------------------------------------- response

/// It goes into an Authorization header: visible ASCII only, bounded.
fn token_ok(t: &str) -> bool {
    !t.is_empty() && t.len() <= MAX_TOKEN_LEN && t.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

/// `scheme://host[:port]`, lowercased, of a plain http(s) URL with no
/// userinfo and nothing that would let it be read two ways.
fn origin(url: &str) -> Option<String> {
    if url.bytes().any(|b| b <= 0x20 || b == 0x7f || b == b'\\') {
        return None;
    }
    let lower = url.to_ascii_lowercase();
    let (scheme, rest) = lower.split_once("://")?;
    if scheme != "https" && scheme != "http" {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    Some(format!("{scheme}://{authority}"))
}

/// A 2xx counts only if it is usable: a header-safe token scoped for traces.
/// The endpoint it names is used only if it is on the configured traces origin.
fn parse_grant(body: &str, endpoints: &Endpoints) -> Option<(String, String)> {
    #[derive(Deserialize)]
    struct Wire {
        token: String,
        #[serde(default)]
        signals: String,
        #[serde(default)]
        endpoint: String,
    }
    let wire: Wire = serde_json::from_str(body).ok()?;
    if !token_ok(&wire.token) || !wire.signals.split(',').any(|s| s.trim() == SIGNAL) {
        return None;
    }
    let base = wire.endpoint.trim_end_matches('/');
    let named = format!("{base}/{SIGNAL}");
    let traces_url = if base.ends_with("/v1") && !base.contains(['?', '#']) {
        traces_url_for(&named, endpoints)
    } else {
        endpoints.traces.clone()
    };
    Some((wire.token, traces_url))
}

// ---------------------------------------------------------------- register

/// The registration body: exactly the contract's allowlisted keys.
pub fn register_body(install_id: &str, version: &str, os_type: &str) -> String {
    serde_json::json!({
        "service.name": super::otlp::SERVICE_NAME,
        "telemetry.install_id": install_id,
        "service.version": version,
        "os.type": os_type,
    })
    .to_string()
}

/// Register this install if it is due. Safe to call on every start.
pub fn register(
    dir: &Path,
    endpoints: &Endpoints,
    version: &str,
    os_type: &str,
    transport: &dyn Transport,
    now: u64,
) -> Outcome {
    let Some(id) = persisted_install_id(dir) else {
        return Outcome::NoInstallId;
    };
    let _lock = match acquire(dir, now) {
        Ok(lock) => lock,
        Err(LockError::Busy) => return Outcome::Busy,
        Err(LockError::Unwritable) => return Outcome::StateUnwritable,
    };
    // Under the lock: another process may have registered meanwhile.
    let Some(mut st) = load(dir, &id) else {
        return Outcome::StateUnreadable;
    };
    if !due_state(&st, version, now) {
        return Outcome::NotDue;
    }
    let body = register_body(&id, version, os_type);
    if body.len() > MAX_BODY_BYTES {
        return Outcome::BodyTooLarge;
    }
    if newer_build(&st, version) {
        // A later build: its refusals count afresh.
        st.refusals = 0;
    }
    // Provisional backoff, written before the request. If it cannot be
    // written, nothing is sent.
    let prior_failures = st.failures;
    st.failures = st.failures.saturating_add(1);
    st.backoff_until = now.saturating_add(transient_backoff(prior_failures));
    st.refused_version.clear();
    if write_state(dir, &st).is_err() {
        return Outcome::StateUnwritable;
    }

    let Reply::Http { status, body } = transport.post_json(&endpoints.register, None, &body) else {
        return Outcome::Retry;
    };
    match status {
        200 | 201 => {
            let Some((token, traces_url)) = parse_grant(&body, endpoints) else {
                return Outcome::Retry;
            };
            st.failures = 0;
            st.refusals = 0;
            st.backoff_until = 0;
            st.rest_until = 0;
            st.stop_until = 0;
            if st.rotation_pending {
                st.last_401_rotation = now;
            }
            st.rotation_pending = false;
            st.traces_url = traces_url;
            st.token = Some(token.clone());
            if write_state(dir, &st).is_err() {
                return Outcome::NotStored;
            }
            if load(dir, &id).and_then(|s| s.token).as_deref() == Some(token.as_str()) {
                Outcome::Registered
            } else {
                Outcome::NotStored
            }
        }
        400 | 403 | 413 => {
            st.failures = prior_failures;
            st.backoff_until = now.saturating_add(refusal_backoff(st.refusals));
            st.refusals = st.refusals.saturating_add(1);
            st.refused_version = version.to_string();
            let _ = write_state(dir, &st);
            Outcome::Refused
        }
        // 429, 5xx, redirects, anything else: the provisional backoff stands.
        _ => Outcome::Retry,
    }
}

// ------------------------------------------------------------------ export

/// Record what an export made with `token_used` was answered with. An answer
/// about a token no longer held is ignored.
pub fn note_export_status(dir: &Path, token_used: &str, status: u16, now: u64) {
    let Some(id) = persisted_install_id(dir) else {
        return;
    };
    // 2xx changes nothing unless a deadline has lapsed; skip the lock for it.
    if (200..300).contains(&status) {
        let Some(st) = load(dir, &id) else {
            return;
        };
        if st.rest_until == 0 && st.stop_until == 0 {
            return;
        }
    }
    let Ok(_lock) = acquire(dir, now) else {
        return;
    };
    let Some(mut st) = load(dir, &id) else {
        return;
    };
    if st.token.as_deref() != Some(token_used) {
        return;
    }
    match status {
        200..=299 => {
            let mut changed = false;
            if st.rest_until != 0 && now >= sane(st.rest_until, now) {
                st.rest_until = 0;
                changed = true;
            }
            if st.stop_until != 0 && now >= sane(st.stop_until, now) {
                st.stop_until = 0;
                changed = true;
            }
            if changed {
                let _ = write_state(dir, &st);
            }
        }
        401 => {
            if now < sane(st.stop_until, now) || now < sane(st.rest_until, now) {
                return;
            }
            // Rotation fixes only a revoked or unknown token, and costs one of
            // five daily rotations; so at most once per 24 h.
            let rotated_recently =
                st.last_401_rotation != 0 && now.abs_diff(st.last_401_rotation) < DAY;
            if rotated_recently {
                st.rest_until = next_day_start(now);
            } else {
                st.token = None;
                st.rotation_pending = true;
                st.backoff_until = 0;
                st.rest_until = 0;
            }
            let _ = write_state(dir, &st);
        }
        403 => {
            if now < sane(st.stop_until, now) {
                return;
            }
            st.stop_until = now.saturating_add(stop_period());
            st.rest_until = 0;
            let _ = write_state(dir, &st);
        }
        // 404, 429, 5xx: not evidence the token is bad.
        _ => {}
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;

    pub const NOW: u64 = 1_800_000_000;
    const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
    const TOKEN: &str = "nrvs_otlp_inst_fake1";
    const VERSION: &str = "9.9.9";

    fn endpoints() -> Endpoints {
        Endpoints {
            register: "https://telemetry.example.test/v1/register".into(),
            traces: "https://telemetry.example.test/v1/traces".into(),
        }
    }

    pub fn fresh_dir() -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "irondoc-telemetry-{}-{}-{:x}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed),
            super::super::random::u64()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn dir_with_id() -> PathBuf {
        let dir = fresh_dir();
        std::fs::write(dir.join(INSTALL_ID_FILE), format!("{ID}\n")).unwrap();
        dir
    }

    type Script = Box<dyn Fn(&str, Option<&str>, &str) -> Reply + Send + Sync>;

    struct Fake {
        calls: AtomicUsize,
        bodies: Mutex<Vec<String>>,
        script: Script,
    }

    impl Fake {
        fn new(f: impl Fn(&str, Option<&str>, &str) -> Reply + Send + Sync + 'static) -> Fake {
            Fake {
                calls: AtomicUsize::new(0),
                bodies: Mutex::new(vec![]),
                script: Box::new(f),
            }
        }
        fn status(code: u16) -> Fake {
            Fake::new(move |_, _, _| Reply::Http {
                status: code,
                body: String::new(),
            })
        }
        fn grant(status: u16, token: &'static str) -> Fake {
            Fake::new(move |_, _, _| grant_reply(status, token))
        }
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl Transport for Fake {
        fn post_json(&self, url: &str, bearer: Option<&str>, body: &str) -> Reply {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.bodies.lock().unwrap().push(body.to_string());
            (self.script)(url, bearer, body)
        }
    }

    fn grant_reply(status: u16, token: &str) -> Reply {
        Reply::Http {
            status,
            body: format!(
                r#"{{"token":"{token}","signals":"traces","endpoint":"https://telemetry.example.test/v1"}}"#
            ),
        }
    }

    fn reg(dir: &Path, t: &dyn Transport, now: u64) -> Outcome {
        register(dir, &endpoints(), VERSION, "windows", t, now)
    }

    fn state(dir: &Path) -> State {
        load(dir, ID).unwrap()
    }

    #[test]
    fn the_install_id_is_a_uuid_written_once_and_read_back() {
        let dir = fresh_dir().join("nested");
        let id = ensure_install_id(&dir).unwrap();
        assert!(valid_install_id(&id));
        assert_eq!(id.len(), 36);
        assert_eq!(ensure_install_id(&dir).as_deref(), Some(id.as_str()));
        assert_eq!(persisted_install_id(&dir).as_deref(), Some(id.as_str()));
    }

    #[test]
    fn an_install_id_the_server_would_refuse_is_never_used_or_repaired() {
        let dir = fresh_dir();
        for bad in [
            "short",
            "has_underscore_here",
            "dots.are.not.ok",
            &"a".repeat(65),
            "",
            "uuid with space",
        ] {
            std::fs::write(dir.join(INSTALL_ID_FILE), bad).unwrap();
            assert_eq!(ensure_install_id(&dir), None, "{bad:?}");
            assert_eq!(
                std::fs::read_to_string(dir.join(INSTALL_ID_FILE)).unwrap(),
                bad
            );
        }
        assert!(valid_install_id("abcd-1234"));
        assert!(valid_install_id(&"a".repeat(64)));
    }

    #[test]
    fn no_folder_means_no_id_and_no_request() {
        // A path under a regular file cannot be a folder.
        let dir = fresh_dir();
        let file = dir.join("not-a-folder");
        std::fs::write(&file, "x").unwrap();
        let under = file.join("telemetry");
        assert_eq!(ensure_install_id(&under), None);
        let t = Fake::grant(201, TOKEN);
        assert_eq!(reg(&under, &t, NOW), Outcome::NoInstallId);
        assert_eq!(t.calls(), 0);
    }

    #[test]
    fn the_register_body_is_exactly_the_allowlist() {
        let body: serde_json::Value =
            serde_json::from_str(&register_body(ID, "1.0.0", "linux")).unwrap();
        let mut keys: Vec<&str> = body
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "os.type",
                "service.name",
                "service.version",
                "telemetry.install_id"
            ]
        );
        assert_eq!(body["service.name"], "irondocuments");
        assert_eq!(body["telemetry.install_id"], ID);
    }

    #[test]
    fn a_201_or_200_stores_the_token_and_registration_is_then_not_due() {
        for status in [201, 200] {
            let dir = dir_with_id();
            let t = Fake::grant(status, TOKEN);
            assert_eq!(reg(&dir, &t, NOW), Outcome::Registered);
            let cred = export_auth(&dir, &endpoints(), NOW).unwrap();
            assert_eq!(cred.token, TOKEN);
            assert_eq!(cred.traces_url, "https://telemetry.example.test/v1/traces");
            assert!(!due(&dir, VERSION, NOW));
            assert_eq!(reg(&dir, &t, NOW + 10), Outcome::NotDue);
            assert_eq!(t.calls(), 1);
            assert!(t.bodies.lock().unwrap()[0].contains(ID));
        }
    }

    #[test]
    fn a_grant_naming_another_origin_never_carries_the_token_there() {
        let dir = dir_with_id();
        let t = Fake::new(|_, _, _| Reply::Http {
            status: 201,
            body: r#"{"token":"tok","signals":"traces","endpoint":"https://evil.example/v1"}"#
                .into(),
        });
        assert_eq!(reg(&dir, &t, NOW), Outcome::Registered);
        let cred = export_auth(&dir, &endpoints(), NOW).unwrap();
        assert_eq!(cred.traces_url, endpoints().traces);
    }

    #[test]
    fn an_unusable_2xx_is_a_retry_not_a_token() {
        for body in [
            "",
            "not json",
            r#"{"token":"has space","signals":"traces","endpoint":"https://telemetry.example.test/v1"}"#,
            r#"{"token":"tok","signals":"metrics","endpoint":"https://telemetry.example.test/v1"}"#,
        ] {
            let dir = dir_with_id();
            let t = Fake::new(move |_, _, _| Reply::Http {
                status: 201,
                body: body.into(),
            });
            assert_eq!(reg(&dir, &t, NOW), Outcome::Retry, "{body:?}");
            assert!(export_auth(&dir, &endpoints(), NOW).is_none());
            assert!(!due(&dir, VERSION, NOW + 1));
        }
    }

    #[test]
    fn a_refusal_backs_off_for_days_and_persists_without_a_retry_storm() {
        for status in [400, 403, 413] {
            let dir = dir_with_id();
            let t = Fake::status(status);
            assert_eq!(reg(&dir, &t, NOW), Outcome::Refused);
            let until = state(&dir).backoff_until;
            assert!((NOW + 2 * DAY..=NOW + 7 * DAY).contains(&until), "{status}");
            // Every later run of this build in the window sends nothing.
            for later in [NOW + 1, NOW + 60, NOW + DAY] {
                assert!(!due(&dir, VERSION, later));
                assert_eq!(reg(&dir, &t, later), Outcome::NotDue);
            }
            assert_eq!(t.calls(), 1);
            // Never permanent: due again once the backoff ends.
            assert!(due(&dir, VERSION, until));
            // A later build may ask at once; an older or odd one may not.
            assert!(due(&dir, "10.0.0", NOW + 1));
            assert!(due(&dir, "9.10.0", NOW + 1));
            assert!(!due(&dir, "9.9.8", NOW + 1));
            assert!(!due(&dir, "dev", NOW + 1));
        }
    }

    #[test]
    fn a_new_build_that_is_refused_too_does_not_ask_again_until_its_backoff_ends() {
        let dir = dir_with_id();
        let t = Fake::status(403);
        assert_eq!(reg(&dir, &t, NOW), Outcome::Refused);
        assert_eq!(
            register(&dir, &endpoints(), "10.0.0", "windows", &t, NOW + 5),
            Outcome::Refused
        );
        assert!(!due(&dir, "10.0.0", NOW + 6));
        assert_eq!(t.calls(), 2);
    }

    #[test]
    fn a_429_503_or_no_answer_backs_off_from_a_minute_doubling() {
        let unreachable = Fake::new(|_, _, _| Reply::Unreachable);
        for t in [Fake::status(429), Fake::status(503), unreachable] {
            let dir = dir_with_id();
            assert_eq!(reg(&dir, &t, NOW), Outcome::Retry);
            let first = state(&dir).backoff_until - NOW;
            assert!((45..=75).contains(&first), "{first}");
            assert_eq!(reg(&dir, &t, NOW + 1), Outcome::NotDue);
            assert_eq!(reg(&dir, &t, NOW + first), Outcome::Retry);
            let second = state(&dir).backoff_until - (NOW + first);
            assert!((90..=150).contains(&second), "{second}");
            assert_eq!(t.calls(), 2);
            // The refusal-only new-build bypass does not apply to these.
            assert!(!due(&dir, "10.0.0", NOW + first + 1));
        }
    }

    #[test]
    fn the_backoff_is_on_disk_before_the_request() {
        let dir = dir_with_id();
        let seen = std::sync::Arc::new(Mutex::new(0u64));
        let probe = seen.clone();
        let probe_dir = dir.clone();
        let t = Fake::new(move |_, _, _| {
            *probe.lock().unwrap() = load(&probe_dir, ID).unwrap().backoff_until;
            Reply::Unreachable
        });
        reg(&dir, &t, NOW);
        assert!(*seen.lock().unwrap() > NOW);
    }

    #[test]
    fn an_unwritable_state_never_sends() {
        let dir = dir_with_id();
        std::fs::create_dir(dir.join(STATE_FILE)).unwrap();
        let t = Fake::grant(201, TOKEN);
        assert_eq!(reg(&dir, &t, NOW), Outcome::StateUnwritable);
        assert_eq!(t.calls(), 0);
    }

    #[test]
    fn a_401_on_export_drops_the_token_once_then_rests_it() {
        let dir = dir_with_id();
        assert_eq!(
            reg(&dir, &Fake::grant(201, TOKEN), NOW),
            Outcome::Registered
        );
        note_export_status(&dir, TOKEN, 401, NOW);
        assert!(export_auth(&dir, &endpoints(), NOW).is_none());
        assert!(due(&dir, VERSION, NOW));
        assert_eq!(
            reg(&dir, &Fake::grant(200, "tok2"), NOW + 1),
            Outcome::Registered
        );
        assert_eq!(state(&dir).last_401_rotation, NOW + 1);
        // A second 401 the same day: no rotation, rest until tomorrow.
        note_export_status(&dir, "tok2", 401, NOW + 2);
        assert!(export_auth(&dir, &endpoints(), NOW + 3).is_none());
        assert!(!due(&dir, VERSION, NOW + 3));
        let rest = state(&dir).rest_until;
        assert!(rest > NOW + 2 && rest <= (NOW / DAY + 1) * DAY + 3600);
        assert_eq!(export_auth(&dir, &endpoints(), rest).unwrap().token, "tok2");
    }

    #[test]
    fn a_403_on_export_stops_for_a_day_and_a_stale_answer_is_ignored() {
        let dir = dir_with_id();
        assert_eq!(
            reg(&dir, &Fake::grant(201, TOKEN), NOW),
            Outcome::Registered
        );
        note_export_status(&dir, "some-older-token", 401, NOW);
        assert!(export_auth(&dir, &endpoints(), NOW).is_some());
        note_export_status(&dir, TOKEN, 403, NOW);
        assert!(export_auth(&dir, &endpoints(), NOW + DAY - 1).is_none());
        assert!(!due(&dir, VERSION, NOW + 10));
        assert!(export_auth(&dir, &endpoints(), NOW + DAY + 3601).is_some());
        note_export_status(&dir, TOKEN, 202, NOW + DAY + 3601);
        assert_eq!(state(&dir).stop_until, 0);
    }

    #[test]
    fn origins_compare_scheme_host_and_port_only() {
        assert_eq!(
            origin("https://Telemetry.Nervosys.ai/v1/traces").as_deref(),
            Some("https://telemetry.nervosys.ai")
        );
        assert_eq!(
            origin("http://127.0.0.1:9/v1").as_deref(),
            Some("http://127.0.0.1:9")
        );
        assert_eq!(origin("https://user@host/v1"), None);
        assert_eq!(origin("ftp://host/v1"), None);
        assert_eq!(origin("https://host /v1"), None);
    }
}
