// SPDX-License-Identifier: AGPL-3.0-or-later
//! Opt-out usage telemetry for the IronDocuments binaries.
//!
//! The `irondoc`/`idoc` CLI, its MCP server and the desktop reader report what
//! ran, never what it ran on: OTLP/JSON trace spans, POSTed over HTTPS to
//! [`TRACES_URL`] with a per-install token from [`REGISTER_URL`].
//!
//! # What is sent
//!
//! Per batch (the OTLP resource): `service.name` (`irondocuments`),
//! `service.version`, `os.type`, `host.arch`, `telemetry.locale` and
//! `telemetry.install_id`, a random UUID made once per device. Per span:
//! `event.type` (`session.start`, `command`, `feature.used` or `error`),
//! `severity`, `session.id` (random per process), the command, MCP tool or
//! reader action name, and where known the input and output format id, a size
//! bucket, the outcome (`success`/`failure`) and start and end times. Never
//! document content, file names, paths, arguments, error text, or anything
//! about the person. String values are checked by [`otlp::token`], which is
//! too narrow to carry a path or a sentence.
//!
//! # Off switches
//!
//! [`opted_out`]: `IRONDOCUMENTS_NO_TELEMETRY` = `1`/`true`,
//! `IRONDOCUMENTS_OFFLINE` = `1`/`true`, `DO_NOT_TRACK` set to anything but
//! empty or `0`, or `CI` set (to anything but empty, `0` or `false`). A
//! process with no local state folder sends nothing either.
//!
//! # The library never sends
//!
//! Nothing here runs unless a binary calls [`start`]. A crate that depends on
//! `irondocuments` as a library makes no network calls; [`record`] and
//! [`shutdown`] are no-ops until [`start`] has succeeded in this process.
//!
//! # Cost
//!
//! All I/O is on one background thread. A CLI run waits for it at most
//! [`CLI_EXIT_BUDGET`] at exit; a long-running process (the MCP server, the
//! reader) sends a batch every [`FLUSH_EVERY`] and at shutdown. Failures are
//! silent: they never change an exit code or write to stdout or stderr.

pub mod locale;
pub mod otlp;
mod random;
pub mod registration;
pub mod transport;

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::time::{Duration, Instant};

pub use otlp::{EventType, Severity, Span};
pub use registration::Endpoints;
use transport::{Reply, Transport};

/// Where spans go: the full signal path (a base URL silently 404s).
pub const TRACES_URL: &str = "https://telemetry.nervosys.ai/v1/traces";
/// Where an install registers for its token.
pub const REGISTER_URL: &str = "https://telemetry.nervosys.ai/v1/register";

/// `1` or `true` turns telemetry off.
pub const NO_TELEMETRY_ENV: &str = "IRONDOCUMENTS_NO_TELEMETRY";
/// `1` or `true` turns telemetry (and anything else networked) off.
pub const OFFLINE_ENV: &str = "IRONDOCUMENTS_OFFLINE";
/// The cross-tool convention: any value but empty or `0` turns telemetry off.
pub const DO_NOT_TRACK_ENV: &str = "DO_NOT_TRACK";
/// Set by CI systems; telemetry is off there.
pub const CI_ENV: &str = "CI";

/// How long a CLI run waits for its spans to go at exit.
pub const CLI_EXIT_BUDGET: Duration = Duration::from_millis(1000);
/// How often a long-running process sends what it has collected.
pub const FLUSH_EVERY: Duration = Duration::from_secs(60);
/// Most spans held at once; more are dropped, not queued.
const MAX_BUFFERED: usize = 1000;
/// Most spans per request (the server's limit is 2000).
const MAX_PER_REQUEST: usize = 500;
const CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(4);

/// Which binary is reporting, sent as the `surface` span attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    Cli,
    Mcp,
    Reader,
}

impl Surface {
    pub fn as_str(self) -> &'static str {
        match self {
            Surface::Cli => "cli",
            Surface::Mcp => "mcp",
            Surface::Reader => "reader",
        }
    }
}

