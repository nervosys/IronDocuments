// SPDX-License-Identifier: AGPL-3.0-or-later
//! Prose sections after the first are edited through the same log as the first.
//!
//! The fixture is an HTML file whose three `<section>` elements become three
//! prose sections. Every block of every section gets a node id from the log,
//! and the same commands edit any of them, with undo, preview, retry, save and
//! reopen behaving as they do for the first section.
use irondocuments::{
    adf::{
        AdfDoc, AdfWriter, Header,
        oplog::{Actor, from_blocks},
    },
    agent_ops,
    command::{self, EditAuthority, SemanticChange},
    doc::Block,
    document::Document,
    editing::{self, Editor},
};
use serde_json::{Value, json};

const DECK: &[u8] = b"<html><body>\
<section><p>Alpha one.</p><p>Beta one.</p></section>\
<section><p>Alpha two.</p><p>Beta two.</p></section>\
<section><p>Alpha three.</p><p>Beta three.</p><p>Gamma three.</p></section>\
</body></html>";

fn authority() -> EditAuthority {
    EditAuthority {
        actor: editing::AGENT_ACTOR,
        can_edit: true,
    }
}

/// Run one transaction against the current revision and return its receipt.
fn apply(editor: &mut Editor, commands: Value, at: u64) -> Value {
    let state = editor.state();
    let value = json!({"base_revision": state["revision"], "commands": commands});
    let request = editing::request(&value, editing::AGENT_ACTOR, at).unwrap();
    let receipt = editor
        .execute(editing::agent(), authority(), request)
        .unwrap();
    serde_json::to_value(receipt).unwrap()
}

fn text_of(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(text)) = map.get("text") {
                out.push_str(text);
            }
            for child in map.values() {
                text_of(child, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|child| text_of(child, out)),
        _ => {}
    }
}

fn block_text(block: &Value) -> String {
    let mut out = String::new();
    text_of(block, &mut out);
    out
}

/// The text of every block of every section, in section order.
fn texts(state: &Value) -> Vec<Vec<String>> {
    state["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|section| {
            section["blocks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|pair| block_text(&pair[1]))
                .collect()
        })
        .collect()
}

fn section_text(state: &Value, section: usize) -> Vec<String> {
    texts(state).remove(section)
}

