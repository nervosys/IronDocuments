// SPDX-License-Identifier: AGPL-3.0-or-later
//! Edge cases for citing by identity: the paths identity.rs does not walk.
use irondocuments::{
    adf::AdfDoc,
    agent_ops,
    command::EditAuthority,
    doc::Block,
    document::Document,
    editing::{self, Editor},
    id::NodeId,
};
use serde_json::{Value, json};

const MARKDOWN: &[u8] = b"# Title\n\nAlpha.\n\nBeta.\n";

fn authority() -> EditAuthority {
    EditAuthority {
        actor: editing::AGENT_ACTOR,
        can_edit: true,
    }
}

fn run(editor: &mut Editor, commands: Value, at: u64) {
    let state = editor.state();
    let value = json!({"base_revision": state["revision"], "commands": commands});
    let request = editing::request(&value, editing::AGENT_ACTOR, at).unwrap();
    editor
        .execute(editing::agent(), authority(), request)
        .unwrap();
}

fn node_of(editor: &Editor, text: &str) -> NodeId {
    let state = editor.state();
    for pair in state["blocks"].as_array().unwrap() {
        if pair[1].to_string().contains(text) {
            return serde_json::from_value(pair[0].clone()).unwrap();
        }
    }
    panic!("no block containing {text:?}");
}

fn reopen_save(bytes: &[u8]) -> Vec<u8> {
    Editor::open(bytes, Some("r.md"))
        .unwrap()
        .save("r.md")
        .unwrap()
}

#[test]
fn root_node_is_not_a_citable_block() {
    let editor = Editor::open(MARKDOWN, Some("r.md")).unwrap();
    let bytes = editor.save("r.md").unwrap();
    let verdict = agent_ops::verify_node(&bytes, "Alpha.", NodeId::ROOT).unwrap();
    assert_eq!(verdict["status"], "unknown_node", "{verdict}");
    assert_ne!(verdict["status"], "matched", "{verdict}");
}

#[test]
fn empty_and_whitespace_text_never_match_a_non_empty_block() {
    let editor = Editor::open(MARKDOWN, Some("r.md")).unwrap();
    let alpha = node_of(&editor, "Alpha.");
    let bytes = editor.save("r.md").unwrap();
    for text in ["", "   ", "\n\t"] {
        let verdict = agent_ops::verify_node(&bytes, text, alpha).unwrap();
        assert_eq!(verdict["status"], "drifted", "text {text:?}: {verdict}");
        let positional = agent_ops::verify(&bytes, text, 0, 1).unwrap();
        assert_eq!(
            positional["status"], "drifted",
            "text {text:?}: {positional}"
        );
    }
}

#[test]
fn maximum_counter_and_actor_are_unknown_not_overflowing() {
    let editor = Editor::open(MARKDOWN, Some("r.md")).unwrap();
    let bytes = editor.save("r.md").unwrap();
    let max = NodeId {
        counter: u64::MAX,
        actor: u64::MAX,
    };
    let verdict = agent_ops::verify_node(&bytes, "Alpha.", max).unwrap();
    assert_eq!(verdict["status"], "unknown_node", "{verdict}");
    assert_eq!(verdict["node"]["counter"], u64::MAX);
    assert_eq!(verdict["node"]["actor"], u64::MAX);
}

#[test]
fn markdown_input_is_refused_with_an_error_not_a_panic() {
    let alpha = NodeId {
        counter: 1,
        actor: 1,
    };
    assert!(agent_ops::verify_node(MARKDOWN, "Alpha.", alpha).is_err());
    assert!(agent_ops::verify(MARKDOWN, "Alpha.", 0, 1).is_err());
}

