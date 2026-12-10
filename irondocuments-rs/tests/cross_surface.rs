// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cross-surface equivalence. The same starting file, actor, base revision and
//! command lists, applied through the library, the CLI and MCP, must produce
//! the same receipts, complete revision tokens, operation logs and materialized
//! content. The reader crate runs the identical scenario in
//! `apps/reader/tests/cross_surface.rs` and is held to the same golden file.
//!
//! The scenario and the canonical form live in `tests/support/scenario.rs`,
//! which both crates compile. See `docs/implementation/CROSS_SURFACE.md` for the
//! command-by-surface table.
//!
//! Regenerate the golden file with `IRON_UPDATE_GOLDEN=1 cargo test --test
//! cross_surface`. It is written only from the library's result, and only after
//! every surface has agreed with it.

#[path = "support/scenario.rs"]
mod scenario;
mod support;

use irondocuments::adf::AdfDoc;
use irondocuments::command::EditAuthority;
use irondocuments::editing::{self, Editor};
use scenario::{Driver, LaneRun, View, load_scenario, log_shape, run_lane, view_from_state};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use support::{Cli, Mcp, Scratch, Surface};

fn manifest() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// The scenario, its starting files and its golden result.
fn fixtures() -> PathBuf {
    manifest().join("tests/cross_surface")
}

/// The library's `Editor`, driven the way the CLI drives it: each transaction
/// is saved to bytes and the editor is reopened from them.
struct Library {
    name: String,
    bytes: Vec<u8>,
    editor: Option<Editor>,
}

impl Driver for Library {
    fn label(&self) -> &'static str {
        "library"
    }

    fn open(&mut self, path: &Path) -> View {
        self.bytes = std::fs::read(path).expect("read start file");
        self.name = path.file_name().unwrap().to_string_lossy().into_owned();
        let editor = Editor::open(&self.bytes, Some(&self.name)).expect("library opens start");
        let view = view_from_state(&editor.state());
        self.editor = Some(editor);
        view
    }

    fn apply(&mut self, request: &Value) -> Result<Value, String> {
        let editor = self.editor.as_mut().expect("opened");
        let actor = editor.agent_actor();
        let authority = EditAuthority {
            actor: actor.id,
            can_edit: true,
        };
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let transaction = editing::request(request, actor.id, timestamp).map_err(|r| r.because)?;
        let changes = editor
            .execute(actor, authority, transaction)
            .map_err(|r| r.because)?;
        let bytes = editor.save(&self.name).map_err(|e| e.to_string())?;
        self.editor = Some(Editor::open(&bytes, Some(&self.name)).map_err(|e| e.to_string())?);
        self.bytes = bytes;
        Ok(serde_json::to_value(changes).expect("receipt serializes"))
    }

    fn log_shape(&mut self) -> Value {
        let log = AdfDoc::open(&self.bytes)
            .expect("saved bytes are ADF")
            .oplog()
            .expect("saved ADF has a log");
        log_shape(&log)
    }

    fn view(&mut self) -> View {
        view_from_state(&self.editor.as_ref().expect("opened").state())
    }
}

/// A surface reached through `Surface`: one process per CLI command, or one
/// MCP session. Each applied step writes a new ADF, and the next step's source
/// is that file, as a client chaining edits would have it.
struct Via {
    surface: Box<dyn Surface>,
    root: PathBuf,
    chain: PathBuf,
    outputs: u32,
}

impl Driver for Via {
    fn label(&self) -> &'static str {
        "surface"
    }

    fn open(&mut self, path: &Path) -> View {
        self.chain = path.to_path_buf();
        view_from_state(&self.surface.state(path).expect("state of the start file"))
    }

    fn apply(&mut self, request: &Value) -> Result<Value, String> {
        self.outputs += 1;
        let output = self.root.join(format!("step-{:03}.adf", self.outputs));
        match self.surface.transact(&self.chain, request, &output) {
            Ok(response) => {
                self.chain = output;
                Ok(response["receipt"].clone())
            }
            Err(message) => {
                // The CLI wraps every error in its `Error: Unsupported:` envelope.
                // The refusal itself is the same text on every surface, so the
                // envelope is removed here and nowhere else.
                let because = if self.surface.label() == "CLI" {
                    message
                        .strip_prefix("Unsupported: ")
                        .unwrap_or(&message)
                        .to_string()
                } else {
                    message
                };
                Err(because)
            }
        }
    }

    fn log_shape(&mut self) -> Value {
        let bytes = std::fs::read(&self.chain).expect("read chain file");
        let log = AdfDoc::open(&bytes)
            .expect("chain file is ADF")
            .oplog()
            .expect("chain file has a log");
        log_shape(&log)
    }

    fn view(&mut self) -> View {
        view_from_state(&self.surface.state(&self.chain).expect("state of the chain"))
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Library,
    Cli,
    Mcp,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Library => "library",
            Kind::Cli => "CLI",
            Kind::Mcp => "MCP",
        }
    }
}

/// The starting workbook: a small ledger with one formula, written by the
/// library's own xlsx writer. Our writer stamps no author, which is why this
/// file is committed and the Office-made fixtures under `tests/fixtures` are not.
fn start_workbook() -> irondocuments::sheet::Workbook {
    use irondocuments::sheet::{Cell, Sheet, Value as CellValue, Workbook};
    let mut sheet = Sheet::new("Ledger");
    sheet.set(Cell::new(0, 0, CellValue::Text("Label".into())));
    sheet.set(Cell::new(0, 1, CellValue::Text("Value".into())));
    for (row, (label, amount)) in [("Rent", 1200.0), ("Food", 450.0), ("Travel", 90.0)]
        .into_iter()
        .enumerate()
    {
        sheet.set(Cell::new(row as u32 + 1, 0, CellValue::Text(label.into())));
        sheet.set(Cell::new(row as u32 + 1, 1, CellValue::Number(amount)));
    }
    sheet.set(Cell::new(4, 0, CellValue::Text("Total".into())));
    sheet.set(Cell::computed(4, 1, "B2+B3+B4", CellValue::Number(1740.0)));
    Workbook {
        styles: Default::default(),
        sheets: vec![sheet],
        defined_names: vec![],
        import_notes: Vec::new(),
        date_1904: false,
    }
}