/// Whether the environment turns telemetry off. `get` reads one variable.
pub fn opted_out(get: impl Fn(&str) -> Option<String>) -> bool {
    let truthy = |v: &str| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true");
    let set = |v: &str| !matches!(v.trim().to_ascii_lowercase().as_str(), "" | "0" | "false");
    get(NO_TELEMETRY_ENV).is_some_and(|v| truthy(&v))
        || get(OFFLINE_ENV).is_some_and(|v| truthy(&v))
        || get(DO_NOT_TRACK_ENV).is_some_and(|v| !matches!(v.trim(), "" | "0"))
        || get(CI_ENV).is_some_and(|v| set(&v))
}

/// [`opted_out`] for this process's environment.
pub fn opted_out_here() -> bool {
    opted_out(|name| std::env::var(name).ok())
}

/// The folder telemetry keeps its install id and token in: `telemetry` under
/// the crate's local state folder ([`crate::replica::state_dir`]).
pub fn state_dir() -> Option<PathBuf> {
    crate::replica::state_dir().map(|dir| dir.join("telemetry"))
}

fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Everything the worker needs to deliver a batch.
struct Context {
    dir: PathBuf,
    endpoints: Endpoints,
    resource: otlp::Resource,
    ids: otlp::SessionIds,
}

/// What a delivery attempt came to, for tests and debug logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// No usable token (not registered yet, refused, resting or stopped).
    NoToken,
    /// The traces POST was answered with this status.
    Sent(u16),
    /// The traces POST got no answer.
    Unreachable,
}

fn register_if_due(ctx: &Context, transport: &dyn Transport) {
    let now = unix_secs();
    if registration::due(&ctx.dir, &ctx.resource.service_version, now) {
        let _ = registration::register(
            &ctx.dir,
            &ctx.endpoints,
            &ctx.resource.service_version,
            ctx.resource.os_type,
            transport,
            now,
        );
    }
}

fn post_traces(
    ctx: &Context,
    transport: &dyn Transport,
    spans: &[Span],
) -> Option<(registration::Credential, Reply)> {
    let cred = registration::export_auth(&ctx.dir, &ctx.endpoints, unix_secs())?;
    let body = otlp::traces_body(&ctx.resource, &ctx.ids, spans);
    let reply = transport.post_json(&cred.traces_url, Some(&cred.token), &body);
    if let Some(status) = reply.status() {
        registration::note_export_status(&ctx.dir, &cred.token, status, unix_secs());
    }
    Some((cred, reply))
}

/// Deliver `spans`: register first if due, export with the install's token,
/// and on a 401 re-register once (the registration module decides whether a
/// rotation is allowed) and retry once with the new token.
fn deliver(ctx: &Context, transport: &dyn Transport, spans: &[Span]) -> Delivery {
    register_if_due(ctx, transport);
    let mut last = Delivery::NoToken;
    for chunk in spans.chunks(MAX_PER_REQUEST) {
        let Some((cred, reply)) = post_traces(ctx, transport, chunk) else {
            return last;
        };
        last = match reply.status() {
            Some(401) => {
                register_if_due(ctx, transport);
                match registration::export_auth(&ctx.dir, &ctx.endpoints, unix_secs()) {
                    Some(fresh) if fresh.token != cred.token => {
                        match post_traces(ctx, transport, chunk) {
                            Some((_, reply)) => {
                                reply.status().map_or(Delivery::Unreachable, Delivery::Sent)
                            }
                            None => Delivery::NoToken,
                        }
                    }
                    _ => Delivery::Sent(401),
                }
            }
            Some(status) => Delivery::Sent(status),
            None => Delivery::Unreachable,
        };
    }
    last
}

enum Message {
    Span(Span),
    /// Send what is held now, then answer.
    Flush(SyncSender<Delivery>),
    /// Send what is held, answer, and stop.
    Shutdown(SyncSender<Delivery>),
}

fn run_worker(
    ctx: Context,
    transport: Box<dyn Transport>,
    inbox: Receiver<Message>,
    flush_every: Duration,
) {
    // Register while the command runs, so a short CLI run holds a token by the
    // time it exits and its spans can go in the exit budget.
    register_if_due(&ctx, &*transport);
    let mut held: Vec<Span> = Vec::new();
    let mut next = Instant::now() + flush_every;
    let send = |held: &mut Vec<Span>| {
        if held.is_empty() {
            return Delivery::NoToken;
        }
        let delivery = deliver(&ctx, &*transport, held);
        // Sent or not, a batch is tried once; it is usage data, not a ledger.
        held.clear();
        delivery
    };
    loop {
        match inbox.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(Message::Span(span)) => {
                if held.len() < MAX_BUFFERED {
                    held.push(span);
                }
            }
            Ok(Message::Flush(reply)) => {
                let _ = reply.send(send(&mut held));
            }
            Ok(Message::Shutdown(reply)) => {
                let _ = reply.send(send(&mut held));
                return;
            }
            Err(RecvTimeoutError::Timeout) => {
                send(&mut held);
                next = Instant::now() + flush_every;
            }
            Err(RecvTimeoutError::Disconnected) => {
                send(&mut held);
                return;
            }
        }
    }
}

