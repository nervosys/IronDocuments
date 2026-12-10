// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stage 3 (Spreadsheet Depth) integration tests:
//! - CLI `structural_edit` and MCP `structural_edit` parity & proposals
//! - Row-aligned chunked `CellStore` invariants, splitting, coalescing, wide rows,
//!   range iteration, style runs, and ADF/JSON round-trips
//! - Persistent `CalcGraph` incremental recalculation equivalence & work bounds
//! - Formula semantics: `ERROR.TYPE`, `LEGACY.NORMSDIST`/`NORMSDIST`/`NORM.S.DIST`,
//!   cycles, cross-sheet refs, and unsupported functions
//! - 1900 vs 1904 date systems across XLSX, ODS, ADF, Calc, and `display_text_in`
//!   (including `builtin:N` format resolution)

mod support;

use irondocuments::{
    adf::oplog::Actor,
    calc::{
        CalcGraph, display_text, display_text_in, recalculate, recalculate_incremental,
        recalculate_incremental_cancellable,
    },
    cell_style::{Font, Style},
    command::{CancelToken, Command, EditAuthority, Transaction},
    detect::Format,
    doc::SemanticDoc,
    editing::{Editor, USER_ACTOR},
    sheet::{Cell, CellError, CellStore, DefinedName, Range, Sheet, Value, Workbook},
    sheet_edit::{Axis, Structure},
};
use serde_json::{Value as Json, json};
use support::{Mcp, Scratch, run_cli};

fn user() -> Actor {
    Actor {
        id: USER_ACTOR,
        name: "user".into(),
        is_agent: false,
    }
}

fn workbook_of(editor: &Editor) -> Workbook {
    let bytes = editor.save("stage3.xlsx").expect("save");
    irondocuments::adf::AdfDoc::open(&bytes)
        .expect("open adf")
        .workbook()
        .expect("workbook")
}

fn reviewer_authority() -> EditAuthority {
    EditAuthority {
        actor: USER_ACTOR,
        can_edit: true,
    }
}

fn tx(
    actor: u64,
    base: Option<irondocuments::command::Revision>,
    commands: Vec<Command>,
) -> Transaction {
    Transaction {
        idempotency_key: None,
        actor,
        base_revision: base,
        timestamp: 1_000,
        commands,
        coalesce: None,
        rationale: None,
    }
}