/// The node id of the block in `section` whose text is `text`.
fn node(state: &Value, section: usize, text: &str) -> Value {
    state["sections"][section]["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pair| block_text(&pair[1]) == text)
        .map(|pair| pair[0].clone())
        .unwrap_or_else(|| panic!("no block {text:?} in section {section}"))
}

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn deck() -> Editor {
    Editor::open(DECK, Some("deck.html")).unwrap()
}

/// The three edits used throughout: a replace in section 2, and an insert and
/// a delete in section 3, all in one transaction.
fn batch_edit(editor: &mut Editor, at: u64) -> Value {
    let state = editor.state();
    let alpha_two = node(&state, 1, "Alpha two.");
    let gamma = node(&state, 2, "Gamma three.");
    let beta = node(&state, 2, "Beta three.");
    apply(
        editor,
        json!([
            {"command":"replace_block","target":alpha_two,"block":Block::paragraph("Alpha two, revised.")},
            {"command":"insert_block","after":null,"section":2,"block":Block::paragraph("Intro three.")},
            {"command":"insert_block","after":gamma,"section":2,"block":Block::paragraph("Delta three.")},
            {"command":"delete_block","target":beta}
        ]),
        at,
    )
}

#[test]
fn every_section_is_seeded_with_its_own_block_identities() {
    let state = deck().state();
    assert_eq!(
        texts(&state),
        vec![
            words(&["Alpha one.", "Beta one."]),
            words(&["Alpha two.", "Beta two."]),
            words(&["Alpha three.", "Beta three.", "Gamma three."]),
        ]
    );
    // Section 0 is the `blocks` field, as it always was.
    assert_eq!(state["blocks"], state["sections"][0]["blocks"]);
    // Ids are allocated in document order: section 0 first, then 1, then 2.
    assert_eq!(node(&state, 0, "Alpha one.")["counter"], 1);
    assert_eq!(node(&state, 1, "Alpha two.")["counter"], 3);
    assert_eq!(node(&state, 2, "Alpha three.")["counter"], 5);
}

#[test]
fn edits_in_sections_two_and_three_go_through_the_one_path() {
    let mut editor = deck();
    let before = editor.state();
    let alpha_two = node(&before, 1, "Alpha two.");
    let alpha_three = node(&before, 2, "Alpha three.");
    let section_one = section_text(&before, 0);

    batch_edit(&mut editor, 1);
    let after = editor.state();

    assert_eq!(
        section_text(&after, 0),
        section_one,
        "section one is untouched"
    );
    assert_eq!(
        section_text(&after, 1),
        words(&["Alpha two, revised.", "Beta two."])
    );
    assert_eq!(
        section_text(&after, 2),
        words(&[
            "Intro three.",
            "Alpha three.",
            "Gamma three.",
            "Delta three."
        ])
    );
    // Replacing keeps the node; inserting above it does not move its identity.
    assert_eq!(node(&after, 1, "Alpha two, revised."), alpha_two);
    assert_eq!(node(&after, 2, "Alpha three."), alpha_three);
}

#[test]
fn undo_and_redo_restore_each_edit_in_its_own_section() {
    let mut editor = deck();
    let state = editor.state();
    let alpha_two = node(&state, 1, "Alpha two.");
    let gamma = node(&state, 2, "Gamma three.");
    let beta = node(&state, 2, "Beta three.");

    let edit_section_two = apply(
        &mut editor,
        json!([{"command":"replace_block","target":alpha_two,"block":Block::paragraph("Alpha two, revised.")}]),
        1,
    );
    let insert_section_three = apply(
        &mut editor,
        json!([{"command":"insert_block","after":gamma,"section":2,"block":Block::paragraph("Delta three.")}]),
        2,
    );
    let delete_section_three = apply(
        &mut editor,
        json!([{"command":"delete_block","target":beta}]),
        3,
    );
    assert_eq!(
        section_text(&editor.state(), 2),
        words(&["Alpha three.", "Gamma three.", "Delta three."])
    );

    let undo = |tx: &Value| json!([{"command":"undo","transaction":tx["transaction"]}]);
    let redo = |tx: &Value| json!([{"command":"redo","transaction":tx["transaction"]}]);

    // The deletion comes back at its original position, with its original id.
    apply(&mut editor, undo(&delete_section_three), 4);
    let restored = editor.state();
    assert_eq!(
        section_text(&restored, 2),
        words(&[
            "Alpha three.",
            "Beta three.",
            "Gamma three.",
            "Delta three."
        ])
    );
    assert_eq!(node(&restored, 2, "Beta three."), beta);

    apply(&mut editor, redo(&delete_section_three), 5);
    assert_eq!(
        section_text(&editor.state(), 2),
        words(&["Alpha three.", "Gamma three.", "Delta three."])
    );

    apply(&mut editor, undo(&insert_section_three), 6);
    assert_eq!(
        section_text(&editor.state(), 2),
        words(&["Alpha three.", "Gamma three."])
    );
    apply(&mut editor, redo(&insert_section_three), 7);
    assert_eq!(
        section_text(&editor.state(), 2),
        words(&["Alpha three.", "Gamma three.", "Delta three."])
    );

    apply(&mut editor, undo(&edit_section_two), 8);
    assert_eq!(
        section_text(&editor.state(), 1),
        words(&["Alpha two.", "Beta two."])
    );
    apply(&mut editor, redo(&edit_section_two), 9);
    let final_state = editor.state();
    assert_eq!(
        section_text(&final_state, 1),
        words(&["Alpha two, revised.", "Beta two."])
    );
    assert_eq!(
        section_text(&final_state, 0),
        words(&["Alpha one.", "Beta one."])
    );
}

#[test]
fn preview_names_the_section_and_changes_nothing() {
    let editor = deck();
    let state = editor.state();
    let gamma = node(&state, 2, "Gamma three.");
    let value = json!({
        "base_revision": state["revision"],
        "commands": [{"command":"insert_block","after":gamma,"block":Block::paragraph("Delta three.")}]
    });
    let request = editing::request(&value, editing::AGENT_ACTOR, 1).unwrap();
    let preview = editor
        .preview(editing::agent(), authority(), request)
        .unwrap();

    let sections: Vec<usize> = preview
        .diff
        .iter()
        .filter_map(|change| match change {
            SemanticChange::Block { section, .. } => Some(*section as usize),
            _ => None,
        })
        .collect();
    assert_eq!(
        sections,
        vec![2],
        "the diff places the insert in section three"
    );
    assert_eq!(preview.sections.len(), 3);
    assert_eq!(preview.sections[2].blocks.len(), 4);

    assert_eq!(editor.state()["revision"], state["revision"]);
    assert_eq!(section_text(&editor.state(), 2), section_text(&state, 2));
    // Authority is still required for a preview, as for a commit.
    let refused = editor
        .preview(
            editing::agent(),
            EditAuthority {
                actor: editing::AGENT_ACTOR,
                can_edit: false,
            },
            editing::request(&value, editing::AGENT_ACTOR, 1).unwrap(),
        )
        .unwrap_err();
    assert!(refused.because.contains("authority"));
}

#[test]
fn a_retried_section_edit_is_recognised_and_not_applied_twice() {
    let mut editor = deck();
    let state = editor.state();
    let gamma = node(&state, 2, "Gamma three.");
    let value = json!({
        "idempotency_key": "section-three-insert",
        "base_revision": state["revision"],
        "commands": [{"command":"insert_block","after":gamma,"section":2,"block":Block::paragraph("Delta three.")}]
    });
    let first = editor
        .execute(
            editing::agent(),
            authority(),
            editing::request(&value, editing::AGENT_ACTOR, 1).unwrap(),
        )
        .unwrap();
    assert!(!first.replayed);

    let retry = editor
        .execute(
            editing::agent(),
            authority(),
            editing::request(&value, editing::AGENT_ACTOR, 2).unwrap(),
        )
        .unwrap();
    assert!(retry.replayed);
    assert_eq!(
        section_text(&editor.state(), 2),
        words(&[
            "Alpha three.",
            "Beta three.",
            "Gamma three.",
            "Delta three."
        ])
    );
}

#[test]
fn refusals_name_the_section_rule_they_break() {
    let mut editor = deck();
    let state = editor.state();
    let alpha_two = node(&state, 1, "Alpha two.");
    let refuse = |editor: &mut Editor, commands: Value| {
        let value = json!({"base_revision": editor.state()["revision"], "commands": commands});
        editor
            .execute(
                editing::agent(),
                authority(),
                editing::request(&value, editing::AGENT_ACTOR, 1).unwrap(),
            )
            .unwrap_err()
            .because
    };

    // A section the log does not address cannot be opened by number alone.
    assert!(
        refuse(
            &mut editor,
            json!([{"command":"insert_block","after":null,"section":7,"block":Block::paragraph("x")}])
        )
        .contains("cannot take edits")
    );
    // An anchor in section two cannot be used with section three.
    assert!(
        refuse(
            &mut editor,
            json!([{"command":"insert_block","after":alpha_two,"section":2,"block":Block::paragraph("x")}])
        )
        .contains("not in that section")
    );
    // An unknown node is refused, as in section one.
    assert!(
        refuse(
            &mut editor,
            json!([{"command":"delete_block","target":{"counter":999,"actor":1}}])
        )
        .contains("absent or deleted")
    );
    // A refused batch leaves the document as it was.
    assert_eq!(editor.state()["revision"], state["revision"]);
}

#[test]
fn save_and_reopen_keep_every_section_and_node_id() {
    let mut editor = deck();
    batch_edit(&mut editor, 1);
    let edited = editor.state();

    let bytes = editor.save("deck.html").unwrap();
    assert_eq!(
        Header::read(&bytes).unwrap().version_minor,
        9,
        "a log with later-section blocks is stamped with the new minor"
    );

    let mut reopened = Editor::open(&bytes, Some("deck.html")).unwrap();
    let state = reopened.state();
    assert_eq!(state["sections"], edited["sections"]);
    assert_eq!(state["blocks"], edited["blocks"]);

    let semantic = AdfDoc::open(&bytes).unwrap().to_semantic().unwrap();
    let from_file: Vec<Vec<String>> = semantic
        .sections
        .iter()
        .map(|section| {
            section
                .blocks
                .iter()
                .map(|block| {
                    let mut out = String::new();
                    irondocuments::doc::block_text_into(block, &mut out);
                    out.trim().to_string()
                })
                .collect()
        })
        .collect();
    assert_eq!(from_file, texts(&edited));

    // The reopened log is live: a later section edit lands on it too.
    let gamma = node(&state, 2, "Gamma three.");
    apply(
        &mut reopened,
        json!([{"command":"replace_block","target":gamma,"block":Block::paragraph("Gamma three, revised.")}]),
        2,
    );
    assert_eq!(
        section_text(&reopened.state(), 2)[2],
        "Gamma three, revised."
    );
}

#[test]
fn search_and_verify_cite_an_edited_block_in_section_two_by_node() {
    let mut editor = deck();
    let before = editor.state();
    let alpha_two = node(&before, 1, "Alpha two.");
    batch_edit(&mut editor, 1);
    let bytes = editor.save("deck.html").unwrap();
    let document = Document::open(&bytes).unwrap();

    let hits = agent_ops::search(&bytes, &document, "revised").unwrap()["hits"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0]["section"], 1);
    assert_eq!(hits[0]["node"], alpha_two);

    // By identity, the edited block is the text as it now stands, and it moved
    // nowhere within its section.
    let by_node: Value = serde_json::from_value(
        agent_ops::verify_node(
            &bytes,
            "Alpha two, revised.",
            serde_json::from_value(alpha_two.clone()).unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(by_node["status"], "matched");
    assert_eq!(by_node["section"], 1);
    assert_eq!(by_node["current_block"], 0);
    assert_eq!(by_node["moved"], false);
    assert_eq!(by_node["provenance"]["edited_since_import"], true);
    assert_eq!(by_node["provenance"]["import_block"], 0);

    // By position, provenance answers in import-time coordinates: the imported
    // text matches the row recorded for section two, block zero, and the node
    // named is the same identity as before the edit.
    let by_position = agent_ops::verify(&bytes, "Alpha two.", 1, 0).unwrap();
    assert_eq!(by_position["status"], "matched");
    assert_eq!(by_position["node"], alpha_two);
}

#[test]
fn section_one_keeps_its_identities_and_provenance_after_edits_elsewhere() {
    let mut editor = deck();
    let before = editor.state();
    batch_edit(&mut editor, 1);
    let bytes = editor.save("deck.html").unwrap();

    let after = Editor::open(&bytes, None).unwrap().state();
    assert_eq!(after["sections"][0], before["sections"][0]);
    let verdict = agent_ops::verify(&bytes, "Alpha one.", 0, 0).unwrap();
    assert_eq!(verdict["status"], "matched");
    assert_eq!(verdict["node"], node(&before, 0, "Alpha one."));
}

#[test]
fn exports_after_edits_carry_every_section() {
    let mut editor = deck();
    batch_edit(&mut editor, 1);
    let bytes = editor.save("deck.html").unwrap();
    let document = Document::open(&bytes).unwrap();

    let markdown =
        String::from_utf8(agent_ops::convert(&document, "deck.html", "markdown").unwrap()).unwrap();
    assert!(markdown.contains("Alpha one."), "{markdown}");
    assert!(markdown.contains("Alpha two, revised."), "{markdown}");
    assert!(markdown.contains("Delta three."), "{markdown}");
    assert!(markdown.contains("Intro three."), "{markdown}");
    assert!(!markdown.contains("Beta three."), "{markdown}");

    let docx = agent_ops::convert(&document, "deck.html", "docx").unwrap();
    let reread = Document::open(&docx).unwrap();
    let text =
        String::from_utf8_lossy(&agent_ops::convert(&reread, "deck.docx", "markdown").unwrap())
            .into_owned();
    assert!(text.contains("Alpha two, revised."), "{text}");
    assert!(text.contains("Delta three."), "{text}");
    assert!(!text.contains("Beta three."), "{text}");
}

#[test]
fn a_single_section_document_is_stamped_as_before() {
    let mut editor = Editor::open(b"# Title\n\nAlpha.\n\nBeta.\n", Some("r.md")).unwrap();
    apply(
        &mut editor,
        json!([{"command":"insert_block","after":null,"block":Block::paragraph("First.")}]),
        1,
    );
    let bytes = editor.save("r.md").unwrap();
    assert_eq!(Header::read(&bytes).unwrap().version_minor, 8);
    assert_eq!(editor.state()["sections"].as_array().unwrap().len(), 1);
}

#[test]
fn a_log_written_before_section_parents_keeps_its_snapshot_for_later_sections() {
    // A log as an earlier version wrote it: only the first section's blocks,
    // with one edit made to them.
    let semantic = Document::open(DECK).unwrap().semantic_view().into_owned();
    let mut log = from_blocks(&semantic.sections[0].blocks, editing::USER_ACTOR, 0);
    log.register_actor(Actor {
        id: editing::USER_ACTOR,
        name: "user".into(),
        is_agent: false,
    });
    let value = json!({
        "base_revision": command::revision(&log),
        "commands": [{"command":"insert_block","after":null,"block":Block::paragraph("Legacy edit.")}]
    });
    let request = editing::request(&value, editing::AGENT_ACTOR, 1).unwrap();
    command::execute(&mut log, editing::agent(), authority(), request).unwrap();
    let bytes = AdfWriter::new().with_oplog(log).write(&semantic, "html");
    assert_eq!(Header::read(&bytes).unwrap().version_minor, 8);

    // The log addresses one section; the others keep the snapshot as imported,
    // and cannot be edited through it.
    let mut editor = Editor::open(&bytes, Some("deck.html")).unwrap();
    let state = editor.state();
    assert_eq!(state["sections"].as_array().unwrap().len(), 1);
    assert_eq!(section_text(&state, 0)[0], "Legacy edit.");
    let value = json!({
        "base_revision": state["revision"],
        "commands": [{"command":"insert_block","after":null,"section":2,"block":Block::paragraph("x")}]
    });
    let refusal = editor
        .execute(
            editing::agent(),
            authority(),
            editing::request(&value, editing::AGENT_ACTOR, 2).unwrap(),
        )
        .unwrap_err();
    assert!(refusal.because.contains("cannot take edits"));

    let snapshot = AdfDoc::open(&bytes).unwrap().to_semantic().unwrap();
    assert_eq!(snapshot.sections.len(), 3);
    assert_eq!(snapshot.sections[2].blocks.len(), 3);
}

/// Section 1 is empty at import. Sections 0 and 2 have one block each.
const WITH_EMPTY_SECTION: &[u8] = b"<html><body>\
<section><p>Alpha one.</p></section>\
<section></section>\
<section><p>Alpha three.</p></section>\
</body></html>";

fn section_one_texts(state: &Value) -> Vec<String> {
    section_text(state, 1)
}

#[test]
fn a_section_empty_at_import_takes_its_first_block_and_keeps_it() {
    let mut editor = Editor::open(WITH_EMPTY_SECTION, Some("gap.html")).unwrap();
    let state = editor.state();
    assert_eq!(state["sections"].as_array().unwrap().len(), 3);
    assert!(section_one_texts(&state).is_empty());
    let base = state["revision"].clone();

    // A preview names section 1, and changes neither the revision nor the text.
    let value = json!({
        "base_revision": base,
        "commands": [{"command":"insert_block","after":null,"section":1,"block":Block::paragraph("Beta opens two.")}]
    });
    let request = editing::request(&value, editing::AGENT_ACTOR, 1).unwrap();
    let preview = editor
        .preview(editing::agent(), authority(), request.clone())
        .unwrap();
    let previewed = preview
        .sections
        .iter()
        .find(|section| section.section == 1)
        .expect("the empty section is previewed");
    assert_eq!(previewed.blocks.len(), 1);
    assert_eq!(editor.state()["revision"], base);

    // The commit inserts it, and the block carries a node id like any other.
    let receipt = editor
        .execute(editing::agent(), authority(), request)
        .unwrap();
    let receipt = serde_json::to_value(receipt).unwrap();
    let state = editor.state();
    assert_eq!(section_one_texts(&state), words(&["Beta opens two."]));
    assert_eq!(node(&state, 1, "Beta opens two.")["counter"], 3);

    // Undo empties the section again. It stays addressable, so a second insert
    // into it works.
    apply(
        &mut editor,
        json!([{"command":"undo","transaction":receipt["transaction"]}]),
        2,
    );
    assert!(section_one_texts(&editor.state()).is_empty());
    apply(
        &mut editor,
        json!([{"command":"insert_block","after":null,"section":1,"block":Block::paragraph("Beta again.")}]),
        3,
    );

    // Saved, the section's block is stamped with the later-section minor, and
    // reopening keeps it, with its id.
    let bytes = editor.save("gap.html").unwrap();
    assert_eq!(Header::read(&bytes).unwrap().version_minor, 9);
    let reopened = Editor::open(&bytes, Some("gap.html")).unwrap();
    let state = reopened.state();
    assert_eq!(section_one_texts(&state), words(&["Beta again."]));
    assert_eq!(
        state["sections"][2]["blocks"],
        editor.state()["sections"][2]["blocks"]
    );
}

#[test]
fn an_untouched_empty_section_stays_addressable_after_reopen() {
    // Edit section 2 only, save, and reopen: section 1 is still empty in the
    // snapshot and in the log, and must still take its first block.
    let mut editor = Editor::open(WITH_EMPTY_SECTION, Some("gap.html")).unwrap();
    let state = editor.state();
    let alpha_three = node(&state, 2, "Alpha three.");
    apply(
        &mut editor,
        json!([{"command":"replace_block","target":alpha_three,"block":Block::paragraph("Alpha three, revised.")}]),
        1,
    );
    let bytes = editor.save("gap.html").unwrap();

    let mut reopened = Editor::open(&bytes, Some("gap.html")).unwrap();
    let state = reopened.state();
    assert_eq!(state["sections"].as_array().unwrap().len(), 3);
    assert!(section_one_texts(&state).is_empty());
    apply(
        &mut reopened,
        json!([{"command":"insert_block","after":null,"section":1,"block":Block::paragraph("Late.")}]),
        2,
    );
    assert_eq!(section_one_texts(&reopened.state()), words(&["Late."]));
    assert_eq!(
        section_text(&reopened.state(), 2),
        words(&["Alpha three, revised."])
    );
}

#[test]
fn the_first_block_of_an_empty_document_is_accepted() {
    let mut editor = Editor::open(b"<html><body></body></html>", Some("empty.html")).unwrap();
    assert!(
        editor.state()["sections"][0]["blocks"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    apply(
        &mut editor,
        json!([{"command":"insert_block","after":null,"block":Block::paragraph("First.")}]),
        1,
    );
    let bytes = editor.save("empty.html").unwrap();
    assert_eq!(Header::read(&bytes).unwrap().version_minor, 8);
    let reopened = Editor::open(&bytes, Some("empty.html")).unwrap();
    assert_eq!(section_text(&reopened.state(), 0), words(&["First."]));
}
