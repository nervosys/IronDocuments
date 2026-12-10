// SPDX-License-Identifier: AGPL-3.0-or-later
//! The M1 exit gate: headless create, edit prose and a cell, save, reopen,
//! search, verify a citation, undo, through the real CLI and MCP surfaces.
//!
//! Every flow runs through both surfaces against the same assertions, from a
//! fresh file each time. Each step is timed. With `IRON_WRITE_DOC=1` the timing
//! table and the limits this gate found are written to
//! `docs/implementation/M1_EXIT_GATE.md`; otherwise they are only printed.
//!
//! Creation uses the writers: prose through `convert --to adf` or `--to docx`,
//! and a workbook through `writer::xlsx`, because `convert` cannot make an xlsx
//! from delimited text. That creation step is the one place a surface is not
//! driven, and the doc records it.

mod support;

use irondocuments::sheet::{Cell, Sheet, Value as CellValue, Workbook};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;
use support::{Cli, Mcp, Scratch, Surface, receipt, text_of};

/// Three prose sections. A markdown or docx import opens as one section, so a
/// later-section edit needs this source.
const SECTIONED_HTML: &[u8] = b"<html><body>\
<section><p>Alpha one.</p><p>Alpha two.</p></section>\
<section><p>Beta one.</p><p>Beta two.</p></section>\
<section><p>Gamma one.</p><p>Gamma two.</p></section>\
</body></html>";

const MARKDOWN: &[u8] = b"# Forecast\n\nOriginal forecast for the region.\n";

/// Rows and columns of the large workbook: 100,000 numeric cells.
const LARGE_ROWS: u32 = 1000;
const LARGE_COLUMNS: u32 = 100;

#[derive(Default)]
struct Timings {
    rows: Vec<(String, String, String, f64)>,
    /// Revision tokens by flow and step, with the surface that reported each.
    /// The token is clock-free, so every surface must report the same one for
    /// the same flow. Carried here so the cross-process check travels with the
    /// timings, which every flow already takes.
    tokens: BTreeMap<String, (&'static str, Value)>,
}

impl Timings {
    /// Record `token` for `key`, or require it to equal what an earlier surface
    /// reported for the same key.
    fn agree(&mut self, key: String, who: &'static str, token: &Value) {
        match self.tokens.get(&key) {
            Some((first, expected)) => assert_eq!(
                expected, token,
                "{who} reports a different revision token for {key} than {first}"
            ),
            None => {
                self.tokens.insert(key, (who, token.clone()));
            }
        }
    }

    fn time<T>(&mut self, fixture: &str, surface: &str, step: &str, work: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let value = work();
        let millis = start.elapsed().as_secs_f64() * 1000.0;
        self.rows.push((
            fixture.to_string(),
            surface.to_string(),
            step.to_string(),
            millis,
        ));
        value
    }

    fn table(&self) -> String {
        let mut out =
            String::from("| Fixture | Surface | Step | Wall time (ms) |\n|---|---|---|---:|\n");
        for (fixture, surface, step, millis) in &self.rows {
            out.push_str(&format!(
                "| {fixture} | {surface} | {step} | {millis:.1} |\n"
            ));
        }
        out
    }
}

fn replace_request(base: &Value, target: &Value, text: &str) -> Value {
    json!({
        "base_revision": base,
        "commands": [{
            "command": "replace_block",
            "target": target,
            "block": { "block": "paragraph", "content": [{ "inline": "run", "text": text }] }
        }]
    })
}

fn undo_request(base: &Value, transaction: &Value) -> Value {
    json!({ "base_revision": base, "commands": [{ "command": "undo", "transaction": transaction }] })
}

fn section(state: &Value, index: u32) -> &Value {
    state["sections"]
        .as_array()
        .expect("sections is a list")
        .iter()
        .find(|s| s["section"] == json!(index))
        .unwrap_or_else(|| panic!("no section {index} in the state"))
}

fn hits(response: &Value) -> Vec<Value> {
    response["hits"].as_array().cloned().unwrap_or_default()
}

/// One prose fixture: its source, the format it is converted to, and the block
/// that the flow edits.
#[derive(Clone, Copy)]
struct ProseCase<'a> {
    fixture: &'a str,
    source: &'a Path,
    created_as: &'a str,
    section_index: u32,
    block_index: usize,
}