#[test]
fn cli_and_mcp_structural_edit_parity_and_proposals() {
    let mut dir = Scratch::new("struct-cli-mcp");
    let mut sheet = Sheet::new("Budget");
    sheet.set(Cell::new(0, 0, Value::Text("Item".into())));
    sheet.set(Cell::new(0, 1, Value::Text("Amount".into())));
    sheet.set(Cell::new(1, 0, Value::Text("Rent".into())));
    sheet.set(Cell::new(1, 1, Value::Number(1200.0)));
    sheet.set(Cell::new(2, 0, Value::Text("Total".into())));
    sheet.set(Cell::computed(2, 1, "B2", Value::Number(1200.0)));
    sheet.merges.push(Range::parse("A1:B1").unwrap());
    sheet.frozen = Some((1, 0));

    let mut summary = Sheet::new("Summary");
    summary.set(Cell::computed(0, 0, "Budget!B3", Value::Number(1200.0)));

    let book = Workbook {
        sheets: vec![sheet, summary],
        defined_names: vec![DefinedName {
            name: "TotalCell".into(),
            refers_to: "Budget!$B$3".into(),
            sheet: None,
        }],
        ..Workbook::default()
    };
    let source_path = dir.path("budget.xlsx");
    std::fs::write(&source_path, irondocuments::writer::xlsx(&book).unwrap()).unwrap();

    // 1. CLI preview does not write and previews shifted formulas.
    let (ok, stdout, stderr) = run_cli(&[
        "structural_edit",
        source_path.to_str().unwrap(),
        "--sheet",
        "Budget",
        "--axis",
        "row",
        "--insert",
        "--at",
        "2",
        "--count",
        "2",
        "--preview",
    ]);
    assert!(ok, "preview failed: {stderr}");
    let preview: Json = serde_json::from_str(&stdout).expect("preview json");
    assert_eq!(
        preview["preview"]["workbook"]["sheets"][0]["cells"]
            .as_array()
            .unwrap()
            .len(),
        6
    );
    assert_eq!(
        preview["preview"]["workbook"]["defined_names"][0]["refers_to"],
        "Budget!$B$5"
    );

    // 2. CLI direct apply writes native ADF with rationale and shifted refs.
    let cli_out = dir.path("budget-inserted.adf");
    let (ok, stdout, stderr) = run_cli(&[
        "structural_edit",
        source_path.to_str().unwrap(),
        "--sheet",
        "Budget",
        "--axis",
        "row",
        "--insert",
        "--at",
        "2",
        "--count",
        "2",
        "--rationale",
        "insert two Q2 line items",
        "--output",
        cli_out.to_str().unwrap(),
    ]);
    assert!(ok, "apply failed: {stderr}");
    let applied: Json = serde_json::from_str(&stdout).expect("apply json");
    assert_eq!(applied["receipt"]["rationale"], "insert two Q2 line items");

    let cli_bytes = std::fs::read(&cli_out).unwrap();
    let cli_doc =
        irondocuments::document::Document::open_with_hint(&cli_bytes, Some("budget-inserted.adf"))
            .unwrap();
    let cli_wb = irondocuments::agent_ops::workbook_of(cli_doc.data(), &cli_doc).unwrap();
    assert_eq!(
        cli_wb.sheets[0].cell(4, 1).unwrap().formula.as_deref(),
        Some("B4")
    );
    assert_eq!(
        cli_wb.sheets[1].cell(0, 0).unwrap().formula.as_deref(),
        Some("Budget!B5")
    );
    assert_eq!(cli_wb.defined_names[0].refers_to, "Budget!$B$5");

    // 3. CLI column deletion by letter ("A").
    let del_out = dir.path("budget-col-del.adf");
    let (ok, _, stderr) = run_cli(&[
        "structural_edit",
        cli_out.to_str().unwrap(),
        "--axis",
        "column",
        "--delete",
        "--at",
        "A",
        "--count",
        "1",
        "--output",
        del_out.to_str().unwrap(),
    ]);
    assert!(ok, "column delete failed: {stderr}");
    let del_bytes = std::fs::read(&del_out).unwrap();
    let del_doc =
        irondocuments::document::Document::open_with_hint(&del_bytes, Some("budget-col-del.adf"))
            .unwrap();
    let del_wb = irondocuments::agent_ops::workbook_of(del_doc.data(), &del_doc).unwrap();
    // Former column B shifted left into column A (index 0).
    assert_eq!(
        del_wb.sheets[0].cell(4, 0).unwrap().formula.as_deref(),
        Some("A4")
    );
    assert_eq!(
        del_wb.sheets[1].cell(0, 0).unwrap().formula.as_deref(),
        Some("Budget!A5")
    );

    // 4. MCP `structural_edit` creates a proposal for human review; accepting it
    // produces the exact same workbook state as the direct CLI edit.
    let mcp_proposed = dir.path("mcp-proposed.adf");
    let mut mcp = Mcp::spawn(dir.root());
    let mcp_resp = mcp
        .tool(
            "structural_edit",
            json!({
                "path": source_path.to_str().unwrap(),
                "sheet": 0,
                "axis": "row",
                "delete": false,
                "at": 1,
                "count": 2,
                "rationale": "agent proposes 2 new rows",
                "output": mcp_proposed.to_str().unwrap(),
            }),
        )
        .expect("mcp structural_edit");
    let proposal_id: irondocuments::id::NodeId =
        serde_json::from_value(mcp_resp["proposal"]["id"].clone()).unwrap();

    // Proposal leaves document unchanged until reviewer accepts.
    let mut editor = Editor::open(
        &std::fs::read(&mcp_proposed).unwrap(),
        Some("mcp-proposed.adf"),
    )
    .unwrap();
    assert_eq!(editor.proposals().len(), 1);
    assert_eq!(editor.proposals()[0].rationale, "agent proposes 2 new rows");
    assert_eq!(
        workbook_of(&editor).sheets[0]
            .cell(2, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("B2")
    );

    editor
        .accept_proposal(user(), reviewer_authority(), proposal_id, 2_000)
        .expect("reviewer accepts structural proposal");
    let accepted_wb = workbook_of(&editor);
    assert_eq!(accepted_wb.sheets[0].cells, cli_wb.sheets[0].cells);
    assert_eq!(accepted_wb.sheets[1].cells, cli_wb.sheets[1].cells);
    assert_eq!(accepted_wb.defined_names, cli_wb.defined_names);
}

#[test]
fn cell_store_chunking_splits_coalesces_wide_rows_and_round_trips() {
    let mut sheet = Sheet::new("Chunked");
    // Scattered inserts across 400 rows x 8 cols (3,200 cells) -> multiple chunks.
    for step in 0..3_200u32 {
        let row = (step.wrapping_mul(173) + 19) % 400;
        let col = (step / 400) % 8;
        let cell = if col == 7 && row % 5 == 0 {
            Cell::computed(
                row,
                col,
                format!("SUM(A{}:G{})", row + 1, row + 1),
                Value::Number(0.0),
            )
        } else {
            Cell::new(row, col, Value::Number(f64::from(row * 10 + col)))
        };
        sheet.set(cell);
    }
    assert_eq!(sheet.cells.len(), 3_200);
    assert!(
        sheet.cells.chunk_count() >= 6,
        "expected multiple chunks, got {}",
        sheet.cells.chunk_count()
    );
    assert!(sheet.cells.is_strictly_sorted());
    assert_eq!(sheet.extent(), (400, 8));
    assert_eq!(sheet.formulas().count(), 80);

    // Wide single row (> 600 cols) stays contiguous inside one chunk so `row_slice`
    // and `rows()` expose all columns as a single `&[Cell]` slice.
    for col in 0..640u32 {
        sheet.set(Cell::new(500, col, Value::Number(f64::from(col))));
    }
    assert_eq!(sheet.row_slice(500).len(), 640);
    let wide_row = sheet
        .rows()
        .find(|(r, _)| *r == 500)
        .expect("row 500 present");
    assert_eq!(wide_row.1.len(), 640);
    assert_eq!(sheet.extent(), (501, 640));

    // Forward and reverse `range_rows` match exact slices.
    let fwd: Vec<(u32, u32)> = sheet
        .cells
        .range_rows(10, 25)
        .map(|c| (c.row, c.column))
        .collect();
    let mut rev: Vec<(u32, u32)> = sheet
        .cells
        .range_rows(10, 25)
        .rev()
        .map(|c| (c.row, c.column))
        .collect();
    rev.reverse();
    assert_eq!(fwd, rev);
    assert_eq!(fwd.len(), 16 * 8);

    // Style-only cell past extent must not inflate `extent()` or `rows()`.
    let mut wb = Workbook {
        sheets: vec![sheet],
        ..Workbook::default()
    };
    let bold = Style {
        font: Font {
            bold: true,
            ..Font::default()
        },
        ..Style::default()
    };
    wb.set_cell_style(0, 900, 20, &bold).unwrap();
    assert_eq!(wb.sheets[0].extent(), (501, 640));
    assert!(wb.sheets[0].rows().all(|(r, _)| r != 900));

    // ADF + styles + JSON round-trip preserve exact cell order and looks.
    let adf = irondocuments::agent_ops::write_adf_workbook(
        &wb,
        &SemanticDoc::default(),
        "chunked.xlsx",
        Format::Xlsx,
    );
    let reopened = irondocuments::adf::AdfDoc::open(&adf)
        .unwrap()
        .workbook()
        .unwrap();
    assert_eq!(reopened.sheets[0].cells, wb.sheets[0].cells);
    assert_eq!(reopened.effective_style(0, 900, 20), Some(bold));

    let json = serde_json::to_string(&wb.sheets[0].cells).unwrap();
    let parsed: CellStore = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.len(), wb.sheets[0].cells.len());
    // Note: `Cell::style` is `#[serde(skip)]`, so compare value/position fields.
    assert!(parsed.iter().zip(wb.sheets[0].cells.iter()).all(|(a, b)| (
        a.row, a.column, &a.value, &a.formula
    ) == (
        b.row, b.column, &b.value, &b.formula
    )));

    // Delete >75% of cells to exercise chunk coalescing and verify invariants.
    let before_chunks = wb.sheets[0].cells.chunk_count();
    for row in 0..350u32 {
        for col in 0..8u32 {
            wb.sheets[0].clear(row, col);
        }
    }
    assert!(wb.sheets[0].cells.is_strictly_sorted());
    assert!(wb.sheets[0].cells.chunk_count() < before_chunks);
    assert_eq!(
        wb.sheets[0].cell(399, 0).unwrap().value,
        Value::Number(3990.0)
    );
}

