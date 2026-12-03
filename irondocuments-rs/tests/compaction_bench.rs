// SPDX-License-Identifier: AGPL-3.0-or-later
//! Compaction cost at two sizes: a 100,000-operation prose log and a 1,000,000-cell
//! workbook. Ignored by default. The prose history is built in bulk through
//! `Editor::append_replacements`; the workbook history still goes through the real
//! executor, which takes minutes in release. Run with:
//!
//! `cargo test --release --test compaction_bench -- --ignored --nocapture`
//!
//! The numbers it prints are the ones recorded in `docs/implementation/BENCHMARKS.md`.

use std::time::Instant;

use irondocuments::{
    adf::{AdfDoc, oplog::Change},
    command::{Command, EditAuthority},
    compaction::{self, Policy},
    detect::Format,
    doc::{Block, SemanticDoc},
    editing::{self, AGENT_ACTOR, Editor},
    sheet::{Cell, Sheet, Value as CellValue, Workbook},
};
use serde_json::{Value, json};

/// A benchmark size from the environment, so small sizes can be profiled.
/// Unset means the recorded size.
fn size(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn live_ids(state: &Value) -> Vec<Value> {
    state["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| pair[0].clone())
        .collect()
}

fn operations(bytes: &[u8]) -> usize {
    AdfDoc::open(bytes).unwrap().oplog().unwrap().len()
}

fn transactions(bytes: &[u8]) -> usize {
    AdfDoc::open(bytes)
        .unwrap()
        .oplog()
        .unwrap()
        .ops()
        .filter(|op| matches!(op.change, Change::Transaction { .. }))
        .count()
}

#[test]
#[ignore = "benchmark: run in release with --ignored --nocapture"]
fn prose_log_of_100k_operations() {
    // IRON_BENCH_PARAS and IRON_BENCH_TXNS override the recorded 2,000 and 1,000.
    let paragraphs = size("IRON_BENCH_PARAS", 2_000);
    let transactions_total = size("IRON_BENCH_TXNS", 1_000) as u64;
    let markdown: String = (0..paragraphs)
        .map(|i| format!("Paragraph {i} opens the section of the report.\n\n"))
        .collect();
    let mut editor = Editor::open(markdown.as_bytes(), Some("bench.md")).unwrap();
    // Replacements keep each block's id and position, so the ids are read once.
    let ids: Vec<irondocuments::id::NodeId> = live_ids(&editor.state())
        .into_iter()
        .map(|id| serde_json::from_value(id).unwrap())
        .collect();

    // 1,000 transactions of 100 replacements each: about 100,000 content operations.
    // The history goes in through `append_replacements`, which writes what the
    // executor writes (see tests/compaction_bulk.rs) without its per-command cost.
    let mut seed = 0x9e37_79b9_u64;
    let started = Instant::now();
    let batches: Vec<(u64, Vec<(irondocuments::id::NodeId, Block)>)> = (0..transactions_total)
        .map(|transaction| {
            let replacements = (0..100)
                .map(|slot| {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    let index = (seed >> 33) as usize % ids.len();
                    (
                        ids[index],
                        Block::paragraph(format!(
                            "Edit {transaction}.{slot} to paragraph {index}."
                        )),
                    )
                })
                .collect();
            (transaction * 10 + 10, replacements)
        })
        .collect();
    editor
        .append_replacements(editing::agent(), &batches)
        .unwrap();
    eprintln!(
        "[bench] built {transactions_total} transactions in {:.1} s",
        started.elapsed().as_secs_f64()
    );

    let bytes = editor.save("bench.md").unwrap();
    eprintln!(
        "[bench] prose: {} operations, {} transactions, {} bytes before compaction",
        operations(&bytes),
        transactions(&bytes),
        bytes.len()
    );

    let started = Instant::now();
    let (out, report) = compaction::compact(&bytes, Policy { keep_last: 50 }).unwrap();
    let elapsed = started.elapsed().as_secs_f64();
    eprintln!(
        "[bench] prose compaction (keep 50, build + recovery check): {:.2} s; {} -> {} bytes; {} -> {} operations; {} transactions dropped",
        elapsed,
        bytes.len(),
        out.len(),
        report.operations_before,
        report.operations_after,
        report.transactions_dropped
    );
    assert!(report.changed);
    assert!(out.len() < bytes.len());
}

#[test]
#[ignore = "benchmark: run in release with --ignored --nocapture"]
fn workbook_of_one_million_cells() {
    // 1,000 rows by 1,000 columns of numbers.
    let mut sheet = Sheet::new("Grid");
    // IRON_BENCH_SIDE overrides the recorded 1,000 x 1,000 grid.
    let side = size("IRON_BENCH_SIDE", 1_000) as u32;
    sheet.cells = (0..side)
        .flat_map(|row| {
            (0..side).map(move |column| {
                Cell::new(
                    row,
                    column,
                    CellValue::Number(f64::from(row) * 1_000.0 + f64::from(column)),
                )
            })
        })
        .collect();
    let workbook = Workbook {
        sheets: vec![sheet],
        defined_names: Vec::new(),
        import_notes: Vec::new(),
        styles: Default::default(),
    };
    let adf = irondocuments::agent_ops::write_adf_workbook(
        &workbook,
        &SemanticDoc::default(),
        "grid.xlsx",
        Format::Xlsx,
    );
    eprintln!("[bench] workbook ADF: {} bytes", adf.len());

    let started = Instant::now();
    let mut editor = Editor::open(&adf, Some("grid.adf")).unwrap();
    eprintln!(
        "[bench] open 1M-cell workbook: {:.2} s",
        started.elapsed().as_secs_f64()
    );

    // 60 single-cell transactions and 10 structural edits.
    for step in 0..70u32 {
        let state = editor.state();
        let command = if step % 7 == 6 {
            Command::StructuralEdit {
                restore_looks: Vec::new(),
                sheet: 0,
                edit: irondocuments::sheet_edit::Structure {
                    axis: irondocuments::sheet_edit::Axis::Row,
                    delete: false,
                    at: 2,
                    count: 1,
                },
                restore: Vec::new(),
                layout: None,
            }
        } else {
            Command::SetCell {
                sheet: 0,
                cell: Cell::new(step, 3, CellValue::Number(f64::from(step) * 7.0)),
            }
        };
        let value = json!({"base_revision": state["revision"], "commands": [command]});
        let request = editing::request(&value, AGENT_ACTOR, u64::from(step) * 10 + 10).unwrap();
        editor
            .execute(
                editing::agent(),
                EditAuthority {
                    actor: AGENT_ACTOR,
                    can_edit: true,
                },
                request,
            )
            .unwrap();
    }
    let bytes = editor.save("grid.adf").unwrap();
    eprintln!(
        "[bench] workbook: {} operations, {} transactions, {} bytes before compaction",
        operations(&bytes),
        transactions(&bytes),
        bytes.len()
    );

    let started = Instant::now();
    let (out, report) = compaction::compact(&bytes, Policy { keep_last: 10 }).unwrap();
    eprintln!(
        "[bench] workbook compaction (keep 10, build + recovery check): {:.2} s; {} -> {} bytes; {} transactions dropped",
        started.elapsed().as_secs_f64(),
        bytes.len(),
        out.len(),
        report.transactions_dropped
    );
    assert!(report.changed);
}
