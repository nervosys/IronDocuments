// SPDX-License-Identifier: AGPL-3.0-or-later
//! A search hit's `node` is what a citation is checked by, on the CLI as well
//! as over MCP. The object search returns can be pasted into `verify --node`
//! unchanged, and it still names the block after an edit above it.

use irondocuments::{
    command::EditAuthority,
    doc::Block,
    editing::{self, Editor},
};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::process::Command;

const MARKDOWN: &[u8] = b"# Report\n\nAlpha paragraph.\n\nBeta paragraph.\n";

#[test]
fn the_node_a_search_hit_returns_verifies_on_the_cli_unchanged() {
    let dir =
        std::env::temp_dir().join(format!("irondocuments-search-node-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("report.adf");

    let mut editor = Editor::open(MARKDOWN, Some("report.md")).unwrap();
    let state = editor.state();
    let value = json!({
        "base_revision": state["revision"],
        "commands": [{"command":"insert_block","after":null,"block":Block::paragraph("Inserted first.")}]
    });
    let request = editing::request(&value, editing::AGENT_ACTOR, 1).unwrap();
    editor
        .execute(
            editing::agent(),
            EditAuthority {
                actor: editing::AGENT_ACTOR,
                can_edit: true,
            },
            request,
        )
        .unwrap();
    std::fs::write(&file, editor.save("report.md").unwrap()).unwrap();

    let exe = env!("CARGO_BIN_EXE_irondoc");
    let run = |args: &[&OsStr]| Command::new(exe).args(args).output().unwrap();
    let os = |s: &'static str| OsStr::new(s);

    let found = run(&[os("search"), file.as_os_str(), os("Alpha"), os("--json")]);
    assert!(
        found.status.success(),
        "{}",
        String::from_utf8_lossy(&found.stderr)
    );
    let found: Value = serde_json::from_slice(&found.stdout).unwrap();
    let hit = &found["hits"][0];
    assert_eq!(hit["block"], 2, "{hit}");
    let node = serde_json::to_string(&hit["node"]).unwrap();

    let verdict = run(&[
        os("verify"),
        file.as_os_str(),
        os("Alpha paragraph."),
        os("--node"),
        OsStr::new(&node),
        os("--json"),
    ]);
    assert!(
        verdict.status.success(),
        "{}",
        String::from_utf8_lossy(&verdict.stdout)
    );
    let verdict: Value = serde_json::from_slice(&verdict.stdout).unwrap();
    assert_eq!(verdict["status"], "matched", "{verdict}");
    assert_eq!(verdict["current_block"], 2, "{verdict}");

    let malformed = run(&[
        os("verify"),
        file.as_os_str(),
        os("Alpha paragraph."),
        os("--node"),
        os("{\"counter\":\"x\"}"),
    ]);
    assert!(!malformed.status.success());
    assert!(String::from_utf8_lossy(&malformed.stderr).contains("node object"));
    let _ = std::fs::remove_dir_all(&dir);
}
