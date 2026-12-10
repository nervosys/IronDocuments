// SPDX-License-Identifier: AGPL-3.0-or-later
//! Undo units (typing coalescing) and selective rollback with conflict
//! detection, checked through the `Editor` surface the CLI, MCP and reader use.

use irondocuments::{
    adf::{AdfDoc, oplog::Actor},
    command::{ChangeSet, Coalesce, Command, EditAuthority, Refusal, Revision, Transaction},
    doc::Block,
    editing::{self, AGENT_ACTOR, Editor, USER_ACTOR},
    sheet::{Cell, Sheet, Value as CellValue, Workbook},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn user() -> Actor {
    Actor {
        id: USER_ACTOR,
        name: "user".into(),
        is_agent: false,
    }
}

fn agent() -> Actor {
    Actor {
        id: AGENT_ACTOR,
        name: "agent".into(),
        is_agent: true,
    }
}

fn actor_of(id: u64) -> Actor {
    if id == AGENT_ACTOR { agent() } else { user() }
}

fn authority(id: u64) -> EditAuthority {
    EditAuthority {
        actor: id,
        can_edit: true,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The fixture every byte-identity check saves: edits made without any
/// coalescing field, exactly as clients made them before undo units existed.
fn ungrouped_scenario() -> Vec<u8> {
    let mut editor = Editor::open(b"Original.\nSecond.\n", Some("report.md")).unwrap();
    let first = editor.state()["blocks"][0][0].clone();
    for (text, timestamp) in [("Edited once.", 100_u64), ("Edited twice.", 5_000)] {
        let state = editor.state();
        let value = json!({
            "base_revision": state["revision"],
            "commands": [{"command": "replace_block", "target": first,
                "block": serde_json::to_value(Block::paragraph(text)).unwrap()}]
        });
        let request = editing::request(&value, USER_ACTOR, timestamp).unwrap();
        editor
            .execute(user(), authority(USER_ACTOR), request)
            .unwrap();
    }
    let state = editor.state();
    let undo = json!({"base_revision": state["revision"],
        "commands": [{"command": "undo", "transaction": state["history"][1]["id"]}]});
    let request = editing::request(&undo, USER_ACTOR, 6_000).unwrap();
    editor
        .execute(user(), authority(USER_ACTOR), request)
        .unwrap();
    editor.save("report.md").unwrap()
}

/// Ungrouped documents keep their exact bytes. The digest was computed on the
/// build before undo units existed, so any change to how an ungrouped entry
/// is encoded fails here.
#[test]
fn ungrouped_documents_save_byte_identical_to_the_pre_coalescing_build() {
    let bytes = ungrouped_scenario();
    let digest = hex(&irondocuments::adf::sha256::sha256(&bytes));
    assert_eq!(
        AdfDoc::open(&bytes).unwrap().header().version_minor,
        irondocuments::adf::MINOR_WITHOUT_SECTIONS,
        "no grouped entries, so the file keeps its minor"
    );
    // Captured on the build before undo units (HEAD b0caef3).
    assert_eq!(
        digest, "c6c86235286c89873e61998a29d5ad98190515a222b9fe0f9b7457ae07e222c2",
        "ungrouped save changed: {digest}"
    );
}

// ----------------------------------------------------------------------------
// Helpers for the behaviour tests.
// ----------------------------------------------------------------------------

/// Two paragraphs: a single newline would join them into one block.
fn fresh() -> Editor {
    Editor::open(b"Original.\n\nSecond.\n", Some("report.md")).unwrap()
}

fn first_block(editor: &Editor) -> Value {
    editor.state()["blocks"][0][0].clone()
}

fn second_block(editor: &Editor) -> Value {
    editor.state()["blocks"][1][0].clone()
}

fn history(editor: &Editor) -> Vec<Value> {
    editor.state()["history"].as_array().unwrap().clone()
}

fn edits(editor: &Editor) -> Vec<Value> {
    history(editor)
        .into_iter()
        .filter(|item| item["action"]["action"] == "edit")
        .collect()
}

/// Every prose block's JSON, so a test can look for the text it expects.
fn text(editor: &Editor) -> String {
    editor.state()["blocks"].to_string()
}

/// Replace a block's paragraph, optionally asking to join an undo unit. The
/// request goes through `editing::request`, as the CLI, MCP and reader send it.
fn replace(
    editor: &mut Editor,
    actor_id: u64,
    target: &Value,
    words: &str,
    timestamp: u64,
    group: Option<&str>,
) -> Result<ChangeSet, Refusal> {
    let state = editor.state();
    let mut value = json!({
        "base_revision": state["revision"],
        "commands": [{"command": "replace_block", "target": target,
            "block": serde_json::to_value(Block::paragraph(words)).unwrap()}]
    });
    if let Some(group) = group {
        value["coalesce"] = json!({ "group": group });
    }
    let request = editing::request(&value, actor_id, timestamp)?;
    editor.execute(actor_of(actor_id), authority(actor_id), request)
}

/// Undo or redo the transaction `target` as the user.
fn act_on(
    editor: &mut Editor,
    command: &str,
    target: &Value,
    timestamp: u64,
) -> Result<ChangeSet, Refusal> {
    let state = editor.state();
    let value = json!({
        "base_revision": state["revision"],
        "commands": [{"command": command, "transaction": target}]
    });
    let request = editing::request(&value, USER_ACTOR, timestamp)?;
    editor.execute(user(), authority(USER_ACTOR), request)
}

/// The most recent edit that is in effect (`active`) or undone.
fn latest_edit(editor: &Editor, active: bool) -> Value {
    edits(editor)
        .into_iter()
        .rev()
        .find(|item| item["active"] == active)
        .expect("an edit in that state")["id"]
        .clone()
}

/// The unit an edit belongs to, as a string, or `None` if it was not coalesced.
fn unit_of(item: &Value) -> Option<String> {
    item.get("unit")
        .filter(|unit| !unit.is_null())
        .map(|unit| unit.to_string())
}

/// Undo the latest edit in effect, as a plain Undo click does.
fn undo_latest(editor: &mut Editor, timestamp: u64) -> Result<ChangeSet, Refusal> {
    let target = latest_edit(editor, true);
    act_on(editor, "undo", &target, timestamp)
}

/// Redo the latest undone edit, as a plain Redo click does.
fn redo_latest(editor: &mut Editor, timestamp: u64) -> Result<ChangeSet, Refusal> {
    let target = latest_edit(editor, false);
    act_on(editor, "redo", &target, timestamp)
}

fn id_string(id: &Value) -> String {
    format!("{}:{}", id["counter"], id["actor"])
}

// ----------------------------------------------------------------------------
// Coalescing.
// ----------------------------------------------------------------------------

#[test]
fn twenty_keystrokes_in_a_window_are_one_undo_unit() {
    let mut editor = fresh();
    let target = first_block(&editor);
    for i in 1..=20_u64 {
        replace(
            &mut editor,
            USER_ACTOR,
            &target,
            &format!("Edit {i:02}"),
            i * 100,
            Some("typing"),
        )
        .unwrap();
    }
    let all = edits(&editor);
    assert_eq!(all.len(), 20);
    let units: BTreeSet<String> = all.iter().filter_map(unit_of).collect();
    assert_eq!(units.len(), 1, "one unit for the whole run");

    // One undo reverts the whole run, back to the imported text.
    undo_latest(&mut editor, 3_000).unwrap();
    assert!(text(&editor).contains("Original."));
    assert!(!text(&editor).contains("Edit 01"));
    assert!(edits(&editor).iter().all(|item| item["active"] == false));

    // One redo restores the final text.
    redo_latest(&mut editor, 3_100).unwrap();
    assert!(text(&editor).contains("Edit 20"));
    assert!(!text(&editor).contains("Original."));
    assert!(edits(&editor).iter().all(|item| item["active"] == true));
}

#[test]
fn a_gap_longer_than_the_window_starts_a_new_unit() {
    let mut editor = fresh();
    let target = first_block(&editor);
    // Each edit is within the window of the one before, so they chain into one unit.
    for (i, at) in [0_u64, 1_000, 2_000].into_iter().enumerate() {
        replace(
            &mut editor,
            USER_ACTOR,
            &target,
            &format!("Edit {:02}", i + 1),
            at,
            Some("g"),
        )
        .unwrap();
    }
    // 2 s after the last member: outside the 1.5 s window, so a new unit.
    replace(
        &mut editor,
        USER_ACTOR,
        &target,
        "Edit 04",
        4_000,
        Some("g"),
    )
    .unwrap();
    let units: BTreeSet<String> = edits(&editor).iter().filter_map(unit_of).collect();
    assert_eq!(units.len(), 2, "the expired window split the run");

    undo_latest(&mut editor, 5_000).unwrap();
    assert!(text(&editor).contains("Edit 03") && !text(&editor).contains("Edit 04"));
    undo_latest(&mut editor, 5_100).unwrap();
    assert!(text(&editor).contains("Original."));
}

#[test]
fn a_caller_can_shorten_the_window() {
    let mut editor = fresh();
    let target = first_block(&editor);
    replace(&mut editor, USER_ACTOR, &target, "Edit 01", 0, Some("g")).unwrap();
    // 1 s apart, which is inside the default window but outside a 500 ms one.
    let state = editor.state();
    let value = json!({
        "base_revision": state["revision"],
        "commands": [{"command": "replace_block", "target": target,
            "block": serde_json::to_value(Block::paragraph("Edit 02")).unwrap()}],
        "coalesce": {"group": "g", "window_ms": 500}
    });
    let request = editing::request(&value, USER_ACTOR, 1_000).unwrap();
    editor
        .execute(user(), authority(USER_ACTOR), request)
        .unwrap();
    let units: BTreeSet<String> = edits(&editor).iter().filter_map(unit_of).collect();
    assert_eq!(units.len(), 2);
}

#[test]
fn a_different_actor_or_group_splits_the_unit() {
    let mut editor = fresh();
    let target = first_block(&editor);
    replace(&mut editor, USER_ACTOR, &target, "Edit 01", 0, Some("g")).unwrap();
    // The agent edits the same block in between: the user's next keystroke does not join.
    replace(&mut editor, AGENT_ACTOR, &target, "Agent edit", 100, None).unwrap();
    replace(&mut editor, USER_ACTOR, &target, "Edit 02", 200, Some("g")).unwrap();
    // Same actor, different group, inside the window: a new unit.
    replace(
        &mut editor,
        USER_ACTOR,
        &target,
        "Edit 03",
        300,
        Some("other"),
    )
    .unwrap();
    let user_units: Vec<Option<String>> = edits(&editor)
        .iter()
        .filter(|item| item["actor"] == USER_ACTOR)
        .map(unit_of)
        .collect();
    assert_eq!(user_units.len(), 3);
    assert_ne!(user_units[0], user_units[1]);
    assert_ne!(user_units[1], user_units[2]);
}

#[test]
fn an_intervening_edit_by_another_actor_refuses_the_unit_undo() {
    let mut editor = fresh();
    let target = first_block(&editor);
    replace(&mut editor, USER_ACTOR, &target, "Edit 01", 0, Some("g")).unwrap();
    let head = replace(&mut editor, USER_ACTOR, &target, "Edit 02", 100, Some("g")).unwrap();
    let head = head.transaction.expect("a transaction id");
    assert_eq!(edits(&editor).iter().filter_map(unit_of).count(), 2);

    // The agent edits the same block after the unit.
    replace(&mut editor, AGENT_ACTOR, &target, "Agent edit", 200, None).unwrap();
    let agent_edit = history(&editor).last().unwrap()["id"].clone();

    // Undoing the unit by its head is refused, and names the agent's edit.
    let head_json = json!({"counter": head.counter, "actor": head.actor});
    let error = act_on(&mut editor, "undo", &head_json, 300).unwrap_err();
    assert!(
        error.because.contains(&id_string(&agent_edit)),
        "the refusal names the later edit: {}",
        error.because
    );
    assert!(text(&editor).contains("Agent edit"), "nothing was undone");

    // An edit after the intervening one is its own unit, not a join.
    replace(&mut editor, USER_ACTOR, &target, "Edit 03", 250, Some("g")).unwrap();
    let units: BTreeSet<String> = edits(&editor).iter().filter_map(unit_of).collect();
    assert_eq!(
        units.len(),
        2,
        "the user's first unit and the new one differ"
    );
}

#[test]
fn the_latest_member_is_the_only_undoable_handle_for_a_unit() {
    let mut editor = fresh();
    let target = first_block(&editor);
    let first = replace(&mut editor, USER_ACTOR, &target, "Edit 01", 0, Some("g")).unwrap();
    replace(&mut editor, USER_ACTOR, &target, "Edit 02", 100, Some("g")).unwrap();
    let first = first.transaction.unwrap();
    let first_json = json!({"counter": first.counter, "actor": first.actor});
    let error = act_on(&mut editor, "undo", &first_json, 200).unwrap_err();
    assert!(
        error.because.contains("latest transaction"),
        "{}",
        error.because
    );
    assert!(text(&editor).contains("Edit 02"), "nothing was undone");
}

#[test]
fn a_new_group_after_undo_starts_a_new_unit() {
    let mut editor = fresh();
    let target = first_block(&editor);
    replace(&mut editor, USER_ACTOR, &target, "Edit 01", 0, Some("g")).unwrap();
    replace(&mut editor, USER_ACTOR, &target, "Edit 02", 100, Some("g")).unwrap();
    let old: BTreeSet<String> = edits(&editor).iter().filter_map(unit_of).collect();
    undo_latest(&mut editor, 200).unwrap();
    // The same group string, typed again right after the undo.
    replace(&mut editor, USER_ACTOR, &target, "Edit 03", 250, Some("g")).unwrap();
    let units: BTreeSet<String> = edits(&editor)
        .iter()
        .filter(|item| item["active"] == true)
        .filter_map(unit_of)
        .collect();
    assert_eq!(units.len(), 1);
    assert!(units.is_disjoint(&old), "the undone unit is not joined");
}

#[test]
fn an_agent_never_coalesces_without_the_field() {
    let mut editor = fresh();
    let target = first_block(&editor);
    for i in 1..=3_u64 {
        replace(
            &mut editor,
            AGENT_ACTOR,
            &target,
            &format!("Agent {i}"),
            i * 10,
            None,
        )
        .unwrap();
    }
    let all = edits(&editor);
    assert_eq!(all.len(), 3);
    assert!(all.iter().all(|item| unit_of(item).is_none()));
    // Each ungrouped edit undoes alone, as before.
    undo_latest(&mut editor, 100).unwrap();
    assert!(text(&editor).contains("Agent 2"));
}

#[test]
fn coalescing_is_refused_for_what_it_cannot_group() {
    let mut editor = fresh();
    let target = first_block(&editor);
    let before = history(&editor).len();
    let state = editor.state();
    let refusals = [
        json!({"coalesce": {"group": ""}}),
        json!({"coalesce": {"group": "g", "window_ms": 0}}),
        json!({"coalesce": {"group": "g", "window_ms": 60001}}),
        json!({"coalesce": {"group": "g", "extra": true}}),
    ];
    for extra in refusals {
        let mut value = json!({"base_revision": state["revision"],
            "commands": [{"command": "replace_block", "target": target,
                "block": serde_json::to_value(Block::paragraph("x")).unwrap()}]});
        value["coalesce"] = extra["coalesce"].clone();
        let outcome = editing::request(&value, USER_ACTOR, 1)
            .and_then(|request| editor.execute(user(), authority(USER_ACTOR), request));
        assert!(outcome.is_err(), "refused: {value}");
    }
    // An insert, and two blocks, are not one target.
    let insert = json!({"base_revision": state["revision"],
        "coalesce": {"group": "g"},
        "commands": [{"command": "insert_block", "after": null,
            "block": serde_json::to_value(Block::paragraph("new")).unwrap()}]});
    let request = editing::request(&insert, USER_ACTOR, 1).unwrap();
    let error = editor
        .execute(user(), authority(USER_ACTOR), request)
        .unwrap_err();
    assert!(
        error.because.contains("coalesce applies only"),
        "{}",
        error.because
    );
    assert_eq!(
        history(&editor).len(),
        before,
        "refused requests change no history"
    );
}

#[test]
fn a_grouped_undo_or_redo_request_is_refused() {
    let mut editor = fresh();
    let target = first_block(&editor);
    replace(&mut editor, USER_ACTOR, &target, "Edit 01", 0, Some("g")).unwrap();
    let state = editor.state();
    let edit = latest_edit(&editor, true);
    let value = json!({"base_revision": state["revision"],
        "coalesce": {"group": "g"},
        "commands": [{"command": "undo", "transaction": edit}]});
    let request = editing::request(&value, USER_ACTOR, 1).unwrap();
    let error = editor
        .execute(user(), authority(USER_ACTOR), request)
        .unwrap_err();
    assert!(
        error.because.contains("not to undo or redo"),
        "{}",
        error.because
    );
}

// ----------------------------------------------------------------------------
// Persistence.
// ----------------------------------------------------------------------------

#[test]
fn grouped_entries_survive_save_and_reopen_and_undo_still_works() {
    let mut editor = fresh();
    let target = first_block(&editor);
    for i in 1..=3_u64 {
        replace(
            &mut editor,
            USER_ACTOR,
            &target,
            &format!("Edit {i:02}"),
            i * 100,
            Some("g"),
        )
        .unwrap();
    }
    let saved = editor.save("report.md").unwrap();
    assert_eq!(
        AdfDoc::open(&saved).unwrap().header().version_minor,
        irondocuments::adf::MINOR_WITH_COALESCING,
        "a file holding a unit is stamped 12"
    );

    let mut reopened = Editor::open(&saved, None).unwrap();
    let units: BTreeSet<String> = edits(&reopened).iter().filter_map(unit_of).collect();
    assert_eq!(units.len(), 1, "the unit is replayed from the log");
    undo_latest(&mut reopened, 1_000).unwrap();
    assert!(text(&reopened).contains("Original."));

    let resaved = reopened.save("report.md").unwrap();
    let mut again = Editor::open(&resaved, None).unwrap();
    redo_latest(&mut again, 1_100).unwrap();
    assert!(text(&again).contains("Edit 03"));
}

// ----------------------------------------------------------------------------
// Selective rollback and conflicts.
// ----------------------------------------------------------------------------

#[test]
fn an_older_independent_edit_can_be_undone_while_a_later_one_stands() {
    let mut editor = fresh();
    let a = first_block(&editor);
    let b = second_block(&editor);
    replace(&mut editor, USER_ACTOR, &a, "A one", 1, None).unwrap();
    replace(&mut editor, USER_ACTOR, &b, "B one", 2, None).unwrap();
    let older = edits(&editor)[0]["id"].clone();
    let report = editor.history_conflicts(serde_json_id(&older)).unwrap();
    assert!(report.undoable, "{:?}", report.reason);
    assert!(report.conflicts.is_empty());

    act_on(&mut editor, "undo", &older, 3).unwrap();
    let state = text(&editor);
    assert!(
        state.contains("Original.") && state.contains("B one"),
        "{state}"
    );
}

#[test]
fn an_older_coalesced_unit_can_be_undone_while_a_later_edit_on_another_block_stands() {
    let mut editor = fresh();
    let a = first_block(&editor);
    let b = second_block(&editor);
    replace(&mut editor, USER_ACTOR, &a, "Edit 01", 0, Some("g")).unwrap();
    replace(&mut editor, USER_ACTOR, &a, "Edit 02", 100, Some("g")).unwrap();
    replace(&mut editor, USER_ACTOR, &b, "B one", 200, None).unwrap();
    let head = edits(&editor)[1]["id"].clone();
    act_on(&mut editor, "undo", &head, 300).unwrap();
    let state = text(&editor);
    assert!(
        state.contains("Original.") && state.contains("B one"),
        "{state}"
    );
}

#[test]
fn a_conflicting_later_edit_refuses_the_older_undo_and_is_named() {
    let mut editor = fresh();
    let a = first_block(&editor);
    replace(&mut editor, USER_ACTOR, &a, "A one", 1, None).unwrap();
    let older = edits(&editor)[0]["id"].clone();
    replace(&mut editor, USER_ACTOR, &a, "A two", 2, None).unwrap();
    let later = edits(&editor)[1]["id"].clone();

    let report = editor.history_conflicts(serde_json_id(&older)).unwrap();
    assert!(!report.undoable);
    assert!(
        report
            .reason
            .as_deref()
            .unwrap_or("")
            .contains("later edits changed")
    );
    assert_eq!(report.conflicts.len(), 1);
    assert_eq!(report.conflicts[0].transaction, serde_json_id(&later));
    assert!(!report.conflicts[0].targets.is_empty());

    let error = act_on(&mut editor, "undo", &older, 3).unwrap_err();
    assert!(
        error.because.contains(&id_string(&later)),
        "{}",
        error.because
    );
    assert!(text(&editor).contains("A two"), "nothing was undone");

    // Undo the later edit first, and the older one is free again.
    undo_latest(&mut editor, 4).unwrap();
    let report = editor.history_conflicts(serde_json_id(&older)).unwrap();
    assert!(report.undoable, "{:?}", report.reason);
    assert!(
        report.conflicts.is_empty(),
        "an undone edit no longer conflicts"
    );
    act_on(&mut editor, "undo", &older, 5).unwrap();
    assert!(text(&editor).contains("Original."));
}

#[test]
fn history_conflicts_answers_for_undone_and_unknown_transactions() {
    let mut editor = fresh();
    let a = first_block(&editor);
    replace(&mut editor, USER_ACTOR, &a, "A one", 1, None).unwrap();
    let edit = serde_json_id(&edits(&editor)[0]["id"]);
    undo_latest(&mut editor, 2).unwrap();
    let report = editor.history_conflicts(edit).unwrap();
    assert!(!report.undoable);
    assert_eq!(
        report.reason.as_deref(),
        Some("the transaction is already undone")
    );

    let missing = irondocuments::id::NodeId {
        counter: 999,
        actor: 9,
    };
    assert!(editor.history_conflicts(missing).is_err());
    // The undo entry itself is not an edit.
    let undo_entry = history(&editor).last().unwrap()["id"].clone();
    assert!(
        editor
            .history_conflicts(serde_json_id(&undo_entry))
            .is_err()
    );
}

#[test]
fn a_conflicting_later_edit_refuses_a_redo_too() {
    let mut editor = fresh();
    let a = first_block(&editor);
    replace(&mut editor, USER_ACTOR, &a, "A one", 1, Some("g")).unwrap();
    replace(&mut editor, USER_ACTOR, &a, "A two", 100, Some("g")).unwrap();
    undo_latest(&mut editor, 200).unwrap();
    // The agent writes to the block while the unit is undone.
    replace(&mut editor, AGENT_ACTOR, &a, "Agent", 300, None).unwrap();
    let agent_edit = history(&editor).last().unwrap()["id"].clone();
    let error = redo_latest(&mut editor, 400).unwrap_err();
    assert!(
        error.because.contains(&id_string(&agent_edit)),
        "{}",
        error.because
    );
}

fn serde_json_id(value: &Value) -> irondocuments::id::NodeId {
    serde_json::from_value(value.clone()).unwrap()
}

// ----------------------------------------------------------------------------
// Workbook cells.
// ----------------------------------------------------------------------------

fn book() -> Workbook {
    let mut data = Sheet::new("Data");
    data.set(Cell::new(0, 0, CellValue::Number(1.0)));
    data.set(Cell::new(1, 0, CellValue::Number(2.0)));
    Workbook {
        styles: Default::default(),
        sheets: vec![data],
        defined_names: vec![],
        import_notes: Vec::new(),
        date_1904: false,
    }
}

fn cell_value(editor: &Editor, row: u32, column: u32) -> CellValue {
    let workbook: Workbook = serde_json::from_value(editor.state()["workbook"].clone()).unwrap();
    workbook.sheets[0].cell(row, column).unwrap().value.clone()
}

fn set_cell(
    editor: &mut Editor,
    row: u32,
    column: u32,
    value: f64,
    timestamp: u64,
    group: Option<&str>,
) -> Result<ChangeSet, Refusal> {
    let revision: Option<Revision> =
        serde_json::from_value(editor.state()["revision"].clone()).unwrap();
    let request = Transaction {
        idempotency_key: None,
        actor: USER_ACTOR,
        base_revision: revision,
        coalesce: group.map(|group| Coalesce {
            group: group.into(),
            window_ms: None,
        }),
        rationale: None,
        timestamp,
        commands: vec![Command::SetCell {
            sheet: 0,
            cell: Cell::new(row, column, CellValue::Number(value)),
        }],
    };
    editor.execute(user(), authority(USER_ACTOR), request)
}

#[test]
fn repeated_cell_edits_in_a_window_are_one_undo_unit() {
    let mut editor = Editor::open(
        &irondocuments::writer::xlsx(&book()).unwrap(),
        Some("b.xlsx"),
    )
    .unwrap();
    for i in 1..=5_u64 {
        set_cell(&mut editor, 0, 0, (i * 10) as f64, i * 100, Some("cells")).unwrap();
    }
    let units: BTreeSet<String> = edits(&editor).iter().filter_map(unit_of).collect();
    assert_eq!(units.len(), 1);
    assert_eq!(cell_value(&editor, 0, 0), CellValue::Number(50.0));

    undo_latest(&mut editor, 1_000).unwrap();
    assert_eq!(cell_value(&editor, 0, 0), CellValue::Number(1.0));
    redo_latest(&mut editor, 1_100).unwrap();
    assert_eq!(cell_value(&editor, 0, 0), CellValue::Number(50.0));
}

#[test]
fn a_cell_group_does_not_span_two_cells() {
    let mut editor = Editor::open(
        &irondocuments::writer::xlsx(&book()).unwrap(),
        Some("b.xlsx"),
    )
    .unwrap();
    set_cell(&mut editor, 0, 0, 10.0, 0, Some("cells")).unwrap();
    // The same group on another cell is a different target, so it starts its own unit.
    let second = set_cell(&mut editor, 1, 0, 20.0, 10, Some("cells")).unwrap();
    assert!(second.transaction.is_some());
    let units: BTreeSet<String> = edits(&editor).iter().filter_map(unit_of).collect();
    assert_eq!(units.len(), 2, "the second cell starts its own unit");
}
