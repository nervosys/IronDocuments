// SPDX-License-Identifier: AGPL-3.0-or-later
//! History compaction: a long-lived document sheds its old history without
//! changing what it says, its node ids, or the history it keeps.
//!
//! The prose fixture is a three-section HTML document edited through the same
//! executor the CLI, MCP and reader use. The workbook fixture is an ODS workbook
//! with merges, column widths, row heights and frozen panes, edited structurally.
//! Every assertion here goes through the public `Editor`, `compaction` and
//! `agent_ops` surfaces, as a client would.

use irondocuments::{
    adf::{
        AdfDoc, Header,
        oplog::{Actor, Change},
    },
    agent_ops,
    command::{Command, EditAuthority, Refusal},
    compaction::{self, Policy},
    doc::Block,
    editing::{self, AGENT_ACTOR, Editor, USER_ACTOR},
    sheet::{Cell, Range, Sheet, Value as CellValue, Workbook},
    sheet_edit::{Axis, Structure},
};
use serde_json::{Value, json};

const DECK: &[u8] = b"<html><body>\
<section><p>Alpha one.</p><p>Beta one.</p></section>\
<section><p>Alpha two.</p><p>Beta two.</p></section>\
<section><p>Alpha three.</p><p>Beta three.</p><p>Gamma three.</p></section>\
</body></html>";

fn user() -> Actor {
    Actor {
        id: USER_ACTOR,
        name: "user".into(),
        is_agent: false,
    }
}

fn agent_authority(can_edit: bool) -> EditAuthority {
    EditAuthority {
        actor: AGENT_ACTOR,
        can_edit,
    }
}

/// Run one transaction as `actor` against the current revision.
fn try_apply(editor: &mut Editor, actor: u64, commands: Value, at: u64) -> Result<Value, Refusal> {
    let state = editor.state();
    let value = json!({"base_revision": state["revision"], "commands": commands});
    let request = editing::request(&value, actor, at)?;
    let authority = EditAuthority {
        actor,
        can_edit: true,
    };
    let who = if actor == USER_ACTOR {
        user()
    } else {
        editing::agent()
    };
    let receipt = editor.execute(who, authority, request)?;
    Ok(serde_json::to_value(receipt).unwrap())
}

/// The live (id, text) pairs of every section, in section order.
fn live(state: &Value) -> Vec<Vec<(Value, String)>> {
    state["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|section| {
            section["blocks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|pair| (pair[0].clone(), block_text(&pair[1])))
                .collect()
        })
        .collect()
}

fn block_text(block: &Value) -> String {
    fn walk(value: &Value, out: &mut String) {
        match value {
            Value::Object(map) => {
                if let Some(Value::String(text)) = map.get("text") {
                    out.push_str(text);
                }
                map.values().for_each(|child| walk(child, out));
            }
            Value::Array(items) => items.iter().for_each(|child| walk(child, out)),
            _ => {}
        }
    }
    let mut out = String::new();
    walk(block, &mut out);
    out
}

/// A small deterministic generator, so the 200-transaction history is the same
/// on every run.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % bound.max(1)
    }
}

/// Build the 200-transaction prose history: replace, insert (in any section),
/// delete, restore, undo and redo, with one keyed commit and one pending proposal.
/// Returns the saved bytes, the keyed request, and the state it was made against.
struct Scenario {
    bytes: Vec<u8>,
    keyed: Value,
    keyed_base: Value,
    original_revision: Value,
    proposal: Value,
}

