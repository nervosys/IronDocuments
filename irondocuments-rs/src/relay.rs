// SPDX-License-Identifier: AGPL-3.0-or-later
//! Live `adf-sync/v1` WebSocket + HTTP relay server, ephemeral presence hub,
//! and remote [`CancelToken`] signaling.
//!
//! Zero external networking dependencies: implements RFC 6455 WebSocket
//! framing and HTTP/1.1 JSON endpoints directly over `std::net::TcpListener`.
//!
//! # Invariants
//! - **Ephemeral isolation:** Presence frames and cancellation signals live
//!   strictly in memory with TTL expiry and are NEVER serialized into `.adf`.
//! - **Validated delta convergence:** Every incoming `adf_sync_delta` passes
//!   through [`crate::sync::apply_delta`] and [`crate::adf::verify`] before
//!   updating room state or broadcasting to connected peers.
//! - **Token-gated LAN pairing:** When `auth_token` is configured, every HTTP
//!   and WebSocket request must supply `?token=<token>` or
//!   `Authorization: Bearer <token>`; unauthorized peers receive HTTP `401`.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::PdfError;
use crate::command::CancelToken;
use crate::sync::{self, MergeReport, SYNC_PROTOCOL_VERSION, SyncDelta, SyncFrontier};

/// Maximum incoming WebSocket frame or HTTP body accepted (16 MiB).
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Ephemeral presence status broadcast between connected clients (Desktop, Web,
/// Expo Go, and agents). Never persisted to `.adf`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresenceFrame {
    pub doc_id: String,
    pub actor_id: u64,
    pub actor_name: String,
    #[serde(default)]
    pub is_agent: bool,
    /// `idle` | `reading` | `working`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_token_id: Option<String>,
    #[serde(default = "default_ttl_ms")]
    pub ttl_ms: u64,
}

fn default_ttl_ms() -> u64 {
    15_000
}

#[derive(Debug, Clone)]
struct StoredPresence {
    frame: PresenceFrame,
    expires_at_ms: u64,
}

/// Pairing payload encoded into a LAN QR code for Expo Go / Desktop pairing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingInfo {
    pub protocol: String,
    pub schema: u32,
    pub doc_id: String,
    pub ws_url: String,
    pub http_url: String,
    pub token: String,
}

struct RoomState {
    adf_bytes: Vec<u8>,
    doc_id: String,
    presence: HashMap<u64, StoredPresence>,
    cancel_tokens: HashMap<String, CancelToken>,
    peers: HashMap<u64, Arc<Mutex<TcpStream>>>,
}

/// Shared state for one synchronized ADF document room.
#[derive(Clone)]
pub struct SyncHub {
    inner: Arc<Mutex<RoomState>>,
    next_peer: Arc<AtomicU64>,
}

