// SPDX-License-Identifier: AGPL-3.0-or-later
//! The cross-surface scenario and its canonical result, shared by every surface
//! that runs it.
//!
//! The scenario, `tests/cross_surface/scenario.json`, is data: the
//! starting files, the command lists, and placeholders that stand for values a
//! surface learns while it runs (`$start`, `$chain`, `$node:s.b`, `$tx:step`).
//! Each surface supplies a [`Driver`] that opens the start file, applies one
//! transaction and reports the state it produced. [`run_lane`] turns that into a
//! canonical JSON value, which is what surfaces are compared on and what the
//! golden file records.
//!
//! This file is compiled into two test crates through `#[path]`: the root
//! `tests/cross_surface.rs` (library, CLI, MCP) and the reader crate's
//! `apps/reader/tests/cross_surface.rs`. Sharing the source is what keeps the
//! two from disagreeing about what was asked.
//!
//! What is canonical and what is not is decided here, in one place:
//! - Canonical: receipt semantics, the head of each revision, the operation log
//!   after each step (every operation's id, author and kind), the refusal text,
//!   and the materialized content.
//! - Not canonical: the raw revision token, and the digests stored inside the
//!   log's transaction entries. Both are computed over the log's wall-clock
//!   timestamps, so one edit made through two surfaces has two of each. The raw
//!   tokens are reported in [`LaneRun::raw_revisions`] for the record.
#![allow(dead_code)]

use irondocuments::adf::oplog::OpLog;
use irondocuments::doc::{Block, block_text_into};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

/// What a driver reports about one state of the document.
pub struct View {
    /// The raw revision token, `null` for a workbook with no history.
    pub revision: Value,
    /// Every prose section as `{section, blocks: [{id, text}]}`.
    pub sections: Value,
    /// The typed workbook, or `null` for a prose document.
    pub workbook: Value,
}

/// One surface, running the scenario.
pub trait Driver {
    fn label(&self) -> &'static str;
    /// Open the starting file and report its state.
    fn open(&mut self, path: &Path) -> View;
    /// Apply one transaction request. `Ok` is the receipt, `Err` the refusal text.
    fn apply(&mut self, request: &Value) -> Result<Value, String>;
    /// The document's operation log: each operation's id, author and kind.
    fn log_shape(&mut self) -> Value;
    /// The document's current state.
    fn view(&mut self) -> View;
}

/// The outcome of one lane (prose or workbook) on one surface.
pub struct LaneRun {
    /// Compared across surfaces, and recorded in the golden file.
    pub canon: Value,
    /// Raw revision tokens after each applied step, for the record only.
    pub raw_revisions: Vec<Value>,
}

#[derive(Default)]
struct Context {
    chain: Value,
    start_revision: Value,
    /// `nodes[section][block]`, the node ids of the starting document.
    nodes: Vec<Vec<Value>>,
    /// Transaction id of each applied step, by name.
    transactions: BTreeMap<String, Value>,
}

/// The scenario in `dir`, which also holds the starting files and the golden
/// result. The directory is `tests/cross_surface` in every crate.
pub fn load_scenario(dir: &Path) -> Value {
    let text = std::fs::read_to_string(dir.join("scenario.json")).expect("read scenario.json");
    serde_json::from_str(&text).expect("scenario.json is JSON")
}