fn prose_scenario() -> Scenario {
    let mut editor = Editor::open(DECK, Some("deck.html")).unwrap();
    let original_revision = editor.state()["revision"].clone();

    // One keyed commit, made against the original revision, to be retried later.
    let keyed = json!([{"command": "replace_block",
        "target": live(&editor.state())[0][0].0,
        "block": serde_json::to_value(Block::paragraph("Keyed edit.")).unwrap()}]);
    let keyed_request = json!({"base_revision": original_revision, "commands": keyed,
        "idempotency_key": "retry-me"});
    let request = editing::request(&keyed_request, AGENT_ACTOR, 1).unwrap();
    editor
        .execute(editing::agent(), agent_authority(true), request)
        .unwrap();
    let keyed_base = original_revision.clone();

    let mut rng = Lcg(0x5eed);
    let mut committed = 0;
    let mut edits = 0;
    while committed < 200 {
        let state = editor.state();
        let sections = live(&state);
        let at = 10 * (committed as u64 + 2);
        let section = rng.next(sections.len());
        let choice = rng.next(10);
        let command = match choice {
            0..=3 if !sections[section].is_empty() => {
                let (id, _) = &sections[section][rng.next(sections[section].len())];
                json!([{"command": "replace_block", "target": id,
                    "block": serde_json::to_value(Block::paragraph(format!("Revision {committed} of section {section}."))).unwrap()}])
            }
            4 | 5 => {
                let anchor = if sections[section].is_empty() {
                    Value::Null
                } else {
                    sections[section][rng.next(sections[section].len())]
                        .0
                        .clone()
                };
                json!([{"command": "insert_block", "section": section, "after": anchor,
                    "block": serde_json::to_value(Block::paragraph(format!("Inserted {committed}."))).unwrap()}])
            }
            6 if !sections[section].is_empty() => {
                let (id, _) = &sections[section][rng.next(sections[section].len())];
                json!([{"command": "delete_block", "target": id}])
            }
            7 => {
                // Undo the newest active edit, if there is one.
                let undoable: Vec<Value> = state["history"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|item| item["action"]["action"] == "edit" && item["active"] == true)
                    .map(|item| item["id"].clone())
                    .collect();
                match undoable.last() {
                    Some(id) => json!([{"command": "undo", "transaction": id}]),
                    None => continue,
                }
            }
            8 => {
                let redoable: Vec<Value> = state["history"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|item| item["action"]["action"] == "edit" && item["active"] == false)
                    .map(|item| item["id"].clone())
                    .collect();
                match redoable.last() {
                    Some(id) => json!([{"command": "redo", "transaction": id}]),
                    None => continue,
                }
            }
            _ => continue,
        };
        // A refused batch is part of the workload, not a failure of it.
        if try_apply(&mut editor, AGENT_ACTOR, command, at).is_ok() {
            committed += 1;
            edits += 1;
        }
        if edits > 10_000 {
            panic!("the workload did not converge");
        }
    }

    // A proposal left pending: it must survive compaction.
    let state = editor.state();
    let first = live(&state)[0][0].0.clone();
    let proposal_value = json!({"base_revision": state["revision"],
        "commands": [{"command": "replace_block", "target": first,
            "block": serde_json::to_value(Block::paragraph("Proposed by the agent.")).unwrap()}]});
    let proposal_request = editing::request(&proposal_value, AGENT_ACTOR, 9_999).unwrap();
    let receipt = editor
        .propose(
            editing::agent(),
            agent_authority(false),
            proposal_request,
            "pending review",
        )
        .unwrap();
    let proposal = json!({"id": receipt.id});

    Scenario {
        bytes: editor.save("deck.html").unwrap(),
        keyed: keyed_request,
        keyed_base,
        original_revision,
        proposal,
    }
}

