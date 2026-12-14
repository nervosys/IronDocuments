// SPDX-License-Identifier: AGPL-3.0-or-later
//! Random ids without a `rand` dependency.
//!
//! The standard library seeds each `RandomState` from the operating system's
//! random source; hashing a fresh one with a counter, the process id and the
//! time, then through SHA-256, gives ids that are unpredictable enough for an
//! install id, a session id and span ids. None of them is a secret.

use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

fn material() -> Vec<u8> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut out = Vec::with_capacity(48);
    for _ in 0..2 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        out.extend_from_slice(&h.finish().to_le_bytes());
    }
    out.extend_from_slice(&std::process::id().to_le_bytes());
    if let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        out.extend_from_slice(&now.as_nanos().to_le_bytes());
    }
    out
}

pub fn bytes16() -> [u8; 16] {
    let digest = crate::adf::sha256::sha256(&material());
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

pub fn bytes8() -> [u8; 8] {
    let digest = crate::adf::sha256::sha256(&material());
    let mut out = [0u8; 8];
    out.copy_from_slice(&digest[..8]);
    out
}

pub fn u64() -> u64 {
    u64::from_le_bytes(bytes8())
}

/// A random UUID, version 4, hyphenated and lowercase.
pub fn uuid_v4() -> String {
    let mut b = bytes16();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = super::otlp::hex(&b);
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_uuid_is_version_4_hyphenated_lowercase_and_fresh() {
        let a = uuid_v4();
        let b = uuid_v4();
        assert_ne!(a, b);
        assert_eq!(a.len(), 36);
        let parts: Vec<&str> = a.split('-').collect();
        assert_eq!(
            parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
            [8, 4, 4, 4, 12]
        );
        assert!(parts[2].starts_with('4'));
        assert!(matches!(parts[3].as_bytes()[0], b'8' | b'9' | b'a' | b'b'));
        assert!(
            a.bytes()
                .all(|c| c == b'-' || c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        );
    }
}