#[test]
fn adf_without_an_op_log_names_no_node() {
    let document = Document::open_with_hint(MARKDOWN, Some("r.md")).unwrap();
    let semantic = document.semantic_view();
    let bytes = agent_ops::write_adf(&semantic, "r.md", irondocuments::detect::Format::Markdown);
    assert!(AdfDoc::sniff(&bytes));

    let positional = agent_ops::verify(&bytes, "Alpha.", 0, 1).unwrap();
    assert_eq!(positional["status"], "matched", "{positional}");
    assert!(positional["node"].is_null(), "{positional}");

    // A document with no history has no nodes. Say so; never name one from nothing.
    let probe = NodeId {
        counter: 1,
        actor: 2,
    };
    let verdict = agent_ops::verify_node(&bytes, "Alpha.", probe).unwrap();
    assert_eq!(verdict["status"], "unknown_node", "{verdict}");
}

#[test]
fn truncated_or_corrupted_adf_never_panics() {
    let mut editor = Editor::open(MARKDOWN, Some("r.md")).unwrap();
    let alpha = node_of(&editor, "Alpha.");
    run(
        &mut editor,
        json!([{"command":"insert_block","after":null,"block":Block::paragraph("Inserted first.")}]),
        1,
    );
    let bytes = editor.save("r.md").unwrap();
    let len = bytes.len();

    let mut cuts: Vec<usize> = vec![0, 1, 4, 8, 12, 16, 32, len / 4, len / 2, len * 3 / 4];
    cuts.extend(len.saturating_sub(64)..len);
    for cut in cuts {
        let slice = &bytes[..cut.min(len)];
        let _ = agent_ops::verify_node(slice, "Alpha.", alpha);
        let _ = agent_ops::verify(slice, "Alpha.", 0, 1);
    }

    // Flip every byte in the tail, where the op log lives.
    for index in len.saturating_sub(256)..len {
        let mut flipped = bytes.clone();
        flipped[index] ^= 0xFF;
        let _ = agent_ops::verify_node(&flipped, "Alpha.", alpha);
        let _ = agent_ops::verify(&flipped, "Alpha.", 0, 1);
    }
}

#[test]
fn duplicate_text_resolves_each_node_to_its_own_block() {
    let editor = Editor::open(b"Same.\n\nSame.\n\nOther.\n", Some("r.md")).unwrap();
    let state = editor.state();
    let blocks = state["blocks"].as_array().unwrap();
    assert_eq!(blocks[0][1].to_string().matches("Same.").count(), 1);
    let first: NodeId = serde_json::from_value(blocks[0][0].clone()).unwrap();
    let second: NodeId = serde_json::from_value(blocks[1][0].clone()).unwrap();
    assert_ne!(first, second);
    let bytes = editor.save("r.md").unwrap();

    let a = agent_ops::verify_node(&bytes, "Same.", first).unwrap();
    let b = agent_ops::verify_node(&bytes, "Same.", second).unwrap();
    assert_eq!(a["status"], "matched", "{a}");
    assert_eq!(b["status"], "matched", "{b}");
    assert_eq!(a["current_block"], 0, "{a}");
    assert_eq!(b["current_block"], 1, "{b}");
    assert_eq!(a["moved"], false);
    assert_eq!(b["moved"], false);
}

#[test]
fn repeated_front_inserts_then_replace_keep_an_original_citable_after_reopen() {
    let mut editor = Editor::open(MARKDOWN, Some("r.md")).unwrap();
    let alpha = node_of(&editor, "Alpha.");
    let beta = node_of(&editor, "Beta.");
    run(
        &mut editor,
        json!([{"command":"insert_block","after":null,"block":Block::paragraph("First new.")}]),
        1,
    );
    run(
        &mut editor,
        json!([{"command":"insert_block","after":null,"block":Block::paragraph("Second new.")}]),
        2,
    );
    run(
        &mut editor,
        json!([{"command":"replace_block","target":beta,"block":Block::paragraph("Beta, revised.")}]),
        3,
    );
    let saved = editor.save("r.md").unwrap();
    let reopened = reopen_save(&saved);

    let verdict = agent_ops::verify_node(&reopened, "Alpha.", alpha).unwrap();
    assert_eq!(verdict["status"], "matched", "{verdict}");
    assert_eq!(verdict["moved"], true, "{verdict}");
    assert_eq!(verdict["current_block"], 3, "{verdict}");
    assert_eq!(verdict["provenance"]["import_block"], 1, "{verdict}");
    assert_eq!(
        verdict["provenance"]["edited_since_import"], false,
        "{verdict}"
    );
    assert_eq!(
        verdict["provenance"]["text_matches_import"], true,
        "{verdict}"
    );
}