impl SyncHub {
    /// Create a sync room initialized with verified native ADF bytes.
    pub fn new(adf_bytes: Vec<u8>) -> Result<Self, PdfError> {
        let frontier = sync::frontier(&adf_bytes)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(RoomState {
                adf_bytes,
                doc_id: frontier.doc_id,
                presence: HashMap::new(),
                cancel_tokens: HashMap::new(),
                peers: HashMap::new(),
            })),
            next_peer: Arc::new(AtomicU64::new(1)),
        })
    }

    pub fn doc_id(&self) -> String {
        self.inner.lock().unwrap().doc_id.clone()
    }

    /// Snapshot of the room's converged ADF archive bytes.
    pub fn adf_bytes(&self) -> Vec<u8> {
        self.inner.lock().unwrap().adf_bytes.clone()
    }

    /// Current `adf-sync/v1` frontier of the room.
    pub fn frontier(&self) -> Result<SyncFrontier, PdfError> {
        let bytes = self.adf_bytes();
        sync::frontier(&bytes)
    }

    /// Compute the delta missing from `remote`.
    pub fn diff_for(&self, remote: &SyncFrontier) -> Result<SyncDelta, PdfError> {
        let bytes = self.adf_bytes();
        sync::diff_delta(&bytes, remote)
    }

    /// Validate and merge an incoming `SyncDelta` into the room, broadcasting
    /// the delta to every other connected WebSocket peer.
    pub fn apply_delta(
        &self,
        delta: &SyncDelta,
        exclude_peer: Option<u64>,
    ) -> Result<MergeReport, PdfError> {
        let (report, targets) = {
            let mut guard = self.inner.lock().unwrap();
            let (merged, report) = sync::apply_delta(&guard.adf_bytes, delta)?;
            guard.adf_bytes = merged;
            let targets: Vec<Arc<Mutex<TcpStream>>> = guard
                .peers
                .iter()
                .filter(|&(&id, _)| Some(id) != exclude_peer)
                .map(|(_, s)| Arc::clone(s))
                .collect();
            (report, targets)
        };
        if report.ops_added > 0 && !targets.is_empty() {
            let msg = json!({
                "type": "adf_sync_delta",
                "delta": delta,
            })
            .to_string();
            broadcast_text(&targets, &msg);
        }
        Ok(report)
    }

    /// Register an active agent task's [`CancelToken`] so any connected client
    /// can cancel it remotely over WebSocket or HTTP.
    pub fn register_cancel_token(&self, token_id: impl Into<String>, token: CancelToken) {
        self.inner
            .lock()
            .unwrap()
            .cancel_tokens
            .insert(token_id.into(), token);
    }

    /// Trigger remote cancellation for `cancel_token_id` and notify all peers.
    pub fn cancel_task(&self, cancel_token_id: &str) -> bool {
        let (found, targets) = {
            let mut guard = self.inner.lock().unwrap();
            let found = if let Some(token) = guard.cancel_tokens.remove(cancel_token_id) {
                token.cancel();
                true
            } else {
                false
            };
            for entry in guard.presence.values_mut() {
                if entry.frame.cancel_token_id.as_deref() == Some(cancel_token_id) {
                    entry.frame.status = "idle".into();
                    entry.frame.task = None;
                    entry.frame.cancel_token_id = None;
                }
            }
            let targets: Vec<Arc<Mutex<TcpStream>>> = guard.peers.values().cloned().collect();
            (found, targets)
        };
        let notice = json!({
            "type": "task_cancelled",
            "cancel_token_id": cancel_token_id,
            "cancelled": found,
        })
        .to_string();
        broadcast_text(&targets, &notice);
        found
    }

    /// Update ephemeral presence for an actor and broadcast to peers.
    pub fn update_presence(&self, frame: PresenceFrame, exclude_peer: Option<u64>) {
        let now = now_ms();
        let ttl = frame.ttl_ms.clamp(1_000, 120_000);
        let targets = {
            let mut guard = self.inner.lock().unwrap();
            guard.presence.retain(|_, v| v.expires_at_ms > now);
            guard.presence.insert(
                frame.actor_id,
                StoredPresence {
                    frame: frame.clone(),
                    expires_at_ms: now.saturating_add(ttl),
                },
            );
            guard
                .peers
                .iter()
                .filter(|&(&id, _)| Some(id) != exclude_peer)
                .map(|(_, s)| Arc::clone(s))
                .collect::<Vec<_>>()
        };
        let mut value = serde_json::to_value(&frame).unwrap_or_else(|_| json!({}));
        if let Some(obj) = value.as_object_mut() {
            obj.insert("type".into(), json!("presence_frame"));
        }
        broadcast_text(&targets, &value.to_string());
    }

    /// Active, non-expired ephemeral presence frames.
    pub fn active_presence(&self) -> Vec<PresenceFrame> {
        let now = now_ms();
        let mut guard = self.inner.lock().unwrap();
        guard.presence.retain(|_, v| v.expires_at_ms > now);
        guard.presence.values().map(|p| p.frame.clone()).collect()
    }

    pub fn peer_count(&self) -> usize {
        self.inner.lock().unwrap().peers.len()
    }

    fn add_peer(&self, stream: Arc<Mutex<TcpStream>>) -> u64 {
        let id = self.next_peer.fetch_add(1, Ordering::Relaxed);
        self.inner.lock().unwrap().peers.insert(id, stream);
        id
    }

    fn remove_peer(&self, id: u64) {
        self.inner.lock().unwrap().peers.remove(&id);
    }
}