/// Run a prose flow: convert a source to its native form, then edit a block
/// in `section`, reopen, search, verify, undo, reopen, and refuse a stale batch.
fn prose_flow(
    surface: &mut dyn Surface,
    scratch: &mut Scratch,
    timings: &mut Timings,
    case: &ProseCase,
) {
    let ProseCase {
        fixture,
        source,
        created_as,
        section_index,
        block_index,
    } = *case;
    let who = surface.label();
    let created = scratch.path(&format!("created.{created_as}"));
    // The same text on every surface: the revision token is compared across
    // surfaces, so the edit must be identical content.
    let edited_text = format!("Edited in section {section_index}.");
    timings.time(fixture, who, "create (convert)", || {
        surface
            .convert(source, created_as, &created)
            .expect("create")
    });

    let st0 = timings.time(fixture, who, "state: open created", || {
        surface.state(&created).expect("state")
    });
    timings.agree(format!("{fixture} / open created"), who, &st0["revision"]);
    let block = &section(&st0, section_index)["blocks"][block_index];
    let target = block[0].clone();
    let original_text = text_of(&block[1]);

    let edit = scratch.path("edited.adf");
    let request = replace_request(&st0["revision"], &target, &edited_text);
    let resp1 = timings.time(fixture, who, "transact: replace_block + save", || {
        surface.transact(&created, &request, &edit).expect("edit")
    });
    let r1 = receipt(&resp1).clone();
    assert_eq!(r1["replayed"], json!(false));
    assert_eq!(
        r1["changed_nodes"],
        json!([target]),
        "{who}: the edit names the block it changed"
    );
    timings.agree(format!("{fixture} / edit"), who, &r1["revision"]);

    let st1 = timings.time(fixture, who, "state: reopen after save", || {
        surface.state(&edit).expect("reopen")
    });
    assert_eq!(
        st1["revision"], r1["revision"],
        "{who}: revision survives reopen"
    );
    assert!(text_of(section(&st1, section_index)).contains(&edited_text));

    let found = timings.time(fixture, who, "search: edited text", || {
        surface.search(&edit, &edited_text).expect("search")
    });
    let found = hits(&found);
    assert!(
        found
            .iter()
            .any(|h| h["section"] == json!(section_index) && h["node"] == target),
        "{who}: search finds the edit at its section and node: {found:?}"
    );

    let verdict = timings.time(fixture, who, "verify: citation by node", || {
        surface
            .verify_node(&edit, &edited_text, &target)
            .expect("verify")
    });
    assert_eq!(verdict["status"], "matched", "{who}: {verdict}");
    assert_eq!(verdict["provenance"]["edited_since_import"], json!(true));

    let undone = scratch.path("undone.adf");
    let undo = undo_request(&st1["revision"], &r1["transaction"]);
    let resp2 = timings.time(fixture, who, "transact: undo + save", || {
        surface.transact(&edit, &undo, &undone).expect("undo")
    });
    let r2 = receipt(&resp2).clone();
    assert_eq!(r2["changed_nodes"], json!([target]));
    timings.agree(format!("{fixture} / undo"), who, &r2["revision"]);

    let st2 = timings.time(fixture, who, "state: reopen after undo", || {
        surface.state(&undone).expect("reopen undone")
    });
    assert_eq!(
        st2["revision"], r2["revision"],
        "{who}: undo revision survives reopen"
    );
    assert_eq!(
        st2["sections"], st0["sections"],
        "{who}: undo restores every section"
    );

    let gone = timings.time(fixture, who, "search: undone text absent", || {
        surface.search(&undone, &edited_text).expect("search")
    });
    assert!(
        hits(&gone).is_empty(),
        "{who}: the undone text is no longer found"
    );
    let back = timings.time(fixture, who, "search: original text back", || {
        surface.search(&undone, &original_text).expect("search")
    });
    assert!(
        hits(&back)
            .iter()
            .any(|h| h["section"] == json!(section_index)),
        "{who}: the original text is found again"
    );
    let verdict = timings.time(fixture, who, "verify: original text after undo", || {
        surface
            .verify_node(&undone, &original_text, &target)
            .expect("verify")
    });
    assert_eq!(verdict["status"], "matched", "{who}: {verdict}");

    let refused_out = scratch.path("refused.adf");
    let stale = replace_request(&st0["revision"], &target, "Stale batch.");
    let refusal = timings.time(fixture, who, "transact: stale base refused", || {
        surface.transact(&undone, &stale, &refused_out)
    });
    assert!(refusal.is_err(), "{who}: a stale base_revision is refused");
    assert!(
        !refused_out.exists(),
        "{who}: a refused batch writes nothing"
    );

    let st3 = timings.time(
        fixture,
        who,
        "state: revision stable on second reopen",
        || surface.state(&undone).expect("reopen again"),
    );
    assert_eq!(
        st3["revision"], st2["revision"],
        "{who}: revision token is stable"
    );
}