#[test]
fn calc_graph_incremental_matches_full_recalculate_and_bounds_work() {
    let mut data = Sheet::new("Data");
    // 200 independent rows with SUM(A{r}:D{r}) in column E.
    for r in 0..200u32 {
        for c in 0..4u32 {
            data.set(Cell::new(r, c, Value::Number(f64::from(r + c + 1))));
        }
        data.set(Cell::computed(
            r,
            4,
            format!("SUM(A{0}:D{0})", r + 1),
            Value::Number(0.0),
        ));
    }
    // Chained formulas on row 10: F11 = E11 * 2, G11 = F11 + TaxRate.
    data.set(Cell::computed(10, 5, "E11*2", Value::Number(0.0)));
    data.set(Cell::computed(10, 6, "F11+TaxRate", Value::Number(0.0)));
    // Cycle, unparsed, and unsupported formulas to test diagnostic persistence.
    data.set(Cell::computed(0, 8, "J1+1", Value::Number(10.0))); // I1
    data.set(Cell::computed(0, 9, "I1+1", Value::Number(20.0))); // J1
    data.set(Cell::computed(1, 8, "SUM(", Value::Number(7.0))); // I2 unparsed
    data.set(Cell::computed(2, 8, "OFFSET(A1,1,0)", Value::Number(99.0))); // I3 unsupported cached

    let mut summary = Sheet::new("Summary");
    summary.set(Cell::new(0, 0, Value::Number(5.0))); // A1 = TaxRate target
    summary.set(Cell::computed(0, 1, "Data!G11+100", Value::Number(0.0)));

    let mut wb = Workbook {
        sheets: vec![data, summary],
        defined_names: vec![DefinedName {
            name: "TaxRate".into(),
            refers_to: "Summary!$A$1".into(),
            sheet: None,
        }],
        ..Workbook::default()
    };

    let mut full_wb = wb.clone();
    let full_r0 = recalculate(&mut full_wb);
    let mut graph = CalcGraph::new();
    let inc_r0 = recalculate_incremental(&mut wb, &mut graph);
    assert_eq!(inc_r0.evaluated, full_r0.evaluated);
    assert_eq!(inc_r0.cycles, full_r0.cycles);
    assert_eq!(inc_r0.unparsed, full_r0.unparsed);
    assert_eq!(inc_r0.unsupported, full_r0.unsupported);
    assert_eq!(wb, full_wb);

    // Second recalc with zero edits evaluates 0 formulas while preserving diagnostics.
    let noop = recalculate_incremental(&mut wb, &mut graph);
    assert_eq!(noop.evaluated, 0);
    assert_eq!(noop.cycles, full_r0.cycles);
    assert_eq!(noop.unparsed, full_r0.unparsed);
    assert_eq!(noop.unsupported, full_r0.unsupported);

    // Edit one cell Data!A11 -> affects Data!E11, Data!F11, Data!G11, Summary!B1 (4 formulas of 207!).
    wb.sheets[0].set(Cell::new(10, 0, Value::Number(1000.0)));
    full_wb.sheets[0].set(Cell::new(10, 0, Value::Number(1000.0)));
    graph.mark_cell_changed(&wb, (0, 10, 0));

    // Cooperative cancellation before commit leaves workbook & dirty set intact.
    let cancel = CancelToken::new();
    cancel.cancel();
    assert!(recalculate_incremental_cancellable(&mut wb, &mut graph, Some(&cancel)).is_none());
    assert_eq!(graph.dirty_count(), 1);

    let inc_r1 = recalculate_incremental(&mut wb, &mut graph);
    let full_r1 = recalculate(&mut full_wb);
    assert_eq!(
        inc_r1.evaluated, 4,
        "only the 4 transitive dependents should evaluate"
    );
    assert_eq!(wb, full_wb);
    assert_eq!(inc_r1.cycles, full_r1.cycles);
    assert_eq!(inc_r1.unparsed, full_r1.unparsed);
    assert_eq!(inc_r1.unsupported, full_r1.unsupported);

    // Edit defined-name source Summary!A1 -> invalidates Data!G11 and Summary!B1 (2 formulas).
    wb.sheets[1].set(Cell::new(0, 0, Value::Number(25.0)));
    full_wb.sheets[1].set(Cell::new(0, 0, Value::Number(25.0)));
    graph.mark_cell_changed(&wb, (1, 0, 0));
    let inc_r2 = recalculate_incremental(&mut wb, &mut graph);
    recalculate(&mut full_wb);
    assert_eq!(inc_r2.evaluated, 2);
    assert_eq!(wb, full_wb);

    // Break the cycle at J1 -> both I1 and J1 resolve and `cycles` clears!
    wb.sheets[0].set(Cell::new(0, 9, Value::Number(50.0)));
    full_wb.sheets[0].set(Cell::new(0, 9, Value::Number(50.0)));
    graph.mark_cell_changed(&wb, (0, 0, 9));
    let inc_r3 = recalculate_incremental(&mut wb, &mut graph);
    let full_r3 = recalculate(&mut full_wb);
    assert!(inc_r3.cycles.is_empty());
    assert!(full_r3.cycles.is_empty());
    assert_eq!(wb.sheets[0].cell(0, 8).unwrap().value, Value::Number(51.0));
    assert_eq!(wb, full_wb);

    // End-to-end through Editor: first Recalculate warms graph, subsequent single-cell
    // edit + Recalculate evaluates only dependents, and structural edit invalidates cleanly.
    let bytes = irondocuments::writer::xlsx(&wb).unwrap();
    let mut editor = Editor::open(&bytes, Some("inc.xlsx")).unwrap();
    let r0 = editor
        .execute(
            user(),
            reviewer_authority(),
            tx(USER_ACTOR, editor.revision(), vec![Command::Recalculate]),
        )
        .unwrap();
    let total = r0.recalc.as_ref().unwrap().evaluated;
    assert!(total > 200);

    let r1 = editor
        .execute(
            user(),
            reviewer_authority(),
            tx(
                USER_ACTOR,
                editor.revision(),
                vec![
                    Command::SetCell {
                        sheet: 0,
                        cell: Cell::new(10, 0, Value::Number(2000.0)),
                    },
                    Command::Recalculate,
                ],
            ),
        )
        .unwrap();
    assert_eq!(r1.recalc.as_ref().unwrap().evaluated, 4);
    let tx_id = r1.transaction.unwrap();

    // Undo restores prior values and dirty tracking; subsequent recalc stays exact.
    editor
        .execute(
            user(),
            reviewer_authority(),
            tx(
                USER_ACTOR,
                editor.revision(),
                vec![Command::Undo { transaction: tx_id }],
            ),
        )
        .unwrap();
    assert_eq!(
        workbook_of(&editor).sheets[0].cell(10, 0).unwrap().value,
        Value::Number(1000.0)
    );

    // Structural edit invalidates graph so next recalc rebuilds cleanly.
    editor
        .execute(
            user(),
            reviewer_authority(),
            tx(
                USER_ACTOR,
                editor.revision(),
                vec![
                    Command::StructuralEdit {
                        sheet: 0,
                        edit: Structure {
                            axis: Axis::Row,
                            delete: false,
                            at: 0,
                            count: 1,
                        },
                        restore: Vec::new(),
                        restore_looks: Vec::new(),
                        layout: None,
                    },
                    Command::Recalculate,
                ],
            ),
        )
        .unwrap();
    let live = workbook_of(&editor);
    let mut expected = live.clone();
    recalculate(&mut expected);
    assert_eq!(live, expected);
}

