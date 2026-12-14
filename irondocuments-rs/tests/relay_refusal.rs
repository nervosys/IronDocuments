// SPDX-License-Identifier: AGPL-3.0-or-later
//! A refused request must still deliver its refusal.
//!
//! The relay answers a request it refuses (no pairing token, an oversized
//! body) before reading that request's body. Closing a socket with unread
//! data in its receive buffer makes Windows reset the connection instead of
//! closing it, and a reset discards the response the client has not read yet:
//! the client saw "connection reset" rather than the `401` it was owed.

use irondocuments::editing::Editor;
use irondocuments::relay::{RelayServer, SyncHub};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

fn relay() -> RelayServer {
    let doc = Editor::open(b"# Relay\n\nBody.\n", Some("relay.md"))
        .unwrap()
        .save("relay.adf")
        .unwrap();
    RelayServer::start("127.0.0.1:0", SyncHub::new(doc).unwrap(), "pairing-token").unwrap()
}

/// Send `head` and `body` as one request and return the whole response.
fn exchange(server: &RelayServer, head: &str, body: &[u8]) -> String {
    let mut stream = TcpStream::connect(server.addr()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut request = head.as_bytes().to_vec();
    request.extend_from_slice(body);
    // The server may answer and stop reading partway through; what matters
    // is what the client can read back, so a failed write is not the test.
    let _ = stream.write_all(&request);
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .expect("the refusal arrives intact, not as a reset");
    String::from_utf8_lossy(&response).into_owned()
}

#[test]
fn an_unauthorized_request_with_a_body_still_reads_its_401() {
    let server = relay();
    let body = vec![b'{'; 64 * 1024];
    for _ in 0..20 {
        let head = format!(
            "POST /sync/delta HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        let response = exchange(&server, &head, &body);
        assert!(response.starts_with("HTTP/1.1 401"), "{response}");
    }
}

#[test]
fn an_oversized_body_still_reads_its_413() {
    let server = relay();
    // Declares more than the relay accepts and sends some of it: the
    // relay refuses on the header alone and never reads what was sent.
    let head = "POST /sync/delta?token=pairing-token HTTP/1.1\r\nHost: localhost\r\n\
                Content-Length: 99999999\r\n\r\n";
    let response = exchange(&server, head, &vec![b'x'; 64 * 1024]);
    assert!(response.starts_with("HTTP/1.1 413"), "{response}");
}

#[test]
fn an_unauthorized_get_reads_its_401() {
    let server = relay();
    for _ in 0..50 {
        let response = exchange(
            &server,
            "GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n",
            b"",
        );
        assert!(response.starts_with("HTTP/1.1 401"), "{response}");
    }
}
