// SPDX-License-Identifier: AGPL-3.0-or-later
//! Revision tokens, schema 3, and their compatibility with schema 2.
//!
//! - A schema-3 token depends on content and causal structure only. The same
//!   commands from the same start state give the same token at any timestamp.
//! - A schema-2 token that a client already holds is still accepted for the
//!   history it was issued for, and refused once that history has moved on.
//! - `tests/cross_surface/legacy_v2.adf` was written by the schema-2 code
//!   (commit b5c6b5b), with a keyed insert, an edit and an undo. Its record in
//!   `legacy_v2.json` holds the tokens that code issued. The file must still
//!   open, undo, redo, accept new edits, accept its schema-2 tokens, and replay
//!   its keyed request.

use irondocuments::adf::AdfDoc;
use irondocuments::adf::oplog::{Change, OpLog, from_blocks};
use irondocuments::command::{Revision, revision, revision_matches};
use irondocuments::doc::Block;
use irondocuments::editing::{self, Editor};
use irondocuments::history::Entry;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn manifest() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn fixture(name: &str) -> PathBuf {
    manifest().join("tests/cross_surface").join(name)
}

fn sectioned() -> Vec<u8> {
    std::fs::read(fixture("sectioned.html")).unwrap()
}

fn legacy_bytes() -> Vec<u8> {
    std::fs::read(fixture("legacy_v2.adf")).unwrap()
}

fn legacy_record() -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixture("legacy_v2.json")).unwrap()).unwrap()
}

fn oplog(bytes: &[u8]) -> OpLog {
    AdfDoc::open(bytes).unwrap().oplog().unwrap()
}

fn minor(bytes: &[u8]) -> u16 {
    AdfDoc::open(bytes).unwrap().header().version_minor
}

/// A token as a client holds it: `null`, or the object the record stored.
fn token(value: &Value) -> Option<Revision> {
    serde_json::from_value(value.clone()).expect("a stored token parses")
}

/// Apply a request as a host does: the agent actor, with `timestamp` stamped on
/// the operations. The receipt, or the refusal text.
fn apply(editor: &mut Editor, request: &Value, timestamp: u64) -> Result<Value, String> {
    let actor = editor.agent_actor();
    let authority = irondocuments::command::EditAuthority {
        actor: actor.id,
        can_edit: true,
    };
    let transaction = editing::request(request, actor.id, timestamp).map_err(|r| r.because)?;
    editor
        .execute(actor, authority, transaction)
        .map(|receipt| serde_json::to_value(receipt).unwrap())
        .map_err(|r| r.because)
}

fn first_block(state: &Value) -> Value {
    state["sections"][0]["blocks"][0][0].clone()
}

fn replace(base: &Value, target: &Value, text: &str) -> Value {
    json!({"base_revision": base, "commands": [
        {"command": "replace_block", "target": target, "block": Block::paragraph(text)}]})
}

fn text_of(state: &Value) -> String {
    serde_json::to_string(&state["sections"]).unwrap()
}