/// The number of transactions the file's history holds.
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
fn prose_history_compacts_to_the_same_document_with_stable_ids() {
    let scenario = prose_scenario();
    let bytes = scenario.bytes.clone();
    assert!(
        transactions(&bytes) > 200,
        "the workload committed 200 edits"
    );

    let before = Editor::open(&bytes, None).unwrap();
    let state_before = before.state();
    let live_before = live(&state_before);

    // A citation to a live block, made before compaction.
    let (cited_id, cited_text) = live_before[1][0].clone();
    let cited_node = irondocuments::id::NodeId {
        counter: cited_id["counter"].as_u64().unwrap(),
        actor: cited_id["actor"].as_u64().unwrap(),
    };
    assert_eq!(
        agent_ops::verify_node(&bytes, &cited_text, cited_node).unwrap()["status"],
        "matched"
    );

    let (out, report) = compaction::compact(&bytes, Policy { keep_last: 20 }).unwrap();
    assert!(report.changed);
    assert_eq!(report.transactions_kept, 20);
    assert!(report.transactions_dropped > 180, "{report:?}");
    assert!(out.len() < bytes.len(), "{} -> {}", bytes.len(), out.len());
    assert_eq!(report.bytes_before, bytes.len());
    assert_eq!(report.bytes_after, out.len());
    assert_eq!(report.minor, Some(13));
    let verification = report.verification.as_ref().unwrap();
    assert!(verification.live_blocks > 0);
    assert_eq!(verification.undo_round_trip, "passed");

    // Equal content, ids stable.
    let after = Editor::open(&out, None).unwrap();
    let state_after = after.state();
    assert_eq!(
        live(&state_after),
        live_before,
        "live blocks and ids are unchanged"
    );
    assert_eq!(state_after["sections"], state_before["sections"]);

    // The citation still verifies, and reports the same node.
    let verdict = agent_ops::verify_node(&out, &cited_text, cited_node).unwrap();
    assert_eq!(verdict["status"], "matched", "{verdict}");

    // The kept history is the newest 20 transactions, unchanged.
    let kept_items: Vec<Value> = state_after["history"].as_array().unwrap().clone();
    let expected: Vec<Value> = state_before["history"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| {
            let id = &item["id"];
            let cut = report.cut.as_ref().unwrap();
            let (counter, actor) = cut.split_once(':').unwrap();
            (
                id["counter"].as_u64().unwrap(),
                id["actor"].as_u64().unwrap(),
            ) >= (counter.parse().unwrap(), actor.parse().unwrap())
        })
        .cloned()
        .collect();
    assert_eq!(kept_items, expected);

    // Undo of a kept edit still works, and redo restores the content.
    let newest = kept_items
        .iter()
        .rev()
        .find(|item| item["action"]["action"] == "edit" && item["active"] == true)
        .expect("a kept edit is in effect")
        .clone();
    let mut editor = Editor::open(&out, None).unwrap();
    let content = (
        state_after["blocks"].clone(),
        state_after["sections"].clone(),
    );
    let undone = try_apply(
        &mut editor,
        USER_ACTOR,
        json!([{"command": "undo", "transaction": newest["id"]}]),
        90_000,
    );
    assert!(undone.is_ok(), "{undone:?}");
    try_apply(
        &mut editor,
        USER_ACTOR,
        json!([{"command": "redo", "transaction": newest["id"]}]),
        90_001,
    )
    .expect("redo of the kept edit");
    assert_eq!(
        (
            editor.state()["blocks"].clone(),
            editor.state()["sections"].clone()
        ),
        content
    );

    // Undo of a dropped transaction is refused, and says it was compacted.
    let dropped = state_before["history"][0]["id"].clone();
    let refusal = try_apply(
        &mut editor,
        USER_ACTOR,
        json!([{"command": "undo", "transaction": dropped}]),
        90_002,
    )
    .expect_err("a dropped transaction cannot be undone");
    assert!(refusal.because.contains("compacted"), "{}", refusal.because);

    // The revision token the document had before compaction is refused by name.
    let stale = {
        let value = json!({"base_revision": state_before["revision"],
            "commands": [{"command": "replace_block", "target": cited_id,
                "block": serde_json::to_value(Block::paragraph("Stale.")).unwrap()}]});
        let request = editing::request(&value, AGENT_ACTOR, 90_004).unwrap();
        Editor::open(&out, None)
            .unwrap()
            .execute(editing::agent(), agent_authority(true), request)
            .expect_err("the pre-compaction token is refused")
    };
    assert!(stale.because.contains("compacted"), "{}", stale.because);

    // The new token is stable across reopen.
    let token = state_after["revision"].clone();
    assert_eq!(Editor::open(&out, None).unwrap().state()["revision"], token);
    let reopened = Editor::open(&out, None).unwrap().save("deck.html").unwrap();
    assert_eq!(
        Editor::open(&reopened, None).unwrap().state()["revision"],
        token
    );

    // The pending proposal survives with its id, and is still pending.
    let queue = after.proposals();
    assert!(
        queue.iter().any(
            |p| p.id.counter == scenario.proposal["id"]["counter"].as_u64().unwrap()
                && p.id.actor == scenario.proposal["id"]["actor"].as_u64().unwrap()
        ),
        "proposal survives"
    );

    // The keyed commit's retry is still recognized after its transaction is dropped.
    let retry = editing::request(&scenario.keyed, AGENT_ACTOR, 123).unwrap();
    let mut editor = Editor::open(&out, None).unwrap();
    let replayed = editor
        .execute(editing::agent(), agent_authority(true), retry)
        .expect("the retry is recognized");
    assert!(replayed.replayed, "{replayed:?}");
    let _ = (scenario.keyed_base, scenario.original_revision);

    // The compacted file is readable by the current reader and recovers cleanly.
    AdfDoc::open(&out).unwrap();
    let recovered = irondocuments::adf::recover::recover(&out).unwrap();
    assert_eq!(
        recovered.report.outcome,
        irondocuments::adf::recover::Outcome::Intact
    );
    assert_eq!(Header::read(&out).unwrap().version_minor, 13);
}

