// SPDX-License-Identifier: AGPL-3.0-or-later
//! The cell-style surfaces (design stage S4, part 3): `irondoc style` and MCP
//! `set_style` write one `SetStyle` each, and every surface reads the look back
//! the same way.
//!
//! The CLI applies a style directly, as `transaction` does. MCP proposes it, and
//! the review queue applies it when a reviewer accepts. Both must give the same
//! look, the look must survive a reopen, and an undo must restore the default
//! exactly. The reader's half is in `apps/reader/src/actions.rs`, against the
//! same expected look.

mod support;

use irondocuments::adf::write::AdfWriter;
use irondocuments::doc::SemanticDoc;
use irondocuments::editing::Editor;
use irondocuments::sheet::{Cell, Sheet, Value as CellValue, Workbook};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use support::{Mcp, Scratch, run_cli};

/// The flags the tests give. `expected_look` is what they must read back as.
const STYLE_FLAGS: &[&str] = &[
    "--range",
    "A1:B2",
    "--bold",
    "--fill",
    "#FFEE00",
    "--halign",
    "center",
    "--border",
    "thin",
    "--border-color",
    "#102030",
];

/// The look `STYLE_FLAGS` describe, as JSON. Every part not named is the default.
fn expected_look() -> Value {
    let edge = json!({"style": "thin", "color": "#102030"});
    json!({
        "font": {"name": null, "size": 0, "bold": true, "italic": false,
                 "underline": "none", "strike": false, "color": "auto", "script": "baseline"},
        "fill": {"pattern": 1, "fg": "#FFEE00", "bg": "auto"},
        "border": {"left": edge, "right": edge, "top": edge, "bottom": edge},
        "align": {"horizontal": "center", "vertical": "bottom", "wrap": false,
                  "indent": 0, "rotation": 0}
    })
}

/// A two-column ledger written by the library, with no look.
fn start_file(scratch: &mut Scratch) -> PathBuf {
    let mut sheet = Sheet::new("Ledger");
    sheet.set(Cell::new(0, 0, CellValue::Text("Label".into())));
    sheet.set(Cell::new(1, 1, CellValue::Number(2.0)));
    let book = Workbook {
        sheets: vec![sheet],
        ..Default::default()
    };
    let bytes = AdfWriter::new().write_workbook(&book, &SemanticDoc::default(), "adf");
    let path = scratch.path("start.adf");
    std::fs::write(&path, bytes).expect("write start file");
    path
}

fn text(path: &Path) -> &str {
    path.to_str().expect("utf-8 test path")
}

/// The JSON `sheet` reports for the cell at `(row, column)` of sheet 0.
fn cell_at(sheet_json: &Value, row: u64, column: u64) -> Option<Value> {
    sheet_json["sheets"][0]["cells"]
        .as_array()?
        .iter()
        .find(|cell| cell["row"] == row && cell["column"] == column)
        .cloned()
}

fn cli_json(args: &[&str]) -> Value {
    let (ok, stdout, stderr) = run_cli(args);
    assert!(ok, "irondoc {args:?} failed: {stderr}");
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("not JSON ({e}): {stdout}"))
}

/// `irondoc style <file> <flags> --output <output>`.
fn cli_style(file: &Path, flags: &[&str], output: &Path) -> (bool, String, String) {
    let mut args = vec!["style", text(file)];
    args.extend_from_slice(flags);
    args.extend_from_slice(&["--output", text(output)]);
    run_cli(&args)
}