/// Running multi-client `adf-sync/v1` WebSocket + HTTP relay server.
pub struct RelayServer {
    addr: SocketAddr,
    auth_token: String,
    hub: SyncHub,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl RelayServer {
    /// Bind and launch a background relay listener on `bind_addr` (e.g. `"127.0.0.1:0"`).
    pub fn start(bind_addr: &str, hub: SyncHub, auth_token: impl Into<String>) -> io::Result<Self> {
        let listener = TcpListener::bind(bind_addr)?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let auth_token = auth_token.into();
        let stop = Arc::new(AtomicBool::new(false));

        let stop_bg = Arc::clone(&stop);
        let hub_bg = hub.clone();
        let token_bg = auth_token.clone();
        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _peer_addr)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                        let h = hub_bg.clone();
                        let tok = token_bg.clone();
                        let s = Arc::clone(&stop_bg);
                        thread::spawn(move || {
                            let _ = handle_connection(stream, h, &tok, s);
                        });
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(15));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            addr,
            auth_token,
            hub,
            stop,
            handle: Some(handle),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn hub(&self) -> &SyncHub {
        &self.hub
    }

    /// Machine-readable pairing descriptor for Expo Go / Desktop LAN pairing.
    pub fn pairing_info(&self) -> PairingInfo {
        PairingInfo {
            protocol: "adf-sync/v1".into(),
            schema: SYNC_PROTOCOL_VERSION,
            doc_id: self.hub.doc_id(),
            ws_url: format!("ws://{}/adf-sync", self.addr),
            http_url: format!("http://{}", self.addr),
            token: self.auth_token.clone(),
        }
    }

    /// Stop accepting new connections and join the accept thread cleanly.
    pub fn shutdown(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RelayServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_connection(
    mut stream: TcpStream,
    hub: SyncHub,
    expected_token: &str,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return write_http(
            &mut stream,
            "400 Bad Request",
            &json!({"error": "bad request"}),
        );
    }
    let method = parts[0];
    let raw_target = parts[1];

    let mut headers = HashMap::new();
    let mut total_hdr = request_line.len();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        total_hdr += n;
        if total_hdr > MAX_HEADER_BYTES {
            return write_http(
                &mut stream,
                "431 Request Header Fields Too Large",
                &json!({"error": "headers too large"}),
            );
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let (path, query) = raw_target.split_once('?').unwrap_or((raw_target, ""));

    // Token enforcement (except unauthenticated /health? No: enforce on all routes when token set!)
    if !expected_token.is_empty() && !is_authorized(&headers, query, expected_token) {
        return write_http(
            &mut stream,
            "401 Unauthorized",
            &json!({"error": "missing or invalid pairing token"}),
        );
    }

    let is_ws = headers
        .get("upgrade")
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));

