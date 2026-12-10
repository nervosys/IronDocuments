// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cost of a native save: serialize, stage, verify, replace. Ignored by default.
//!
//! Run with:
//!   cargo test --release --test persistence_bench -- --ignored --nocapture
//!
//! Each workload is opened once, saved and written three times, and every step
//! prints its median in milliseconds. The target lives in a scratch directory
//! under the system temp dir and is removed afterwards.

use std::path::PathBuf;
use std::time::Instant;

use irondocuments::adf::AdfWriter;
use irondocuments::command::EditAuthority;
use irondocuments::doc::{Block, SemanticDoc};
use irondocuments::editing::{self, Editor};
use irondocuments::file_io::{verify_adf, write_atomic, write_atomic_checked};
use irondocuments::sheet::{Cell, Sheet, Value, Workbook};
use serde_json::json;

const RUNS: usize = 3;

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    values[values.len() / 2]
}

fn timed<T>(f: impl FnOnce() -> T) -> (T, f64) {
    let start = Instant::now();
    let value = f();
    (value, start.elapsed().as_secs_f64() * 1000.0)
}

fn report(label: &str, step: &str, samples: Vec<f64>) {
    println!(
        "{label} | {step}: {:.1} ms (median of {RUNS})",
        median(samples)
    );
}

/// Pseudo-random prose, so compression behaves like real text rather than a
/// single repeated sentence.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn word(&mut self) -> String {
        let syllables = [
            "ka", "ri", "tu", "mo", "se", "vel", "dan", "pro", "qui", "zan",
        ];
        let mut word = String::new();
        for _ in 0..(2 + self.next() % 3) {
            word.push_str(syllables[(self.next() % syllables.len() as u64) as usize]);
        }
        word
    }
}

/// Markdown of about `pages` pages: four paragraphs of 120 words per page, which
/// is roughly 3,400 characters a page.
fn pages_markdown(pages: usize) -> Vec<u8> {
    let mut rng = Lcg(0x5EED);
    let mut text = String::from("# Quarterly report\n\n");
    for _ in 0..pages * 4 {
        let words: Vec<String> = (0..120).map(|_| rng.word()).collect();
        text.push_str(&words.join(" "));
        text.push_str(".\n\n");
    }
    text.into_bytes()
}

fn workbook(cells: u64) -> Workbook {
    const COLS: u32 = 10;
    let rows = (cells / COLS as u64) as u32;
    let mut sheet = Sheet::new("Bench");
    for r in 0..rows {
        for c in 0..COLS {
            let v = ((r as u64 * 31 + c as u64 * 7) % 1000) as f64 + 0.5;
            sheet.set(Cell::new(r, c, Value::Number(v)));
        }
        if r % 10 == 0 {
            sheet.set(Cell::computed(
                r,
                COLS,
                format!("SUM(A{0}:J{0})", r + 1),
                Value::Number(0.0),
            ));
        }
    }
    Workbook {
        styles: Default::default(),
        sheets: vec![sheet],
        defined_names: Vec::new(),
        import_notes: Vec::new(),
        date_1904: false,
    }
}

fn scratch_target(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("irondoc-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

/// Open, edit once, then time save, plain atomic write, verified atomic write,
/// and the read-back verification alone.
fn measure(label: &str, base: Vec<u8>, name: &str, edit: serde_json::Value) {
    println!(
        "== {label}: {:.2} MB as stored",
        base.len() as f64 / 1_000_000.0
    );
    let (mut editor, open_ms) = timed(|| Editor::open(&base, Some(name)).unwrap());
    report(
        label,
        "open (verifies every chunk and the footer)",
        vec![open_ms],
    );

    let revision = editor.state()["revision"].clone();
    let request = editing::request(
        &json!({"base_revision": revision, "commands": edit}),
        editing::AGENT_ACTOR,
        1,
    )
    .unwrap();
    let authority = EditAuthority {
        actor: editing::AGENT_ACTOR,
        can_edit: true,
    };
    editor
        .execute(editing::agent(), authority, request)
        .unwrap();

    let mut saves = Vec::new();
    let mut bytes = Vec::new();
    for _ in 0..RUNS {
        let (saved, ms) = timed(|| editor.save(name).unwrap());
        saves.push(ms);
        bytes = saved;
    }
    report(label, "save (serialize, log, layout)", saves);
    println!(
        "{label} | saved size: {:.2} MB",
        bytes.len() as f64 / 1_000_000.0
    );

    let target = scratch_target(name);
    let mut plain = Vec::new();
    let mut checked = Vec::new();
    let mut verify = Vec::new();
    for _ in 0..RUNS {
        let (result, ms) = timed(|| write_atomic(&target, &bytes));
        result.unwrap();
        plain.push(ms);
        let (result, ms) = timed(|| write_atomic_checked(&target, &bytes, &verify_adf));
        result.unwrap();
        checked.push(ms);
        let (result, ms) = timed(|| verify_adf(&bytes));
        result.unwrap();
        verify.push(ms);
    }
    report(label, "atomic write, no read-back", plain);
    report(label, "atomic write, read-back verified", checked);
    report(label, "verification alone", verify);
    let _ = std::fs::remove_dir_all(target.parent().unwrap());
}

#[test]
#[ignore]
fn native_save_costs() {
    // A 100-page prose document: Editor::open + one paragraph edit.
    let pages = pages_markdown(100);
    let base_doc = Editor::open(&pages, Some("report.md"))
        .unwrap()
        .save("report.md")
        .unwrap();
    measure(
        "100-page document",
        base_doc,
        "report.adf",
        json!([{"command": "insert_block", "after": null,
                "block": Block::paragraph("Edited on the last page.")}]),
    );

    // A document of about 10 MB as stored. The stored file is roughly twice the
    // prose, because it also carries the index and the imported snapshot. An
    // atomic full rewrite is what every save costs, so this is the figure a
    // shell's autosave would pay.
    let big = pages_markdown(1550);
    let big_doc = Editor::open(&big, Some("big.md"))
        .unwrap()
        .save("big.md")
        .unwrap();
    measure(
        "~10 MB document",
        big_doc,
        "big.adf",
        json!([{"command": "insert_block", "after": null,
                "block": Block::paragraph("Autosaved edit.")}]),
    );

    // A 1M-cell workbook: the same shape as the sheet benchmark.
    let cells = std::env::var("IRON_BENCH_CELLS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1_000_000u64);
    let book = workbook(cells);
    let metadata = SemanticDoc::default();
    let base_book = AdfWriter::new().write_workbook(&book, &metadata, "xlsx");
    measure(
        &format!("{cells}-cell workbook"),
        base_book,
        "book.adf",
        json!([{"command": "set_cell", "sheet": 0,
                "cell": Cell::new(0, 0, Value::Number(42.0))}]),
    );
}
