// SPDX-License-Identifier: AGPL-3.0-or-later
//! `eval`: one formula in worksheet context, read-only, the same on every
//! machine surface (CLI and MCP) and in the library the GUI calculator uses.

mod support;

use irondocuments::adf::write::AdfWriter;
use irondocuments::doc::SemanticDoc;
use irondocuments::sheet::{Cell, Sheet, Value as CellValue, Workbook};
use serde_json::{Value, json};
use support::{Mcp, Scratch, run_cli};

fn ledger(scratch: &mut Scratch) -> std::path::PathBuf {
    let mut sheet = Sheet::new("Ledger");
    sheet.set(Cell::new(0, 0, CellValue::Number(2.0)));
    sheet.set(Cell::new(1, 0, CellValue::Number(5.0)));
    let book = Workbook {
        sheets: vec![sheet],
        ..Default::default()
    };
    let bytes = AdfWriter::new().write_workbook(&book, &SemanticDoc::default(), "adf");
    let path = scratch.path("ledger.adf");
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn cli_and_mcp_evaluate_the_same_expression_without_writing() {
    let mut scratch = Scratch::new("sheet-eval");
    let file = ledger(&mut scratch);
    let path = file.to_str().unwrap();
    let before = std::fs::read(&file).unwrap();

    let (ok, stdout, stderr) = run_cli(&["eval", path, "=SUM(A1:A2)*2"]);
    assert!(ok, "eval failed: {stderr}");
    let cli: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        cli["result"],
        json!({"type": "number", "value": 14.0}),
        "{cli}"
    );
    assert_eq!(cli["text"], "14");

    let mut mcp = Mcp::spawn(scratch.root());
    let over_mcp = mcp
        .tool("eval", json!({"path": path, "formula": "=SUM(A1:A2)*2"}))
        .expect("eval over MCP");
    assert_eq!(over_mcp, cli, "CLI and MCP give one answer");

    assert_eq!(std::fs::read(&file).unwrap(), before, "eval never writes");
}

#[test]
fn a_bad_formula_or_sheet_is_refused_by_name() {
    let mut scratch = Scratch::new("sheet-eval-bad");
    let file = ledger(&mut scratch);
    let path = file.to_str().unwrap();

    let (ok, _, stderr) = run_cli(&["eval", path, "=SUM("]);
    assert!(!ok && stderr.contains("formula error"), "{stderr}");
    let (ok, _, stderr) = run_cli(&["eval", path, "=1", "--sheet", "Nope"]);
    assert!(!ok && stderr.contains("Nope"), "{stderr}");
    let (ok, _, stderr) = run_cli(&["eval", path, "=1", "--cell", "!!"]);
    assert!(!ok && stderr.contains("A1"), "{stderr}");
}

#[test]
fn a_document_that_is_not_a_workbook_is_refused() {
    let mut scratch = Scratch::new("sheet-eval-md");
    let path = scratch.path("note.md");
    std::fs::write(&path, "# Title\n\nBody.\n").unwrap();
    let (ok, _, _) = run_cli(&["eval", path.to_str().unwrap(), "=1"]);
    assert!(!ok, "a Markdown file has no cells to evaluate against");
}