    if is_ws {
        let Some(ws_key) = headers.get("sec-websocket-key") else {
            return write_http(
                &mut stream,
                "400 Bad Request",
                &json!({"error": "missing Sec-WebSocket-Key"}),
            );
        };
        let accept = ws_accept_key(ws_key);
        let handshake = format!(
            "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        stream.write_all(handshake.as_bytes())?;
        stream.flush()?;
        return run_websocket_session(reader, stream, hub, stop);
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if content_len > MAX_FRAME_BYTES {
        return write_http(
            &mut stream,
            "413 Payload Too Large",
            &json!({"error": "payload exceeds 16 MiB limit"}),
        );
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body)?;
    }

    match (method, path) {
        ("GET", "/health") => write_http(
            &mut stream,
            "200 OK",
            &json!({
                "ok": true,
                "protocol": "adf-sync/v1",
                "schema": SYNC_PROTOCOL_VERSION,
                "doc_id": hub.doc_id(),
                "peers": hub.peer_count(),
                "presence": hub.active_presence(),
            }),
        ),
        ("POST", "/sync/frontier") => match serde_json::from_slice::<SyncFrontier>(&body) {
            Ok(frontier) => match hub.diff_for(&frontier) {
                Ok(delta) => write_http(&mut stream, "200 OK", &json!({ "delta": delta })),
                Err(err) => write_http(
                    &mut stream,
                    "400 Bad Request",
                    &json!({ "error": err.to_string() }),
                ),
            },
            Err(err) => write_http(
                &mut stream,
                "400 Bad Request",
                &json!({ "error": err.to_string() }),
            ),
        },
        ("POST", "/sync/delta") => match serde_json::from_slice::<SyncDelta>(&body) {
            Ok(delta) => match hub.apply_delta(&delta, None) {
                Ok(report) => write_http(&mut stream, "200 OK", &json!({ "report": report })),
                Err(err) => write_http(
                    &mut stream,
                    "400 Bad Request",
                    &json!({ "error": err.to_string() }),
                ),
            },
            Err(err) => write_http(
                &mut stream,
                "400 Bad Request",
                &json!({ "error": err.to_string() }),
            ),
        },
        ("POST", "/presence/cancel") => match serde_json::from_slice::<Value>(&body) {
            Ok(val) => {
                if let Some(id) = val.get("cancel_token_id").and_then(Value::as_str) {
                    let cancelled = hub.cancel_task(id);
                    write_http(
                        &mut stream,
                        "200 OK",
                        &json!({ "cancel_token_id": id, "cancelled": cancelled }),
                    )
                } else {
                    write_http(
                        &mut stream,
                        "400 Bad Request",
                        &json!({ "error": "missing cancel_token_id" }),
                    )
                }
            }
            Err(err) => write_http(
                &mut stream,
                "400 Bad Request",
                &json!({ "error": err.to_string() }),
            ),
        },
        _ => write_http(&mut stream, "404 Not Found", &json!({"error": "not found"})),
    }
}

fn is_authorized(headers: &HashMap<String, String>, query: &str, expected: &str) -> bool {
    if let Some(auth) = headers.get("authorization")
        && let Some(bearer) = auth.strip_prefix("Bearer ")
        && constant_time_eq(bearer.trim().as_bytes(), expected.as_bytes())
    {
        return true;
    }
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "token"
            && constant_time_eq(v.as_bytes(), expected.as_bytes())
        {
            return true;
        }
    }
    false
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn write_http(stream: &mut TcpStream, status: &str, body: &Value) -> io::Result<()> {
    let payload = body.to_string();
    let resp = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {payload}",
        payload.len()
    );
    stream.write_all(resp.as_bytes())?;
    stream.flush()?;
    close_gracefully(stream);
    Ok(())
}

/// End a `Connection: close` response so the client can read all of it.
///
/// A refusal is sent before the request's body is read -- no token, or a
/// body over the limit -- and closing a socket with unread data in its
/// receive buffer resets the connection instead of closing it (Windows does
/// this every time). The reset discards whatever response the client has not
/// read yet, so it saw "connection reset" where it was owed a `401`. Closing
/// our side first and reading off what is still arriving lets the close be an
/// orderly one. The reading is bounded in time and bytes: a client that keeps
/// sending gets the reset after all.
fn close_gracefully(stream: &mut TcpStream) {
    const DRAIN_BYTES: usize = 4 * 1024 * 1024;
    const DRAIN_TIME: Duration = Duration::from_millis(500);
    if stream.shutdown(Shutdown::Write).is_err() {
        return;
    }
    let deadline = std::time::Instant::now() + DRAIN_TIME;
    let mut scratch = [0u8; 16 * 1024];
    let mut drained = 0usize;
    while drained < DRAIN_BYTES {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() || stream.set_read_timeout(Some(left)).is_err() {
            break;
        }
        match stream.read(&mut scratch) {
            Ok(0) | Err(_) => break,
            Ok(n) => drained += n,
        }
    }
}

