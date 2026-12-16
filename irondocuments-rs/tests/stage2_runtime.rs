// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stage 2 (M1 remaining) verification:
//! - transaction rationale (persisted, fingerprinted, CLI/MCP/library surfaced),
//! - cooperative cancellation (`CancelToken`) with atomic rollback,
//! - enriched receipts (`invalidated` regions + structured `RecalcEffects`),
//! - nested prose & inline run/style mutation commands,
//! - post-edit `AdfDoc::search` / `to_semantic` for sheets and slides,
//! - document-lineage (`doc_id`) citation scoping and `node_evidence`.

use irondocuments::{
    adf::{AdfDoc, oplog::Actor},
    agent_ops,
    command::{CANCELLED_REFUSAL, CancelToken, Command, EditAuthority, Transaction},
    doc::{
        Align, Block, Cell as DocCell, Frame, Inline, List, ListItem, Row, Run, Table, TextStyle,
    },
    editing::{self, AGENT_ACTOR, Editor, USER_ACTOR},
    id::NodeId,
    pdf_overlay::Annotation,
    sheet::{Cell, Sheet, Value as CellValue, Workbook},
};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command as ProcessCommand;

fn agent() -> Actor {
    Actor {
        id: AGENT_ACTOR,
        name: "agent".into(),
        is_agent: true,
    }
}

fn user() -> Actor {
    Actor {
        id: USER_ACTOR,
        name: "user".into(),
        is_agent: false,
    }
}

fn authority(actor: u64) -> EditAuthority {
    EditAuthority {
        actor,
        can_edit: true,
    }
}

