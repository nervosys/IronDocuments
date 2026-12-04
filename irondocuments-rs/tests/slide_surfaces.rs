// SPDX-License-Identifier: AGPL-3.0-or-later
//! Slide structure edits reach the same result on every surface. One
//! transaction (move, retitle, add, set notes) is applied to a deck through the
//! library, the CLI and MCP. Each writes ADF; the slide order, titles and notes
//! read back from each must be identical, and a refusal must read the same.

mod support;

use irondocuments::command::EditAuthority;
use irondocuments::editing::{self, Editor};
use serde_json::{Value, json};
use std::path::Path;
use support::{Cli, Mcp, Scratch, Surface};

fn deck() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cross_surface/deck.pptx")
}

fn request(base: &Value, commands: Value) -> Value {
    json!({"base_revision": base, "commands": commands})
}

fn commands() -> Value {
    json!([
        {"command": "move_slide", "id": 0, "to": 1},
        {"command": "set_slide_title", "id": 0, "title": "Review"},
        {"command": "set_slide_notes", "id": 1, "notes": "First line\nSecond line"},
        {"command": "add_slide", "at": 1, "title": "Agenda"},
        {"command": "duplicate_slide", "id": 1}
    ])
}

/// The slides an ADF file reads back as.
fn read_back(bytes: &[u8]) -> Value {
    let editor = Editor::open(bytes, Some("out.adf")).expect("the written ADF opens");
    serde_json::to_value(editor.slides()).expect("slides serialize")
}

fn via(
    surface: &mut dyn Surface,
    scratch: &mut Scratch,
    name: &str,
    commands: Value,
) -> Result<Value, String> {
    let source = scratch.path(name);
    std::fs::copy(deck(), &source).unwrap();
    let state = surface.state(&source)?;
    let output = scratch.path(&format!("{name}.adf"));
    surface.transact(&source, &request(&state["revision"], commands), &output)?;
    Ok(read_back(
        &std::fs::read(&output).expect("the surface wrote its output"),
    ))
}

#[test]
fn slide_edits_read_back_the_same_through_the_library_the_cli_and_mcp() {
    let bytes = std::fs::read(deck()).unwrap();
    let mut editor = Editor::open(&bytes, Some("deck.pptx")).unwrap();
    let base = serde_json::to_value(editor.revision()).unwrap();
    let actor = editor.agent_actor();
    let authority = EditAuthority {
        actor: actor.id,
        can_edit: true,
    };
    let transaction = editing::request(&request(&base, commands()), actor.id, 1).unwrap();
    editor
        .execute(actor, authority, transaction)
        .expect("the library applies the slide edits");
    let reference = serde_json::to_value(editor.slides()).unwrap();

    // The reference itself: Agenda is new, Quarterly moved to the end and was retitled.
    let titles: Vec<&str> = reference
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        ["Outlook", "Outlook", "Agenda", "Review"],
        "{reference}"
    );
    assert_eq!(reference[0]["notes"], "First line\nSecond line");

    let mut scratch = Scratch::new("slide-surfaces");
    let mut cli = Cli::new(&scratch);
    assert_eq!(
        via(&mut cli, &mut scratch, "cli.pptx", commands()).unwrap(),
        reference,
        "CLI"
    );
    let mut mcp = Mcp::spawn(scratch.root());
    assert_eq!(
        via(&mut mcp, &mut scratch, "mcp.pptx", commands()).unwrap(),
        reference,
        "MCP"
    );
}

#[test]
fn removing_the_last_slide_is_refused_alike_everywhere() {
    let mut scratch = Scratch::new("slide-surfaces-refusal");
    let remove_both = json!([
        {"command": "remove_slide", "id": 0},
        {"command": "remove_slide", "id": 1}
    ]);
    let mut cli = Cli::new(&scratch);
    let cli_error = via(&mut cli, &mut scratch, "cli.pptx", remove_both.clone()).unwrap_err();
    let mut mcp = Mcp::spawn(scratch.root());
    let mcp_error = via(&mut mcp, &mut scratch, "mcp.pptx", remove_both).unwrap_err();
    let cli_error = cli_error
        .strip_prefix("Unsupported: ")
        .unwrap_or(&cli_error);
    assert_eq!(cli_error, mcp_error);
    assert!(mcp_error.contains("last slide"), "{mcp_error}");
}

#[test]
fn a_decks_state_lists_the_slide_commands_and_a_document_does_not() {
    let deck = Editor::open(&std::fs::read(deck()).unwrap(), Some("deck.pptx")).unwrap();
    let listed = deck.state()["commands"].to_string();
    for command in [
        "add_slide",
        "duplicate_slide",
        "remove_slide",
        "move_slide",
        "set_slide_title",
        "set_slide_notes",
    ] {
        assert!(listed.contains(command), "{command} missing from {listed}");
    }
    let document = Editor::open(b"# Title\n\nBody.\n", Some("a.md")).unwrap();
    assert!(!document.state()["commands"].to_string().contains("slide"));
}
