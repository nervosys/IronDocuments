// SPDX-License-Identifier: AGPL-3.0-or-later
//! The reader's share of cross-surface equivalence.
//!
//! The root `tests/cross_surface.rs` runs the scenario through the library, the
//! CLI and MCP and records the result in `tests/cross_surface/
//! golden.json`. This test runs the same scenario through the reader's action
//! layer, `actions::execute`, which is what the web build's `act` and the
//! desktop shell call, and holds it to that golden file.
//!
//! The reader is in-process here, not in a browser. The browser runs the same
//! Rust code compiled to WASM, and `apps/reader/web/test-cross-surface.mjs`
//! checks that build against the same golden file.

#[path = "../../../tests/support/scenario.rs"]
mod scenario;

use irondoc_reader::actions::execute;
use irondoc_reader::session::Session;
use scenario::{Driver, View, load_scenario, log_shape, run_lane};
use serde_json::{Value, json};
use std::path::Path;

/// One reader session, driven only through its action layer.
struct Reader {
    session: Option<Session>,
}

impl Reader {
    fn act(&mut self, action: &str, params: &Value) -> Value {
        execute(&mut self.session, action, params)
    }

    /// The reader's own view of its document, in the canonical shape.
    fn current(&mut self) -> View {
        let blocks = self.act("get_blocks", &json!({}));
        assert!(blocks.get("error").is_none(), "get_blocks failed: {blocks}");
        let workbook = self.act("get_workbook", &json!({}));
        let workbook = if workbook.get("error").is_some() {
            Value::Null
        } else {
            workbook["workbook"].clone()
        };
        let sections: Vec<Value> = blocks["sections"]
            .as_array()
            .expect("get_blocks lists sections")
            .iter()
            .map(|section| {
                let blocks: Vec<Value> = section["blocks"]
                    .as_array()
                    .expect("a section lists blocks")
                    .iter()
                    .map(|block| json!({ "id": block["id"], "text": block["text"] }))
                    .collect();
                json!({ "section": section["section"], "blocks": blocks })
            })
            .collect();
        View {
            revision: blocks["revision"].clone(),
            sections: Value::Array(sections),
            workbook,
        }
    }
}

impl Driver for Reader {
    fn label(&self) -> &'static str {
        "reader"
    }

    fn open(&mut self, path: &Path) -> View {
        let bytes: Vec<u8> = std::fs::read(path).expect("read start file");
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let opened = self.act("open_bytes", &json!({ "bytes": bytes, "name": name }));
        assert!(opened.get("error").is_none(), "open_bytes failed: {opened}");
        self.current()
    }

    fn apply(&mut self, request: &Value) -> Result<Value, String> {
        let response = self.act("execute_transaction", request);
        match response.get("error") {
            Some(_) => Err(response["because"].as_str().unwrap_or_default().to_string()),
            None => Ok(response["receipt"].clone()),
        }
    }

    fn log_shape(&mut self) -> Value {
        log_shape(self.session.as_ref().expect("a document is open").log())
    }

    fn view(&mut self) -> View {
        self.current()
    }
}

fn open_fixture(reader: &mut Reader, fixtures: &Path, name: &str) {
    let bytes: Vec<u8> = std::fs::read(fixtures.join(name)).expect("read verify fixture");
    let opened = reader.act("open_bytes", &json!({ "bytes": bytes, "name": name }));
    assert!(opened.get("error").is_none(), "open_bytes failed: {opened}");
}