fn run_websocket_session(
    mut reader: BufReader<TcpStream>,
    writer: TcpStream,
    hub: SyncHub,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    let shared_writer = Arc::new(Mutex::new(writer));
    let peer_id = hub.add_peer(Arc::clone(&shared_writer));

    // Send initial welcome + active presence snapshot
    let welcome = json!({
        "type": "welcome",
        "protocol": "adf-sync/v1",
        "schema": SYNC_PROTOCOL_VERSION,
        "doc_id": hub.doc_id(),
        "presence": hub.active_presence(),
    })
    .to_string();
    if let Ok(mut w) = shared_writer.lock() {
        let _ = write_ws_frame(&mut *w, 0x1, welcome.as_bytes());
    }

    while !stop.load(Ordering::Relaxed) {
        let frame = match read_ws_frame(&mut reader) {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(err)
                if err.kind() == io::ErrorKind::WouldBlock
                    || err.kind() == io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => break,
        };
        match frame.opcode {
            0x8 => {
                if let Ok(mut w) = shared_writer.lock() {
                    let _ = write_ws_frame(&mut *w, 0x8, &[]);
                }
                break;
            }
            0x9 => {
                // Ping -> Pong
                if let Ok(mut w) = shared_writer.lock() {
                    let _ = write_ws_frame(&mut *w, 0xA, &frame.payload);
                }
            }
            0x1 => {
                let Ok(text) = std::str::from_utf8(&frame.payload) else {
                    continue;
                };
                let Ok(msg) = serde_json::from_str::<Value>(text) else {
                    continue;
                };
                if let Some(reply) = handle_ws_message(&hub, peer_id, &msg)
                    && let Ok(mut w) = shared_writer.lock()
                {
                    let _ = write_ws_frame(&mut *w, 0x1, reply.as_bytes());
                }
            }
            _ => {}
        }
    }

    hub.remove_peer(peer_id);
    Ok(())
}

fn handle_ws_message(hub: &SyncHub, peer_id: u64, msg: &Value) -> Option<String> {
    let kind = msg.get("type").and_then(Value::as_str)?;
    match kind {
        "adf_sync_frontier" => {
            let frontier_val = msg.get("frontier")?;
            let response = match serde_json::from_value::<SyncFrontier>(frontier_val.clone()) {
                Ok(frontier) => match hub.diff_for(&frontier) {
                    Ok(delta) => json!({ "type": "adf_sync_delta", "delta": delta }),
                    Err(err) => json!({ "type": "error", "error": err.to_string() }),
                },
                Err(err) => json!({ "type": "error", "error": err.to_string() }),
            };
            Some(response.to_string())
        }
        "adf_sync_delta" => {
            let delta_val = msg.get("delta")?;
            let response = match serde_json::from_value::<SyncDelta>(delta_val.clone()) {
                Ok(delta) => match hub.apply_delta(&delta, Some(peer_id)) {
                    Ok(report) => json!({ "type": "adf_sync_ack", "report": report }),
                    Err(err) => json!({ "type": "error", "error": err.to_string() }),
                },
                Err(err) => json!({ "type": "error", "error": err.to_string() }),
            };
            Some(response.to_string())
        }
        "presence_frame" => {
            if let Ok(frame) = serde_json::from_value::<PresenceFrame>(msg.clone()) {
                hub.update_presence(frame, Some(peer_id));
            }
            None
        }
        "cancel_agent_task" => {
            if let Some(token_id) = msg.get("cancel_token_id").and_then(Value::as_str) {
                hub.cancel_task(token_id);
            }
            None
        }
        _ => Some(
            json!({ "type": "error", "error": format!("unknown message type '{kind}'") })
                .to_string(),
        ),
    }
}

