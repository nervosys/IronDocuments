// SPDX-License-Identifier: AGPL-3.0-or-later
//! A section empty at import takes its first block on every surface alike.
//!
//! The library, the CLI and MCP run the same insert into the empty section,
//! from the same file, with the same base revision. They must agree on the
//! receipt, the revision token and the state of the saved file, and on the
//! refusal of a section that does not exist. The reader runs the same executor
//! and is covered by its own unit test in `apps/reader/src/actions.rs`.

mod support;

use irondocuments::adf::Header;
use irondocuments::command::EditAuthority;
use irondocuments::doc::Block;
use irondocuments::editing::{self, Editor};
use serde_json::{Value, json};
use std::path::Path;
use support::{Cli, Mcp, Scratch, Surface, receipt};

/// Section 1 is empty at import.
const WITH_EMPTY_SECTION: &str =
    "<section><p>Alpha one.</p></section><section></section><section><p>Gamma one.</p></section>";

/// The library surface, driven as `Editor` callers drive it.
fn library(start: &Path, request: &Value, output: &Path) -> Result<Value, String> {
    let bytes = std::fs::read(start).map_err(|e| e.to_string())?;
    let mut editor = Editor::open(&bytes, Some("start.html")).map_err(|e| e.to_string())?;
    let transaction =
        editing::request(request, editing::AGENT_ACTOR, 1).map_err(|refusal| refusal.because)?;
    let changes = editor
        .execute(
            editing::agent(),
            EditAuthority {
                actor: editing::AGENT_ACTOR,
                can_edit: true,
            },
            transaction,
        )
        .map_err(|refusal| refusal.because)?;
    let saved = editor.save("start.html").map_err(|e| e.to_string())?;
    std::fs::write(output, saved).map_err(|e| e.to_string())?;
    Ok(json!({ "receipt": changes }))
}

fn library_state(file: &Path) -> Value {
    let bytes = std::fs::read(file).unwrap();
    Editor::open(&bytes, Some("start.html")).unwrap().state()
}

/// Run one request on the library, CLI and MCP, from `start`, and check that
/// they agree. Returns the library's state of the saved file.
fn on_every_surface(
    scratch: &mut Scratch,
    cli: &mut Cli,
    mcp: &mut Mcp,
    start: &Path,
    request: &Value,
    tag: &str,
) -> Value {
    let library_out = scratch.path(&format!("{tag}-library.adf"));
    let cli_out = scratch.path(&format!("{tag}-cli.adf"));
    let mcp_out = scratch.path(&format!("{tag}-mcp.adf"));

    let from_library = library(start, request, &library_out).unwrap();
    let from_cli = cli.transact(start, request, &cli_out).unwrap();
    let from_mcp = mcp.transact(start, request, &mcp_out).unwrap();
    assert_eq!(
        receipt(&from_library),
        receipt(&from_cli),
        "library and CLI receipts"
    );
    assert_eq!(
        receipt(&from_cli),
        receipt(&from_mcp),
        "CLI and MCP receipts"
    );

    let library_state = library_state(&library_out);
    let cli_state = cli.state(&cli_out).unwrap();
    let mcp_state = mcp.state(&mcp_out).unwrap();
    assert_eq!(library_state["revision"], cli_state["revision"]);
    assert_eq!(library_state["revision"], mcp_state["revision"]);
    assert_eq!(library_state["sections"], cli_state["sections"]);
    assert_eq!(library_state["sections"], mcp_state["sections"]);

    let minor = Header::read(&std::fs::read(&library_out).unwrap())
        .unwrap()
        .version_minor;
    let cli_minor = Header::read(&std::fs::read(&cli_out).unwrap())
        .unwrap()
        .version_minor;
    assert_eq!(
        minor, cli_minor,
        "library and CLI stamp the same file minor"
    );
    library_state
}

#[test]
fn an_empty_section_takes_its_first_block_on_every_surface() {
    let mut scratch = Scratch::new("empty-section");
    let start = scratch.path("start.html");
    std::fs::write(&start, WITH_EMPTY_SECTION).unwrap();
    let mut cli = Cli::new(&scratch);
    let mut mcp = Mcp::spawn(scratch.root());
    let base = cli.state(&start).unwrap()["revision"].clone();

    let insert = json!({
        "base_revision": base,
        "commands": [{
            "command": "insert_block",
            "after": null,
            "section": 1,
            "block": serde_json::to_value(Block::paragraph("Beta one.")).unwrap()
        }]
    });
    let state = on_every_surface(&mut scratch, &mut cli, &mut mcp, &start, &insert, "insert");
    assert_eq!(state["sections"][1]["section"], 1);
    assert_eq!(state["sections"][1]["blocks"].as_array().unwrap().len(), 1);
    assert_eq!(
        state["sections"][1]["blocks"][0][1]["content"][0]["text"],
        "Beta one."
    );

    // A section that does not exist is refused by every surface, the same way.
    let missing = json!({
        "base_revision": base,
        "commands": [{
            "command": "insert_block",
            "after": null,
            "section": 9,
            "block": serde_json::to_value(Block::paragraph("Nope.")).unwrap()
        }]
    });
    // The CLI prints every error with its error type's prefix ("Unsupported: ");
    // the refusal text itself must match.
    let refusals = [
        library(&start, &missing, &scratch.path("refused-library.adf")).unwrap_err(),
        cli.transact(&start, &missing, &scratch.path("refused-cli.adf"))
            .unwrap_err()
            .trim_start_matches("Unsupported: ")
            .to_string(),
        mcp.transact(&start, &missing, &scratch.path("refused-mcp.adf"))
            .unwrap_err(),
    ];
    for refusal in &refusals {
        assert!(refusal.contains("cannot take edits"), "{refusal}");
    }
    assert_eq!(refusals[0], refusals[1]);
    assert_eq!(refusals[1], refusals[2]);
}

#[test]
fn the_first_block_of_an_empty_document_is_accepted_on_every_surface() {
    let mut scratch = Scratch::new("empty-document");
    let start = scratch.path("start.html");
    std::fs::write(&start, "<html><body></body></html>").unwrap();
    let mut cli = Cli::new(&scratch);
    let mut mcp = Mcp::spawn(scratch.root());
    let base = cli.state(&start).unwrap()["revision"].clone();
    assert_eq!(base, Value::Null);

    let insert = json!({
        "base_revision": base,
        "commands": [{
            "command": "insert_block",
            "after": null,
            "block": serde_json::to_value(Block::paragraph("First.")).unwrap()
        }]
    });
    let state = on_every_surface(&mut scratch, &mut cli, &mut mcp, &start, &insert, "first");
    assert_eq!(state["blocks"][0][1]["content"][0]["text"], "First.");
}
