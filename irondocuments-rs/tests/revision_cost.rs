// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cost of computing a revision token over a large operation log.
//!
//! Measure the first token read, a repeat read, and the first read after an
//! edit on a 100,000-operation history. Also time encoding and hashing the
//! physical log, which includes timestamps. Run the ignored release benchmark:
//!
//! `cargo test --release --test revision_cost -- --ignored --nocapture`

use irondocuments::adf::oplog::{Change, OpLog, from_blocks};
use irondocuments::adf::sha256::sha256;
use irondocuments::command::{Revision, revision};
use irondocuments::doc::Block;
use std::hint::black_box;
use std::time::{Duration, Instant};

const OPERATIONS: usize = 100_000;

fn measure_revision(log: &OpLog) -> (Revision, Duration) {
    let start = Instant::now();
    let token = revision(log).expect("a nonempty log has a token");
    (token, start.elapsed())
}

fn report(label: &str, samples: &mut [Duration]) {
    samples.sort_unstable();
    println!(
        "{label}: median {:.6} ms (range {:.6}–{:.6} ms, {} samples)",
        samples[samples.len() / 2].as_secs_f64() * 1000.0,
        samples[0].as_secs_f64() * 1000.0,
        samples[samples.len() - 1].as_secs_f64() * 1000.0,
        samples.len()
    );
}

#[test]
#[ignore]
fn revision_token_cost_at_100k_operations() {
    let blocks: Vec<Block> = (0..OPERATIONS)
        .map(|i| Block::paragraph(format!("Paragraph number {i} with some ordinary text.")))
        .collect();
    let log = from_blocks(&blocks, 1, 1_700_000_000_000);
    assert_eq!(log.len(), OPERATIONS);

    let mut first_read = Vec::new();
    let mut repeat_read = Vec::new();
    let mut after_edit = Vec::new();
    for _ in 0..5 {
        let mut sample = log.clone();
        let (token, elapsed) = measure_revision(&sample);
        first_read.push(elapsed);

        let (repeat, elapsed) = measure_revision(&sample);
        assert_eq!(repeat, token);
        repeat_read.push(elapsed);

        let replacement = sample.push(
            1,
            1_700_000_000_001,
            Change::Replace {
                target: token.head,
                block: Block::paragraph("The last paragraph was edited."),
            },
        );
        let (edited, elapsed) = measure_revision(&sample);
        assert_eq!(edited.head, replacement);
        assert_ne!(edited.fingerprint, token.fingerprint);
        after_edit.push(elapsed);
    }
    println!("revision reads on a {OPERATIONS}-operation history");
    report("first read", &mut first_read);
    report("repeat read", &mut repeat_read);
    report("after one edit", &mut after_edit);

    let mut encode = Vec::new();
    let mut hash = Vec::new();
    let mut encoded_size = 0;
    for _ in 0..5 {
        let start = Instant::now();
        let bytes = black_box(log.encode());
        encode.push(start.elapsed());
        encoded_size = bytes.len();

        let start = Instant::now();
        black_box(sha256(&bytes));
        hash.push(start.elapsed());
    }
    println!("physical history has {encoded_size} encoded bytes");
    report("encode physical log", &mut encode);
    report("hash physical log", &mut hash);
}