#[test]
fn formula_semantics_error_type_normsdist_cycles_and_cross_sheet() {
    let mut s1 = Sheet::new("Main");
    // All 7 error codes + ERROR.TYPE + non-error ERROR.TYPE (#N/A).
    let errors = [
        (CellError::Null, 1.0),
        (CellError::Div0, 2.0),
        (CellError::Value, 3.0),
        (CellError::Ref, 4.0),
        (CellError::Name, 5.0),
        (CellError::Num, 6.0),
        (CellError::NotAvailable, 7.0),
    ];
    for (row, (err, _)) in errors.iter().enumerate() {
        let r = row as u32;
        s1.set(Cell::new(r, 0, Value::Error(*err)));
        s1.set(Cell::computed(
            r,
            1,
            format!("ERROR.TYPE(A{})", r + 1),
            Value::Empty,
        ));
    }
    s1.set(Cell::new(7, 0, Value::Number(42.0)));
    s1.set(Cell::computed(7, 1, "ERROR.TYPE(A8)", Value::Empty));

    // LEGACY.NORMSDIST, NORMSDIST, NORM.S.DIST (CDF and PDF).
    let z_cases: &[(f64, f64)] = &[
        (-6.0, 9.865_876_450_376_98e-10),
        (-3.0, 0.001_349_898_031_630_093_3),
        (-1.959_963_984_540_054, 0.025),
        (-1.0, 0.158_655_253_931_457_07),
        (0.0, 0.5),
        (1.0, 0.841_344_746_068_542_9),
        (1.959_963_984_540_054, 0.975),
        (3.0, 0.998_650_101_968_369_9),
        (6.0, 0.999_999_999_013_412_3),
    ];
    for (i, &(z, _)) in z_cases.iter().enumerate() {
        let r = i as u32;
        s1.set(Cell::new(r, 2, Value::Number(z)));
        s1.set(Cell::computed(
            r,
            3,
            format!("LEGACY.NORMSDIST(C{})", r + 1),
            Value::Empty,
        ));
        s1.set(Cell::computed(
            r,
            4,
            format!("NORMSDIST(C{})", r + 1),
            Value::Empty,
        ));
        s1.set(Cell::computed(
            r,
            5,
            format!("NORM.S.DIST(C{},TRUE)", r + 1),
            Value::Empty,
        ));
    }
    s1.set(Cell::computed(0, 6, "NORM.S.DIST(0,FALSE)", Value::Empty));

    // Multi-hop & cross-sheet cycles + untaken IF branch with cycle + unsupported function.
    s1.set(Cell::computed(10, 0, "A11", Value::Number(1.0))); // self-cycle
    s1.set(Cell::computed(11, 0, "Other!A1+1", Value::Number(5.0))); // cross-sheet cycle
    s1.set(Cell::computed(12, 0, "IF(FALSE,A11,99)", Value::Empty)); // untaken cycle branch
    s1.set(Cell::computed(13, 0, "INDIRECT(\"A1\")", Value::Empty)); // uncached unsupported -> #NAME?
    s1.set(Cell::computed(14, 0, "OFFSET(A1,0,0)", Value::Number(77.0))); // cached unsupported preserved
    s1.set(Cell::computed(15, 0, "A15+3", Value::Empty)); // dependent of cached unsupported -> 80

    let mut s2 = Sheet::new("Other");
    s2.set(Cell::computed(0, 0, "Main!A12+1", Value::Number(6.0)));

    let mut wb = Workbook {
        sheets: vec![s1, s2],
        ..Workbook::default()
    };
    let report = recalculate(&mut wb);

    for (row, (_, expected)) in errors.iter().enumerate() {
        assert_eq!(
            wb.sheets[0].cell(row as u32, 1).unwrap().value,
            Value::Number(*expected)
        );
    }
    assert_eq!(
        wb.sheets[0].cell(7, 1).unwrap().value,
        Value::Error(CellError::NotAvailable)
    );

    for (i, &(_, expected)) in z_cases.iter().enumerate() {
        let r = i as u32;
        for col in 3..=5u32 {
            let Value::Number(got) = wb.sheets[0].cell(r, col).unwrap().value else {
                panic!("expected number at ({r}, {col})");
            };
            let tol = (expected.abs() * 1e-11).max(1e-14);
            assert!(
                (got - expected).abs() <= tol,
                "z case {i} col {col}: got {got}, expected {expected}"
            );
        }
    }
    let Value::Number(pdf0) = wb.sheets[0].cell(0, 6).unwrap().value else {
        panic!("expected pdf number");
    };
    assert!((pdf0 - 0.398_942_280_401_432_7).abs() < 1e-14);

    // Cycles reported cleanly; untaken IF branch succeeds; unsupported behavior exact.
    assert!(report.cycles.contains(&("Main".into(), "A11".into())));
    assert!(report.cycles.contains(&("Main".into(), "A12".into())));
    assert_eq!(wb.sheets[0].cell(10, 0).unwrap().value, Value::Number(1.0));
    assert_eq!(wb.sheets[0].cell(11, 0).unwrap().value, Value::Number(5.0));
    assert_eq!(wb.sheets[0].cell(12, 0).unwrap().value, Value::Number(99.0));
    assert_eq!(
        wb.sheets[0].cell(13, 0).unwrap().value,
        Value::Error(CellError::Name)
    );
    assert_eq!(wb.sheets[0].cell(14, 0).unwrap().value, Value::Number(77.0));
    assert_eq!(wb.sheets[0].cell(15, 0).unwrap().value, Value::Number(80.0));
}

