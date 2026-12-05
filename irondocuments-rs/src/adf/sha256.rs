// SPDX-License-Identifier: AGPL-3.0-or-later
//! SHA-256 (FIPS 180-4).
//!
//! Provenance answers "is this quotation really what the document said". That
//! is a claim about an adversary, not about disk corruption, so it needs a hash
//! with collision and preimage resistance. The format previously used FNV-1a,
//! which offers neither: FNV is a hash-table function, and 64 bits falls to a
//! generic birthday search regardless of the mixing.
//!
//! Native builds use RustCrypto SHA-256, also used by the vendored ontology
//! crate. WebAssembly builds use the portable routine below. The tests
//! cover the published vectors and compare the two backends across block
//! and padding boundaries.
//!
//! It hashes public content: no key, no nonce, no secret-dependent branch, so
//! constant-time behaviour is not a requirement here. Do not reuse this for
//! HMAC or password hashing without revisiting that.

/// The digest of `bytes`, as 32 bytes.
#[cfg(not(target_arch = "wasm32"))]
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};

    Sha256::digest(bytes).into()
}

/// The digest of `bytes`, as 32 bytes.
#[cfg(target_arch = "wasm32")]
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    portable_sha256(bytes)
}

/// Round constants: first 32 bits of the fractional parts of the cube roots of
/// the first 64 primes.
#[cfg(any(target_arch = "wasm32", test))]
const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Initial state: first 32 bits of the fractional parts of the square roots of
/// the first 8 primes.
#[cfg(any(target_arch = "wasm32", test))]
const H0: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

#[cfg(any(target_arch = "wasm32", test))]
fn portable_sha256(bytes: &[u8]) -> [u8; 32] {
    let mut h = H0;

    // Whole 64-byte blocks straight from the input.
    let blocks = bytes.len() / 64;
    for i in 0..blocks {
        compress(&mut h, &bytes[i * 64..(i + 1) * 64]);
    }

    // The tail, padded: 0x80, then zeros, then the bit length big-endian. That
    // needs 9 bytes, so a tail of 56 or more spills into a second block.
    let rest = &bytes[blocks * 64..];
    let mut tail = [0u8; 128];
    tail[..rest.len()].copy_from_slice(rest);
    tail[rest.len()] = 0x80;
    let tail_blocks = if rest.len() >= 56 { 2 } else { 1 };
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    let end = tail_blocks * 64;
    tail[end - 8..end].copy_from_slice(&bit_len.to_be_bytes());
    for i in 0..tail_blocks {
        compress(&mut h, &tail[i * 64..(i + 1) * 64]);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// The first 16 bytes of the digest, for fixed-width identity fields.
pub fn sha256_16(bytes: &[u8]) -> [u8; 16] {
    let full = sha256(bytes);
    let mut out = [0u8; 16];
    out.copy_from_slice(&full[..16]);
    out
}

/// The first 8 bytes of the digest as a `u64`, for the format's fixed-width
/// integrity fields. Truncation weakens collision resistance to 64 bits, so
/// these remain corruption checks; the authenticity anchor is the full digest
/// stored in the provenance table.
pub fn sha256_u64(bytes: &[u8]) -> u64 {
    let full = sha256(bytes);
    let mut eight = [0u8; 8];
    eight.copy_from_slice(&full[..8]);
    u64::from_be_bytes(eight)
}

#[cfg(any(target_arch = "wasm32", test))]
fn compress(h: &mut [u32; 8], block: &[u8]) {
    debug_assert_eq!(block.len(), 64);
    let mut w = [0u32; 64];
    for i in 0..16 {
        w[i] = u32::from_be_bytes([
            block[i * 4],
            block[i * 4 + 1],
            block[i * 4 + 2],
            block[i * 4 + 3],
        ]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let t1 = hh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);

        hh = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }

    h[0] = h[0].wrapping_add(a);
    h[1] = h[1].wrapping_add(b);
    h[2] = h[2].wrapping_add(c);
    h[3] = h[3].wrapping_add(d);
    h[4] = h[4].wrapping_add(e);
    h[5] = h[5].wrapping_add(f);
    h[6] = h[6].wrapping_add(g);
    h[7] = h[7].wrapping_add(hh);
}

/// Lowercase hex, for error messages and JSON.
pub fn hex(digest: &[u8]) -> String {
    let mut s = String::with_capacity(digest.len() * 2);
    for byte in digest {
        s.push(char::from_digit((byte >> 4) as u32, 16).unwrap_or('0'));
        s.push(char::from_digit((byte & 0x0f) as u32, 16).unwrap_or('0'));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_and_portable_digests_agree_at_block_boundaries() {
        let bytes: Vec<u8> = (0..8194).map(|i| (i as u8).wrapping_mul(31)).collect();
        for len in (0..=130).chain([1024, 8193]) {
            let input = &bytes[1..1 + len];
            assert_eq!(sha256(input), portable_sha256(input), "length {len}");
        }
    }

    /// FIPS 180-4 B.1: one-block message.
    #[test]
    fn fips_one_block() {
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    /// FIPS 180-4 B.2: two-block message, 56 bytes — exactly the length that
    /// forces padding into a second block.
    #[test]
    fn fips_two_block() {
        let msg = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        assert_eq!(msg.len(), 56);
        assert_eq!(
            hex(&sha256(msg)),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    /// The empty string, which exercises padding with no message at all.
    #[test]
    fn empty_input() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    /// A million 'a's — the long-message vector, which catches a wrong bit
    /// length or a broken multi-block loop.
    #[test]
    fn fips_million_a() {
        let msg = vec![b'a'; 1_000_000];
        assert_eq!(
            hex(&sha256(&msg)),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    /// Exactly one block. Padding must still add a whole second block.
    #[test]
    fn exactly_one_block() {
        let msg = vec![b'x'; 64];
        // Cross-checked against OpenSSL, not derived from this implementation.
        assert_eq!(
            hex(&sha256(&msg)),
            "7ce100971f64e7001e8fe5a51973ecdfe1ced42befe7ee8d5fd6219506b5393c"
        );
    }

    /// Every length across the 55/56/63/64/65 padding boundaries must at least
    /// produce a distinct, stable digest of the right size. Boundary-off-by-one
    /// is the classic SHA bug.
    #[test]
    fn padding_boundaries_are_distinct() {
        let mut seen = std::collections::HashSet::new();
        for len in 50..=70 {
            let digest = sha256(&vec![b'a'; len]);
            assert_eq!(digest.len(), 32);
            assert!(seen.insert(digest), "duplicate digest at length {len}");
        }
    }

    /// Truncations must agree with the full digest rather than be computed
    /// some other way.
    #[test]
    fn truncations_match_the_full_digest() {
        let msg = b"provenance";
        let full = sha256(msg);
        assert_eq!(sha256_16(msg), full[..16]);
        assert_eq!(sha256_u64(msg).to_be_bytes(), full[..8]);
    }

    /// A one-bit change must not leave the digest recognisably similar.
    #[test]
    fn avalanche() {
        let a = sha256(b"Revenue grew 12%");
        let b = sha256(b"Revenue grew 13%");
        assert_ne!(a, b);
        let differing = a.iter().zip(b.iter()).filter(|(x, y)| x != y).count();
        assert!(differing > 20, "only {differing} of 32 bytes differ");
    }
}