#[test]
fn compacting_twice_with_the_same_policy_changes_nothing() {
    let bytes = prose_scenario().bytes;
    let (once, report) = compaction::compact(&bytes, Policy { keep_last: 20 }).unwrap();
    assert!(report.changed);
    let (twice, again) = compaction::compact(&once, Policy { keep_last: 20 }).unwrap();
    assert!(!again.changed, "{again:?}");
    assert_eq!(
        twice, once,
        "the second compaction returns the input unchanged"
    );
}

#[test]
fn a_history_within_the_policy_is_left_alone() {
    let bytes = prose_scenario().bytes;
    let (out, report) = compaction::compact(&bytes, Policy { keep_last: 100_000 }).unwrap();
    assert!(!report.changed);
    assert_eq!(out, bytes);
}

#[test]
fn a_recovery_check_failure_writes_nothing() {
    let bytes = prose_scenario().bytes;
    // A different, valid document swapped in for the compacted bytes: it verifies,
    // but it does not say what the source says.
    let other = Editor::open(b"# Other\n\nNot this document.\n", Some("other.md"))
        .unwrap()
        .save("other.md")
        .unwrap();
    let error =
        compaction::compact_with(&bytes, Policy { keep_last: 20 }, |out| *out = other.clone())
            .expect_err("a mismatched result is refused");
    let message = error.to_string();
    assert!(message.contains("recovery check failed"), "{message}");
    assert!(message.contains("nothing was written"), "{message}");

    // A result that does not verify at all is refused too.
    let error = compaction::compact_with(&bytes, Policy { keep_last: 20 }, |out| out.truncate(40))
        .expect_err("an unverifiable result is refused");
    assert!(error.to_string().contains("recovery check failed"));
}

#[test]
fn a_non_adf_input_is_refused_with_a_clear_reason() {
    let error = compaction::compact(b"# plain markdown\n", Policy::default()).expect_err("refused");
    assert!(error.to_string().contains("native ADF"), "{error}");
}

/// An ODS workbook with merges, column widths, row heights and frozen panes,
/// edited structurally: cells set and cleared, rows inserted and deleted, merges
/// added and removed, then saved and compacted.
fn workbook_scenario() -> (Vec<u8>, Value) {
    let mut sheet = Sheet::new("Plan");
    sheet.cells = (0..12u32)
        .flat_map(|row| {
            (0..4u32)
                .filter(move |column| !(row == 0 && *column == 1))
                .map(move |column| {
                    Cell::new(row, column, CellValue::Number(f64::from(row * 10 + column)))
                })
        })
        .collect();
    sheet.merges = vec![Range::parse("A1:B1").unwrap()];
    sheet.column_widths = vec![14.0, 9.0, 9.0, 9.0];
    sheet.row_heights = vec![20.0, 0.0, 18.0];
    sheet.frozen = Some((1, 1));
    let mut notes = Sheet::new("Notes");
    notes.cells = vec![Cell::new(0, 0, CellValue::Text("kept".into()))].into();
    let workbook = Workbook {
        styles: Default::default(),
        sheets: vec![sheet, notes],
        defined_names: Vec::new(),
        import_notes: Vec::new(),
        date_1904: false,
    };
    let ods = irondocuments::writer::ods(&workbook).unwrap();
    let mut editor = Editor::open(&ods, Some("plan.ods")).unwrap();
    let mut rng = Lcg(77);
    let mut committed = 0;
    while committed < 60 {
        let commands = match rng.next(6) {
            0 | 1 => vec![Command::SetCell {
                sheet: 0,
                cell: Cell::new(
                    rng.next(14) as u32,
                    rng.next(4) as u32,
                    CellValue::Number(committed as f64),
                ),
            }],
            2 => vec![Command::ClearCell {
                sheet: 0,
                row: rng.next(12) as u32,
                column: rng.next(4) as u32,
            }],
            3 => vec![Command::StructuralEdit {
                restore_looks: Vec::new(),
                sheet: 0,
                edit: Structure {
                    axis: Axis::Row,
                    delete: false,
                    at: rng.next(12) as u32 + 1,
                    count: 1,
                },
                restore: Vec::new(),
                layout: None,
            }],
            4 => vec![Command::MergeCells {
                sheet: 0,
                range: Range::parse(&format!("C{}:D{}", rng.next(10) + 2, rng.next(10) + 2))
                    .unwrap(),
                discard: false,
            }],
            _ => vec![Command::Recalculate],
        };
        let commands = serde_json::to_value(commands).unwrap();
        if try_apply(&mut editor, AGENT_ACTOR, commands, 100 + committed as u64).is_ok() {
            committed += 1;
        }
    }
    let saved = editor.save("plan.ods").unwrap();
    let state = Editor::open(&saved, None).unwrap().state();
    (saved, state)
}

