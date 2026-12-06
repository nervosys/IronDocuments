// SPDX-License-Identifier: AGPL-3.0-or-later
//! Parity: the same edit batch must mean the same thing through every surface.
//!
//! Two surfaces apply the schema-2 transaction protocol: the engine library
//! (`irondocuments::editing::Editor`, used by the `irondoc transaction` CLI and
//! the MCP tools) and the reader's agent action layer
//! (`actions::execute_as` over a `Session`). Each case applies one batch to a
//! fresh document through both and compares the semantic outcome: block texts
//! in order, refusal versus success, and the receipt's operations, changed
//! nodes and changed cells.
//!
//! Deliberately not compared: revision tokens (they carry fingerprints) and any
//! timestamp. Those are advisory and differ by construction; see
//! `docs/implementation/TRANSACTION_PROTOCOL.md`.

use irondocuments::{
    command::EditAuthority,
    doc::{Block, block_text_into},
    editing::{self, Editor},
};
use serde_json::{Value, json};

use crate::actions::execute_as;
use crate::session::{ACTOR_AGENT, Session};

const SOURCE: &[u8] = b"# Title\n\nAlpha.\n\nBeta.\n";

fn authority() -> EditAuthority {
    EditAuthority {
        actor: editing::AGENT_ACTOR,
        can_edit: true,
    }
}

/// One document, opened once through each surface.
struct Pair {
    editor: Editor,
    session: Option<Session>,
}

impl Pair {
    fn markdown() -> Self {
        Self {
            editor: Editor::open(SOURCE, Some("doc.md")).unwrap(),
            session: Some(Session::open(SOURCE.to_vec()).unwrap()),
        }
    }

    /// Block texts in document order, from each surface.
    fn texts(&mut self) -> (Vec<String>, Vec<String>) {
        let state = self.editor.state();
        let editor = state["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                let block: Block = serde_json::from_value(entry[1].clone()).unwrap();
                let mut text = String::new();
                block_text_into(&block, &mut text);
                text.trim().to_string()
            })
            .collect();
        let blocks = execute_as(&mut self.session, "get_blocks", &json!({}), ACTOR_AGENT);
        let reader = blocks["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|block| block["text"].as_str().unwrap().to_string())
            .collect();
        (editor, reader)
    }

    /// Op ids of the blocks whose text is `text`, from each surface.
    fn id_of(&mut self, text: &str) -> (Value, Value) {
        let state = self.editor.state();
        let editor = state["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| {
                let block: Block = serde_json::from_value(entry[1].clone()).unwrap();
                let mut out = String::new();
                block_text_into(&block, &mut out);
                out.trim() == text
            })
            .unwrap()[0]
            .clone();
        let blocks = execute_as(&mut self.session, "get_blocks", &json!({}), ACTOR_AGENT);
        let reader = blocks["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|block| block["text"] == text)
            .unwrap()["id"]
            .clone();
        (editor, reader)
    }

    /// The base revision each surface currently reports.
    fn revisions(&mut self) -> (Value, Value) {
        let editor = self.editor.state()["revision"].clone();
        let reader =
            execute_as(&mut self.session, "get_blocks", &json!({}), ACTOR_AGENT)["revision"]
                .clone();
        (editor, reader)
    }

    fn apply_editor(&mut self, request: &Value) -> Value {
        match editing::request(request, editing::AGENT_ACTOR, 1) {
            Err(refusal) => json!({"error": refusal.because}),
            Ok(transaction) => {
                match self
                    .editor
                    .execute(editing::agent(), authority(), transaction)
                {
                    Ok(receipt) => json!({"receipt": receipt}),
                    Err(refusal) => json!({"error": refusal.because}),
                }
            }
        }
    }

    fn apply_reader(&mut self, request: &Value) -> Value {
        execute_as(
            &mut self.session,
            "execute_transaction",
            request,
            ACTOR_AGENT,
        )
    }

    /// Apply one batch through both surfaces and return their normalized outcomes.
    fn apply_both(&mut self, build: impl Fn(&Value, &Value) -> Value) -> (Value, Value) {
        let (editor_rev, reader_rev) = self.revisions();
        let editor_request = build(&editor_rev, &Value::Null);
        let reader_request = build(&reader_rev, &Value::Null);
        let editor = outcome(&self.apply_editor(&editor_request));
        let reader = outcome(&self.apply_reader(&reader_request));
        (editor, reader)
    }
}