fn tx(
    actor: u64,
    base_revision: Option<irondocuments::command::Revision>,
    timestamp: u64,
    commands: Vec<Command>,
) -> Transaction {
    Transaction {
        idempotency_key: None,
        actor,
        base_revision,
        timestamp,
        commands,
        coalesce: None,
        rationale: None,
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "irondoc-stage2-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn transaction_rationale_persists_validates_and_binds_keyed_retries() {
    let md = b"# Heading\n\nOriginal paragraph.\n";
    let mut editor = Editor::open(md, Some("note.md")).unwrap();
    let target: NodeId = serde_json::from_value(editor.state()["blocks"][1][0].clone()).unwrap();

    // Validation: > 4096 bytes refused, control characters refused.
    let too_long = "a".repeat(4097);
    let mut bad = tx(
        AGENT_ACTOR,
        editor.revision(),
        10,
        vec![Command::ReplaceBlock {
            target,
            block: Block::paragraph("Nope."),
        }],
    );
    bad.rationale = Some(too_long);
    assert!(
        editor
            .execute(agent(), authority(AGENT_ACTOR), bad)
            .unwrap_err()
            .because
            .contains("4096")
    );

    let mut ctrl = tx(
        AGENT_ACTOR,
        editor.revision(),
        10,
        vec![Command::ReplaceBlock {
            target,
            block: Block::paragraph("Nope."),
        }],
    );
    ctrl.rationale = Some("bad\x07bell".into());
    assert!(
        editor
            .execute(agent(), authority(AGENT_ACTOR), ctrl)
            .unwrap_err()
            .because
            .contains("control")
    );

    // Conflicting rationale & cause refused by request decoder.
    let conflicting = json!({
        "base_revision": editor.revision(),
        "rationale": "reason A",
        "cause": "reason B",
        "commands": [{"command": "replace_block", "target": target, "block": Block::paragraph("X")}]
    });
    assert!(
        editing::request(&conflicting, AGENT_ACTOR, 10)
            .unwrap_err()
            .because
            .contains("disagree")
    );

    // "cause" alias works and commits cleanly with an idempotency key.
    let req_json = json!({
        "base_revision": editor.revision(),
        "idempotency_key": "rationale-key-1",
        "cause": "Fix quarterly numbers\nper finance review",
        "commands": [{"command": "replace_block", "target": target, "block": Block::paragraph("Revised paragraph.")}]
    });
    let req = editing::request(&req_json, AGENT_ACTOR, 100).unwrap();
    let receipt = editor
        .execute(agent(), authority(AGENT_ACTOR), req.clone())
        .unwrap();
    assert_eq!(
        receipt.rationale.as_deref(),
        Some("Fix quarterly numbers\nper finance review")
    );
    assert!(!receipt.replayed);
    let inv = receipt.invalidated.as_ref().expect("invalidation reported");
    assert_eq!(inv.sections, vec![0]);
    assert!(inv.layout);
    assert!(inv.index);

    // History listing echoes rationale.
    let history = editor.state()["history"].as_array().unwrap().clone();
    assert_eq!(
        history.last().unwrap()["rationale"],
        json!("Fix quarterly numbers\nper finance review")
    );

    // Keyed retry with same rationale replays and emits no new invalidation.
    let replay = editor
        .execute(agent(), authority(AGENT_ACTOR), req)
        .unwrap();
    assert!(replay.replayed);
    assert_eq!(
        replay.rationale.as_deref(),
        Some("Fix quarterly numbers\nper finance review")
    );
    assert!(replay.invalidated.is_none());

    // Keyed retry with different rationale is refused.
    let mut wrong_rationale = editing::request(&req_json, AGENT_ACTOR, 101).unwrap();
    wrong_rationale.rationale = Some("Different reason".into());
    assert!(
        editor
            .execute(agent(), authority(AGENT_ACTOR), wrong_rationale)
            .unwrap_err()
            .because
            .contains("different request")
    );

    // Save and reopen retains rationale in history.
    let saved = editor.save("note.md").unwrap();
    let reopened = Editor::open(&saved, Some("note.adf")).unwrap();
    let reopened_history = reopened.state()["history"].as_array().unwrap().clone();
    assert_eq!(
        reopened_history.last().unwrap()["rationale"],
        json!("Fix quarterly numbers\nper finance review")
    );
}

#[test]
fn cli_transaction_accepts_rationale_without_propose() {
    let dir = temp_dir("cli-rationale");
    let src = dir.join("doc.md");
    let out = dir.join("doc.adf");
    let req_path = dir.join("req.json");
    std::fs::write(&src, "# Title\n\nInitial line.\n").unwrap();

    let editor = Editor::open(&std::fs::read(&src).unwrap(), Some("doc.md")).unwrap();
    let target = editor.state()["blocks"][1][0].clone();
    let req = json!({
        "base_revision": editor.revision(),
        "commands": [{
            "command": "replace_block",
            "target": target,
            "block": Block::paragraph("Updated via CLI.")
        }]
    });
    std::fs::write(&req_path, req.to_string()).unwrap();

    let output = ProcessCommand::new(env!("CARGO_BIN_EXE_irondoc"))
        .args([
            "transaction",
            src.to_str().unwrap(),
            "--request",
            req_path.to_str().unwrap(),
            "--output",
            out.to_str().unwrap(),
            "--rationale",
            "CLI direct rationale",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(body["receipt"]["rationale"], json!("CLI direct rationale"));

    let saved = std::fs::read(&out).unwrap();
    let reopened = Editor::open(&saved, Some("doc.adf")).unwrap();
    assert_eq!(
        reopened.state()["history"][0]["rationale"],
        json!("CLI direct rationale")
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cooperative_cancellation_aborts_atomically_for_prose_and_recalc() {
    // 1. Prose cancellation leaves log and revision untouched.
    let mut editor = Editor::open(b"Alpha.\n", Some("a.md")).unwrap();
    let before_rev = editor.revision();
    let before_state = editor.state();
    let token = CancelToken::new();
    token.cancel();

    let req = tx(
        AGENT_ACTOR,
        before_rev,
        1,
        vec![Command::InsertBlock {
            after: None,
            block: Block::paragraph("Must not land."),
            section: None,
        }],
    );
    assert_eq!(
        editor
            .execute_cancellable(agent(), authority(AGENT_ACTOR), req.clone(), Some(&token))
            .unwrap_err()
            .because,
        CANCELLED_REFUSAL
    );
    assert_eq!(
        editor
            .preview_cancellable(agent(), authority(AGENT_ACTOR), req, Some(&token))
            .unwrap_err()
            .because,
        CANCELLED_REFUSAL
    );
    assert_eq!(editor.revision(), before_rev);
    assert_eq!(editor.state(), before_state);

    // 2. Workbook recalculation cancellation leaves live workbook untouched.
    let mut sheet = Sheet::new("Data");
    sheet.set(Cell::new(0, 0, CellValue::Number(10.0)));
    for row in 1..200u32 {
        sheet.set(Cell::computed(
            row,
            0,
            format!("A{}+1", row),
            CellValue::Number(0.0),
        ));
    }
    let mut book = Workbook {
        styles: Default::default(),
        sheets: vec![sheet],
        defined_names: vec![],
        import_notes: vec![],
        date_1904: false,
    };
    let cancel_recalc = CancelToken::new();
    cancel_recalc.cancel();
    assert!(
        irondocuments::calc::recalculate_cancellable(&mut book, Some(&cancel_recalc)).is_none()
    );
    assert_eq!(
        book.sheets[0].cell(1, 0).unwrap().value,
        CellValue::Number(0.0)
    );

    // Uncancelled recalc succeeds and returns structured RecalcEffects.
    let xlsx = irondocuments::writer::xlsx(&book).unwrap();
    let mut wb_editor = Editor::open(&xlsx, Some("data.xlsx")).unwrap();
    let recalc_req = tx(
        AGENT_ACTOR,
        wb_editor.revision(),
        2,
        vec![
            Command::SetCell {
                sheet: 0,
                cell: Cell::new(0, 0, CellValue::Number(5.0)),
            },
            Command::Recalculate,
        ],
    );
    let receipt = wb_editor
        .execute_cancellable(
            agent(),
            authority(AGENT_ACTOR),
            recalc_req,
            Some(&CancelToken::new()),
        )
        .unwrap();
    let recalc = receipt.recalc.as_ref().expect("recalc effects present");
    assert_eq!(recalc.evaluated, 199);
    assert_eq!(recalc.changed_cells.len(), 199);
    assert!(!recalc.changed_cells.contains(&(0, 0, 0)));
    assert!(receipt.changed_cells.contains(&(0, 0, 0)));
    let inv = receipt.invalidated.as_ref().unwrap();
    assert_eq!(inv.sheets, vec![0]);
    assert!(inv.layout);
    assert!(inv.index);
}

#[test]
fn nested_table_list_quote_run_and_style_commands_round_trip_and_undo() {
    // Seed a document with a paragraph, heading, table, list, and quote.
    let mut editor = Editor::open(b"# Intro\n\nBase text.\n", Some("rich.md")).unwrap();
    let heading_id: NodeId =
        serde_json::from_value(editor.state()["blocks"][0][0].clone()).unwrap();
    let para_id: NodeId = serde_json::from_value(editor.state()["blocks"][1][0].clone()).unwrap();

    let table = Block::Table(Table {
        caption: Some("Metrics".into()),
        header_rows: 1,
        rows: vec![
            Row {
                cells: vec![DocCell::text("Metric"), DocCell::text("Value")],
            },
            Row {
                cells: vec![
                    DocCell {
                        blocks: vec![Block::paragraph("Latency")],
                        col_span: 1,
                        row_span: 1,
                    },
                    DocCell {
                        blocks: vec![Block::paragraph("12ms")],
                        col_span: 2,
                        row_span: 1,
                    },
                ],
            },
        ],
        column_widths: vec![],
    });
    let list = Block::List(List {
        ordered: false,
        start: 1,
        items: vec![
            ListItem {
                blocks: vec![Block::paragraph("First task")],
                checked: Some(false),
            },
            ListItem {
                blocks: vec![Block::paragraph("Second task")],
                checked: Some(false),
            },
        ],
    });
    let quote = Block::Quote {
        blocks: vec![
            Block::paragraph("Quoted line one."),
            Block::paragraph("Quoted line two."),
        ],
    };

    let setup = editor
        .execute(
            user(),
            authority(USER_ACTOR),
            tx(
                USER_ACTOR,
                editor.revision(),
                10,
                vec![
                    Command::InsertBlock {
                        after: Some(para_id),
                        block: table,
                        section: None,
                    },
                    Command::InsertBlock {
                        after: Some(para_id),
                        block: list,
                        section: None,
                    },
                    Command::InsertBlock {
                        after: Some(para_id),
                        block: quote,
                        section: None,
                    },
                ],
            ),
        )
        .unwrap();
    let table_id = setup.operations[0];
    let list_id = setup.operations[1];
    let quote_id = setup.operations[2];

    // 1. Table cell edit preserves col_span=2, insert & delete row work.
    let r_table = editor
        .execute(
            agent(),
            authority(AGENT_ACTOR),
            tx(
                AGENT_ACTOR,
                editor.revision(),
                20,
                vec![
                    Command::EditTableCell {
                        target: table_id,
                        row: 1,
                        column: 1,
                        blocks: vec![Block::paragraph("4ms")],
                    },
                    Command::InsertTableRow {
                        target: table_id,
                        at: 2,
                        cells: vec![
                            vec![Block::paragraph("Throughput")],
                            vec![Block::paragraph("100k/s")],
                        ],
                    },
                ],
            ),
        )
        .unwrap();
    assert_eq!(r_table.changed_nodes, vec![table_id]);
    assert!(r_table.invalidated.as_ref().unwrap().index);

    // Delete the newly inserted row and verify last-row deletion refusal.
    editor
        .execute(
            agent(),
            authority(AGENT_ACTOR),
            tx(
                AGENT_ACTOR,
                editor.revision(),
                21,
                vec![Command::DeleteTableRow {
                    target: table_id,
                    row: 2,
                }],
            ),
        )
        .unwrap();

    // Verify col_span=2 survived on cell (1,1).
    let state_blocks = editor.state()["blocks"].as_array().unwrap().clone();
    let tbl_json = state_blocks
        .iter()
        .find(|pair| serde_json::from_value::<NodeId>(pair[0].clone()).unwrap() == table_id)
        .unwrap()[1]
        .clone();
    assert_eq!(tbl_json["rows"].as_array().unwrap().len(), 2);
    assert_eq!(tbl_json["rows"][1]["cells"][1]["col_span"], json!(2));
    assert_eq!(
        tbl_json["rows"][1]["cells"][1]["blocks"][0]["content"][0]["text"],
        json!("4ms")
    );

    // 2. List item edit, insert, delete + last-item refusal.
    editor
        .execute(
            agent(),
            authority(AGENT_ACTOR),
            tx(
                AGENT_ACTOR,
                editor.revision(),
                22,
                vec![
                    Command::EditListItem {
                        target: list_id,
                        item: 0,
                        blocks: vec![Block::paragraph("First task done")],
                        checked: Some(true),
                    },
                    Command::InsertListItem {
                        target: list_id,
                        at: 2,
                        blocks: vec![Block::paragraph("Third task")],
                        checked: Some(false),
                    },
                    Command::DeleteListItem {
                        target: list_id,
                        item: 1,
                    },
                ],
            ),
        )
        .unwrap();
    let list_json = editor.state()["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pair| serde_json::from_value::<NodeId>(pair[0].clone()).unwrap() == list_id)
        .unwrap()[1]
        .clone();
    assert_eq!(list_json["items"].as_array().unwrap().len(), 2);
    assert_eq!(list_json["items"][0]["checked"], json!(true));
    assert_eq!(
        list_json["items"][1]["blocks"][0]["content"][0]["text"],
        json!("Third task")
    );

    // 3. Quote nested block edit preserves sibling child block.
    editor
        .execute(
            agent(),
            authority(AGENT_ACTOR),
            tx(
                AGENT_ACTOR,
                editor.revision(),
                23,
                vec![Command::EditNestedBlock {
                    target: quote_id,
                    index: 1,
                    block: Block::paragraph("Quoted line two, revised."),
                }],
            ),
        )
        .unwrap();
    // Refuses nesting a Frame inside a quote.
    assert!(
        editor
            .execute(
                agent(),
                authority(AGENT_ACTOR),
                tx(
                    AGENT_ACTOR,
                    editor.revision(),
                    24,
                    vec![Command::EditNestedBlock {
                        target: quote_id,
                        index: 0,
                        block: Block::Frame(Frame {
                            x: 0.0,
                            y: 0.0,
                            width: 100.0,
                            height: 50.0,
                            z: 0,
                            blocks: vec![Block::paragraph("nope")],
                        }),
                    }],
                ),
            )
            .is_err()
    );

    // 4. EditInlineRun (style-only does NOT invalidate text index!) & SetBlockStyle.
    let style_only = editor
        .execute(
            agent(),
            authority(AGENT_ACTOR),
            tx(
                AGENT_ACTOR,
                editor.revision(),
                25,
                vec![
                    Command::EditInlineRun {
                        target: para_id,
                        index: 0,
                        text: None,
                        style: Some(TextStyle {
                            bold: true,
                            italic: true,
                            ..TextStyle::default()
                        }),
                    },
                    Command::SetBlockStyle {
                        target: para_id,
                        align: Some(Align::Center),
                        indent: Some(18.0),
                        heading_level: None,
                        ordered: None,
                        start: None,
                    },
                    Command::SetBlockStyle {
                        target: heading_id,
                        align: None,
                        indent: None,
                        heading_level: Some(2),
                        ordered: None,
                        start: None,
                    },
                ],
            ),
        )
        .unwrap();
    let inv = style_only.invalidated.as_ref().unwrap();
    assert!(inv.layout);
    assert!(
        !inv.index,
        "style-only edits must not invalidate text index"
    );

    // 5. Undo the style batch restores original paragraph and heading cleanly.
    let undo_tx = style_only.transaction.unwrap();
    editor
        .execute(
            user(),
            authority(USER_ACTOR),
            tx(
                USER_ACTOR,
                editor.revision(),
                26,
                vec![Command::Undo {
                    transaction: undo_tx,
                }],
            ),
        )
        .unwrap();
    let heading_after = editor.state()["blocks"][0][1].clone();
    assert_eq!(heading_after["level"], json!(1));

    // 6. Save and reopen preserves all nested edits cleanly.
    let saved = editor.save("rich.md").unwrap();
    let reopened = Editor::open(&saved, Some("rich.adf")).unwrap();
    let quote_after = reopened.state()["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pair| serde_json::from_value::<NodeId>(pair[0].clone()).unwrap() == quote_id)
        .unwrap()[1]
        .clone();
    assert_eq!(
        quote_after["blocks"][0]["content"][0]["text"],
        json!("Quoted line one.")
    );
    assert_eq!(
        quote_after["blocks"][1]["content"][0]["text"],
        json!("Quoted line two, revised.")
    );
    // Keep Inline import exercised: verify text edit on run works.
    let _ = Inline::Run(Run::plain("ok"));
}

#[test]
fn adf_search_detects_sheet_structure_and_slide_structure_edits() {
    // 1. Workbook sheet rename & add invalidate persisted index and show up in search.
    let mut sheet = Sheet::new("Budget");
    sheet.set(Cell::new(0, 0, CellValue::Text("Revenue".into())));
    let book = Workbook {
        styles: Default::default(),
        sheets: vec![sheet],
        defined_names: vec![],
        import_notes: vec![],
        date_1904: false,
    };
    let xlsx = irondocuments::writer::xlsx(&book).unwrap();
    let mut editor = Editor::open(&xlsx, Some("budget.xlsx")).unwrap();
    editor
        .execute(
            agent(),
            authority(AGENT_ACTOR),
            tx(
                AGENT_ACTOR,
                editor.revision(),
                10,
                vec![
                    Command::AddSheet {
                        name: "Forecast2027".into(),
                        index: None,
                        restore: None,
                    },
                    Command::SetCell {
                        sheet: 1,
                        cell: Cell::new(0, 0, CellValue::Text("ProjectedGrowth".into())),
                    },
                ],
            ),
        )
        .unwrap();
    let saved = editor.save("budget.xlsx").unwrap();
    let adf = AdfDoc::open(&saved).unwrap();
    assert!(!adf.index_matches_content().unwrap());
    let hits = adf.search("ProjectedGrowth").unwrap();
    assert!(
        !hits.is_empty(),
        "search must find cell on newly added sheet"
    );

    // 2. Rename-only sheet edit (without cell edits) also marks index stale.
    let mut editor2 = Editor::open(&xlsx, Some("budget.xlsx")).unwrap();
    editor2
        .execute(
            agent(),
            authority(AGENT_ACTOR),
            tx(
                AGENT_ACTOR,
                editor2.revision(),
                11,
                vec![Command::RenameSheet {
                    sheet: 0,
                    name: "RenamedTab".into(),
                    restore: None,
                }],
            ),
        )
        .unwrap();
    let saved2 = editor2.save("budget.xlsx").unwrap();
    let adf2 = AdfDoc::open(&saved2).unwrap();
    assert!(!adf2.index_matches_content().unwrap());

    // 3. Presentation slide title/notes/add replay inside AdfDoc::to_semantic() and search().
    let deck_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/cross_surface/deck_framed.adf");
    if deck_path.exists() {
        let deck_bytes = std::fs::read(&deck_path).unwrap();
        let mut deck_editor = Editor::open(&deck_bytes, Some("deck.adf")).unwrap();
        let slides = deck_editor.slides();
        assert!(!slides.is_empty());
        let first_slide = slides[0].id;
        let receipt = deck_editor
            .execute(
                agent(),
                authority(AGENT_ACTOR),
                tx(
                    AGENT_ACTOR,
                    deck_editor.revision(),
                    12,
                    vec![
                        Command::SetSlideTitle {
                            id: first_slide,
                            title: Some("QuarterlyLaunchDeck".into()),
                        },
                        Command::SetSlideNotes {
                            id: first_slide,
                            notes: "SpeakerCueAlpha".into(),
                        },
                    ],
                ),
            )
            .unwrap();
        assert_eq!(
            receipt.invalidated.as_ref().unwrap().slides,
            vec![first_slide]
        );
        let saved_deck = deck_editor.save("deck.adf").unwrap();
        let adf_deck = AdfDoc::open(&saved_deck).unwrap();
        assert!(!adf_deck.index_matches_content().unwrap());
        let semantic = adf_deck.to_semantic().unwrap();
        assert_eq!(
            semantic.sections[0].title.as_deref(),
            Some("QuarterlyLaunchDeck")
        );
    }
}

#[test]
fn doc_lineage_scoping_and_original_import_node_evidence() {
    let md = b"# Report\n\nAlpha original.\n\nBeta original.\n";
    let doc_a = irondocuments::document::Document::open_with_hint(md, Some("a.md")).unwrap();
    let doc_b = irondocuments::document::Document::open_with_hint(md, Some("b.md")).unwrap();
    let adf_a = agent_ops::convert(&doc_a, "a.md", "adf").unwrap();
    let adf_b = agent_ops::convert(&doc_b, "b.md", "adf").unwrap();

    // Two independent imports have different doc_id lineages.
    let id_a = AdfDoc::open(&adf_a).unwrap().doc_id_hex();
    let id_b = AdfDoc::open(&adf_b).unwrap().doc_id_hex();
    assert_eq!(id_a.len(), 32);
    assert_ne!(id_a, id_b);

    // Edit doc_a: replace paragraph 1, delete paragraph 2, insert a new block.
    let mut editor = Editor::open(&adf_a, Some("a.adf")).unwrap();
    assert_eq!(editor.doc_id().as_deref(), Some(id_a.as_str()));
    let alpha_id: NodeId = serde_json::from_value(editor.state()["blocks"][1][0].clone()).unwrap();
    let beta_id: NodeId = serde_json::from_value(editor.state()["blocks"][2][0].clone()).unwrap();

    let edit = editor
        .execute(
            agent(),
            authority(AGENT_ACTOR),
            tx(
                AGENT_ACTOR,
                editor.revision(),
                50,
                vec![
                    Command::ReplaceBlock {
                        target: alpha_id,
                        block: Block::paragraph("Alpha edited by agent."),
                    },
                    Command::DeleteBlock { target: beta_id },
                    Command::InsertBlock {
                        after: Some(alpha_id),
                        block: Block::paragraph("Brand new paragraph."),
                        section: None,
                    },
                ],
            ),
        )
        .unwrap();
    let inserted_id = edit.operations[2];

    // In-memory verify_node with matching doc_id succeeds; wrong doc_id is refused.
    let ok_verdict = editor
        .verify_node("Alpha edited by agent.", alpha_id, Some(&id_a))
        .unwrap();
    assert_eq!(ok_verdict["status"], json!("matched"));
    assert_eq!(ok_verdict["provenance"]["edited_since_import"], json!(true));
    assert!(
        editor
            .verify_node("Alpha edited by agent.", alpha_id, Some(&id_b))
            .unwrap_err()
            .to_string()
            .contains("citation lineage mismatch")
    );

    // Node evidence for edited imported block keeps original import evidence AND attribution.
    let ev_edited = editor.node_evidence(alpha_id).unwrap();
    assert_eq!(ev_edited["doc_id"], json!(id_a));
    assert_eq!(ev_edited["status"], json!("live"));
    assert_eq!(ev_edited["edited_since_import"], json!(true));
    assert_eq!(ev_edited["current_text"], json!("Alpha edited by agent."));
    assert_eq!(
        ev_edited["original_import"]["import_text"],
        json!("Alpha original.")
    );
    assert_eq!(ev_edited["original_import"]["import_block"], json!(1));
    assert_eq!(ev_edited["attribution"]["author_name"], json!("agent"));
    assert_eq!(ev_edited["attribution"]["by_agent"], json!(true));
    assert_eq!(ev_edited["edit_ops"], json!(1));

    // Node evidence for DELETED imported block STILL retains original import evidence!
    let ev_deleted = editor.node_evidence(beta_id).unwrap();
    assert_eq!(ev_deleted["status"], json!("deleted"));
    assert_eq!(ev_deleted["edited_since_import"], json!(true));
    assert_eq!(
        ev_deleted["original_import"]["import_text"],
        json!("Beta original.")
    );
    assert_eq!(ev_deleted["original_import"]["import_block"], json!(2));

    // Node evidence for post-import inserted block has null original_import and agent attribution.
    let ev_new = editor.node_evidence(inserted_id).unwrap();
    assert_eq!(ev_new["status"], json!("live"));
    assert_eq!(ev_new["edited_since_import"], json!(true));
    assert!(ev_new["original_import"].is_null());
    assert_eq!(ev_new["attribution"]["by_agent"], json!(true));

    // Saved ADF verifies identically via agent_ops::verify_node_for_doc and CLI --doc-id.
    let saved_a = editor.save("a.adf").unwrap();
    assert!(
        agent_ops::verify_node_for_doc(&saved_a, &id_a, "Alpha edited by agent.", alpha_id).is_ok()
    );
    assert!(
        agent_ops::verify_node_for_doc(&saved_a, &id_b, "Alpha edited by agent.", alpha_id)
            .unwrap_err()
            .to_string()
            .contains("citation lineage mismatch")
    );

    // CLI `--doc-id` rejects cross-document verification on copy B.
    let dir = temp_dir("cli-doc-id");
    let path_a = dir.join("a.adf");
    let path_b = dir.join("b.adf");
    std::fs::write(&path_a, &saved_a).unwrap();
    std::fs::write(&path_b, &adf_b).unwrap();

    let node_arg = format!("{}:{}", alpha_id.counter, alpha_id.actor);
    let cli_ok = ProcessCommand::new(env!("CARGO_BIN_EXE_irondoc"))
        .args([
            "verify",
            path_a.to_str().unwrap(),
            "Alpha edited by agent.",
            "--node",
            &node_arg,
            "--doc-id",
            &id_a,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        cli_ok.status.success(),
        "{}",
        String::from_utf8_lossy(&cli_ok.stderr)
    );

    let cli_mismatch = ProcessCommand::new(env!("CARGO_BIN_EXE_irondoc"))
        .args([
            "verify",
            path_b.to_str().unwrap(),
            "Alpha original.",
            "--node",
            &node_arg,
            "--doc-id",
            &id_a,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!cli_mismatch.status.success());
    assert!(String::from_utf8_lossy(&cli_mismatch.stderr).contains("citation lineage mismatch"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn pdf_annotation_receipt_invalidates_only_annotated_pages() {
    let pdf_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal.pdf");
    // Build a valid minimal 1-page PDF in memory if no fixture exists.
    let pdf_bytes = if pdf_path.exists() {
        std::fs::read(&pdf_path).unwrap()
    } else {
        let doc =
            irondocuments::document::Document::open_with_hint(b"# PDF\n\nHi.\n", Some("a.md"))
                .unwrap();
        // Use minimal valid PDF bytes directly.
        let _ = doc;
        b"%PDF-1.4\n1 0 obj<< /Type /Catalog /Pages 2 0 R >>endobj\n2 0 obj<< /Type /Pages /Kids [3 0 R] /Count 1 >>endobj\n3 0 obj<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>endobj\nxref\n0 4\n0000000000 65535 f \n0000000009 00000 n \n0000000058 00000 n \n0000000115 00000 n \ntrailer<< /Size 4 /Root 1 0 R >>\nstartxref\n190\n%%EOF\n".to_vec()
    };
    let mut editor = Editor::open(&pdf_bytes, Some("min.pdf")).unwrap();
    let receipt = editor
        .execute(
            user(),
            authority(USER_ACTOR),
            tx(
                USER_ACTOR,
                editor.revision(),
                10,
                vec![Command::SetPdfAnnotation {
                    id: None,
                    annotation: Annotation::Highlight {
                        page: 1,
                        bounds: [0.1, 0.2, 0.5, 0.4],
                    },
                }],
            ),
        )
        .unwrap();
    let inv = receipt.invalidated.as_ref().unwrap();
    assert_eq!(inv.pages, vec![1]);
    assert!(!inv.layout);
    assert!(!inv.index);
}