#[test]
fn workbook_history_compacts_to_the_same_workbook_layout_merges_and_frozen_panes() {
    let (bytes, state_before) = workbook_scenario();
    let before_workbook = serde_json::to_value(agent_ops_workbook(&bytes)).unwrap();
    assert!(
        before_workbook["sheets"][0]["frozen"].is_array(),
        "frozen panes are present"
    );

    let (out, report) = compaction::compact(&bytes, Policy { keep_last: 10 }).unwrap();
    assert!(report.changed, "{report:?}");
    assert_eq!(report.profile, "spreadsheet");
    assert!(report.verification.as_ref().unwrap().workbook_compared);

    let after = Editor::open(&out, None).unwrap().state();
    assert_eq!(
        after["workbook"], state_before["workbook"],
        "the workbook is unchanged"
    );
    assert_eq!(
        serde_json::to_value(agent_ops_workbook(&out)).unwrap(),
        before_workbook
    );
    assert!(out.len() < bytes.len() || report.operations_dropped > 0);

    // A kept structural edit is still undoable.
    let newest = after["history"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|item| item["action"]["action"] == "edit" && item["active"] == true)
        .expect("a kept edit")
        .clone();
    let mut editor = Editor::open(&out, None).unwrap();
    try_apply(
        &mut editor,
        USER_ACTOR,
        json!([{"command": "undo", "transaction": newest["id"]}]),
        900,
    )
    .expect("undo of a kept workbook edit");
    try_apply(
        &mut editor,
        USER_ACTOR,
        json!([{"command": "redo", "transaction": newest["id"]}]),
        901,
    )
    .expect("redo of a kept workbook edit");
    assert_eq!(editor.state()["workbook"], after["workbook"]);
}

/// A styled workbook, edited through the log, then compacted. The styles, their
/// marker and the workbook they format survive, and the compacted file verifies.
#[test]
fn a_styled_workbook_compacts_with_its_styles_and_its_marker() {
    use irondocuments::{
        adf::AdfWriter,
        cell_style::{Font, Style},
        doc::SemanticDoc,
    };

    let mut sheet = Sheet::new("Plan");
    for row in 0..12u32 {
        for column in 0..3u32 {
            sheet.set(Cell::new(
                row,
                column,
                CellValue::Number(f64::from(row * 10 + column)),
            ));
        }
    }
    let mut workbook = Workbook::default();
    workbook.sheets.push(sheet);
    let bold = Style {
        font: Font {
            bold: true,
            ..Font::default()
        },
        ..Style::default()
    };
    workbook.set_cell_style(0, 0, 0, &bold).unwrap();
    workbook.set_row_style(0, 3, 5, &bold).unwrap();
    workbook.set_column_style(0, 4, 4, &bold).unwrap();
    let bytes = AdfWriter::new().write_workbook(&workbook, &SemanticDoc::default(), "xlsx");

    let mut editor = Editor::open(&bytes, None).unwrap();
    let mut committed = 0u64;
    for step in 0..40u64 {
        let commands = serde_json::to_value(vec![Command::SetCell {
            sheet: 0,
            cell: Cell::new((step % 12) as u32, 1, CellValue::Number(step as f64)),
        }])
        .unwrap();
        if try_apply(&mut editor, AGENT_ACTOR, commands, 100 + step).is_ok() {
            committed += 1;
        }
    }
    assert!(committed > 10, "{committed} edits committed");
    let saved = editor.save("plan.adf").unwrap();
    let before = agent_ops_workbook(&saved);
    assert_eq!(
        before.effective_style(0, 0, 0),
        workbook.effective_style(0, 0, 0)
    );

    let (out, report) = compaction::compact(&saved, Policy { keep_last: 5 }).unwrap();
    assert!(report.changed, "{report:?}");
    irondocuments::adf::verify(&out).expect("the compacted styled file verifies");
    let after = agent_ops_workbook(&out);
    assert_eq!(
        serde_json::to_value(&after).unwrap(),
        serde_json::to_value(&before).unwrap()
    );
    assert_eq!(after.styles.count(), before.styles.count());
    assert_eq!(after.sheets[0].row_styles, before.sheets[0].row_styles);
    assert_eq!(
        after.sheets[0].column_styles,
        before.sheets[0].column_styles
    );
    assert_eq!(
        after.effective_style(0, 0, 0),
        before.effective_style(0, 0, 0)
    );
    assert_eq!(
        after.effective_style(0, 4, 4),
        before.effective_style(0, 4, 4)
    );
    assert_eq!(
        AdfDoc::open(&out)
            .unwrap()
            .oplog()
            .unwrap()
            .style_base_digests()
            .len(),
        1,
        "one marker, and it survived the fold"
    );
}