/// A running telemetry session: a background worker and this process's ids.
pub struct Client {
    inbox: Sender<Message>,
    surface: Surface,
}

impl Client {
    /// Start a session writing state under `dir` and sending to `endpoints`
    /// through `transport`. `None` when the install id cannot be persisted in
    /// `dir`. Does not read the environment: [`start`] does that.
    pub fn start_with(
        surface: Surface,
        version: &str,
        dir: PathBuf,
        endpoints: Endpoints,
        transport: Box<dyn Transport>,
        flush_every: Duration,
    ) -> Option<Client> {
        let install_id = registration::ensure_install_id(&dir)?;
        let version = version.to_string();
        let ids = otlp::SessionIds::new();
        let (inbox, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("irondoc-telemetry".into())
            .spawn(move || {
                // The locale may take a process to read; never on the caller.
                let ctx = Context {
                    dir,
                    endpoints,
                    resource: otlp::Resource::current(&version, &install_id),
                    ids,
                };
                run_worker(ctx, transport, rx, flush_every)
            })
            .ok()?;
        let client = Client { inbox, surface };
        client.record(Span::new(
            EventType::SessionStart,
            EventType::SessionStart.as_str(),
        ));
        Some(client)
    }

    /// Queue `span`, tagged with this session's surface. Never blocks.
    pub fn record(&self, span: Span) {
        let _ = self
            .inbox
            .send(Message::Span(span.str("surface", self.surface.as_str())));
    }

    /// Send what is held now and wait up to `budget` for the answer.
    pub fn flush(&self, budget: Duration) -> Option<Delivery> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.inbox.send(Message::Flush(tx)).ok()?;
        rx.recv_timeout(budget).ok()
    }

    /// Send what is held, stop the worker, and wait up to `budget`. A worker
    /// still busy when the budget ends is abandoned; at process exit that is
    /// the intent.
    pub fn shutdown(&self, budget: Duration) -> Option<Delivery> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.inbox.send(Message::Shutdown(tx)).ok()?;
        rx.recv_timeout(budget).ok()
    }
}

static GLOBAL: OnceLock<Client> = OnceLock::new();

/// Start this process's telemetry session, unless the environment opts out
/// or there is no local state folder. Records `session.start`. Only the
/// binaries call this. Returns whether telemetry is on.
pub fn start(surface: Surface, version: &str) -> bool {
    if GLOBAL.get().is_some() {
        return true;
    }
    if opted_out_here() {
        return false;
    }
    let Some(dir) = state_dir() else {
        return false;
    };
    let endpoints = Endpoints {
        register: REGISTER_URL.into(),
        traces: TRACES_URL.into(),
    };
    let transport = Box::new(transport::Http::new(CONNECT_TIMEOUT, REQUEST_TIMEOUT));
    match Client::start_with(surface, version, dir, endpoints, transport, FLUSH_EVERY) {
        Some(client) => GLOBAL.set(client).is_ok(),
        None => false,
    }
}

/// Whether [`start`] turned telemetry on in this process.
pub fn enabled() -> bool {
    GLOBAL.get().is_some()
}

/// Queue a span; a no-op unless [`start`] succeeded.
pub fn record(span: Span) {
    if let Some(client) = GLOBAL.get() {
        client.record(span);
    }
}

/// Send what is held and stop, waiting at most `budget`; a no-op unless
/// [`start`] succeeded.
pub fn shutdown(budget: Duration) {
    if let Some(client) = GLOBAL.get() {
        let _ = client.shutdown(budget);
    }
}