#[test]
fn the_cli_applies_the_look_reads_it_back_and_an_undo_restores_the_default() {
    let mut scratch = Scratch::new("style-cli");
    let start = start_file(&mut scratch);
    let applied = scratch.path("applied.adf");
    let (ok, stdout, stderr) = cli_style(&start, STYLE_FLAGS, &applied);
    assert!(ok, "style failed: {stderr}");
    let receipt: Value = serde_json::from_str(&stdout).unwrap();
    let transaction = receipt["receipt"]["transaction"].clone();

    // `sheet` reads the look back on every cell the scope styles.
    let sheet = cli_json(&["sheet", text(&applied), "--format", "json"]);
    assert_eq!(
        cell_at(&sheet, 0, 0).expect("A1 exists")["style"],
        expected_look()
    );
    assert_eq!(
        cell_at(&sheet, 1, 1).expect("B2 exists")["style"],
        expected_look()
    );
    // The empty cells in the scope carry the look too, as style-only records.
    assert_eq!(
        cell_at(&sheet, 0, 1).expect("B1 exists")["style"],
        expected_look()
    );

    // The library reads the same look from the same file.
    let bytes = std::fs::read(&applied).unwrap();
    let state = Editor::open(&bytes, Some(text(&applied)))
        .expect("library opens the CLI's file")
        .state();
    assert_eq!(
        state["workbook"]["sheets"][0]["cells"][0]["style"],
        expected_look(),
        "library and CLI read the same look"
    );

    // Undo, through the transaction path, restores the default look exactly.
    let revision = cli_json(&["state", text(&applied)])["revision"].clone();
    let request = scratch.path("undo.json");
    std::fs::write(
        &request,
        json!({
            "base_revision": revision,
            "commands": [{"command": "undo", "transaction": transaction}]
        })
        .to_string(),
    )
    .unwrap();
    let undone = scratch.path("undone.adf");
    let (ok, _, stderr) = run_cli(&[
        "transaction",
        text(&applied),
        "--request",
        text(&request),
        "--output",
        text(&undone),
    ]);
    assert!(ok, "undo failed: {stderr}");
    let after = cli_json(&["sheet", text(&undone), "--format", "json"]);
    assert!(
        cell_at(&after, 0, 0)
            .expect("A1 exists")
            .get("style")
            .is_none(),
        "undo restores the default look: {after}"
    );
    assert!(cell_at(&after, 0, 1).is_none_or(|cell| cell.get("style").is_none()));
}

#[test]
fn a_bad_style_request_is_refused_before_anything_is_written() {
    let mut scratch = Scratch::new("style-refuse");
    let start = start_file(&mut scratch);
    let refusals: Vec<Vec<&str>> = vec![
        vec!["--bold"],
        vec!["--range", "A1", "--rows", "1:2", "--bold"],
        vec!["--range", "A1", "--bold", "--clear"],
        vec!["--range", "A1", "--clear", "--fill", "#FFEE00"],
        vec!["--range", "A1", "--fill", "red"],
        vec!["--range", "A1", "--border-color", "#000000"],
        vec!["--range", "A1", "--halign", "sideways"],
        vec!["--range", "A1:", "--bold"],
        vec!["--rows", "0:2", "--bold"],
        vec!["--columns", "A1", "--bold"],
        vec!["--range", "A1", "--size", "900", "--bold"],
        vec!["--range", "A1"],
    ];
    for flags in &refusals {
        let target = scratch.path("refused.adf");
        let (ok, _, stderr) = cli_style(&start, flags, &target);
        assert!(!ok, "{flags:?} should be refused, got: {stderr}");
        assert!(!target.exists(), "{flags:?} wrote a file");
    }
    let target = scratch.path("no-sheet.adf");
    let (ok, _, _) = run_cli(&[
        "style",
        text(&start),
        "--sheet",
        "Nope",
        "--range",
        "A1",
        "--bold",
        "--output",
        text(&target),
    ]);
    assert!(
        !ok && !target.exists(),
        "a sheet that does not exist is refused"
    );
}