/// The reader's `verify` action, held to `verify_golden.json`: the same verdict
/// the library gives, or a refusal containing the case's phrase. The search hit
/// the reader returns must name the same node as the other surfaces.
#[test]
fn reader_verify_reproduces_the_golden_verdicts() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cross_surface");
    let golden: Value = serde_json::from_str(
        &std::fs::read_to_string(fixtures.join("verify_golden.json"))
            .expect("read verify_golden.json"),
    )
    .expect("verify_golden.json is JSON");
    let file_name = golden["file"].as_str().unwrap();
    let query = golden["search"]["query"].as_str().unwrap();
    let cases = golden["cases"].as_array().unwrap();

    let mut reader = Reader { session: None };
    open_fixture(&mut reader, &fixtures, file_name);
    let hits = reader.act("search", &json!({ "query": query }));
    assert_eq!(
        hits["hits"][0]["node"], golden["search"]["node"],
        "reader search names a different node: {hits}"
    );

    let mut current = file_name.to_string();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let file = case["file"].as_str().unwrap();
        if file != current {
            open_fixture(&mut reader, &fixtures, file);
            current = file.to_string();
        }
        let response = reader.act(
            "verify",
            &json!({ "text": case["text"], "node": case["node"] }),
        );
        match case.get("refused").and_then(Value::as_str) {
            Some(reason) => {
                let message = response["error"].as_str().unwrap_or_else(|| {
                    panic!("reader answered {name} instead of refusing: {response}")
                });
                assert!(
                    message.contains(reason),
                    "reader refused {name} with `{message}`"
                );
            }
            None => {
                assert!(
                    response.get("error").is_none(),
                    "reader refused {name}: {response}"
                );
                assert_eq!(
                    response, case["verdict"],
                    "reader disagrees with the golden verdict for {name}"
                );
            }
        }
    }
}

#[test]
fn reader_actions_reproduce_the_golden_cross_surface_result() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cross_surface");
    let scenario = load_scenario(&fixtures);
    let mut actual = serde_json::Map::new();
    for lane in ["prose", "workbook"] {
        let mut reader = Reader { session: None };
        let run = run_lane(&mut reader, &scenario, lane, &fixtures);
        actual.insert(lane.to_string(), run.canon);
    }
    let actual = Value::Object(actual);
    let golden: Value =
        serde_json::from_str(include_str!("../../../tests/cross_surface/golden.json"))
            .expect("golden.json is JSON");
    assert!(
        actual == golden,
        "the reader's result differs from golden.json:\n{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}

/// The reader's preview of the golden request shows the effect the CLI and MCP
/// show, and changes nothing.
#[test]
fn reader_preview_shows_the_golden_effect() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cross_surface");
    let golden: Value = serde_json::from_str(
        &std::fs::read_to_string(fixtures.join("preview_golden.json"))
            .expect("read preview_golden.json"),
    )
    .expect("preview_golden.json is JSON");
    let mut reader = Reader { session: None };
    let before = reader.open(&fixtures.join("sectioned.html"));
    let result = reader.act("preview_transaction", &golden["request"]);
    assert!(result.get("error").is_none(), "{result}");
    let effect = json!({"diff": result["preview"]["diff"], "blocks": result["preview"]["blocks"]});
    assert_eq!(effect, golden["effect"]);
    assert_eq!(reader.current().sections, before.sections);
}

/// The request the CLI and MCP recalculate test applies, read back through the
/// reader's `get_cell_region`.
#[test]
fn reader_reads_back_the_recalculated_total() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cross_surface");
    let mut reader = Reader { session: None };
    let before = reader.open(&fixtures.join("start.xlsx"));
    let applied = reader.apply(&json!({
        "base_revision": before.revision,
        "commands": [
            {"command": "set_cell", "sheet": 0,
             "cell": {"row": 1, "column": 1, "value": {"type": "number", "value": 2000.0}}},
            {"command": "recalculate"}],
    }));
    assert!(applied.is_ok(), "{applied:?}");
    let region = reader.act(
        "get_cell_region",
        &json!({"row": 4, "column": 1, "rows": 1, "columns": 1}),
    );
    assert_eq!(region["cells"][0]["value"]["value"], 2540.0, "{region}");
}

/// The person accepting in the reader reaches the document and revision that
/// `irondoc proposals accept` reaches from the same file.
#[test]
fn reader_accept_gives_the_golden_document() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cross_surface");
    let golden: Value = serde_json::from_str(
        &std::fs::read_to_string(fixtures.join("accept_golden.json"))
            .expect("read accept_golden.json"),
    )
    .expect("accept_golden.json is JSON");
    let mut reader = Reader { session: None };
    reader.open(&fixtures.join("proposed.adf"));
    let params = json!({"proposal": golden["proposal"]});
    let refused = reader.act("accept_proposal", &params);
    assert!(
        refused.get("error").is_some(),
        "an agent cannot accept: {refused}"
    );
    let accepted = irondoc_reader::actions::execute_for_person(
        &mut reader.session,
        "accept_proposal",
        &params,
    );
    assert!(accepted.get("error").is_none(), "{accepted}");
    let view = reader.current();
    assert_eq!(view.sections, golden["sections"]);
    assert_eq!(view.revision, golden["revision"]);
}