fn broadcast_text(targets: &[Arc<Mutex<TcpStream>>], text: &str) {
    for target in targets {
        if let Ok(mut w) = target.lock() {
            let _ = write_ws_frame(&mut *w, 0x1, text.as_bytes());
        }
    }
}

pub struct WsFrame {
    pub opcode: u8,
    pub payload: Vec<u8>,
}

/// Read one RFC 6455 WebSocket frame from a stream.
pub fn read_ws_frame<R: Read>(reader: &mut R) -> io::Result<Option<WsFrame>> {
    let mut head = [0u8; 2];
    match reader.read_exact(&mut head) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }
    let opcode = head[0] & 0x0F;
    let masked = (head[1] & 0x80) != 0;
    let mut len = (head[1] & 0x7F) as u64;
    if len == 126 {
        let mut ext = [0u8; 2];
        reader.read_exact(&mut ext)?;
        len = u16::from_be_bytes(ext) as u64;
    } else if len == 127 {
        let mut ext = [0u8; 8];
        reader.read_exact(&mut ext)?;
        len = u64::from_be_bytes(ext);
    }
    if len as usize > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "websocket frame exceeds 16 MiB",
        ));
    }
    let mut mask = [0u8; 4];
    if masked {
        reader.read_exact(&mut mask)?;
    }
    let mut payload = vec![0u8; len as usize];
    reader.read_exact(&mut payload)?;
    if masked {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[i & 3];
        }
    }
    Ok(Some(WsFrame { opcode, payload }))
}

/// Write one unmasked server RFC 6455 WebSocket frame.
pub fn write_ws_frame<W: Write>(writer: &mut W, opcode: u8, payload: &[u8]) -> io::Result<()> {
    let mut header = Vec::with_capacity(10);
    header.push(0x80 | (opcode & 0x0F));
    let len = payload.len();
    if len < 126 {
        header.push(len as u8);
    } else if len <= u16::MAX as usize {
        header.push(126);
        header.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        header.push(127);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }
    writer.write_all(&header)?;
    writer.write_all(payload)?;
    writer.flush()
}

/// Write one masked client RFC 6455 WebSocket text frame (useful for clients and tests).
pub fn write_ws_client_text<W: Write>(writer: &mut W, text: &str) -> io::Result<()> {
    let payload = text.as_bytes();
    let mask = [0x37u8, 0xFA, 0x21, 0x3D];
    let mut header = Vec::with_capacity(14);
    header.push(0x81);
    let len = payload.len();
    if len < 126 {
        header.push(0x80 | (len as u8));
    } else if len <= u16::MAX as usize {
        header.push(0x80 | 126);
        header.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        header.push(0x80 | 127);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }
    header.extend_from_slice(&mask);
    writer.write_all(&header)?;
    let mut masked = payload.to_vec();
    for (i, b) in masked.iter_mut().enumerate() {
        *b ^= mask[i & 3];
    }
    writer.write_all(&masked)?;
    writer.flush()
}

/// Read one WebSocket text frame as UTF-8 string (helper for clients and tests).
pub fn read_ws_text<R: Read>(reader: &mut R) -> io::Result<Option<String>> {
    let Some(frame) = read_ws_frame(reader)? else {
        return Ok(None);
    };
    if frame.opcode == 0x8 {
        return Ok(None);
    }
    String::from_utf8(frame.payload)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Compute RFC 6455 `Sec-WebSocket-Accept = Base64(SHA-1(key + WS_GUID))`.
pub fn ws_accept_key(client_key: &str) -> String {
    let mut combined = String::with_capacity(client_key.len() + WS_GUID.len());
    combined.push_str(client_key.trim());
    combined.push_str(WS_GUID);
    base64_encode(&sha1(combined.as_bytes()))
}

/// Pure-Rust FIPS 180-4 SHA-1 used solely for the RFC 6455 WebSocket handshake.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6455_websocket_accept_vector_matches_spec() {
        // RFC 6455 §1.3 official test vector
        assert_eq!(
            ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }
}