/// Reduce a surface's result to the semantic facts compared across surfaces.
fn outcome(result: &Value) -> Value {
    match result.get("receipt") {
        Some(receipt) => json!({
            "status": "applied",
            "operations": receipt["operations"],
            "changed_nodes": receipt["changed_nodes"],
            "changed_cells": receipt["changed_cells"],
        }),
        None => json!({
            "status": "refused",
            "because": result["error"],
        }),
    }
}

fn assert_same_outcome(editor: &Value, reader: &Value) {
    assert_eq!(editor, reader, "surfaces disagree on the receipt");
}

fn commands_request(revision: &Value, commands: Value) -> Value {
    json!({"base_revision": revision, "commands": commands})
}

#[test]
fn insert_block_at_front_has_same_texts_and_receipt() {
    let mut pair = Pair::markdown();
    let (editor, reader) = pair.apply_both(|rev, _| {
        commands_request(
            rev,
            json!([{"command":"insert_block","after":null,"block":Block::paragraph("Intro.")}]),
        )
    });
    assert_eq!(editor["status"], "applied", "{editor}");
    assert_same_outcome(&editor, &reader);
    let (editor_texts, reader_texts) = pair.texts();
    assert_eq!(editor_texts, reader_texts);
    assert_eq!(editor_texts, ["Intro.", "Title", "Alpha.", "Beta."]);
}

#[test]
fn replace_block_of_alpha_has_same_texts_and_receipt() {
    let mut pair = Pair::markdown();
    let (target_editor, target_reader) = pair.id_of("Alpha.");
    assert_eq!(target_editor, target_reader, "ids of Alpha differ");
    let (editor, reader) = pair.apply_both(|rev, _| {
        commands_request(
            rev,
            json!([{"command":"replace_block","target":target_editor,"block":Block::paragraph("Alpha, revised.")}]),
        )
    });
    assert_eq!(editor["status"], "applied", "{editor}");
    assert_same_outcome(&editor, &reader);
    let (editor_texts, reader_texts) = pair.texts();
    assert_eq!(editor_texts, reader_texts);
    assert_eq!(editor_texts, ["Title", "Alpha, revised.", "Beta."]);
}

#[test]
fn delete_block_of_beta_has_same_texts_and_receipt() {
    let mut pair = Pair::markdown();
    let (target, _) = pair.id_of("Beta.");
    let (editor, reader) = pair.apply_both(|rev, _| {
        commands_request(rev, json!([{"command":"delete_block","target":target}]))
    });
    assert_eq!(editor["status"], "applied", "{editor}");
    assert_same_outcome(&editor, &reader);
    let (editor_texts, reader_texts) = pair.texts();
    assert_eq!(editor_texts, reader_texts);
    assert_eq!(editor_texts, ["Title", "Alpha."]);
}

#[test]
fn batch_with_a_missing_target_refuses_on_both_and_leaves_state_unchanged() {
    let mut pair = Pair::markdown();
    let (alpha, _) = pair.id_of("Alpha.");
    let before = pair.texts();
    let missing = json!({"counter": 9999, "actor": 2});
    let (editor, reader) = pair.apply_both(|rev, _| {
        commands_request(
            rev,
            json!([
                {"command":"insert_block","after":alpha,"block":Block::paragraph("Should not land.")},
                {"command":"replace_block","target":missing,"block":Block::paragraph("Missing.")}
            ]),
        )
    });
    assert_eq!(editor["status"], "refused", "{editor}");
    assert_same_outcome(&editor, &reader);
    assert_eq!(pair.texts(), before);
}