/// The request the CLI and MCP sheet layout test applies, read back through the
/// reader's `get_workbook`.
#[test]
fn reader_reads_back_the_sheet_layout_edits() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cross_surface");
    let mut reader = Reader { session: None };
    let before = reader.open(&fixtures.join("start.xlsx"));
    let applied = reader.apply(&json!({
        "base_revision": before.revision,
        "commands": [
            {"command": "add_sheet", "name": "Second"},
            {"command": "move_sheet", "sheet": 1, "to": 0},
            {"command": "resize", "sheet": 1, "axis": "column", "at": 1, "sizes": [24.0]},
            {"command": "resize", "sheet": 1, "axis": "row", "at": 0, "sizes": [30.0]},
            {"command": "set_sheet_hidden", "sheet": 0, "hidden": true}],
    }));
    assert!(applied.is_ok(), "{applied:?}");
    let sheets = reader.current().workbook["sheets"].clone();
    assert_eq!(sheets[0]["name"], "Second");
    assert_eq!(sheets[0]["hidden"], true);
    assert_eq!(sheets[1]["name"], "Ledger");
    assert_eq!(sheets[1]["column_widths"], json!([0.0, 24.0]));
    assert_eq!(sheets[1]["row_heights"], json!([30.0]));
}

/// The person accepting an MCP style proposal in the reader reaches the
/// workbook and revision that `irondoc proposals accept` reaches.
#[test]
fn reader_accepts_a_proposed_style_into_the_golden_workbook() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cross_surface");
    let golden: Value = serde_json::from_str(
        &std::fs::read_to_string(fixtures.join("style_golden.json"))
            .expect("read style_golden.json"),
    )
    .expect("style_golden.json is JSON");
    let mut reader = Reader { session: None };
    reader.open(&fixtures.join("style_proposed.adf"));
    let params = json!({"proposal": golden["proposal"]});
    let accepted = irondoc_reader::actions::execute_for_person(
        &mut reader.session,
        "accept_proposal",
        &params,
    );
    assert!(accepted.get("error").is_none(), "{accepted}");
    let view = reader.current();
    assert_eq!(view.workbook, golden["workbook"]);
    assert_eq!(view.revision, golden["revision"]);
}

/// The reader exports the committed framed deck to the parts `irondoc convert`
/// writes for it.
#[test]
fn reader_exports_a_framed_deck_to_the_golden_pptx_parts() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cross_surface");
    let golden: Value = serde_json::from_str(
        &std::fs::read_to_string(fixtures.join("deck_pptx_golden.json"))
            .expect("read deck_pptx_golden.json"),
    )
    .expect("deck_pptx_golden.json is JSON");
    let mut reader = Reader { session: None };
    reader.open(&fixtures.join("deck_framed.adf"));
    let params = json!({"to": "pptx"});
    let exported =
        irondoc_reader::actions::execute_for_person(&mut reader.session, "export", &params);
    let bytes: Vec<u8> =
        serde_json::from_value(exported["bytes"].clone()).unwrap_or_else(|_| panic!("{exported}"));
    let archive = irondocuments::container::zip::ZipArchive::open(&bytes).expect("a zip package");
    let names: Vec<String> = archive.names().map(|name| name.to_string()).collect();
    assert_eq!(
        names.len(),
        golden.as_object().expect("parts by name").len()
    );
    for name in names {
        let content = archive.read(&name).expect("a readable part");
        assert_eq!(
            golden[&name],
            String::from_utf8_lossy(&content).into_owned(),
            "{name}"
        );
    }
}

#[path = "../../../tests/support/notebook.rs"]
mod notebook_scenario;