/// Run a workbook flow: set one typed cell, save, reopen, search, undo, reopen,
/// and refuse a stale batch. Cells have no citation identity, so there is no
/// verify step for them; the doc records that as a limit.
fn workbook_flow(
    surface: &mut dyn Surface,
    scratch: &mut Scratch,
    timings: &mut Timings,
    fixture: &str,
    created: &Path,
    row: u32,
    column: u32,
) {
    let who = surface.label();
    // Identical on every surface, for the same reason as the prose edit.
    let text = format!("M1GATE-{fixture}");
    let st0 = timings.time(fixture, who, "state: open created", || {
        surface.state(created).expect("state")
    });
    assert!(
        st0["workbook"].is_object(),
        "{who}: a workbook opens as typed cells"
    );
    timings.agree(format!("{fixture} / open created"), who, &st0["revision"]);
    let original_cell = cell_at(&st0, row, column).cloned();

    let edit = scratch.path("cell-edited.adf");
    let request = json!({
        "base_revision": st0["revision"],
        "commands": [{
            "command": "set_cell",
            "sheet": 0,
            "cell": { "row": row, "column": column, "value": { "type": "text", "value": text } }
        }]
    });
    let resp1 = timings.time(fixture, who, "transact: set_cell + save", || {
        surface
            .transact(created, &request, &edit)
            .expect("edit cell")
    });
    let r1 = receipt(&resp1).clone();
    assert_eq!(
        r1["changed_cells"],
        json!([[0, row, column]]),
        "{who}: the receipt names the cell"
    );
    timings.agree(format!("{fixture} / edit"), who, &r1["revision"]);

    let st1 = timings.time(fixture, who, "state: reopen after save", || {
        surface.state(&edit).expect("reopen")
    });
    assert_eq!(
        st1["revision"], r1["revision"],
        "{who}: revision survives reopen"
    );
    let now = cell_at(&st1, row, column).expect("edited cell present");
    assert_eq!(now["value"]["value"], json!(text));

    let found = timings.time(fixture, who, "search: edited cell text", || {
        surface.search(&edit, &text).expect("search")
    });
    assert!(
        !hits(&found).is_empty(),
        "{who}: search finds the edited cell"
    );

    let undone = scratch.path("cell-undone.adf");
    let undo = undo_request(&st1["revision"], &r1["transaction"]);
    let resp2 = timings.time(fixture, who, "transact: undo + save", || {
        surface.transact(&edit, &undo, &undone).expect("undo cell")
    });
    let r2 = receipt(&resp2).clone();
    timings.agree(format!("{fixture} / undo"), who, &r2["revision"]);

    let st2 = timings.time(fixture, who, "state: reopen after undo", || {
        surface.state(&undone).expect("reopen undone")
    });
    assert_eq!(
        st2["revision"], r2["revision"],
        "{who}: undo revision survives reopen"
    );
    assert_eq!(
        cell_at(&st2, row, column).cloned(),
        original_cell,
        "{who}: the undone cell is back to its original content"
    );

    let gone = timings.time(fixture, who, "search: undone cell text absent", || {
        surface.search(&undone, &text).expect("search")
    });
    assert!(
        hits(&gone).is_empty(),
        "{who}: the undone cell text is no longer found"
    );

    let refused_out = scratch.path("cell-refused.adf");
    let stale = json!({
        "base_revision": st0["revision"],
        "commands": [{
            "command": "set_cell", "sheet": 0,
            "cell": { "row": row, "column": column, "value": { "type": "text", "value": "stale" } }
        }]
    });
    let refusal = timings.time(fixture, who, "transact: stale base refused", || {
        surface.transact(&undone, &stale, &refused_out)
    });
    assert!(refusal.is_err(), "{who}: a stale base_revision is refused");
    assert!(
        !refused_out.exists(),
        "{who}: a refused batch writes nothing"
    );
}