/// Copy each lane's starting file into the scratch directory. MCP serves only
/// its scratch root, so every surface starts from the same copy in the same
/// place.
fn stage(scratch: &Scratch, scenario: &Value) {
    for lane in ["prose", "workbook"] {
        let start = scenario[lane]["start"].as_str().expect("start path");
        let target = scratch.root().join(start);
        std::fs::copy(fixtures().join(start), &target).expect("stage start file");
    }
}

fn run_on(kind: Kind, scenario: &Value, lane: &str) -> LaneRun {
    let scratch = Scratch::new("cross-surface");
    stage(&scratch, scenario);
    let root = scratch.root().to_path_buf();
    let mut driver: Box<dyn Driver> = match kind {
        Kind::Library => Box::new(Library {
            name: String::new(),
            bytes: Vec::new(),
            editor: None,
        }),
        Kind::Cli => Box::new(Via {
            surface: Box::new(Cli::new(&scratch)),
            root: root.clone(),
            chain: root.clone(),
            outputs: 0,
        }),
        Kind::Mcp => Box::new(Via {
            surface: Box::new(Mcp::spawn(&root)),
            root: root.clone(),
            chain: root.clone(),
            outputs: 0,
        }),
    };
    let run = run_lane(driver.as_mut(), scenario, lane, scratch.root());
    drop(driver);
    run
}

/// The file the verification cases are asked about. The sectioned fixture is
/// converted to ADF, then edited: an insertion above, a replacement and a
/// deletion. The nodes that history fixes are returned by name.
fn verify_fixture() -> (Vec<u8>, Value) {
    let html = std::fs::read(fixtures().join("sectioned.html")).expect("read sectioned.html");
    let document = irondocuments::document::Document::open_with_hint(&html, Some("sectioned.html"))
        .expect("open sectioned.html");
    let converted = irondocuments::agent_ops::convert(&document, "sectioned.html", "adf")
        .expect("convert sectioned.html to ADF");
    let mut editor = Editor::open(&converted, Some("verify.adf")).expect("open converted ADF");
    let before = editor.state();
    let id = |section: usize, block: usize| before["sections"][section]["blocks"][block][0].clone();
    let nodes = json!({
        "alpha_one": id(0, 0),
        "alpha_two": id(0, 1),
        "beta_one": id(1, 0),
        "gamma_one": id(2, 0),
    });
    let commands = [
        json!({"command": "insert_block", "after": null, "section": 0,
               "block": irondocuments::doc::Block::paragraph("Inserted first.")}),
        json!({"command": "replace_block", "target": nodes["alpha_two"],
               "block": irondocuments::doc::Block::paragraph("Alpha two, revised.")}),
        json!({"command": "delete_block", "target": nodes["beta_one"]}),
    ];
    for command in commands {
        let actor = editor.agent_actor();
        let authority = EditAuthority {
            actor: actor.id,
            can_edit: true,
        };
        let value = json!({"base_revision": editor.state()["revision"], "commands": [command]});
        let transaction = editing::request(&value, actor.id, 1).expect("verify fixture request");
        editor
            .execute(actor, authority, transaction)
            .expect("verify fixture edit applies");
    }
    (editor.save("verify.adf").expect("save verify.adf"), nodes)
}

/// Each verification case: the file, the quotation, the node, and either the
/// verdict every surface must give or the refusal every surface must give.
fn verify_cases(nodes: &Value) -> Vec<Value> {
    vec![
        json!({"name": "matched_after_an_insertion_above", "file": "verify.adf",
               "text": "Alpha one.", "node": nodes["alpha_one"]}),
        json!({"name": "matched_after_an_edit", "file": "verify.adf",
               "text": "Alpha two, revised.", "node": nodes["alpha_two"]}),
        json!({"name": "drifted_from_the_import_text", "file": "verify.adf",
               "text": "Alpha two.", "node": nodes["alpha_two"]}),
        json!({"name": "deleted", "file": "verify.adf",
               "text": "Beta one.", "node": nodes["beta_one"]}),
        json!({"name": "unknown_node", "file": "verify.adf",
               "text": "Alpha one.", "node": {"counter": 999, "actor": 1}}),
        json!({"name": "search_hit_verifies", "file": "verify.adf",
               "text": "Gamma one.", "node": nodes["gamma_one"]}),
        json!({"name": "refused_not_adf", "file": "sectioned.html",
               "text": "Alpha one.", "node": nodes["alpha_one"],
               "refused": "only ADF documents carry provenance"}),
        json!({"name": "refused_malformed_node", "file": "verify.adf",
               "text": "Alpha one.", "node": {"counter": "one", "actor": 1},
               "refused": "node"}),
    ]
}

/// One surface's answer to a verification: the verdict, or its refusal text.
type Answer = Result<Value, String>;

/// The library's answer, through the same function the CLI and MCP call.
fn library_answer(bytes: &[u8], text: &str, node: &Value) -> Answer {
    let id = serde_json::from_value::<irondocuments::id::NodeId>(node.clone())
        .map_err(|e| format!("node must be {{\"counter\": n, \"actor\": n}}: {e}"))?;
    irondocuments::agent_ops::verify_node(bytes, text, id).map_err(|e| e.to_string())
}