fn agent_ops_workbook(bytes: &[u8]) -> Workbook {
    AdfDoc::open(bytes).unwrap().workbook().unwrap()
}

/// The workbook scenario compacts, and the file a second compaction produces is
/// the same again: its history is within the policy and it is left alone.
#[test]
fn workbook_compaction_is_idempotent() {
    let (bytes, _) = workbook_scenario();
    let (once, _) = compaction::compact(&bytes, Policy { keep_last: 10 }).unwrap();
    let (twice, report) = compaction::compact(&once, Policy { keep_last: 10 }).unwrap();
    assert!(!report.changed);
    assert_eq!(twice, once);
}

/// The compacted file keeps its identity: citations scoped to the document do
/// not cross into a copy that was compacted from it.
#[test]
fn the_compacted_file_keeps_the_document_identity() {
    let bytes = prose_scenario().bytes;
    let (out, _) = compaction::compact(&bytes, Policy { keep_last: 20 }).unwrap();
    assert_eq!(
        AdfDoc::open(&out).unwrap().doc_id(),
        AdfDoc::open(&bytes).unwrap().doc_id()
    );
}

/// Files that are never compacted keep their bytes: the tag-16 record and the
/// minor 13 stamp appear only in a compacted file.
#[test]
fn an_uncompacted_file_is_not_stamped_with_the_compaction_minor() {
    let bytes = prose_scenario().bytes;
    assert_eq!(Header::read(&bytes).unwrap().version_minor, 11);
    assert!(
        !AdfDoc::open(&bytes)
            .unwrap()
            .oplog()
            .unwrap()
            .has_compaction()
    );
}

