// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cost of computing a revision token over a large operation log.
//!
//! Every edit computes the token of the base it is checked against and of the
//! state it produces, so the cost grows with the whole history. This measures
//! that cost at 100,000 operations. It is ignored by default because it is a
//! measurement, not a gate:
//!
//! `cargo test --test revision_cost -- --ignored --nocapture`

use irondocuments::adf::oplog::from_blocks;
use irondocuments::command::revision;
use irondocuments::doc::Block;
use std::time::Instant;

const OPERATIONS: usize = 100_000;

#[test]
#[ignore]
fn revision_token_cost_at_100k_operations() {
    let blocks: Vec<Block> = (0..OPERATIONS)
        .map(|i| Block::paragraph(format!("Paragraph number {i} with some ordinary text.")))
        .collect();
    let log = from_blocks(&blocks, 1, 1_700_000_000_000);
    assert_eq!(log.len(), OPERATIONS);

    let mut samples = Vec::new();
    let mut token = None;
    for _ in 0..5 {
        let start = Instant::now();
        token = revision(&log);
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let token = token.expect("a nonempty log has a token");
    println!(
        "revision token over {OPERATIONS} operations: median {:.1} ms, min {:.1} ms, max {:.1} ms (head {:?})",
        samples[samples.len() / 2],
        samples[0],
        samples[samples.len() - 1],
        token.head
    );
}