#[test]
fn stale_base_revision_refuses_on_both_and_leaves_state_unchanged() {
    let mut pair = Pair::markdown();
    let (stale_editor, stale_reader) = pair.revisions();
    let (target, _) = pair.id_of("Beta.");
    let first = pair.apply_both(|rev, _| {
        commands_request(
            rev,
            json!([{"command":"insert_block","after":target,"block":Block::paragraph("Gamma.")}]),
        )
    });
    assert_eq!(first.0["status"], "applied", "{}", first.0);
    assert_same_outcome(&first.0, &first.1);
    let before = pair.texts();

    let editor = outcome(&pair.apply_editor(&commands_request(
        &stale_editor,
        json!([{"command":"delete_block","target":target}]),
    )));
    let reader = outcome(&pair.apply_reader(&commands_request(
        &stale_reader,
        json!([{"command":"delete_block","target":target}]),
    )));
    assert_eq!(editor["status"], "refused", "{editor}");
    assert_same_outcome(&editor, &reader);
    assert_eq!(pair.texts(), before);
}

#[test]
fn preview_then_execute_matches_direct_execute_on_each_surface() {
    let mut previewed = Pair::markdown();
    let mut direct = Pair::markdown();
    let (target, _) = previewed.id_of("Alpha.");
    let build = |rev: &Value| {
        commands_request(
            rev,
            json!([
                {"command":"replace_block","target":target,"block":Block::paragraph("Previewed.")},
                {"command":"insert_block","after":target,"block":Block::paragraph("Added after.")}
            ]),
        )
    };

    // Preview on each surface, comparing what would be committed.
    let (editor_rev, reader_rev) = previewed.revisions();
    let editor_request = build(&editor_rev);
    let reader_request = build(&reader_rev);
    let editor_preview = match editing::request(&editor_request, editing::AGENT_ACTOR, 1) {
        Ok(transaction) => previewed
            .editor
            .preview(editing::agent(), authority(), transaction)
            .map(|preview| serde_json::to_value(preview).unwrap())
            .unwrap_or_else(|refusal| json!({"error": refusal.because})),
        Err(refusal) => json!({"error": refusal.because}),
    };
    let reader_preview = execute_as(
        &mut previewed.session,
        "preview_transaction",
        &reader_request,
        ACTOR_AGENT,
    );
    assert!(editor_preview.get("error").is_none(), "{editor_preview}");
    assert!(reader_preview.get("error").is_none(), "{reader_preview}");
    let reader_preview = reader_preview["preview"].clone();
    assert_eq!(
        outcome(&json!({"receipt": editor_preview["receipt"]})),
        outcome(&json!({"receipt": reader_preview["receipt"]})),
        "previews disagree on the receipt"
    );
    assert_eq!(editor_preview["blocks"], reader_preview["blocks"]);
    assert_eq!(editor_preview["diff"], reader_preview["diff"]);

    // Preview must not have mutated either surface.
    let untouched = Pair::markdown().texts();
    assert_eq!(previewed.texts(), untouched);

    // Commit the previewed request on each surface.
    let committed_editor = outcome(&previewed.apply_editor(&editor_request));
    let committed_reader = outcome(&previewed.apply_reader(&reader_request));
    assert_eq!(committed_editor["status"], "applied", "{committed_editor}");
    assert_same_outcome(&committed_editor, &committed_reader);
    let (after_editor, after_reader) = previewed.texts();
    assert_eq!(after_editor, after_reader);
    assert_eq!(
        after_editor,
        ["Title", "Previewed.", "Added after.", "Beta."]
    );

    // Direct execute of the same batch, with each surface's own revision.
    let (direct_editor_rev, direct_reader_rev) = direct.revisions();
    let direct_editor = outcome(&direct.apply_editor(&build(&direct_editor_rev)));
    let direct_reader = outcome(&direct.apply_reader(&build(&direct_reader_rev)));
    // The target id is the same on the fresh surfaces; the batch is identical.
    assert_eq!(direct.texts(), previewed.texts());
    assert_eq!(direct_editor, committed_editor);
    assert_eq!(direct_reader, committed_reader);
}