/// A scratch directory removed on drop, unique per process and test.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "irondoc-compact-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }

    fn file(&self, name: &str) -> std::path::PathBuf {
        self.0.join(name)
    }

    /// The names in the directory, sorted: what a run left behind.
    fn listing(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_cli_dry_run_writes_nothing_and_every_write_is_create_only_or_guarded() {
    use std::process::Command;

    let scratch = Scratch::new("cli");
    let bytes = prose_scenario().bytes;
    let input = scratch.file("deck.adf");
    std::fs::write(&input, &bytes).unwrap();
    let exe = env!("CARGO_BIN_EXE_irondoc");
    let before = scratch.listing();

    // Dry run: a report, the verification, and no file at all.
    let dry = Command::new(exe)
        .args(["compact"])
        .arg(&input)
        .args(["--keep-last", "20", "--dry-run"])
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let report: Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(report["dry_run"], true);
    assert_eq!(report["changed"], true);
    assert!(report["written"].is_null());
    assert_eq!(report["verification"]["undo_round_trip"], "passed");
    assert_eq!(scratch.listing(), before, "a dry run writes nothing");

    // The real run writes `<name>.compacted.adf` beside the input, create-only.
    let run = Command::new(exe)
        .args(["compact"])
        .arg(&input)
        .args(["--keep-last", "20"])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let written = scratch.file("deck.compacted.adf");
    let compacted = std::fs::read(&written).unwrap();
    assert_eq!(
        std::fs::read(&input).unwrap(),
        bytes,
        "the input is untouched"
    );
    assert_eq!(
        compaction::compact(&bytes, Policy { keep_last: 20 })
            .unwrap()
            .0,
        compacted,
        "the CLI writes what the library produces"
    );

    // A second run into the same name is refused and changes nothing.
    let again = Command::new(exe)
        .args(["compact"])
        .arg(&input)
        .args(["--keep-last", "20"])
        .output()
        .unwrap();
    assert!(!again.status.success());
    assert_eq!(std::fs::read(&written).unwrap(), compacted);

    // In place: the input is replaced after the check, and the backup is the
    // original bytes, kept beside it.
    let in_place = Command::new(exe)
        .args(["compact"])
        .arg(&input)
        .args(["--keep-last", "5", "--in-place"])
        .output()
        .unwrap();
    assert!(
        in_place.status.success(),
        "{}",
        String::from_utf8_lossy(&in_place.stderr)
    );
    let backup = scratch.file("deck.pre-compact.adf");
    assert_eq!(
        std::fs::read(&backup).unwrap(),
        bytes,
        "the backup is the original"
    );
    assert_ne!(
        std::fs::read(&input).unwrap(),
        bytes,
        "the input was replaced"
    );
    assert!(AdfDoc::open(&std::fs::read(&input).unwrap()).is_ok());
    assert_eq!(transactions(&std::fs::read(&input).unwrap()), 5);

    // Discarding the backup removes it once the replacement is verified. The
    // backup name is taken, so it is removed first, as a person would.
    std::fs::remove_file(&backup).unwrap();
    let discard = Command::new(exe)
        .args(["compact"])
        .arg(&input)
        .args(["--keep-last", "2", "--in-place", "--discard-backup"])
        .output()
        .unwrap();
    assert!(
        discard.status.success(),
        "{}",
        String::from_utf8_lossy(&discard.stderr)
    );
    assert!(!backup.exists(), "the backup is removed");
    assert_eq!(transactions(&std::fs::read(&input).unwrap()), 2);

    // The two flags that must not be combined are refused by the parser.
    let conflict = Command::new(exe)
        .args(["compact"])
        .arg(&input)
        .args(["--dry-run", "--in-place"])
        .output()
        .unwrap();
    assert!(!conflict.status.success());
}

#[test]
fn an_interrupted_compacted_write_leaves_the_target_byte_identical() {
    let scratch = Scratch::new("faults");
    let bytes = prose_scenario().bytes;
    let (out, _) = compaction::compact(&bytes, Policy { keep_last: 20 }).unwrap();
    let target = scratch.file("out.adf");
    std::fs::write(&target, b"ORIGINAL").unwrap();

    // A failure after every sampled byte offset: the target is untouched and no
    // temporary is left behind.
    let step = out.len() / 60 + 1;
    for written in (0..out.len()).step_by(step) {
        let write = |file: &mut std::fs::File, data: &[u8]| -> std::io::Result<()> {
            use std::io::Write;
            file.write_all(&data[..written])?;
            Err(std::io::Error::other("injected write failure"))
        };
        let staged = irondocuments::file_io::stage_atomic(
            &target,
            &out,
            &write,
            Some(&irondocuments::file_io::verify_adf),
            false,
        );
        assert!(staged.is_err() || staged.unwrap().commit(|| Ok(())).is_err());
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"ORIGINAL",
            "at offset {written}"
        );
        assert!(
            irondocuments::file_io::staging_leftovers(&target)
                .unwrap()
                .is_empty(),
            "no temporary survives a failed write at {written}"
        );
    }

    // A silent short write, one byte short, is caught by read-back before the rename.
    let short = out.len() - 1;
    let lie = |file: &mut std::fs::File, data: &[u8]| -> std::io::Result<()> {
        use std::io::Write;
        file.write_all(&data[..short])
    };
    let result = irondocuments::file_io::stage_atomic(
        &target,
        &out,
        &lie,
        Some(&irondocuments::file_io::verify_adf),
        false,
    )
    .and_then(|staged| staged.commit(|| Ok(())));
    assert!(result.is_err(), "a short write is refused");
    assert_eq!(std::fs::read(&target).unwrap(), b"ORIGINAL");
    assert!(
        irondocuments::file_io::staging_leftovers(&target)
            .unwrap()
            .is_empty()
    );

    // The complete write commits, and the result is the compacted file.
    irondocuments::file_io::write_atomic_checked(
        &target,
        &out,
        &irondocuments::file_io::verify_adf,
    )
    .unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), out);
}