#[test]
fn date_1904_system_round_trips_xlsx_ods_adf_calc_and_display_text() {
    let mut sheet = Sheet::new("Dates");
    // Serial 0 in 1904 system = 1904-01-01 (Friday = WEEKDAY 6).
    let mut c0 = Cell::new(0, 0, Value::Number(0.0));
    c0.number_format = Some("builtin:14".into());
    sheet.set(c0);
    // Serial 59 in 1904 system = 1904-02-29 (real leap day).
    sheet.set(Cell::new(1, 0, Value::Number(59.0)));
    // Serial 43830 in 1904 system = 2024-01-01 (Monday = WEEKDAY 2).
    let mut c2 = Cell::new(2, 0, Value::Number(43830.0));
    c2.number_format = Some("yyyy-mm-dd".into());
    sheet.set(c2);

    sheet.set(Cell::computed(0, 1, "YEAR(A1)", Value::Empty));
    sheet.set(Cell::computed(0, 2, "WEEKDAY(A1)", Value::Empty));
    sheet.set(Cell::computed(
        0,
        3,
        "TEXT(A1,\"yyyy-mm-dd\")",
        Value::Empty,
    ));
    sheet.set(Cell::computed(
        1,
        1,
        "TEXT(A2,\"yyyy-mm-dd\")",
        Value::Empty,
    ));
    sheet.set(Cell::computed(2, 1, "DATE(2024,1,1)", Value::Empty));
    sheet.set(Cell::computed(2, 2, "WEEKDAY(A3)", Value::Empty));
    sheet.set(Cell::computed(2, 3, "EOMONTH(A3,1)", Value::Empty)); // 2024-02-29 -> 43830 + 31 + 28 = 43889

    let mut wb = Workbook {
        sheets: vec![sheet],
        date_1904: true,
        ..Workbook::default()
    };
    recalculate(&mut wb);

    assert_eq!(
        wb.sheets[0].cell(0, 1).unwrap().value,
        Value::Number(1904.0)
    );
    assert_eq!(wb.sheets[0].cell(0, 2).unwrap().value, Value::Number(6.0));
    assert_eq!(
        wb.sheets[0].cell(0, 3).unwrap().value,
        Value::Text("1904-01-01".into())
    );
    assert_eq!(
        wb.sheets[0].cell(1, 1).unwrap().value,
        Value::Text("1904-02-29".into())
    );
    assert_eq!(
        wb.sheets[0].cell(2, 1).unwrap().value,
        Value::Number(43830.0)
    );
    assert_eq!(wb.sheets[0].cell(2, 2).unwrap().value, Value::Number(2.0));
    assert_eq!(
        wb.sheets[0].cell(2, 3).unwrap().value,
        Value::Number(43889.0)
    );

    // `display_text` / `display_text_in` resolve `builtin:14` instead of showing raw serials.
    assert_eq!(
        display_text(&Value::Number(45292.0), Some("builtin:14")),
        "1/1/2024"
    );
    assert_eq!(
        display_text_in(&Value::Number(43830.0), Some("builtin:14"), true),
        "1/1/2024"
    );
    assert_eq!(
        display_text_in(&Value::Number(0.0), Some("builtin:14"), true),
        "1/1/1904"
    );

    // XLSX round-trip preserves `date_1904`.
    let xlsx_bytes = irondocuments::writer::xlsx(&wb).unwrap();
    let xlsx_doc =
        irondocuments::document::Document::open_with_hint(&xlsx_bytes, Some("d1904.xlsx")).unwrap();
    let from_xlsx = irondocuments::agent_ops::workbook_of(xlsx_doc.data(), &xlsx_doc).unwrap();
    assert!(from_xlsx.date_1904);
    assert_eq!(
        from_xlsx.sheets[0].cell(2, 1).unwrap().value,
        Value::Number(43830.0)
    );

    // ODS round-trip preserves `date_1904`.
    let ods_bytes = irondocuments::writer::ods(&wb).unwrap();
    let ods_doc =
        irondocuments::document::Document::open_with_hint(&ods_bytes, Some("d1904.ods")).unwrap();
    let from_ods = irondocuments::agent_ops::workbook_of(ods_doc.data(), &ods_doc).unwrap();
    assert!(from_ods.date_1904);
    assert_eq!(
        from_ods.sheets[0].cell(2, 1).unwrap().value,
        Value::Number(43830.0)
    );

    // ADF round-trip preserves `date_1904`.
    let adf_bytes = irondocuments::agent_ops::write_adf_workbook(
        &wb,
        &SemanticDoc::default(),
        "d1904.xlsx",
        Format::Xlsx,
    );
    let from_adf = irondocuments::adf::AdfDoc::open(&adf_bytes)
        .unwrap()
        .workbook()
        .unwrap();
    assert!(from_adf.date_1904);
    assert_eq!(
        from_adf.sheets[0].cell(2, 1).unwrap().value,
        Value::Number(43830.0)
    );

    // 1900 workbooks omit `date_1904` from JSON and write zero extra workbook-directory bytes.
    let plain = Workbook {
        sheets: vec![Sheet::new("Plain")],
        ..Workbook::default()
    };
    let plain_json = serde_json::to_value(&plain).unwrap();
    assert!(plain_json.get("date_1904").is_none());
    let mut table = irondocuments::adf::codec::StringTable::new();
    let dir_1900 = irondocuments::adf::codec::encode_workbook(&plain, &mut table);
    let mut plain_1904 = plain.clone();
    plain_1904.date_1904 = true;
    let mut table2 = irondocuments::adf::codec::StringTable::new();
    let dir_1904 = irondocuments::adf::codec::encode_workbook(&plain_1904, &mut table2);
    assert_eq!(dir_1904.len(), dir_1900.len() + 1);
}