#[test]
fn workbook_set_cell_has_same_cells_and_receipt() {
    let csv: &[u8] = include_bytes!("../web/fixtures/merged.ods");
    let mut editor = Editor::open(csv, Some("merged.ods")).unwrap();
    let mut session = Some(Session::open_with_hint(csv.to_vec(), Some("merged.ods")).unwrap());
    let editor_rev = editor.state()["revision"].clone();
    let reader_rev =
        execute_as(&mut session, "get_revision", &json!({}), ACTOR_AGENT)["revision"].clone();
    let command = json!([{"command":"set_cell","sheet":0,"cell":{"row":10,"column":10,"value":{"type":"number","value":8.0}}}]);
    let editor_result = match editing::request(
        &commands_request(&editor_rev, command.clone()),
        editing::AGENT_ACTOR,
        1,
    ) {
        Ok(transaction) => match editor.execute(editing::agent(), authority(), transaction) {
            Ok(receipt) => json!({"receipt": receipt}),
            Err(refusal) => json!({"error": refusal.because}),
        },
        Err(refusal) => json!({"error": refusal.because}),
    };
    let reader_result = execute_as(
        &mut session,
        "execute_transaction",
        &commands_request(&reader_rev, command),
        ACTOR_AGENT,
    );
    let editor_outcome = outcome(&editor_result);
    let reader_outcome = outcome(&reader_result);
    assert_eq!(editor_outcome["status"], "applied", "{editor_outcome}");
    assert_same_outcome(&editor_outcome, &reader_outcome);
    assert_eq!(
        editor_outcome["changed_cells"],
        json!([[0, 10, 10]]),
        "{editor_outcome}"
    );
    let reader_workbook = execute_as(&mut session, "get_workbook", &json!({}), ACTOR_AGENT);
    assert_eq!(editor.state()["workbook"], reader_workbook["workbook"]);
}