#[test]
fn a_block_deleted_before_the_cut_still_reports_deleted() {
    let mut editor = Editor::open(DECK, Some("deck.html")).unwrap();
    let (gone_id, gone_text) = live(&editor.state())[0][1].clone();
    let gone = irondocuments::id::NodeId {
        counter: gone_id["counter"].as_u64().unwrap(),
        actor: gone_id["actor"].as_u64().unwrap(),
    };
    try_apply(
        &mut editor,
        AGENT_ACTOR,
        json!([{"command": "delete_block", "target": gone_id}]),
        10,
    )
    .unwrap();
    for n in 0..6 {
        let target = live(&editor.state())[1][0].0.clone();
        try_apply(
            &mut editor,
            AGENT_ACTOR,
            json!([{"command": "replace_block", "target": target,
                "block": serde_json::to_value(Block::paragraph(format!("Later {n}."))).unwrap()}]),
            20 + n,
        )
        .unwrap();
    }
    let bytes = editor.save("deck.html").unwrap();
    let before = agent_ops::verify_node(&bytes, &gone_text, gone).unwrap();
    assert_eq!(before["status"], "deleted", "{before}");

    let (out, report) = compaction::compact(&bytes, Policy { keep_last: 3 }).unwrap();
    assert!(report.changed);
    let log = AdfDoc::open(&out).unwrap().oplog().unwrap();
    assert!(
        log.compactions()
            .any(|record| record.folded_deleted.contains(&gone)),
        "the record must name the folded node"
    );
    let after = agent_ops::verify_node(&out, &gone_text, gone).unwrap();
    assert_eq!(after["status"], "deleted", "{after}");

    // A node that never existed is still unknown, and compacting again changes nothing.
    let never = irondocuments::id::NodeId {
        counter: 9_999,
        actor: 7,
    };
    assert_eq!(
        agent_ops::verify_node(&out, "x", never).unwrap()["status"],
        "unknown_node"
    );
    let (again, second) = compaction::compact(&out, Policy { keep_last: 3 }).unwrap();
    assert!(!second.changed);
    assert_eq!(again, out);
}

#[test]
fn embeddings_follow_the_chunks_whose_text_is_unchanged() {
    use irondocuments::adf::AdfWriter;

    // The matrix is made for the document as imported, the way an embedder would:
    // one distinct vector per chunk of the stored index. Edits come after.
    let imported = Editor::open(DECK, Some("deck.html"))
        .unwrap()
        .save("deck.html")
        .unwrap();
    let source = AdfDoc::open(&imported).unwrap();
    let chunks = source.retrieval_chunks().unwrap();
    assert!(chunks.len() >= 2, "need several chunks");
    let rows: Vec<Vec<f32>> = (0..chunks.len())
        .map(|i| {
            let mut row = vec![0.0; chunks.len()];
            row[i] = 1.0;
            row
        })
        .collect();
    let with_matrix = AdfWriter::new()
        .with_doc_id(source.header().doc_id)
        .with_oplog(source.oplog().unwrap())
        .with_embeddings(chunks.len(), rows)
        .write(&source.to_semantic().unwrap(), "html");

    let mut editor = Editor::open(&with_matrix, Some("deck.adf")).unwrap();
    let edited = live(&editor.state())[0][0].0.clone();
    for n in 0..6 {
        let text = if n == 5 {
            "Rewritten opening.".to_string()
        } else {
            format!("Draft {n}.")
        };
        try_apply(
            &mut editor,
            AGENT_ACTOR,
            json!([{"command": "replace_block", "target": edited,
                "block": serde_json::to_value(Block::paragraph(text)).unwrap()}]),
            10 + n,
        )
        .unwrap();
    }
    let saved = editor.save("deck.adf").unwrap();
    assert!(
        AdfDoc::open(&saved).unwrap().embeddings().is_some(),
        "the editor keeps the matrix it was given"
    );

    let (out, report) = compaction::compact(&saved, Policy { keep_last: 2 }).unwrap();
    assert!(report.changed);
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.contains("embeddings carried")),
        "{:?}",
        report.notes
    );
    let after = AdfDoc::open(&out).unwrap();
    assert!(after.embeddings().is_some());

    let query = |at: usize| {
        let mut q = vec![0.0; chunks.len()];
        q[at] = 1.0;
        after.search_similar(&q, 1).unwrap()
    };
    // The last chunk's text is untouched, so its vector still finds it.
    let last = query(chunks.len() - 1);
    assert_eq!(last.len(), 1);
    assert!(last[0].1.contains("Gamma three"), "{last:?}");
    // The rewritten opening is found by term. A zero row ties at score 0 and may
    // be returned; what must not happen is a confident match on the old vector.
    assert_eq!(after.search("Rewritten").unwrap().len(), 1);
    assert!(
        query(0)
            .iter()
            .all(|hit| !hit.1.contains("Rewritten") || hit.2 < 0.5),
        "an edited chunk must not inherit the old vector"
    );
}