fn cell_at(state: &Value, row: u32, column: u32) -> Option<&Value> {
    state["workbook"]["sheets"][0]["cells"]
        .as_array()?
        .iter()
        .find(|cell| cell["row"] == json!(row) && cell["column"] == json!(column))
}

fn small_workbook() -> Workbook {
    let mut sheet = Sheet::new("Budget");
    sheet.set(Cell::new(0, 0, CellValue::Text("Item".into())));
    sheet.set(Cell::new(0, 1, CellValue::Text("Amount".into())));
    for row in 1..=20 {
        sheet.set(Cell::new(row, 0, CellValue::Text(format!("Line {row}"))));
        sheet.set(Cell::new(row, 1, CellValue::Number(f64::from(row) * 10.0)));
    }
    Workbook {
        styles: Default::default(),
        sheets: vec![sheet],
        defined_names: vec![],
        import_notes: Vec::new(),
        date_1904: false,
    }
}

fn large_workbook() -> Workbook {
    let mut sheet = Sheet::new("Grid");
    for row in 0..LARGE_ROWS {
        for column in 0..LARGE_COLUMNS {
            sheet.set(Cell::new(
                row,
                column,
                CellValue::Number(f64::from(row * LARGE_COLUMNS + column)),
            ));
        }
    }
    Workbook {
        styles: Default::default(),
        sheets: vec![sheet],
        defined_names: vec![],
        import_notes: Vec::new(),
        date_1904: false,
    }
}

fn gate_prose(surfaces: &mut [Box<dyn Surface>], timings: &mut Timings, scratch: &mut Scratch) {
    let markdown = scratch.path("source.md");
    std::fs::write(&markdown, MARKDOWN).unwrap();
    let html = scratch.path("source.html");
    std::fs::write(&html, SECTIONED_HTML).unwrap();
    for surface in surfaces.iter_mut() {
        prose_flow(
            surface.as_mut(),
            scratch,
            timings,
            &ProseCase {
                fixture: "prose: markdown to docx (1 section)",
                source: &markdown,
                created_as: "docx",
                section_index: 0,
                block_index: 1,
            },
        );
        prose_flow(
            surface.as_mut(),
            scratch,
            timings,
            &ProseCase {
                fixture: "prose: 3-section HTML to ADF",
                source: &html,
                created_as: "adf",
                section_index: 2,
                block_index: 0,
            },
        );
    }
}

fn gate_workbook(
    surfaces: &mut [Box<dyn Surface>],
    timings: &mut Timings,
    scratch: &mut Scratch,
    fixture: &str,
    book: &Workbook,
    row: u32,
    column: u32,
) {
    let created = scratch.path(&format!("{fixture}.xlsx"));
    let bytes = timings.time(fixture, "library", "create (writer::xlsx)", || {
        irondocuments::writer::xlsx(book).expect("write workbook")
    });
    std::fs::write(&created, bytes).unwrap();
    for surface in surfaces.iter_mut() {
        workbook_flow(
            surface.as_mut(),
            scratch,
            timings,
            fixture,
            &created,
            row,
            column,
        );
    }
}