#[test]
fn open_bytes_takes_the_name_that_tells_plain_text_formats_apart() {
    // Content alone reads these bytes as Markdown; the name says plain text. The
    // reader must honour the hint the engine does, or two surfaces open the same
    // bytes as different formats.
    let mut unnamed = None;
    let _ = execute_as(
        &mut unnamed,
        "open_bytes",
        &json!({"bytes": b"- a
- b
".to_vec()}),
        ACTOR_AGENT,
    );
    let mut named = None;
    let _ = execute_as(
        &mut named,
        "open_bytes",
        &json!({"bytes": b"- a
- b
".to_vec(), "name": "notes.txt"}),
        ACTOR_AGENT,
    );
    let format = |session: &Option<Session>| session.as_ref().unwrap().format();
    assert_ne!(format(&unnamed), format(&named));
    assert_eq!(format(&named), irondocuments::detect::Format::Text);
}

#[test]
fn propose_shows_the_same_change_applies_nothing_and_accepts_to_the_same_text() {
    let mut pair = Pair::markdown();
    let (target, _) = pair.id_of("Alpha.");
    let build = |rev: &Value| {
        commands_request(
            rev,
            json!([
                {"command":"replace_block","target":target,"block":Block::paragraph("Proposed.")},
                {"command":"insert_block","after":target,"block":Block::paragraph("Extra.")}
            ]),
        )
    };
    let before = pair.texts();
    let (editor_rev, reader_rev) = pair.revisions();

    // Propose through the engine (the CLI and MCP path) and the reader action.
    let transaction = editing::request(&build(&editor_rev), editing::AGENT_ACTOR, 1).unwrap();
    let editor_receipt = pair
        .editor
        .propose(
            editing::agent(),
            EditAuthority {
                actor: editing::AGENT_ACTOR,
                can_edit: false,
            },
            transaction,
            "why",
        )
        .unwrap();
    let editor_preview = serde_json::to_value(&editor_receipt.preview).unwrap();
    let reader = execute_as(
        &mut pair.session,
        "propose_transaction",
        &build(&reader_rev),
        ACTOR_AGENT,
    );
    assert!(reader.get("error").is_none(), "{reader}");
    let reader_preview = &reader["proposal"]["preview"];

    // Same modeled change on both surfaces, applied on neither.
    assert_eq!(editor_preview["diff"], reader_preview["diff"]);
    assert_eq!(editor_preview["blocks"], reader_preview["blocks"]);
    assert_eq!(pair.texts(), before, "a proposal must apply nothing");
    let (after_editor_rev, after_reader_rev) = pair.revisions();
    assert_eq!(
        (after_editor_rev, after_reader_rev),
        (editor_rev, reader_rev)
    );

    // The queue lists one pending proposal with the same commands.
    let listed = execute_as(&mut pair.session, "list_proposals", &json!({}), ACTOR_AGENT);
    let reader_entry = listed["proposals"][0].clone();
    let editor_entry = serde_json::to_value(pair.editor.proposals().remove(0)).unwrap();
    assert_eq!(reader_entry["state"], "pending");
    assert_eq!(editor_entry["state"], "pending");
    assert_eq!(reader_entry["commands"], editor_entry["commands"]);

    // The reviewer accepts on each surface and both end at the same text.
    let editor_id = editor_receipt.id;
    pair.editor
        .accept_proposal(
            irondocuments::adf::oplog::Actor {
                id: editing::USER_ACTOR,
                name: "reviewer".into(),
                is_agent: false,
            },
            EditAuthority {
                actor: editing::USER_ACTOR,
                can_edit: true,
            },
            editor_id,
            2,
        )
        .unwrap();
    let accepted = execute_as(
        &mut pair.session,
        "accept_proposal",
        &json!({"proposal": reader["proposal"]["id"]}),
        crate::session::ACTOR_USER,
    );
    assert!(accepted.get("error").is_none(), "{accepted}");
    let (editor_texts, reader_texts) = pair.texts();
    assert_eq!(editor_texts, reader_texts);
    assert_eq!(editor_texts, ["Title", "Proposed.", "Extra.", "Beta."]);
}

#[test]
fn a_formula_batch_recalculates_to_the_same_workbook_on_both_surfaces() {
    let csv: &[u8] = include_bytes!("../web/fixtures/merged.ods");
    let mut editor = Editor::open(csv, Some("merged.ods")).unwrap();
    let mut session = Some(Session::open_with_hint(csv.to_vec(), Some("merged.ods")).unwrap());
    // Two batches: a formula that depends on a value, then a column insert
    // that moves both, so the formula must follow its inputs.
    let batches = [
        json!([
            {"command":"set_cell","sheet":0,"cell":{"row":20,"column":0,"value":{"type":"number","value":5.0}}},
            {"command":"set_cell","sheet":0,"cell":{"row":20,"column":1,"value":{"type":"empty"},"formula":"A21*3"}},
            {"command":"recalculate"}
        ]),
        json!([
            {"command":"structural_edit","sheet":0,"edit":{"axis":"column","delete":false,"at":0,"count":1}},
            {"command":"recalculate"}
        ]),
    ];
    for (n, commands) in batches.into_iter().enumerate() {
        let editor_rev = editor.state()["revision"].clone();
        let reader_rev =
            execute_as(&mut session, "get_revision", &json!({}), ACTOR_AGENT)["revision"].clone();
        let editor_result = match editing::request(
            &commands_request(&editor_rev, commands.clone()),
            editing::AGENT_ACTOR,
            1,
        ) {
            Ok(transaction) => match editor.execute(editing::agent(), authority(), transaction) {
                Ok(receipt) => json!({"receipt": receipt}),
                Err(refusal) => json!({"error": refusal.because}),
            },
            Err(refusal) => json!({"error": refusal.because}),
        };
        let reader_result = execute_as(
            &mut session,
            "execute_transaction",
            &commands_request(&reader_rev, commands),
            ACTOR_AGENT,
        );
        let (editor_outcome, reader_outcome) = (outcome(&editor_result), outcome(&reader_result));
        assert_eq!(
            editor_outcome["status"], "applied",
            "batch {n}: {editor_outcome}"
        );
        assert_same_outcome(&editor_outcome, &reader_outcome);
        let reader_workbook = execute_as(&mut session, "get_workbook", &json!({}), ACTOR_AGENT);
        assert_eq!(
            editor.state()["workbook"],
            reader_workbook["workbook"],
            "batch {n}: the recalculated workbooks differ"
        );
    }
    // The formula's result is the recalculated number, and it followed the
    // inserted column from B to C.
    let region = execute_as(
        &mut session,
        "get_cell_region",
        &json!({"sheet":0,"range":"B21:C21"}),
        ACTOR_AGENT,
    );
    let text = region.to_string();
    assert!(text.contains("15"), "expected 15 in {text}");
}
