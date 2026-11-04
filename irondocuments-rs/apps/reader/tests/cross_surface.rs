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