/// Every keyed transaction in the log, with its operation id.
fn transactions(log: &OpLog) -> Vec<(irondocuments::id::NodeId, Entry)> {
    log.ops()
        .filter_map(|op| match &op.change {
            Change::Transaction { entry } => Some((op.id, entry.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn the_same_commands_at_different_timestamps_give_the_same_token() {
    let mut early = Editor::open(&sectioned(), Some("sectioned.html")).unwrap();
    let mut late = Editor::open(&sectioned(), Some("sectioned.html")).unwrap();
    let base = early.state()["revision"].clone();
    assert_eq!(base, late.state()["revision"]);
    let request = json!({"idempotency_key": "clock-free", "base_revision": base, "commands": [
        {"command": "insert_block", "after": null, "section": 1,
         "block": Block::paragraph("Same words, different clock.")}]});

    let a = apply(&mut early, &request, 1).unwrap();
    let b = apply(&mut late, &request, 9_999_999_999_999).unwrap();

    assert_eq!(a["revision"], b["revision"]);
    assert_eq!(early.state()["revision"], late.state()["revision"]);
    assert_eq!(a["operations"], b["operations"]);

    // The timestamps are still stored, so the two files differ on disk.
    let (bytes_a, bytes_b) = (
        early.save("sectioned.html").unwrap(),
        late.save("sectioned.html").unwrap(),
    );
    assert_ne!(bytes_a, bytes_b, "timestamps remain stored metadata");
    let (log_a, log_b) = (oplog(&bytes_a), oplog(&bytes_b));
    let stamps = |log: &OpLog| log.ops().map(|op| op.timestamp).collect::<Vec<_>>();
    assert_ne!(stamps(&log_a), stamps(&log_b));

    // What the transactions record is the same: operations, the modeled
    // before/after digests, and the request fingerprint.
    let (ta, tb) = (transactions(&log_a), transactions(&log_b));
    assert_eq!(ta.len(), tb.len());
    for ((id_a, a), (id_b, b)) in ta.iter().zip(&tb) {
        assert_eq!(id_a, id_b);
        assert_eq!(a.operations, b.operations);
        assert_eq!(a.before, b.before);
        assert_eq!(a.after, b.after);
        assert_eq!(
            a.retry.as_ref().map(|r| r.fingerprint),
            b.retry.as_ref().map(|r| r.fingerprint),
            "a schema-3 request fingerprint does not depend on the clock"
        );
    }
}

#[test]
fn different_content_gives_a_different_token() {
    let mut first = Editor::open(&sectioned(), Some("sectioned.html")).unwrap();
    let mut second = Editor::open(&sectioned(), Some("sectioned.html")).unwrap();
    let base = first.state()["revision"].clone();
    let target = first_block(&first.state());

    apply(&mut first, &replace(&base, &target, "Alpha, edited."), 1).unwrap();
    apply(
        &mut second,
        &replace(&base, &target, "Alpha, edited differently."),
        1,
    )
    .unwrap();

    assert_ne!(first.state()["revision"], second.state()["revision"]);
    assert_ne!(
        first.state()["revision"]["fingerprint"],
        second.state()["revision"]["fingerprint"]
    );
}

#[test]
fn a_log_digest_ignores_only_the_timestamps() {
    let blocks = vec![Block::paragraph("One."), Block::paragraph("Two.")];
    let early = from_blocks(&blocks, 1, 0);
    let late = from_blocks(&blocks, 1, 1_700_000_000_000);
    assert_ne!(early.encode(), late.encode());
    assert_eq!(revision(&early), revision(&late));

    let other = from_blocks(
        &[Block::paragraph("One."), Block::paragraph("Three.")],
        1,
        0,
    );
    assert_ne!(revision(&early), revision(&other));

    let token = revision(&early).unwrap();
    assert_eq!(token.schema, irondocuments::command::REVISION_SCHEMA);
    assert_eq!(token.schema, 3);
}

#[test]
fn a_token_without_a_schema_is_schema_two_and_is_checked_against_its_own_history() {
    let mut editor = Editor::open(&sectioned(), Some("sectioned.html")).unwrap();
    let before = editor.state();
    // A schema-2 token is the digest of the timestamped encoding, with no schema
    // field. Build one exactly as the old code did.
    let log = oplog(&editor.save("sectioned.html").unwrap());
    let schema_two = json!({
        "head": before["revision"]["head"],
        "fingerprint": irondocuments::adf::sha256::sha256(&log.encode()),
    });
    assert_ne!(
        schema_two["fingerprint"], before["revision"]["fingerprint"],
        "the two schemas are different digests"
    );
    // Still the same history: accepted.
    assert!(revision_matches(&log, token(&schema_two)));
    assert!(revision_matches(&log, token(&before["revision"])));

    let target = first_block(&before);
    apply(
        &mut editor,
        &replace(&before["revision"], &target, "Moves history on."),
        2,
    )
    .unwrap();
    let moved = oplog(&editor.save("sectioned.html").unwrap());
    assert!(
        !revision_matches(&moved, token(&schema_two)),
        "stale schema-2 token"
    );
    let refusal = apply(&mut editor, &replace(&schema_two, &target, "Stale."), 3).unwrap_err();
    assert!(
        refusal.contains("the document revision changed"),
        "{refusal}"
    );
}

#[test]
fn an_unknown_revision_schema_is_refused_before_anything_is_staged() {
    let mut editor = Editor::open(&sectioned(), Some("sectioned.html")).unwrap();
    let before = editor.state()["sections"].clone();
    let mut base = editor.state()["revision"].clone();
    base["schema"] = json!(9);
    let target = first_block(&editor.state());
    let refusal = apply(&mut editor, &replace(&base, &target, "Never staged."), 1).unwrap_err();
    assert!(refusal.contains("does not recognize"), "{refusal}");
    assert_eq!(editor.state()["sections"], before);
}

#[test]
fn the_legacy_file_opens_under_schema_three_and_matches_its_schema_two_tokens() {
    let bytes = legacy_bytes();
    let record = legacy_record();
    assert_eq!(minor(&bytes), 9, "the legacy file was written at minor 9");

    let editor = Editor::open(&bytes, Some("legacy_v2.adf")).unwrap();
    let state = editor.state();
    assert_eq!(state["revision"]["schema"], json!(3));
    assert_eq!(
        state["revision"]["head"],
        record["final_revision_v2"]["head"]
    );
    assert_eq!(state["sections"], record["final_sections"]);

    let log = oplog(&bytes);
    assert!(
        revision_matches(&log, token(&record["final_revision_v2"])),
        "the schema-2 digest of the file's log is unchanged, so its token still matches"
    );
    assert!(
        !revision_matches(&log, token(&record["after_edit_revision_v2"])),
        "a token from before the later edits is stale"
    );
}

#[test]
fn the_legacy_file_undoes_and_redoes_its_keyed_insert() {
    let record = legacy_record();
    let mut editor = Editor::open(&legacy_bytes(), Some("legacy_v2.adf")).unwrap();
    let insert = record["keyed_insert"]["receipt"]["transaction"].clone();
    assert!(text_of(&editor.state()).contains("Legacy keyed insert."));

    let head = editor.state()["revision"].clone();
    let undone = apply(
        &mut editor,
        &json!({"base_revision": head, "commands": [
            {"command": "undo", "transaction": insert}]}),
        2_000,
    )
    .expect("undo of a legacy transaction applies");
    assert!(!text_of(&editor.state()).contains("Legacy keyed insert."));

    apply(
        &mut editor,
        &json!({"base_revision": undone["revision"], "commands": [
            {"command": "redo", "transaction": insert}]}),
        3_000,
    )
    .expect("redo of a legacy transaction applies");
    assert!(text_of(&editor.state()).contains("Legacy keyed insert."));

    // The file already recorded the undo of its first edit, so undoing it again
    // is refused by the history it was written with.
    let head = editor.state()["revision"].clone();
    let refusal = apply(
        &mut editor,
        &json!({"base_revision": head, "commands": [
            {"command": "undo", "transaction": record["edit"]["receipt"]["transaction"]}]}),
        4_000,
    )
    .unwrap_err();
    assert!(refusal.contains("already undone"), "{refusal}");
}

#[test]
fn the_legacy_file_accepts_a_schema_two_base_for_a_new_edit_and_keeps_its_minor() {
    let record = legacy_record();
    let mut editor = Editor::open(&legacy_bytes(), Some("legacy_v2.adf")).unwrap();
    let target = first_block(&editor.state());

    let receipt = apply(
        &mut editor,
        &replace(
            &record["final_revision_v2"],
            &target,
            "Accepted under schema 2.",
        ),
        5_000,
    )
    .expect("a schema-2 base that matches the live history is accepted");
    assert_eq!(receipt["replayed"], json!(false));
    assert_eq!(receipt["revision"]["schema"], json!(3));

    // A plain edit writes no schema-3 retry record, so the file keeps minor 9.
    let bytes = editor.save("legacy_v2.adf").unwrap();
    assert_eq!(minor(&bytes), 9);
    let reopened = Editor::open(&bytes, Some("legacy_v2.adf")).unwrap();
    assert_eq!(reopened.state()["revision"], receipt["revision"]);
    assert!(text_of(&reopened.state()).contains("Accepted under schema 2."));
}

#[test]
fn the_legacy_keyed_retry_replays_after_later_edits_and_refuses_a_different_request() {
    let record = legacy_record();
    let keyed = record["keyed_insert"].clone();
    let mut editor = Editor::open(&legacy_bytes(), Some("legacy_v2.adf")).unwrap();
    let before = editor.state();
    let log_len = oplog(&legacy_bytes()).len();

    // The request names the schema-2 base it was first sent with, which is now
    // stale. Recognition comes before the staleness check, so it replays.
    let replay = apply(&mut editor, &keyed["request"], 9_000).expect("the legacy retry replays");
    assert_eq!(replay["replayed"], json!(true));
    assert_eq!(replay["transaction"], keyed["receipt"]["transaction"]);
    assert_eq!(replay["operations"], keyed["receipt"]["operations"]);
    assert_eq!(
        replay["revision"], before["revision"],
        "a replay reports the live token"
    );
    assert_eq!(editor.state(), before, "nothing was re-applied");
    assert_eq!(log_len, oplog(&legacy_bytes()).len());

    let mut changed = keyed["request"].clone();
    changed["commands"][0]["block"] = json!(Block::paragraph("A different insert."));
    let refusal = apply(&mut editor, &changed, 9_001).unwrap_err();
    assert!(
        refusal.contains("already used for a different request"),
        "{refusal}"
    );
}

#[test]
fn a_keyed_retry_made_after_the_upgrade_records_schema_three_and_bumps_the_minor() {
    let mut editor = Editor::open(&sectioned(), Some("sectioned.html")).unwrap();
    let request = json!({"idempotency_key": "upgrade-insert", "base_revision": editor.state()["revision"],
        "commands": [{"command": "insert_block", "after": null, "section": 1,
            "block": Block::paragraph("Keyed after the upgrade.")}]});
    let first = apply(&mut editor, &request, 10).unwrap();
    assert_eq!(first["revision"]["schema"], json!(3));

    let bytes = editor.save("sectioned.html").unwrap();
    assert_eq!(minor(&bytes), 10, "a schema-3 retry record needs minor 10");

    let mut reopened = Editor::open(&bytes, Some("sectioned.html")).unwrap();
    let before = reopened.state();
    let replay = apply(&mut reopened, &request, 20).unwrap();
    assert_eq!(replay["replayed"], json!(true));
    assert_eq!(replay["transaction"], first["transaction"]);
    assert_eq!(replay["operations"], first["operations"]);
    assert_eq!(replay["revision"], before["revision"]);
    assert_eq!(reopened.state(), before);

    let refusal = apply(
        &mut reopened,
        &json!({"idempotency_key": "upgrade-insert", "base_revision": request["base_revision"],
            "commands": [{"command": "insert_block", "after": null, "section": 1,
                "block": Block::paragraph("Something else.")}]}),
        30,
    )
    .unwrap_err();
    assert!(
        refusal.contains("already used for a different request"),
        "{refusal}"
    );
}

#[test]
fn a_stale_schema_three_token_is_refused_with_the_stale_message() {
    let mut editor = Editor::open(&sectioned(), Some("sectioned.html")).unwrap();
    let old = editor.state()["revision"].clone();
    let target = first_block(&editor.state());
    apply(&mut editor, &replace(&old, &target, "First."), 1).unwrap();
    let refusal = apply(&mut editor, &replace(&old, &target, "Second."), 2).unwrap_err();
    assert!(
        refusal.contains("the document revision changed"),
        "{refusal}"
    );
}
