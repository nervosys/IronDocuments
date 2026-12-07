// SPDX-License-Identifier: AGPL-3.0-or-later
//! Citing by identity rather than by position.
//!
//! ADF keeps the snapshot as imported and the log as current. These tests pin
//! that ownership rule and the behaviour built on it: a citation that names a
//! node must survive an edit that shifts every position.
use irondocuments::{
    adf::AdfDoc,
    agent_ops,
    command::EditAuthority,
    doc::Block,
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

/// A document where "Inserted first." now sits above everything imported.
fn edited() -> (Editor, Vec<u8>) {
    let mut editor = Editor::open(MARKDOWN, Some("r.md")).unwrap();
    run(
        &mut editor,
        json!([{"command":"insert_block","after":null,"block":Block::paragraph("Inserted first.")}]),
        1,
    );
    let bytes = editor.save("r.md").unwrap();
    (editor, bytes)
}

fn snapshot_and_provenance(bytes: &[u8]) -> (usize, Vec<u32>) {
    let adf = AdfDoc::open(bytes).unwrap();
    let blocks = adf.section(0).unwrap().blocks.len();
    let rows = (0..16u32)
        .filter(|block| adf.provenance().find(0, *block).is_some())
        .collect();
    (blocks, rows)
}

#[test]
fn the_snapshot_stays_as_imported_across_repeated_saves() {
    let (_, first) = edited();
    let second = Editor::open(&first, None).unwrap().save("r.md").unwrap();

    // The rule the rest depends on: edits live in the log, never in the
    // snapshot, so provenance positions keep meaning "as imported".
    assert_eq!(snapshot_and_provenance(&first), (3, vec![0, 1, 2]));
    assert_eq!(snapshot_and_provenance(&second), (3, vec![0, 1, 2]));
}

#[test]
fn a_citation_by_node_survives_an_insertion_above_it() {
    let (editor, bytes) = edited();
    let alpha = node_of(&editor, "Alpha.");

    let verdict = agent_ops::verify_node(&bytes, "Alpha.", alpha).unwrap();

    assert_eq!(verdict["status"], "matched", "{verdict}");
    assert_eq!(verdict["moved"], true, "{verdict}");
    // Title was 0 and Alpha 1 at import; the insertion above pushed it to 2.
    assert_eq!(verdict["provenance"]["import_block"], 1);
    assert_eq!(verdict["current_block"], 2);
    assert_eq!(verdict["provenance"]["edited_since_import"], false);
    assert_eq!(verdict["provenance"]["text_matches_import"], true);
}

#[test]
fn verifying_by_position_also_names_the_node_so_callers_can_stop_using_position() {
    // Provenance is keyed by import position, which stops meaning "where it is
    // now" the moment something is inserted above. The positional answer is
    // unchanged for compatibility, and now carries the identity to cite instead.
    let (editor, bytes) = edited();
    let alpha = node_of(&editor, "Alpha.");
    let by_position = agent_ops::verify(&bytes, "Alpha.", 0, 1).unwrap();
    assert_eq!(by_position["status"], "matched");
    assert_eq!(by_position["node"]["counter"], alpha.counter);
    assert_eq!(by_position["node"]["actor"], alpha.actor);
}

#[test]
fn an_edited_node_reports_drift_and_keeps_its_identity() {
    let (mut editor, _) = edited();
    let alpha = node_of(&editor, "Alpha.");
    run(
        &mut editor,
        json!([{"command":"replace_block","target":alpha,"block":Block::paragraph("Alpha, revised.")}]),
        2,
    );
    let bytes = editor.save("r.md").unwrap();

    let old = agent_ops::verify_node(&bytes, "Alpha.", alpha).unwrap();
    assert_eq!(old["status"], "drifted", "{old}");
    assert_eq!(old["provenance"]["edited_since_import"], true);
    assert_eq!(old["provenance"]["text_matches_import"], true);

    let new = agent_ops::verify_node(&bytes, "Alpha, revised.", alpha).unwrap();
    assert_eq!(new["status"], "matched", "{new}");
    assert_eq!(new["provenance"]["text_matches_import"], false);
}

#[test]
fn a_deleted_node_says_deleted_rather_than_vanishing() {
    let (mut editor, _) = edited();
    let beta = node_of(&editor, "Beta.");
    run(
        &mut editor,
        json!([{"command":"delete_block","target":beta}]),
        2,
    );
    let bytes = editor.save("r.md").unwrap();

    let verdict = agent_ops::verify_node(&bytes, "Beta.", beta).unwrap();
    assert_eq!(verdict["status"], "deleted", "{verdict}");
}

#[test]
fn a_node_that_never_existed_is_not_confused_with_a_deleted_one() {
    let (_, bytes) = edited();
    let stranger = NodeId {
        counter: 9_999,
        actor: 7,
    };
    let verdict = agent_ops::verify_node(&bytes, "x", stranger).unwrap();
    assert_eq!(verdict["status"], "unknown_node", "{verdict}");
}

#[test]
fn a_node_added_after_import_has_no_import_provenance() {
    let (editor, bytes) = edited();
    let added = node_of(&editor, "Inserted first.");

    let verdict = agent_ops::verify_node(&bytes, "Inserted first.", added).unwrap();

    assert_eq!(verdict["status"], "matched", "{verdict}");
    assert!(verdict["provenance"]["detail"].is_string(), "{verdict}");
    assert_eq!(verdict["moved"], false);
}

#[test]
fn a_log_that_disagrees_with_the_provenance_is_not_trusted() {
    // Seed a log from different text. Its first inserts do not hash to what
    // was recorded at import, so naming them as the originals would attach the
    // wrong identity to a citation. No identity is the honest answer.
    let document =
        irondocuments::document::Document::open_with_hint(MARKDOWN, Some("r.md")).unwrap();
    let semantic = document.semantic_view();
    let mut bytes =
        agent_ops::write_adf(&semantic, "r.md", irondocuments::detect::Format::Markdown);
    let impostor = irondocuments::adf::oplog::from_blocks(
        &[
            Block::paragraph("Something"),
            Block::paragraph("else"),
            Block::paragraph("entirely"),
        ],
        1,
        0,
    );
    irondocuments::adf::write::append_ops(&mut bytes, &impostor, None);

    let verdict = agent_ops::verify(&bytes, "Alpha.", 0, 1).unwrap();
    assert_eq!(verdict["status"], "matched");
    assert!(verdict["node"].is_null(), "{verdict}");
}

/// The whole path an agent takes, through the real binary and nothing private:
/// read the state, edit above a block, then cite that block by identity.
#[test]
fn the_cli_cites_by_node_across_an_insertion() {
    let dir = std::env::temp_dir().join(format!("irondocuments-identity-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (source, request, output) = (
        dir.join("source.md"),
        dir.join("request.json"),
        dir.join("result.adf"),
    );
    std::fs::write(&source, MARKDOWN).unwrap();
    let exe = env!("CARGO_BIN_EXE_irondoc");
    let irondoc =
        |args: &[&std::ffi::OsStr]| std::process::Command::new(exe).args(args).output().unwrap();
    let os = |s: &'static str| std::ffi::OsStr::new(s);

    let state = irondoc(&[os("state"), source.as_os_str()]);
    assert!(state.status.success());
    let state: Value = serde_json::from_slice(&state.stdout).unwrap();
    let alpha = state["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pair| pair[1].to_string().contains("Alpha."))
        .map(|pair| pair[0].clone())
        .unwrap();

    let edit = json!({"base_revision":state["revision"],"commands":[
        {"command":"insert_block","after":null,"block":Block::paragraph("Inserted first.")}]});
    std::fs::write(&request, serde_json::to_vec(&edit).unwrap()).unwrap();
    let committed = irondoc(&[
        os("transaction"),
        source.as_os_str(),
        os("--request"),
        request.as_os_str(),
        os("--output"),
        output.as_os_str(),
    ]);
    assert!(
        committed.status.success(),
        "{}",
        String::from_utf8_lossy(&committed.stderr)
    );

    let spec = format!("{}:{}", alpha["counter"], alpha["actor"]);
    let verdict = irondoc(&[
        os("verify"),
        output.as_os_str(),
        os("Alpha."),
        os("--node"),
        std::ffi::OsStr::new(&spec),
        os("--json"),
    ]);
    assert!(
        verdict.status.success(),
        "{}",
        String::from_utf8_lossy(&verdict.stdout)
    );
    let verdict: Value = serde_json::from_slice(&verdict.stdout).unwrap();
    assert_eq!(verdict["status"], "matched", "{verdict}");
    assert_eq!(verdict["moved"], true);
    assert_eq!(verdict["current_block"], 2);

    // A malformed identity is a refusal, not a panic or a silent default.
    let bad = irondoc(&[
        os("verify"),
        output.as_os_str(),
        os("x"),
        os("--node"),
        os("nonsense"),
    ]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("counter:actor"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_search_hit_names_the_node_it_found_after_an_insertion_above_it() {
    let (editor, bytes) = edited();
    let alpha = node_of(&editor, "Alpha.");
    let document = irondocuments::document::Document::open(&bytes).unwrap();

    let found = agent_ops::search(&bytes, &document, "Alpha").unwrap();
    let hit = &found["hits"][0];

    assert_eq!(
        hit["block"], 2,
        "current position, not import position: {hit}"
    );
    assert_eq!(hit["node"]["counter"], alpha.counter, "{hit}");
    assert_eq!(hit["node"]["actor"], alpha.actor, "{hit}");
    // Citing that hit by node verifies; the pair is closed end to end.
    let id: NodeId = serde_json::from_value(hit["node"].clone()).unwrap();
    let verdict = agent_ops::verify_node(&bytes, "Alpha.", id).unwrap();
    assert_eq!(verdict["status"], "matched");
}

#[test]
fn a_search_hit_with_no_history_names_no_node() {
    let document =
        irondocuments::document::Document::open_with_hint(MARKDOWN, Some("r.md")).unwrap();
    let bytes = agent_ops::write_adf(
        &document.semantic_view(),
        "r.md",
        irondocuments::detect::Format::Markdown,
    );
    let doc = irondocuments::document::Document::open(&bytes).unwrap();
    let found = agent_ops::search(&bytes, &doc, "Alpha").unwrap();
    assert!(found["hits"][0]["node"].is_null(), "{found}");
}