fn gate_surfaces(scratch: &Scratch) -> Vec<Box<dyn Surface>> {
    vec![
        Box::new(Cli::new(scratch)),
        Box::new(Mcp::spawn(scratch.root())),
    ]
}

#[test]
fn m1_gate_prose_and_workbook_through_cli_and_mcp() {
    let mut scratch = Scratch::new("m1-gate");
    let mut timings = Timings::default();
    let mut surfaces = gate_surfaces(&scratch);
    gate_prose(&mut surfaces, &mut timings, &mut scratch);
    gate_workbook(
        &mut surfaces,
        &mut timings,
        &mut scratch,
        "workbook: small (21 rows)",
        &small_workbook(),
        10,
        1,
    );
    gate_workbook(
        &mut surfaces,
        &mut timings,
        &mut scratch,
        "workbook: 100k cells",
        &large_workbook(),
        500,
        50,
    );
    drop(surfaces);

    let table = timings.table();
    println!("{table}");
    if std::env::var("IRON_WRITE_DOC").as_deref() == Ok("1") {
        write_doc(&table);
    }
}

fn write_doc(table: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/implementation/M1_EXIT_GATE.md");
    let body = format!(
        "# M1 exit gate: measured results\n\n\
Generated by `IRON_WRITE_DOC=1 cargo test --test m1_exit_gate -- --nocapture`\n\
(`tests/m1_exit_gate.rs`). The times are wall-clock on the machine that ran\n\
them, through a debug build of `irondoc`; each CLI step is one process and\n\
each MCP step is one JSON-RPC call to a single `irondoc mcp` process.\n\n\
## Result\n\n\
All flows pass on both surfaces: create, edit a prose block (including a\n\
block in a later section) or a cell, save, reopen from disk, search for the\n\
edited text, verify the citation by node id, undo, reopen, confirm the undone\n\
content, confirm the revision token is identical on reopen and between the CLI\n\
and MCP processes for the same flow, and confirm a stale\n\
`base_revision` is refused without writing a file.\n\n\
## Timings\n\n{table}\n\
## Limits the gate found\n\n{}\n",
        LIMITS
            .iter()
            .map(|l| format!("- {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    std::fs::write(&path, body).expect("write M1_EXIT_GATE.md");
    println!("wrote {}", path.display());
}

/// What the gate cannot do yet, measured or read from the code. Kept with the
/// test so the doc is regenerated with the numbers it describes.
const LIMITS: &[&str] = &[
    "A markdown or docx import is one prose section. A later-section edit needs \
an HTML source with `<section>` elements (converted to ADF); writing that \
multi-section prose to docx flattens it into one section.",
    "The CLI cannot create a workbook: `convert` refuses delimited text (\"has no \
cell model yet\"). Workbooks are created through `writer::xlsx` in the library, \
so creation is the one step the gate does not drive through a surface.",
    "Cells have no citation identity. `verify` checks prose blocks by node id \
only, so a cell edit has no verify step and no citation can name a cell.",
    "Search hits in a workbook are whole rows (block = row index, text = the row's \
cells joined), with `node` null. A hit cannot name a cell address.",
    "There is no undo tool. Undo is a command inside `execute_transaction` (MCP) \
or `transaction` (CLI), and the caller must keep the transaction id from the \
receipt; the CLI has no history listing beyond `state`.",
    "There is no save step. Every transaction writes a new ADF output and leaves \
its source untouched, so a chain of edits needs a new output path per step.",
    "Still not addressable, per the roadmap: nested blocks inside tables and lists \
(a table is replaced whole), sections empty at import, runs, styles, comments, \
assets and metadata.",
    "Each CLI or MCP call re-parses the whole file, and `state` serializes every \
cell; at 100k cells every step pays for the full workbook (see the timings).",
];