#[test]
fn a_deleted_block_restored_is_matched_again() {
    let mut editor = Editor::open(MARKDOWN, Some("r.md")).unwrap();
    let beta = node_of(&editor, "Beta.");
    run(
        &mut editor,
        json!([{"command":"delete_block","target":beta}]),
        1,
    );
    run(
        &mut editor,
        json!([{"command":"restore_block","target":beta}]),
        2,
    );
    let bytes = editor.save("r.md").unwrap();

    let verdict = agent_ops::verify_node(&bytes, "Beta.", beta).unwrap();
    assert_eq!(verdict["status"], "matched", "{verdict}");
    assert!(verdict["current_block"].is_u64(), "{verdict}");
}

#[test]
fn unicode_and_crlf_source_round_trips_with_identity() {
    let source = "# Título\r\n\r\nÁlpha — café.\r\n\r\n日本語です。\r\n".as_bytes();
    let editor = Editor::open(source, Some("r.md")).unwrap();
    let alpha = node_of(&editor, "café");
    let jp = node_of(&editor, "日本語");
    let bytes = editor.save("r.md").unwrap();
    let reopened = reopen_save(&bytes);

    let a = agent_ops::verify_node(&reopened, "Álpha — café.", alpha).unwrap();
    assert_eq!(a["status"], "matched", "{a}");
    assert_eq!(a["provenance"]["text_matches_import"], true, "{a}");
    assert_eq!(a["provenance"]["edited_since_import"], false, "{a}");

    let j = agent_ops::verify_node(&reopened, "日本語です。", jp).unwrap();
    assert_eq!(j["status"], "matched", "{j}");
    assert_eq!(j["provenance"]["edited_since_import"], false, "{j}");
}

#[test]
fn more_than_twenty_blocks_insert_in_middle_shifts_only_the_blocks_below() {
    let source: String = (0..25).map(|i| format!("P{i:02}.\n\n")).collect();
    let mut editor = Editor::open(source.as_bytes(), Some("r.md")).unwrap();
    let p15 = node_of(&editor, "P15.");
    let p22 = node_of(&editor, "P22.");
    let p05 = node_of(&editor, "P05.");
    let anchor = node_of(&editor, "P10.");
    run(
        &mut editor,
        json!([{"command":"insert_block","after":anchor,"block":Block::paragraph("Middle.")}]),
        1,
    );
    let bytes = editor.save("r.md").unwrap();

    let p22v = agent_ops::verify_node(&bytes, "P22.", p22).unwrap();
    assert_eq!(p22v["status"], "matched", "{p22v}");
    assert_eq!(p22v["provenance"]["import_block"], 22, "{p22v}");
    assert_eq!(p22v["current_block"], 23, "{p22v}");
    assert_eq!(p22v["moved"], true, "{p22v}");

    let p15v = agent_ops::verify_node(&bytes, "P15.", p15).unwrap();
    assert_eq!(p15v["current_block"], 16, "{p15v}");

    // Above the insertion nothing moved.
    let p05v = agent_ops::verify_node(&bytes, "P05.", p05).unwrap();
    assert_eq!(p05v["current_block"], 5, "{p05v}");
    assert_eq!(p05v["moved"], false, "{p05v}");

    // The positional answer for a block past 20 must name the same node.
    let positional = agent_ops::verify(&bytes, "P22.", 0, 22).unwrap();
    assert_eq!(positional["status"], "matched", "{positional}");
    assert_eq!(positional["node"]["counter"], p22.counter, "{positional}");
    assert_eq!(positional["node"]["actor"], p22.actor, "{positional}");
}