/// Hold one surface's answer to a case: the golden verdict exactly, or a refusal
/// whose text contains the case's refusal phrase. Wording may differ between
/// surfaces around that phrase, so the phrase is what must match.
fn expect_answer(surface: &str, case: &Value, answer: Answer) {
    let name = case["name"].as_str().unwrap();
    match case.get("refused").and_then(Value::as_str) {
        Some(reason) => {
            let message =
                answer.expect_err(&format!("{surface} answered {name} instead of refusing"));
            assert!(
                message.contains(reason),
                "{surface} refused {name} with `{message}`, not with `{reason}`"
            );
        }
        None => {
            let verdict = answer.unwrap_or_else(|e| panic!("{surface} refused {name}: {e}"));
            assert_eq!(
                verdict, case["verdict"],
                "{surface} disagrees with the golden verdict for {name}"
            );
        }
    }
}

/// Verify by node on the library, the CLI and MCP, and hold each to
/// `verify_golden.json`. A search hit's node is also checked on every surface,
/// because a citation is only as good as the identity search hands back.
/// Regenerate with `IRON_UPDATE_GOLDEN=1`, which writes `verify.adf` too.
#[test]
fn verify_by_node_agrees_across_library_cli_and_mcp() {
    if std::env::var("IRON_UPDATE_GOLDEN").as_deref() == Ok("1") {
        let (bytes, nodes) = verify_fixture();
        std::fs::write(fixtures().join("verify.adf"), &bytes).expect("write verify.adf");
        let html = std::fs::read(fixtures().join("sectioned.html")).expect("read sectioned.html");
        let mut cases = verify_cases(&nodes);
        for case in &mut cases {
            let file = if case["file"] == "verify.adf" {
                &bytes
            } else {
                &html
            };
            let answer = library_answer(file, case["text"].as_str().unwrap(), &case["node"]);
            match case
                .get("refused")
                .and_then(Value::as_str)
                .map(str::to_string)
            {
                Some(reason) => {
                    let message = answer.expect_err("the library must refuse this case");
                    assert!(
                        message.contains(&reason),
                        "library refused with `{message}`"
                    );
                }
                None => case["verdict"] = answer.expect("the library verifies this case"),
            }
        }
        let golden = json!({
            "file": "verify.adf",
            "search": { "query": "Gamma", "node": nodes["gamma_one"] },
            "cases": cases,
        });
        let golden_path = fixtures().join("verify_golden.json");
        std::fs::write(&golden_path, format!("{}\n", show(&golden))).expect("write verify golden");
        println!("wrote {}", golden_path.display());
    }

    let golden: Value = serde_json::from_str(
        &std::fs::read_to_string(fixtures().join("verify_golden.json"))
            .expect("verify_golden.json is missing; run with IRON_UPDATE_GOLDEN=1"),
    )
    .expect("verify_golden.json is JSON");
    let file_name = golden["file"].as_str().unwrap();
    let query = golden["search"]["query"].as_str().unwrap();
    let cases = golden["cases"].as_array().unwrap();

    let scratch = Scratch::new("verify-node");
    for name in [file_name, "sectioned.html"] {
        std::fs::copy(fixtures().join(name), scratch.root().join(name)).expect("stage verify file");
    }
    let root = scratch.root().to_path_buf();

    // The library first: it is the reference the golden file records.
    let adf = std::fs::read(root.join(file_name)).expect("read verify.adf");
    let document = irondocuments::document::Document::open_with_hint(&adf, Some(file_name))
        .expect("open verify.adf");
    let hits = irondocuments::agent_ops::search(&adf, &document, query).expect("library search");
    assert_eq!(
        hits["hits"][0]["node"], golden["search"]["node"],
        "library search"
    );
    for case in cases {
        let bytes =
            std::fs::read(root.join(case["file"].as_str().unwrap())).expect("read case file");
        let answer = library_answer(&bytes, case["text"].as_str().unwrap(), &case["node"]);
        expect_answer("library", case, answer);
    }

    let mut surfaces: Vec<Box<dyn Surface>> =
        vec![Box::new(Cli::new(&scratch)), Box::new(Mcp::spawn(&root))];
    for surface in surfaces.iter_mut() {
        let label = surface.label();
        let hits = surface
            .search(&root.join(file_name), query)
            .unwrap_or_else(|e| panic!("{label} search: {e}"));
        assert_eq!(
            hits["hits"][0]["node"], golden["search"]["node"],
            "{label} search names a different node"
        );
        for case in cases {
            let file = root.join(case["file"].as_str().unwrap());
            let answer = surface.verify_node(&file, case["text"].as_str().unwrap(), &case["node"]);
            expect_answer(label, case, answer);
        }
    }
}

fn show(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap()
}

#[test]
fn every_surface_agrees_with_the_library_and_the_golden_file() {
    if std::env::var("IRON_UPDATE_GOLDEN").as_deref() == Ok("1") {
        let bytes = irondocuments::writer::xlsx(&start_workbook()).expect("write start workbook");
        std::fs::write(fixtures().join("start.xlsx"), bytes).expect("write start.xlsx");
    }
    let scenario = load_scenario(&fixtures());
    let mut golden = serde_json::Map::new();
    for lane in ["prose", "workbook"] {
        let runs: Vec<(Kind, LaneRun)> = [Kind::Library, Kind::Cli, Kind::Mcp]
            .into_iter()
            .map(|kind| (kind, run_on(kind, &scenario, lane)))
            .collect();

        let reference = &runs[0].1.canon;
        for (kind, run) in &runs[1..] {
            assert_eq!(
                show(&run.canon),
                show(reference),
                "{} diverges from the library on the {lane} lane",
                kind.name()
            );
        }

        golden.insert(lane.to_string(), reference.clone());
    }

    let golden_path = fixtures().join("golden.json");
    let golden = Value::Object(golden);
    if std::env::var("IRON_UPDATE_GOLDEN").as_deref() == Ok("1") {
        std::fs::write(&golden_path, format!("{}\n", show(&golden))).expect("write golden");
        println!("wrote {}", golden_path.display());
    } else {
        let recorded: Value = serde_json::from_str(
            &std::fs::read_to_string(&golden_path)
                .expect("golden.json is missing; run with IRON_UPDATE_GOLDEN=1"),
        )
        .expect("golden.json is JSON");
        assert_eq!(
            show(&golden),
            show(&recorded),
            "the library result no longer matches golden.json"
        );
    }
}

