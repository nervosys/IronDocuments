// SPDX-License-Identifier: AGPL-3.0-or-later
//! Scaling benchmark for the sheet model. Ignored by default.
//!
//! Run with:
//!   cargo test --release --test sheet_bench -- --ignored --nocapture --test-threads=1
//!
//! Size comes from `IRON_BENCH_CELLS` (default 100000). The sheet has 10 numeric
//! columns, N/10 rows, and a formula in column K on every tenth row (N/100
//! formulas). Each step prints one `name: ms` line.

use irondocuments::calc::{CalcGraph, recalculate, recalculate_incremental};
use irondocuments::sheet::{Cell, Sheet, Value, Workbook};
use irondocuments::writer::xlsx;
use std::mem::size_of;
use std::time::Instant;

const COLS: u32 = 10;

/// A small deterministic LCG so runs are comparable without a rand dependency.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn step(name: &str, start: Instant) {
    println!("{name}: {:.1} ms", start.elapsed().as_secs_f64() * 1000.0);
}

fn benchmark_cells() -> u64 {
    std::env::var("IRON_BENCH_CELLS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(100_000)
}

fn build_sheet(rows: u32) -> Sheet {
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
    sheet
}

#[test]
#[ignore]
fn sheet_scaling() {
    let n = benchmark_cells();
    let rows = (n / COLS as u64) as u32;
    println!(
        "== N={n} rows={rows} cols={COLS} size_of::<Cell>()={} bytes",
        size_of::<Cell>()
    );

    // (1) Sequential build through Sheet::set.
    let start = Instant::now();
    let mut sheet = build_sheet(rows);
    step("(1) build", start);
    let formulas = rows.div_ceil(10);
    println!("    cells={} formulas={formulas}", sheet.cells.len());

    // (2) 10000 random-position upserts: existing grid cells, new cells in the
    // middle of the sheet (column L, random row), and new cells past the grid.
    let mut rng = Lcg(0x5EED);
    let start = Instant::now();
    for i in 0..10_000u64 {
        let (r, c) = if i % 2 == 0 {
            (rng.below(rows as u64) as u32, rng.below(COLS as u64) as u32)
        } else if i % 4 == 1 {
            (rng.below(rows as u64) as u32, COLS + 1)
        } else {
            (rows + rng.below(1000) as u32, rng.below(COLS as u64) as u32)
        };
        sheet.set(Cell::new(r, c, Value::Number(i as f64)));
    }
    step("(2) random upserts x10000", start);

    // (3) 100000 random lookups through Sheet::cell.
    let start = Instant::now();
    let mut hits = 0u64;
    for _ in 0..100_000u64 {
        let r = rng.below(rows as u64) as u32;
        let c = rng.below(COLS as u64) as u32;
        if std::hint::black_box(sheet.cell(r, c)).is_some() {
            hits += 1;
        }
    }
    step("(3) lookups x100000", start);
    println!("    hits={hits}");

    let mut wb = Workbook {
        styles: Default::default(),
        sheets: vec![sheet],
        defined_names: Vec::new(),
        import_notes: Vec::new(),
        date_1904: false,
    };

    // (4) Recalculation of every formula (cold full pass).
    let start = Instant::now();
    let report = recalculate(&mut wb);
    step("(4) recalculate", start);
    println!(
        "    evaluated={} disagreements={} unparsed={} cycles={} unsupported={}",
        report.evaluated,
        report.disagreements.len(),
        report.unparsed.len(),
        report.cycles.len(),
        report.unsupported.len()
    );

    // (4b) Persistent dependency graph: build once, then 100 single-cell edits
    // each followed by incremental recalculation.
    let start = Instant::now();
    let mut graph = CalcGraph::new();
    let warm = recalculate_incremental(&mut wb, &mut graph);
    step("(4b) calc graph build + initial eval", start);
    println!(
        "    indexed_formulas={} evaluated={}",
        graph.formula_count(),
        warm.evaluated
    );

    let start = Instant::now();
    let mut inc_evaluated = 0usize;
    for step_i in 0..100u32 {
        let r = (step_i * 10) % rows;
        wb.sheets[0].set(Cell::new(r, 0, Value::Number(f64::from(step_i) + 1.25)));
        graph.mark_cell_changed(&wb, (0, r, 0));
        inc_evaluated += recalculate_incremental(&mut wb, &mut graph).evaluated;
    }
    step("(4c) incremental recalc x100 single-cell edits", start);
    println!(
        "    total_evaluated={inc_evaluated} (avg {:.1}/edit)",
        inc_evaluated as f64 / 100.0
    );

    // (5) Worst-case shift: insert one row at the top.
    let start = Instant::now();
    wb.insert_rows(0, 0, 1).expect("insert_rows");
    step("(5) insert_rows top", start);

    // (6) Worst-case shift: delete one row at the top.
    let start = Instant::now();
    wb.delete_rows(0, 0, 1).expect("delete_rows");
    step("(6) delete_rows top", start);

    // (7) XLSX export.
    let start = Instant::now();
    let bytes = xlsx(&wb).expect("xlsx");
    step("(7) xlsx export", start);
    println!("    xlsx_bytes={}", bytes.len());

    // (8) Approximate heap: cell slots plus owned string capacities.
    let sheet = &wb.sheets[0];
    let mut strings = 0usize;
    for cell in &sheet.cells {
        strings += cell.formula.as_ref().map_or(0, |s| s.capacity());
        strings += cell.number_format.as_ref().map_or(0, |s| s.capacity());
        strings += cell.href.as_ref().map_or(0, |s| s.capacity());
        if let Value::Text(s) = &cell.value {
            strings += s.capacity();
        }
    }
    let slots = sheet.cells.len() * size_of::<Cell>();
    println!(
        "(8) heap: {} bytes (slots {} + strings {}), size_of::<Cell>()={}",
        slots + strings,
        slots,
        strings,
        size_of::<Cell>()
    );
}

/// Replay cost after scattered edits: 10000 SetCell commands in batches of 1000,
/// then save (a) and reopen plus materialise the workbook (b).
#[test]
#[ignore]
fn replay_of_scattered_edits() {
    use irondocuments::command::{Command, EditAuthority, Transaction};
    use irondocuments::document::Document;
    use irondocuments::editing::{self, Editor};

    let n = benchmark_cells();
    let rows = (n / COLS as u64) as u32;
    println!("== N={n} rows={rows} cols={COLS} (replay of scattered edits)");

    let wb = Workbook {
        sheets: vec![build_sheet(rows)],
        ..Workbook::default()
    };
    let bytes = xlsx(&wb).expect("xlsx");
    let mut editor = Editor::open(&bytes, Some("b.xlsx")).expect("open");

    // 10000 scattered SetCell edits, 1000 per transaction.
    let authority = || EditAuthority {
        actor: editing::AGENT_ACTOR,
        can_edit: true,
    };
    let mut rng = Lcg(0x5EED);
    let start = Instant::now();
    for batch in 0..10u64 {
        let mut commands = Vec::with_capacity(1000);
        for k in 0..1000u64 {
            let i = batch * 1000 + k;
            let (r, c) = if i % 2 == 0 {
                (rng.below(rows as u64) as u32, rng.below(COLS as u64) as u32)
            } else if i % 4 == 1 {
                (rng.below(rows as u64) as u32, COLS + 1)
            } else {
                (rows + rng.below(1000) as u32, rng.below(COLS as u64) as u32)
            };
            commands.push(Command::SetCell {
                sheet: 0,
                cell: Cell::new(r, c, Value::Number(i as f64)),
            });
        }
        let revision = serde_json::from_value(editor.state()["revision"].clone()).unwrap();
        editor
            .execute(
                editing::agent(),
                authority(),
                Transaction {
                    idempotency_key: None,
                    actor: editing::AGENT_ACTOR,
                    base_revision: revision,
                    coalesce: None,
                    rationale: None,
                    timestamp: batch + 1,
                    commands,
                },
            )
            .expect("the batch is accepted");
    }
    step("(edits) 10000 SetCell in 10 batches", start);

    // (a) Save the log as a native ADF file.
    let start = Instant::now();
    let saved = editor.save("b.xlsx").expect("save");
    step("(a) save", start);
    println!("    saved_bytes={}", saved.len());

    // (b) Open the saved bytes and materialise the workbook.
    let start = Instant::now();
    let document = Document::open_with_hint(&saved, Some("b.adf")).expect("open saved");
    let book = irondocuments::agent_ops::workbook_of(document.data(), &document).expect("workbook");
    step("(b) reopen + workbook_of", start);
    println!("    cells={}", book.sheets[0].cells.len());
}

/// One trusted agent edit through the transaction executor, with the revision
/// from the previous receipt. Workbook import and persistence are timed separately.
#[test]
#[ignore]
fn single_cell_transaction() {
    use irondocuments::editing::Editor;

    let rows = (benchmark_cells() / COLS as u64) as u32;
    assert!(rows > 0, "the benchmark needs at least one populated row");
    let sheet = build_sheet(rows);
    let cell_count = sheet.cells.len();
    let workbook = Workbook {
        sheets: vec![sheet],
        ..Workbook::default()
    };
    let bytes = xlsx(&workbook).expect("xlsx");
    let mut editor = Editor::open(&bytes, Some("single-cell.xlsx")).expect("open benchmark");
    measure_cell_transactions(&mut editor, rows / 2, cell_count);
}

/// The native file lifecycle at the same sizes as the sheet-model benchmark.
/// Keep the original generated workbook out of the open and edit measurements.
#[test]
#[ignore = "benchmark: run in release with --ignored --nocapture"]
fn native_workbook_lifecycle() {
    use irondocuments::adf::{AdfDoc, AdfWriter};
    use irondocuments::doc::SemanticDoc;
    use irondocuments::editing::Editor;
    use irondocuments::sheet_edit::MAX_ROWS;

    let rows = u32::try_from(benchmark_cells() / u64::from(COLS)).expect("worksheet row limit");
    assert!((1..=MAX_ROWS).contains(&rows), "worksheet row limit");
    let start = Instant::now();
    let book = Workbook {
        sheets: vec![build_sheet(rows)],
        ..Workbook::default()
    };
    step("native fixture build", start);
    let cells = book.cell_count();
    assert_eq!(cells, (rows * COLS + rows.div_ceil(10)) as usize);

    let start = Instant::now();
    let input = AdfWriter::new().write_workbook(&book, &SemanticDoc::default(), "adf");
    step("native fixture encode", start);
    println!("    native_input_bytes={}", input.len());
    drop(book);

    let start = Instant::now();
    let mut editor = Editor::open(&input, Some("scale.adf")).expect("open benchmark");
    step("native editor open", start);
    drop(input);
    let edited_row = rows / 2;
    measure_cell_transactions(&mut editor, edited_row, cells);

    let start = Instant::now();
    let saved = editor.save("scale.adf").expect("save edited workbook");
    step("native save", start);
    println!("    native_saved_bytes={}", saved.len());
    drop(editor);

    let start = Instant::now();
    let workbook = AdfDoc::open(&saved)
        .and_then(|adf| adf.workbook())
        .expect("reopen and replay typed workbook");
    step("native reopen and replay", start);
    assert_eq!(workbook.cell_count(), cells);
    let sheet = &workbook.sheets[0];
    for column in 0..5 {
        assert_eq!(
            sheet.cell(edited_row, column).unwrap().value,
            Value::Number(-1.0)
        );
    }
    assert_eq!(
        sheet.cell(0, COLS).unwrap().formula.as_deref(),
        Some("SUM(A1:J1)")
    );
    assert!(sheet.cell(rows - 1, COLS - 1).is_some());
    println!("    native_reopened_cells={}", workbook.cell_count());
}

fn measure_cell_transactions(
    editor: &mut irondocuments::editing::Editor,
    row: u32,
    cell_count: usize,
) {
    use irondocuments::command::{Command, EditAuthority, Transaction};

    let actor = editor.agent_actor();
    let authority = EditAuthority {
        actor: actor.id,
        can_edit: true,
    };
    let mut revision = editor.revision();

    let mut samples = [0.0; 5];
    for (index, elapsed_ms) in samples.iter_mut().enumerate() {
        let column = index as u32;
        let transaction = Transaction {
            idempotency_key: None,
            actor: actor.id,
            base_revision: revision,
            coalesce: None,
            rationale: None,
            timestamp: index as u64 + 1,
            commands: vec![Command::SetCell {
                sheet: 0,
                cell: Cell::new(row, column, Value::Number(-1.0)),
            }],
        };
        let editor_actor = actor.clone();
        let start = Instant::now();
        let receipt = editor
            .execute(editor_actor, authority, transaction)
            .expect("the edit is accepted");
        *elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(receipt.changed_cells, [(0, row, column)]);
        assert!(receipt.revision.is_some());
        assert_ne!(receipt.revision, revision);
        revision = receipt.revision;
    }
    assert_eq!(editor.revision(), revision);
    samples.sort_by(f64::total_cmp);
    println!(
        "single SetCell on {cell_count} cells: median {:.3} ms (range {:.3}–{:.3} ms, {} samples)",
        samples[samples.len() / 2],
        samples[0],
        samples[samples.len() - 1],
        samples.len()
    );
}
