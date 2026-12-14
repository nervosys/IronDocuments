// SPDX-License-Identifier: AGPL-3.0-or-later
//! The one HTTP request telemetry makes: a JSON POST with a short timeout.

use std::io::Read;
use std::time::Duration;

/// What a POST came back with.
pub enum Reply {
    Http {
        status: u16,
        body: String,
    },
    /// No status at all: DNS, refused, TLS, timeout.
    Unreachable,
}

// A registration answer carries a bearer token: never log its body.
impl std::fmt::Debug for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Reply::Http { status, body } => f
                .debug_struct("Http")
                .field("status", status)
                .field("body_len", &body.len())
                .finish(),
            Reply::Unreachable => f.write_str("Unreachable"),
        }
    }
}

impl Reply {
    pub fn status(&self) -> Option<u16> {
        match self {
            Reply::Http { status, .. } => Some(*status),
            Reply::Unreachable => None,
        }
    }
}

pub trait Transport: Send + Sync {
    /// POST `body` as `application/json`, with `Authorization: Bearer` when a
    /// token is given. Must not follow redirects and must bound its own time.
    fn post_json(&self, url: &str, bearer: Option<&str>, body: &str) -> Reply;
}

/// The largest answer read. A registration answer is about 200 bytes.
const MAX_REPLY_BYTES: u64 = 16 * 1024;

/// `ureq` with rustls: blocking, no async runtime, no redirects.
pub struct Http {
    agent: ureq::Agent,
}

impl Http {
    pub fn new(connect: Duration, total: Duration) -> Http {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(connect)
            .timeout(total)
            .redirects(0)
            .user_agent(concat!("irondocuments/", env!("CARGO_PKG_VERSION")))
            .build();
        Http { agent }
    }
}

impl Transport for Http {
    fn post_json(&self, url: &str, bearer: Option<&str>, body: &str) -> Reply {
        let mut request = self.agent.post(url).set("Content-Type", "application/json");
        if let Some(token) = bearer {
            request = request.set("Authorization", &format!("Bearer {token}"));
        }
        let response = match request.send_string(body) {
            Ok(response) => response,
            Err(ureq::Error::Status(_, response)) => response,
            Err(ureq::Error::Transport(_)) => return Reply::Unreachable,
        };
        let status = response.status();
        let mut text = String::new();
        // A body that cannot be read leaves the status, which is what matters.
        let _ = response
            .into_reader()
            .take(MAX_REPLY_BYTES)
            .read_to_string(&mut text);
        Reply::Http { status, body: text }
    }
}