/// The same edit, previewed or proposed: CLI preview, MCP preview, the stored
/// proposal an MCP propose leaves, and the golden file the reader is also held
/// to must all show one effect. Regenerate with `IRON_UPDATE_GOLDEN=1`.
#[test]
fn a_preview_and_a_proposal_show_the_same_effect_on_every_surface() {
    let mut scratch = Scratch::new("cross-surface-preview");
    let file = scratch.root().join("sectioned.html");
    std::fs::copy(fixtures().join("sectioned.html"), &file).expect("stage the start file");
    let path = file.to_str().expect("scratch path");

    let mut cli = Cli::new(&scratch);
    let state = cli.state(&file).expect("state of the start file");
    let request = serde_json::json!({
        "base_revision": state["revision"],
        "commands": [{"command": "replace_block", "target": state["sections"][2]["blocks"][0][0],
            "block": {"block": "paragraph", "content": [{"inline": "run", "text": "Previewed."}]}}],
    });
    let request_path = scratch.path("preview.json");
    std::fs::write(&request_path, request.to_string()).expect("write the request");

    let (ok, stdout, stderr) = support::run_cli(&[
        "transaction",
        path,
        "--request",
        request_path.to_str().expect("request path"),
        "--preview",
    ]);
    assert!(ok, "{stderr}");
    let preview: Value =
        serde_json::from_str::<Value>(&stdout).expect("preview JSON")["preview"].clone();
    let effect =
        |preview: &Value| serde_json::json!({"diff": preview["diff"], "blocks": preview["blocks"]});
    assert!(effect(&preview)["diff"].is_array(), "{preview}");

    let mut mcp = Mcp::spawn(scratch.root());
    let by_mcp = mcp
        .tool(
            "preview_transaction",
            serde_json::json!({"path": path, "transaction": request}),
        )
        .expect("MCP previews");
    assert_eq!(
        show(&effect(&by_mcp["preview"])),
        show(&effect(&preview)),
        "MCP preview"
    );

    let proposed = scratch.root().join("proposed.adf");
    mcp.tool(
        "propose_transaction",
        serde_json::json!({"path": path, "transaction": request, "output": proposed.to_str(),
            "rationale": "cross-surface"}),
    )
    .expect("MCP proposes");
    let (ok, stdout, stderr) = support::run_cli(&["proposals", "list", proposed.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    let listed: Value = serde_json::from_str(&stdout).expect("proposal list JSON");
    let id = &listed["proposals"][0]["id"];
    let spec = format!("{}:{}", id["counter"], id["actor"]);
    let (ok, stdout, stderr) =
        support::run_cli(&["proposals", "show", proposed.to_str().unwrap(), &spec]);
    assert!(ok, "{stderr}");
    let shown: Value = serde_json::from_str(&stdout).expect("shown proposal JSON");
    assert_eq!(
        show(&shown["preview"]["diff"]),
        show(&preview["diff"]),
        "stored proposal"
    );

    let golden = serde_json::json!({"request": request, "effect": effect(&preview)});
    let golden_path = fixtures().join("preview_golden.json");
    if std::env::var("IRON_UPDATE_GOLDEN").as_deref() == Ok("1") {
        std::fs::write(&golden_path, format!("{}\n", show(&golden))).expect("write golden");
    } else {
        let recorded: Value = serde_json::from_str(
            &std::fs::read_to_string(&golden_path)
                .expect("preview_golden.json is missing; run with IRON_UPDATE_GOLDEN=1"),
        )
        .expect("preview_golden.json is JSON");
        assert_eq!(show(&golden), show(&recorded), "preview_golden.json");
    }
}

/// An input changed and recalculated: the CLI and MCP read back the same new
/// total. The reader's test of the same request expects the same number.
#[test]
fn a_recalculated_total_reads_back_the_same_on_cli_and_mcp() {
    let mut scratch = Scratch::new("cross-surface-recalc");
    let file = scratch.root().join("start.xlsx");
    std::fs::copy(fixtures().join("start.xlsx"), &file).expect("stage the start file");
    let surfaces: [(Box<dyn Surface>, &str); 2] = [
        (Box::new(Cli::new(&scratch)), "cli.adf"),
        (Box::new(Mcp::spawn(scratch.root())), "mcp.adf"),
    ];
    for (mut surface, name) in surfaces {
        let state = surface.state(&file).expect("state of the start file");
        let request = serde_json::json!({
            "base_revision": state["revision"],
            "commands": [
                {"command": "set_cell", "sheet": 0,
                 "cell": {"row": 1, "column": 1, "value": {"type": "number", "value": 2000.0}}},
                {"command": "recalculate"}],
        });
        let output = scratch.path(name);
        surface.transact(&file, &request, &output).expect("applies");
        let after = surface.state(&output).expect("state after");
        let workbook = view_from_state(&after).workbook;
        let total = workbook["sheets"][0]["cells"]
            .as_array()
            .expect("cells")
            .iter()
            .find(|cell| cell["row"] == 4 && cell["column"] == 1)
            .expect("B5")
            .clone();
        assert_eq!(
            total["value"]["value"],
            2540.0,
            "{}: {total}",
            surface.label()
        );
        assert_eq!(total["formula"], "B2+B3+B4", "{}", surface.label());
    }
}

/// A proposal left by MCP and accepted with `irondoc proposals accept`. The
/// reader accepts the same committed file and is held to the same result.
/// Regenerate both files with `IRON_UPDATE_GOLDEN=1`.
#[test]
fn accepting_a_proposal_on_the_cli_gives_the_golden_document() {
    let mut scratch = Scratch::new("cross-surface-accept");
    let proposed = fixtures().join("proposed.adf");
    let update = std::env::var("IRON_UPDATE_GOLDEN").as_deref() == Ok("1");
    if update {
        let file = scratch.root().join("sectioned.html");
        std::fs::copy(fixtures().join("sectioned.html"), &file).expect("stage the start file");
        let state = Cli::new(&scratch)
            .state(&file)
            .expect("state of the start file");
        let output = scratch.root().join("proposed.adf");
        Mcp::spawn(scratch.root())
            .tool("propose_transaction", serde_json::json!({
                "path": file.to_str(), "output": output.to_str(), "rationale": "cross-surface",
                "transaction": {"base_revision": state["revision"], "commands": [
                    {"command": "replace_block", "target": state["sections"][2]["blocks"][0][0],
                     "block": {"block": "paragraph", "content": [{"inline": "run", "text": "Accepted."}]}}]},
            }))
            .expect("MCP proposes");
        std::fs::copy(&output, &proposed).expect("write the proposed fixture");
    }
    let path = proposed.to_str().expect("fixture path");
    let (ok, stdout, stderr) = support::run_cli(&["proposals", "list", path]);
    assert!(ok, "{stderr}");
    let listed: Value = serde_json::from_str(&stdout).expect("proposal list JSON");
    let id = listed["proposals"][0]["id"].clone();
    let spec = format!("{}:{}", id["counter"], id["actor"]);
    let accepted = scratch.path("accepted.adf");
    let (ok, _, stderr) = support::run_cli(&[
        "proposals",
        "accept",
        path,
        &spec,
        "--output",
        accepted.to_str().unwrap(),
    ]);
    assert!(ok, "{stderr}");
    let after = Cli::new(&scratch)
        .state(&accepted)
        .expect("state after accepting");
    let view = view_from_state(&after);
    let golden =
        serde_json::json!({"proposal": id, "revision": view.revision, "sections": view.sections});
    let golden_path = fixtures().join("accept_golden.json");
    if update {
        std::fs::write(&golden_path, format!("{}\n", show(&golden))).expect("write golden");
    } else {
        let recorded: Value = serde_json::from_str(
            &std::fs::read_to_string(&golden_path).expect("accept_golden.json is missing"),
        )
        .expect("accept_golden.json is JSON");
        assert_eq!(show(&golden), show(&recorded), "accept_golden.json");
    }
}

/// Sheets moved, hidden and resized read back the same on the CLI and MCP. The
/// reader's test of the same request expects the same facts.
#[test]
fn sheet_layout_edits_read_back_the_same_on_cli_and_mcp() {
    let mut scratch = Scratch::new("cross-surface-layout");
    let file = scratch.root().join("start.xlsx");
    std::fs::copy(fixtures().join("start.xlsx"), &file).expect("stage the start file");
    let surfaces: [(Box<dyn Surface>, &str); 2] = [
        (Box::new(Cli::new(&scratch)), "cli.adf"),
        (Box::new(Mcp::spawn(scratch.root())), "mcp.adf"),
    ];
    for (mut surface, name) in surfaces {
        let state = surface.state(&file).expect("state of the start file");
        let request = serde_json::json!({
            "base_revision": state["revision"],
        "commands": [
            {"command": "add_sheet", "name": "Second"},
            {"command": "move_sheet", "sheet": 1, "to": 0},
            {"command": "resize", "sheet": 1, "axis": "column", "at": 1, "sizes": [24.0]},
            {"command": "resize", "sheet": 1, "axis": "row", "at": 0, "sizes": [30.0]},
            {"command": "set_sheet_hidden", "sheet": 0, "hidden": true}],
        });
        let output = scratch.path(name);
        surface.transact(&file, &request, &output).expect("applies");
        let sheets =
            view_from_state(&surface.state(&output).expect("state after")).workbook["sheets"]
                .clone();
        let label = surface.label();
        assert_eq!(sheets[0]["name"], "Second", "{label}");
        assert_eq!(sheets[0]["hidden"], true, "{label}");
        assert_eq!(sheets[1]["name"], "Ledger", "{label}");
        assert_eq!(
            sheets[1]["column_widths"],
            serde_json::json!([0.0, 24.0]),
            "{label}"
        );
        assert_eq!(
            sheets[1]["row_heights"],
            serde_json::json!([30.0]),
            "{label}"
        );
    }
}

/// A look proposed by MCP and accepted with `irondoc proposals accept`. The
/// reader accepts the same committed file and is held to the same result.
/// Regenerate both files with `IRON_UPDATE_GOLDEN=1`.
#[test]
fn accepting_a_proposed_style_on_the_cli_gives_the_golden_workbook() {
    let mut scratch = Scratch::new("cross-surface-style");
    let proposed = fixtures().join("style_proposed.adf");
    let update = std::env::var("IRON_UPDATE_GOLDEN").as_deref() == Ok("1");
    if update {
        let file = scratch.root().join("start.xlsx");
        std::fs::copy(fixtures().join("start.xlsx"), &file).expect("stage the start file");
        let output = scratch.root().join("style_proposed.adf");
        let edge = serde_json::json!({"style": "thin", "color": "#102030"});
        Mcp::spawn(scratch.root())
            .tool("set_style", serde_json::json!({
                "path": file.to_str(), "output": output.to_str(), "rationale": "cross-surface",
                "sheet": 0, "scope": {"scope": "cells", "range": "A1:B2"},
                "look": {
                    "font": {"name": null, "size": 0, "bold": true, "italic": true,
                             "underline": "single", "strike": false, "color": "#C00000", "script": "baseline"},
                    "fill": {"pattern": 1, "fg": "#FFEE00", "bg": "auto"},
                    "border": {"left": edge, "right": edge, "top": edge, "bottom": edge},
                    "align": {"horizontal": "center", "vertical": "bottom", "wrap": true,
                              "indent": 0, "rotation": 0}
                },
            }))
            .expect("MCP proposes");
        std::fs::copy(&output, &proposed).expect("write the proposed fixture");
    }
    let path = proposed.to_str().expect("fixture path");
    let (ok, stdout, stderr) = support::run_cli(&["proposals", "list", path]);
    assert!(ok, "{stderr}");
    let listed: Value = serde_json::from_str(&stdout).expect("proposal list JSON");
    let id = listed["proposals"][0]["id"].clone();
    let spec = format!("{}:{}", id["counter"], id["actor"]);
    let accepted = scratch.path("accepted.adf");
    let (ok, _, stderr) = support::run_cli(&[
        "proposals",
        "accept",
        path,
        &spec,
        "--output",
        accepted.to_str().unwrap(),
    ]);
    assert!(ok, "{stderr}");
    let after = Cli::new(&scratch)
        .state(&accepted)
        .expect("state after accepting");
    let view = view_from_state(&after);
    assert_eq!(
        view.workbook["sheets"][0]["cells"][0]["style"]["font"]["italic"],
        true
    );
    let golden =
        serde_json::json!({"proposal": id, "revision": view.revision, "workbook": view.workbook});
    let golden_path = fixtures().join("style_golden.json");
    if update {
        std::fs::write(&golden_path, format!("{}\n", show(&golden))).expect("write golden");
    } else {
        let recorded: Value = serde_json::from_str(
            &std::fs::read_to_string(&golden_path).expect("style_golden.json is missing"),
        )
        .expect("style_golden.json is JSON");
        assert_eq!(show(&golden), show(&recorded), "style_golden.json");
    }
}

/// Every part of a PPTX package, by name. The packaging itself is not compared.
fn pptx_parts(bytes: &[u8]) -> Value {
    let archive = irondocuments::container::zip::ZipArchive::open(bytes).expect("a zip package");
    let mut parts = serde_json::Map::new();
    for name in archive.names() {
        let content = archive.read(name).expect("a readable part");
        parts.insert(
            name.to_string(),
            Value::String(String::from_utf8_lossy(&content).into_owned()),
        );
    }
    Value::Object(parts)
}

/// A deck with a placed text box converted with `irondoc convert`. The reader
/// exports the same committed deck and is held to the same parts.
/// Regenerate with `IRON_UPDATE_GOLDEN=1`.
#[test]
fn converting_a_framed_deck_on_the_cli_gives_the_golden_pptx_parts() {
    let scratch = Scratch::new("cross-surface-pptx");
    let source = fixtures().join("deck_framed.adf");
    let output = scratch.root().join("deck.pptx");
    let (ok, _, stderr) = support::run_cli(&[
        "convert",
        source.to_str().expect("fixture path"),
        "--to",
        "pptx",
        "--output",
        output.to_str().unwrap(),
    ]);
    assert!(ok, "{stderr}");
    let parts = pptx_parts(&std::fs::read(output).expect("the exported deck"));
    let slide = parts["ppt/slides/slide1.xml"].as_str().expect("slide 1");
    assert!(slide.contains("A placed text box"), "{slide}");
    let golden = fixtures().join("deck_pptx_golden.json");
    if std::env::var("IRON_UPDATE_GOLDEN").as_deref() == Ok("1") {
        std::fs::write(&golden, format!("{}\n", show(&parts))).expect("write golden");
    } else {
        let recorded: Value = serde_json::from_str(
            &std::fs::read_to_string(&golden).expect("deck_pptx_golden.json is missing"),
        )
        .expect("deck_pptx_golden.json is JSON");
        assert_eq!(show(&parts), show(&recorded), "deck_pptx_golden.json");
    }
}

#[path = "support/notebook.rs"]
mod notebook_scenario;

#[test]
fn notebook_hierarchy_and_closed_page_search_agree_on_cli_and_mcp() {
    let mut scratch = Scratch::new("cross-surface-notebook");
    let input = scratch.path("notes.adf");
    let (editor, bytes) = notebook_scenario::populated_notebook();
    std::fs::write(&input, bytes).unwrap();
    let (hierarchy, search) = notebook_scenario::expected(&editor);
    assert_eq!(hierarchy["notebook"]["sections"][1]["pages"][1]["id"], 4);
    assert_eq!(search["hits"][0]["page"], 4);
    assert!(search["hits"][0]["block"].is_object());

    let path = support::path_str(&input);
    for (tool, args, cli_args, expected) in [
        (
            "get_notebook",
            json!({"path":path}),
            vec!["get_notebook", path],
            hierarchy,
        ),
        (
            "search_notebook",
            json!({"path":path,"query":"basalt"}),
            vec!["search_notebook", path, "basalt"],
            search,
        ),
    ] {
        let (success, stdout, stderr) = support::run_cli(&cli_args);
        assert!(success, "{stderr}");
        assert_eq!(
            serde_json::from_str::<Value>(&stdout).unwrap(),
            expected,
            "{tool}"
        );
        assert_eq!(
            Mcp::spawn(scratch.root()).tool(tool, args).unwrap(),
            expected,
            "{tool}"
        );
    }
}

#[test]
fn scoped_notebook_exports_agree_on_cli_and_mcp() {
    use irondocuments::notebook::ExportScope;
    let (mut editor, _) = notebook_scenario::populated_notebook();
    // Inserting a group ahead of the original sections changes every display
    // index. Export still resolves the original stable IDs.
    notebook_scenario::apply(
        &mut editor,
        json!([
            {"command":"edit_notebook","edit":"add_section","at":0,"title":"Outside the selection"}
        ]),
    );
    let bytes = editor.save("notes.adf").unwrap();
    let document = irondocuments::document::Document::open(&bytes).unwrap();
    let mut scratch = Scratch::new("cross-surface-note-export");
    let input = scratch.path("notes.adf");
    std::fs::write(&input, &bytes).unwrap();
    let input = support::path_str(&input);
    let mut mcp = Mcp::spawn(scratch.root());

    for (scope, flag, key, id, to, includes_task) in [
        (
            ExportScope::Page(4),
            "--note-page",
            "note_page",
            "4",
            "markdown",
            false,
        ),
        (
            ExportScope::Section(2),
            "--note-section",
            "note_section",
            "2",
            "html",
            true,
        ),
    ] {
        let expected = irondocuments::agent_ops::convert_notebook(&document, scope, to).unwrap();
        assert!(expected.contains("Return to the basalt outcrop."));
        assert_eq!(expected.contains("Label samples"), includes_task);
        assert!(!expected.contains("Outside the selection"));
        let cli_output = scratch.path(&format!("cli.{to}"));
        let mcp_output = scratch.path(&format!("mcp.{to}"));
        let (ok, _, stderr) = support::run_cli(&[
            "convert",
            input,
            "--to",
            to,
            flag,
            id,
            "--output",
            support::path_str(&cli_output),
        ]);
        assert!(ok, "{stderr}");
        let mut args = json!({"path":input,"to":to,"output":support::path_str(&mcp_output)});
        args[key] = json!(id.parse::<u32>().unwrap());
        mcp.tool("convert", args).unwrap();
        assert_eq!(std::fs::read_to_string(cli_output).unwrap(), expected);
        assert_eq!(std::fs::read_to_string(mcp_output).unwrap(), expected);
    }
    let denied = scratch.path("invalid.md");
    let error = mcp
        .tool(
            "convert",
            json!({
                "path":input,"to":"markdown","note_page":2,"output":support::path_str(&denied)
            }),
        )
        .unwrap_err();
    assert!(error.contains("no note page with ID 2"), "{error}");
    assert!(!denied.exists());
}

#[test]
fn notebook_tasks_round_trip_and_remain_undoable() {
    let (_, bytes) = notebook_scenario::populated_notebook();
    assert_eq!(AdfDoc::open(&bytes).unwrap().header().version_minor, 19);
    let mut editor = Editor::open(&bytes, Some("notes.adf")).unwrap();
    let block = editor.search_notebook("Label samples").unwrap()[0]
        .block
        .unwrap();
    let command = json!({"command":"set_note_task","target":block,"item":0,"checked":true});
    let actor = editing::agent();
    let request = json!({"base_revision":editor.revision(),"commands":[command]});
    let transaction = editing::request(&request, actor.id, 2).unwrap();
    let refusal = editor
        .execute(
            actor,
            EditAuthority {
                actor: editing::AGENT_ACTOR,
                can_edit: true,
            },
            transaction,
        )
        .unwrap_err();
    assert!(refusal.because.contains("require a proposal"));

    let receipt = notebook_scenario::apply(&mut editor, request["commands"].clone());
    let checked = editor.save("notes.adf").unwrap();
    let markdown = irondocuments::document::Document::open(&checked)
        .unwrap()
        .to_markdown();
    assert!(markdown.contains("- [x] Label samples"), "{markdown}");
    assert!(
        markdown.contains("Second survey") && markdown.contains("basalt"),
        "{markdown}"
    );
    let reparsed =
        irondocuments::document::Document::open_with_hint(markdown.as_bytes(), Some("notes.md"))
            .unwrap();
    assert!(reparsed.to_markdown().contains("- [x] Label samples"));
    let mut editor = Editor::open(&checked, Some("notes.adf")).unwrap();
    notebook_scenario::apply(
        &mut editor,
        json!([{"command":"undo","transaction":receipt["transaction"]}]),
    );
    let undone = editor.save("notes.adf").unwrap();
    assert!(
        irondocuments::document::Document::open(&undone)
            .unwrap()
            .to_markdown()
            .contains("- [ ] Label samples")
    );
}

#[test]
fn typst_markup_conversion_agrees_across_cli_and_mcp() {
    let mut scratch = Scratch::new("cross-surface-typst");
    let input = scratch.path("field.typ");
    let source = "= Field notes\n\n*Basalt* and _granite_.\n\n- First sample\n- Second sample\n";
    std::fs::write(&input, source).unwrap();
    let original = Editor::open(source.as_bytes(), Some("field.typ")).unwrap();
    let document =
        irondocuments::document::Document::open_with_hint(source.as_bytes(), Some("field.typ"))
            .unwrap();
    let expected = irondocuments::agent_ops::convert(&document, "field.typ", "markdown").unwrap();
    let cli_path = scratch.path("cli.md");
    let mcp_path = scratch.path("mcp.md");
    let native = scratch.path("round-trip.adf");
    let cloned = scratch.path("round-trip.typ");
    let file = support::path_str(&input);
    let (ok, _, stderr) = support::run_cli(&[
        "convert",
        file,
        "--to",
        "markdown",
        "--output",
        support::path_str(&cli_path),
    ]);
    assert!(ok, "{stderr}");
    let mut mcp = Mcp::spawn(scratch.root());
    mcp.tool(
        "convert",
        json!({"path":file,"to":"markdown","output":support::path_str(&mcp_path)}),
    )
    .unwrap();
    assert_eq!(std::fs::read(cli_path).unwrap(), expected);
    assert_eq!(std::fs::read(mcp_path).unwrap(), expected);
    mcp.tool(
        "convert",
        json!({"path":file,"to":"adf","output":support::path_str(&native)}),
    )
    .unwrap();
    let reopened = Editor::open(&std::fs::read(&native).unwrap(), None).unwrap();
    assert_eq!(reopened.revision(), original.revision());
    let (ok, _, stderr) = support::run_cli(&[
        "convert",
        support::path_str(&native),
        "--to",
        "typst",
        "--output",
        support::path_str(&cloned),
    ]);
    assert!(ok, "{stderr}");
    assert_eq!(std::fs::read(cloned).unwrap(), source.as_bytes());
}

#[test]
fn pdf_annotations_use_proposals_and_keep_the_pdf_bytes_across_surfaces() {
    use irondocuments::{adf::MINOR_WITH_PDF_OVERLAY, document::Document};

    let original = include_bytes!("../../demos/sample.pdf").as_slice();
    let mut scratch = Scratch::new("pdf-annotations");
    let input = scratch.path("source.pdf");
    let pending = scratch.path("pending.adf");
    let accepted = scratch.path("accepted.adf");
    std::fs::write(&input, original).unwrap();
    let mut cli = Cli::new(&scratch);
    let mut mcp = Mcp::spawn(scratch.root());
    let before = cli.state(&input).unwrap();
    assert_eq!(before, mcp.state(&input).unwrap());
    assert!(
        before["pdf_pages"].as_u64().is_some_and(|pages| pages >= 2),
        "{before}"
    );
    let hits = cli.search(&input, "trigger phrase").unwrap();
    assert!(!hits["hits"].as_array().unwrap().is_empty(), "{hits}");
    assert_eq!(hits, mcp.search(&input, "trigger phrase").unwrap());
    let transaction = json!({
        "base_revision": before["revision"],
        "commands": [
            {"command":"set_pdf_annotation","annotation":{"kind":"highlight","page":1,"bounds":[0.1,0.2,0.6,0.25]}},
            {"command":"set_pdf_annotation","annotation":{"kind":"note","page":2,"anchor":[0.875,0.35],"text":"Check this paragraph."}}
        ],
    });
    let cli_refusal = cli.transact(&input, &transaction, &accepted).unwrap_err();
    assert!(cli_refusal.contains("require a proposal"), "{cli_refusal}");
    let mcp_refusal = mcp.transact(&input, &transaction, &accepted).unwrap_err();
    assert!(mcp_refusal.contains("require a proposal"), "{mcp_refusal}");
    assert!(!accepted.exists());
    let mut bad = transaction.clone();
    bad["commands"][0]["annotation"]["page"] = json!(0);
    assert!(
        mcp.tool(
            "preview_transaction",
            json!({"path":support::path_str(&input), "transaction":bad})
        )
        .unwrap_err()
        .contains("outside the PDF")
    );
    let propose = |output: &Path| {
        json!({
            "path":support::path_str(&input), "output":support::path_str(output), "transaction":transaction
        })
    };
    assert!(
        mcp.tool("propose_transaction", propose(&input))
            .unwrap_err()
            .contains("separate ADF output")
    );
    let receipt = mcp.tool("propose_transaction", propose(&pending)).unwrap();
    let proposal = support::node_spec(&receipt["proposal"]["id"]);
    let queued = cli.state(&pending).unwrap();
    assert_eq!(queued["revision"], before["revision"]);
    assert_eq!(queued["pdf_annotations"], json!([]));
    assert_eq!(queued["proposals"].as_array().unwrap().len(), 1);
    let mut second_agent = Editor::open(&std::fs::read(&pending).unwrap(), None).unwrap();
    let bot = irondocuments::adf::oplog::Actor {
        id: 17,
        name: "second agent".into(),
        is_agent: true,
    };
    let denied = second_agent
        .accept_proposal(
            bot,
            EditAuthority {
                actor: 17,
                can_edit: true,
            },
            irondocuments::proposal::parse_id(&proposal).unwrap(),
            0,
        )
        .unwrap_err();
    assert!(denied.because.contains("human reviewer"));
    let (ok, stdout, stderr) = support::run_cli(&[
        "proposals",
        "accept",
        support::path_str(&pending),
        &proposal,
        "--output",
        support::path_str(&accepted),
    ]);
    assert!(ok, "{stderr}");
    let review: Value = serde_json::from_str(&stdout).unwrap();
    let after = mcp.state(&accepted).unwrap();
    assert_eq!(cli.state(&accepted).unwrap(), after);
    assert_eq!(
        after["pdf_annotations"][0]["bounds"],
        json!([0.1, 0.2, 0.6, 0.25])
    );
    assert_eq!(after["pdf_annotations"][1]["text"], "Check this paragraph.");
    assert_eq!(std::fs::read(&input).unwrap(), original);

    let bytes = std::fs::read(&accepted).unwrap();
    let adf = AdfDoc::open(&bytes).unwrap();
    assert_eq!(adf.header().version_minor, MINOR_WITH_PDF_OVERLAY);
    assert_eq!(adf.pdf_source().unwrap(), Some(original));
    let document = Document::open(&bytes).unwrap();
    let original_document = Document::open(original).unwrap();
    assert_eq!(document.page_count(), original_document.page_count());
    assert_eq!(
        document.display_list(2).unwrap().ops.len(),
        original_document.display_list(2).unwrap().ops.len()
    );
    let mut editor = Editor::open(&bytes, None).unwrap();
    let reviewed_transaction = &review["acceptance"]["transaction"];
    notebook_scenario::apply(
        &mut editor,
        json!([{"command":"undo", "transaction":reviewed_transaction}]),
    );
    assert_eq!(editor.state()["pdf_annotations"], json!([]));
    notebook_scenario::apply(
        &mut editor,
        json!([{"command":"redo", "transaction":reviewed_transaction}]),
    );
    assert_eq!(editor.state()["pdf_annotations"], after["pdf_annotations"]);
}