#[test]
fn a_cli_proposal_changes_nothing_until_accepted_and_then_matches_the_direct_apply() {
    let mut scratch = Scratch::new("style-propose");
    let start = start_file(&mut scratch);
    let direct = scratch.path("direct.adf");
    assert!(cli_style(&start, STYLE_FLAGS, &direct).0);

    let proposed = scratch.path("proposed.adf");
    let mut args = vec!["style", text(&start)];
    args.extend_from_slice(STYLE_FLAGS);
    args.extend_from_slice(&[
        "--propose",
        "--rationale",
        "Highlight the totals",
        "--output",
        text(&proposed),
    ]);
    let (ok, stdout, stderr) = run_cli(&args);
    assert!(ok, "propose failed: {stderr}");
    let receipt: Value = serde_json::from_str(&stdout).unwrap();
    let id = &receipt["proposal"]["id"];
    let id_text = format!("{}:{}", id["counter"], id["actor"]);

    let before = cli_json(&["sheet", text(&proposed), "--format", "json"]);
    assert!(
        cell_at(&before, 0, 0)
            .expect("A1 exists")
            .get("style")
            .is_none(),
        "a proposal changes no content"
    );

    let accepted = scratch.path("accepted.adf");
    let (ok, _, stderr) = run_cli(&[
        "proposals",
        "accept",
        text(&proposed),
        &id_text,
        "--output",
        text(&accepted),
    ]);
    assert!(ok, "accept failed: {stderr}");
    let accepted_json = cli_json(&["sheet", text(&accepted), "--format", "json"]);
    let direct_json = cli_json(&["sheet", text(&direct), "--format", "json"]);
    assert_eq!(
        cell_at(&accepted_json, 0, 0).unwrap()["style"],
        expected_look()
    );
    assert_eq!(
        cell_at(&accepted_json, 0, 0),
        cell_at(&direct_json, 0, 0),
        "the accepted proposal reads back as the direct apply"
    );
}

#[test]
fn mcp_proposes_a_look_that_reads_back_as_the_cli_does_and_survives_a_reopen() {
    let mut scratch = Scratch::new("style-mcp");
    let start = start_file(&mut scratch);
    let start_before = std::fs::read(&start).unwrap();
    let direct = scratch.path("direct.adf");
    assert!(cli_style(&start, STYLE_FLAGS, &direct).0);

    let mut mcp = Mcp::spawn(scratch.root());
    let output = scratch.path("mcp-proposed.adf");
    let proposal = mcp
        .tool(
            "set_style",
            json!({
                "path": text(&start),
                "sheet": 0,
                "scope": {"scope": "cells", "range": "A1:B2"},
                "look": expected_look(),
                "rationale": "Highlight the totals",
                "output": text(&output)
            }),
        )
        .expect("set_style proposes");
    assert!(proposal.get("proposal").is_some(), "{proposal}");
    assert_eq!(
        std::fs::read(&start).unwrap(),
        start_before,
        "the source file is never written"
    );

    // The queue lists it as pending, with the set_style command in it.
    let listed = mcp
        .tool("list_proposals", json!({"path": text(&output)}))
        .expect("list_proposals");
    assert_eq!(listed["proposals"][0]["state"], "pending");
    assert!(
        listed["proposals"][0]["commands"]
            .to_string()
            .contains("set_style")
    );

    // A reviewer accepts it on the CLI. MCP and CLI then read the same cell.
    let id = &proposal["proposal"]["id"];
    let accepted = scratch.path("mcp-accepted.adf");
    let (ok, _, stderr) = run_cli(&[
        "proposals",
        "accept",
        text(&output),
        &format!("{}:{}", id["counter"], id["actor"]),
        "--output",
        text(&accepted),
    ]);
    assert!(ok, "accept failed: {stderr}");
    let via_mcp = mcp
        .tool("sheet", json!({"path": text(&accepted)}))
        .expect("sheet over MCP");
    let via_cli = cli_json(&["sheet", text(&direct), "--format", "json"]);
    assert_eq!(cell_at(&via_mcp, 0, 0), cell_at(&via_cli, 0, 0));
    assert_eq!(cell_at(&via_mcp, 0, 0).unwrap()["style"], expected_look());

    // The look survives a reopen of the accepted file.
    let bytes = std::fs::read(&accepted).unwrap();
    let reopened = Editor::open(&bytes, Some(text(&accepted))).expect("reopen");
    assert_eq!(
        reopened.state()["workbook"]["sheets"][0]["cells"][0]["style"],
        expected_look()
    );
}

#[test]
fn an_unstyled_workbook_reads_back_without_any_style_key() {
    // The `style` key and the run lists appear only for styled cells, so a
    // workbook with no look is the serde form it always was.
    let mut scratch = Scratch::new("style-plain");
    let start = start_file(&mut scratch);
    let sheet = cli_json(&["sheet", text(&start), "--format", "json"]);
    let rendered = sheet.to_string();
    assert!(!rendered.contains("\"style\""), "{rendered}");
    assert!(!rendered.contains("row_styles") && !rendered.contains("column_styles"));
}