#[cfg(test)]
mod tests {
    use super::registration::tests::fresh_dir;
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    #[test]
    fn the_endpoints_are_the_full_signal_paths() {
        assert_eq!(TRACES_URL, "https://telemetry.nervosys.ai/v1/traces");
        assert_eq!(REGISTER_URL, "https://telemetry.nervosys.ai/v1/register");
    }

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| map.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
    }

    #[test]
    fn opt_out_switches_parse_as_documented() {
        assert!(!opted_out(env(&[])));
        for (k, v) in [
            (NO_TELEMETRY_ENV, "1"),
            (NO_TELEMETRY_ENV, "true"),
            (NO_TELEMETRY_ENV, "TRUE"),
            (OFFLINE_ENV, "1"),
            (OFFLINE_ENV, "true"),
            (DO_NOT_TRACK_ENV, "1"),
            (DO_NOT_TRACK_ENV, "yes"),
            (DO_NOT_TRACK_ENV, "true"),
            (CI_ENV, "true"),
            (CI_ENV, "1"),
            (CI_ENV, "github"),
        ] {
            assert!(opted_out(env(&[(k, v)])), "{k}={v}");
        }
        for (k, v) in [
            (NO_TELEMETRY_ENV, "0"),
            (NO_TELEMETRY_ENV, "false"),
            (NO_TELEMETRY_ENV, ""),
            (OFFLINE_ENV, "0"),
            (DO_NOT_TRACK_ENV, ""),
            (DO_NOT_TRACK_ENV, "0"),
            (CI_ENV, ""),
            (CI_ENV, "0"),
            (CI_ENV, "false"),
        ] {
            assert!(!opted_out(env(&[(k, v)])), "{k}={v}");
        }
    }

    #[test]
    fn this_test_process_is_opted_out() {
        // .cargo/config.toml sets IRONDOCUMENTS_NO_TELEMETRY for every test.
        assert!(opted_out_here());
        assert!(!start(Surface::Cli, "0.0.0-test"));
        assert!(!enabled());
    }

    /// One answered request, as the mock server saw it.
    #[derive(Debug, Clone)]
    struct Seen {
        path: String,
        auth: Option<String>,
        body: String,
    }

    /// A local HTTP/1.1 server that answers each request from `script` by path
    /// and call count, and records what it was sent. Nothing leaves the host.
    fn mock(
        script: impl Fn(&str, usize) -> (u16, String) + Send + 'static,
    ) -> (String, Arc<Mutex<Vec<Seen>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for (n, stream) in listener.incoming().enumerate() {
                let Ok(mut stream) = stream else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                let mut len = 0usize;
                let mut auth = None;
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    let header = header.trim_end();
                    if header.is_empty() {
                        break;
                    }
                    let (name, value) = header.split_once(':').unwrap();
                    match name.to_ascii_lowercase().as_str() {
                        "content-length" => len = value.trim().parse().unwrap(),
                        "authorization" => auth = Some(value.trim().to_string()),
                        _ => {}
                    }
                }
                let mut body = vec![0; len];
                reader.read_exact(&mut body).unwrap();
                let (status, reply) = script(&path, n);
                log.lock().unwrap().push(Seen {
                    path,
                    auth,
                    body: String::from_utf8(body).unwrap(),
                });
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            }
        });
        (base, seen)
    }

    fn grant(base: &str, token: &str) -> String {
        format!(r#"{{"token":"{token}","signals":"traces","endpoint":"{base}/v1"}}"#)
    }

    fn client(base: &str, dir: PathBuf) -> Client {
        Client::start_with(
            Surface::Cli,
            "1.0.0",
            dir,
            Endpoints {
                register: format!("{base}/v1/register"),
                traces: format!("{base}/v1/traces"),
            },
            Box::new(transport::Http::new(
                Duration::from_secs(2),
                Duration::from_secs(5),
            )),
            Duration::from_secs(3600),
        )
        .unwrap()
    }

    #[test]
    fn a_session_registers_then_sends_otlp_with_its_bearer_token() {
        let (base, seen) = {
            let base_cell = Arc::new(Mutex::new(String::new()));
            let cell = base_cell.clone();
            let (base, seen) = mock(move |path, _| match path {
                "/v1/register" => (201, grant(&cell.lock().unwrap(), "tok-1")),
                _ => (200, "{}".into()),
            });
            *base_cell.lock().unwrap() = base.clone();
            (base, seen)
        };
        let dir = fresh_dir();
        let c = client(&base, dir.clone());
        c.record(
            Span::new(EventType::Command, "convert")
                .str("outcome", "success")
                .str("leak", "C:\\Users\\someone\\secret.pdf"),
        );
        assert_eq!(
            c.shutdown(Duration::from_secs(20)),
            Some(Delivery::Sent(200))
        );

        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert_eq!(seen[0].path, "/v1/register");
        assert_eq!(seen[0].auth, None);
        let reg: serde_json::Value = serde_json::from_str(&seen[0].body).unwrap();
        assert_eq!(reg["service.name"], "irondocuments");
        assert_eq!(seen[1].path, "/v1/traces");
        assert_eq!(seen[1].auth.as_deref(), Some("Bearer tok-1"));
        let body: serde_json::Value = serde_json::from_str(&seen[1].body).unwrap();
        let spans = &body["resourceSpans"][0]["scopeSpans"][0]["spans"];
        let names: Vec<&str> = spans
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["session.start", "convert"]);
        assert!(!seen[1].body.contains("secret"));
        let id = registration::persisted_install_id(&dir).unwrap();
        assert!(seen[1].body.contains(&id));
    }

    #[test]
    fn a_403_on_register_sends_nothing_and_the_next_run_does_not_ask() {
        let (base, seen) = mock(|_, _| (403, String::new()));
        let dir = fresh_dir();
        let c = client(&base, dir.clone());
        c.record(Span::new(EventType::Command, "text"));
        assert_eq!(c.shutdown(Duration::from_secs(20)), Some(Delivery::NoToken));
        // A second process of the same build: no request at all.
        let c = client(&base, dir);
        c.record(Span::new(EventType::Command, "text"));
        assert_eq!(c.shutdown(Duration::from_secs(20)), Some(Delivery::NoToken));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert_eq!(seen[0].path, "/v1/register");
    }

    #[test]
    fn a_401_on_export_re_registers_once_and_retries_with_the_new_token() {
        let base_cell = Arc::new(Mutex::new(String::new()));
        let cell = base_cell.clone();
        let (base, seen) = mock(move |path, n| match (path, n) {
            ("/v1/register", 0) => (201, grant(&cell.lock().unwrap(), "tok-old")),
            ("/v1/register", _) => (200, grant(&cell.lock().unwrap(), "tok-new")),
            ("/v1/traces", 1) => (401, String::new()),
            _ => (200, "{}".into()),
        });
        *base_cell.lock().unwrap() = base.clone();
        let c = client(&base, fresh_dir());
        assert_eq!(c.flush(Duration::from_secs(20)), Some(Delivery::Sent(200)));
        let seen = seen.lock().unwrap().clone();
        let trail: Vec<(&str, Option<&str>)> = seen
            .iter()
            .map(|s| (s.path.as_str(), s.auth.as_deref()))
            .collect();
        assert_eq!(
            trail,
            [
                ("/v1/register", None),
                ("/v1/traces", Some("Bearer tok-old")),
                ("/v1/register", None),
                ("/v1/traces", Some("Bearer tok-new")),
            ]
        );
    }

    #[test]
    fn a_second_401_the_same_day_does_not_rotate_again() {
        let base_cell = Arc::new(Mutex::new(String::new()));
        let cell = base_cell.clone();
        let (base, seen) = mock(move |path, n| match path {
            "/v1/register" => (201, grant(&cell.lock().unwrap(), &format!("tok-{n}"))),
            _ => (401, String::new()),
        });
        *base_cell.lock().unwrap() = base.clone();
        let dir = fresh_dir();
        let c = client(&base, dir.clone());
        assert_eq!(c.flush(Duration::from_secs(20)), Some(Delivery::Sent(401)));
        c.record(Span::new(EventType::Command, "text"));
        assert_eq!(c.flush(Duration::from_secs(20)), Some(Delivery::NoToken));
        let registers = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.path == "/v1/register")
            .count();
        assert_eq!(registers, 2);
    }

    #[test]
    fn an_unreachable_server_costs_the_budget_at_most() {
        // Bound and closed: connections are refused at once.
        let base = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", listener.local_addr().unwrap())
        };
        let c = client(&base, fresh_dir());
        let started = Instant::now();
        let _ = c.shutdown(Duration::from_millis(500));
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