#[test]
fn scoped_notebook_exports_include_live_edits_without_changing_the_session() {
    use irondocuments::notebook::ExportScope;
    let (mut editor, bytes) = notebook_scenario::populated_notebook();
    let mut reader = Reader {
        session: Some(Session::open(bytes).unwrap()),
    };
    let open = reader.act("get_notebook", &json!({}));
    let commands = json!([
        {"command":"insert_block","section":4,"block":{"block":"paragraph","content":[
            {"inline":"run","text":"Latest observation."}
        ]}}
    ]);
    notebook_scenario::apply(&mut editor, commands.clone());
    let response = irondoc_reader::actions::execute_for_person(
        &mut reader.session,
        "execute_transaction",
        &json!({"base_revision":open["revision"],"commands":commands}),
    );
    assert!(response.get("error").is_none(), "{response}");
    let revised = reader.act("get_notebook", &json!({}));
    let accepted = editor.save("notes.adf").unwrap();
    let document = irondocuments::document::Document::open(&accepted).unwrap();
    for (scope, params) in [
        (ExportScope::Page(4), json!({"to":"markdown","note_page":4})),
        (
            ExportScope::Section(2),
            json!({"to":"html","note_section":2}),
        ),
    ] {
        let expected = irondocuments::agent_ops::convert_notebook(
            &document,
            scope,
            params["to"].as_str().unwrap(),
        )
        .unwrap();
        let exported = reader.act("export", &params);
        assert_eq!(exported["content"], expected);
        assert!(expected.contains("Latest observation."));
        assert_eq!(exported["revision"], revised["revision"]);
    }
    assert_eq!(reader.act("get_notebook", &json!({})), revised);
    assert!(reader.session.as_ref().unwrap().is_dirty());
    let error = reader.act("export", &json!({"note_page":4,"note_section":2}));
    assert!(error["error"].as_str().unwrap().contains("either"));
}

#[test]
fn notebook_actions_read_the_same_hierarchy_and_closed_page_as_the_engine() {
    let (editor, bytes) = notebook_scenario::populated_notebook();
    let (hierarchy, search) = notebook_scenario::expected(&editor);
    let mut reader = Reader {
        session: Some(Session::open(bytes).unwrap()),
    };
    assert_eq!(reader.session.as_ref().unwrap().note_on_page(), Some(1));
    assert_eq!(reader.act("get_notebook", &json!({})), hierarchy);
    assert_eq!(
        reader.act("search_notebook", &json!({"query":"basalt"})),
        search
    );
    assert_eq!(reader.session.as_ref().unwrap().note_on_page(), Some(1));

    let request = json!({"base_revision":search["revision"],"commands":[
        {"command":"edit_notebook","edit":"rename_page","id":4,"title":"Edited"}
    ]});
    assert!(
        reader.act("execute_transaction", &request)["error"]
            .as_str()
            .unwrap()
            .contains("proposal")
    );
    let mut proposal = request;
    proposal["rationale"] = json!("Update the survey title");
    let response = reader.act("propose_transaction", &proposal);
    assert!(response.get("error").is_none(), "{response}");
    assert_eq!(reader.act("get_notebook", &json!({})), hierarchy);
}

#[test]
fn typst_markup_export_preserves_source_and_requires_agent_proposals() {
    let source = "= Field notes\n\n*Basalt* and _granite_.\n\n- First sample\n";
    let session = Session::open_with_hint(source.as_bytes().to_vec(), Some("field.typ")).unwrap();
    let mut reader = Reader {
        session: Some(session),
    };
    let original = reader.act("get_blocks", &json!({}));
    let expected =
        irondocuments::document::Document::open_with_hint(source.as_bytes(), Some("field.typ"))
            .unwrap();
    let markdown = reader.act("export", &json!({"to":"markdown"}));
    assert_eq!(markdown["content"], expected.to_markdown());
    assert!(markdown["content"].as_str().unwrap().contains("**Basalt**"));
    assert_eq!(
        reader.act("export", &json!({"to":"typst"}))["content"],
        source
    );
    let request = json!({"base_revision": original["revision"], "commands": [
        {"command":"replace_block","target":original["blocks"][0]["id"],
         "block":{"block":"code","language":"typst","text":"= Revised"}}
    ],"rationale":"Revise the heading"});
    let refusal = reader.act("execute_transaction", &request);
    assert!(
        refusal["error"].as_str().unwrap().contains("proposal"),
        "{refusal}"
    );
    let proposal = reader.act("propose_transaction", &request);
    assert!(proposal["error"].is_null(), "{proposal}");
    assert_eq!(
        reader.act("export", &json!({"to":"typst"}))["content"],
        source
    );
}
