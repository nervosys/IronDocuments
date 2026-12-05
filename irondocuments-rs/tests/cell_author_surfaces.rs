// SPDX-License-Identifier: AGPL-3.0-or-later
//! `get_cell_author` gives the same answer from the library, the CLI and MCP.

mod support;

use irondocuments::editing::Editor;
use serde_json::json;
use support::{Cli, Mcp, Scratch, Surface, path_str, run_cli};

#[test]
fn who_wrote_a_cell_is_the_same_on_every_surface() {
    let mut scratch = Scratch::new("cell-author");
    let start = scratch.path("start.xlsx");
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cross_surface/start.xlsx"),
        &start,
    )
    .unwrap();
    let mut cli = Cli::new(&scratch);
    let state = cli.state(&start).unwrap();
    let written = scratch.path("written.adf");
    cli.transact(
        &start,
        &json!({"base_revision": state["revision"], "commands": [
            {"command": "set_cell", "sheet": 0,
             "cell": {"row": 40, "column": 2, "value": {"type": "text", "value": "mine"}}}]}),
        &written,
    )
    .unwrap();

    let bytes = std::fs::read(&written).unwrap();
    let editor = Editor::open(&bytes, Some("written.adf")).unwrap();
    let mut mcp = Mcp::spawn(scratch.root());
    for (row, column, known) in [(40, 2, true), (41, 2, false)] {
        let library = editor.cell_author(0, row, column).unwrap();
        assert_eq!(library["known"], known, "{library}");

        let (ok, stdout, stderr) = run_cli(&[
            "history",
            "cell-author",
            path_str(&written),
            "--row",
            &row.to_string(),
            "--column",
            &column.to_string(),
        ]);
        assert!(ok, "{stderr}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&stdout).unwrap(),
            library,
            "CLI"
        );

        let tool = mcp
            .tool(
                "get_cell_author",
                json!({"path": path_str(&written), "sheet": 0, "row": row, "column": column}),
            )
            .unwrap();
        assert_eq!(tool, library, "MCP");
    }
    assert!(editor.cell_author(9, 0, 0).is_err());
    assert!(
        mcp.tool(
            "get_cell_author",
            json!({"path": path_str(&written), "sheet": 9, "row": 0, "column": 0})
        )
        .is_err()
    );
}