/// Replace placeholders in a request. A string that is not a placeholder is
/// left as it is, so the canonical request is what the scenario says.
fn resolve(value: &Value, context: &Context) -> Value {
    match value {
        Value::String(text) => match text.as_str() {
            "$start" => context.start_revision.clone(),
            "$chain" => context.chain.clone(),
            _ => {
                if let Some(node) = text.strip_prefix("$node:") {
                    let (section, block) = node.split_once('.').expect("$node:section.block");
                    let section: usize = section.parse().expect("section index");
                    let block: usize = block.parse().expect("block index");
                    context.nodes[section][block].clone()
                } else if let Some(step) = text.strip_prefix("$tx:") {
                    context.transactions[step].clone()
                } else {
                    value.clone()
                }
            }
        },
        Value::Array(items) => Value::Array(items.iter().map(|v| resolve(v, context)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, v)| (key.clone(), resolve(v, context)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Run one lane (`prose` or `workbook`) on one surface.
///
/// A step either applies or is refused. A refused step changes nothing, so the
/// chain's base revision stays where it was. A `replay_of` step resends the
/// exact request that an earlier step sent, which is how an idempotent retry
/// is made.
pub fn run_lane(driver: &mut dyn Driver, scenario: &Value, lane: &str, fixtures: &Path) -> LaneRun {
    let spec = &scenario[lane];
    let start_path = fixtures.join(spec["start"].as_str().expect("lane start path"));
    let start = driver.open(&start_path);
    let nodes = start
        .sections
        .as_array()
        .expect("sections is a list")
        .iter()
        .map(|section| {
            section["blocks"]
                .as_array()
                .expect("blocks is a list")
                .iter()
                .map(|block| block["id"].clone())
                .collect()
        })
        .collect();
    let mut context = Context {
        chain: start.revision.clone(),
        start_revision: start.revision.clone(),
        nodes,
        transactions: BTreeMap::new(),
    };
    let start_canon = canonical_view(&start);

    let mut sent: BTreeMap<String, Value> = BTreeMap::new();
    let mut steps = Vec::new();
    let mut raw_revisions = Vec::new();
    for step in spec["steps"].as_array().expect("steps is a list") {
        let name = step["name"].as_str().expect("step name").to_string();
        let request = match step["replay_of"].as_str() {
            Some(earlier) => sent
                .get(earlier)
                .unwrap_or_else(|| panic!("{name} replays {earlier}, which was not sent"))
                .clone(),
            None => resolve(&step["request"], &context),
        };
        sent.insert(name.clone(), request.clone());
        match driver.apply(&request) {
            Ok(receipt) => {
                let log = driver.log_shape();
                steps.push(json!({
                    "step": name,
                    "status": "applied",
                    "replayed": receipt["replayed"],
                    "transaction": receipt["transaction"],
                    "operations": receipt["operations"],
                    "changed_nodes": receipt["changed_nodes"],
                    "changed_cells": receipt["changed_cells"],
                    "warnings": receipt["warnings"],
                    "revision_head": receipt["revision"]["head"],
                    "log_after": log,
                }));
                raw_revisions.push(json!({ "step": name, "revision": receipt["revision"] }));
                context.chain = receipt["revision"].clone();
                context
                    .transactions
                    .insert(name, receipt["transaction"].clone());
            }
            Err(because) => steps.push(json!({
                "step": name,
                "status": "refused",
                "because": because,
            })),
        }
    }
    let end = driver.view();
    LaneRun {
        canon: json!({
            "start": start_canon,
            "steps": steps,
            "final": canonical_view(&end),
        }),
        raw_revisions,
    }
}

/// The canonical form of a view: the revision's head, the sections as ids and
/// text, and the workbook. The raw token is deliberately absent.
pub fn canonical_view(view: &View) -> Value {
    json!({
        "revision_head": view.revision.get("head").cloned().unwrap_or(Value::Null),
        "sections": view.sections,
        "workbook": view.workbook,
    })
}

/// A view from the library's or the CLI's `state` JSON. Its blocks are
/// `[id, Block]` pairs, and the text is the library's own block text, so every
/// surface that reports a block reports it the same way.
pub fn view_from_state(state: &Value) -> View {
    let sections = state["sections"]
        .as_array()
        .expect("state lists sections")
        .iter()
        .map(|section| {
            let blocks: Vec<Value> = section["blocks"]
                .as_array()
                .expect("section lists blocks")
                .iter()
                .map(|pair| {
                    let block: Block = serde_json::from_value(pair[1].clone())
                        .expect("a state block parses as a Block");
                    let mut text = String::new();
                    block_text_into(&block, &mut text);
                    json!({ "id": pair[0], "text": text.trim() })
                })
                .collect();
            json!({ "section": section["section"], "blocks": blocks })
        })
        .collect();
    View {
        revision: state["revision"].clone(),
        sections: Value::Array(sections),
        workbook: state["workbook"].clone(),
    }
}

/// Every operation in the log, in order, as its id, author and kind.
///
/// The kind is the change's variant name. The operation's payload and the
/// digests a transaction entry stores are left out: the digests hash the
/// timestamped log, so they differ between surfaces by construction.
pub fn log_shape(log: &OpLog) -> Value {
    Value::Array(
        log.ops()
            .map(|op| {
                let debug = format!("{:?}", op.change);
                let kind = debug.split([' ', '{', '(']).next().unwrap_or_default();
                json!({ "id": op.id, "author": op.author, "kind": kind })
            })
            .collect(),
    )
}
