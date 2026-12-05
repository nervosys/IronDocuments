// SPDX-License-Identifier: AGPL-3.0-or-later
//! Notebooks (ADF 1.19): section and page hierarchy, task blocks, tags,
//! cross-page search, undo/redo, agent proposal enforcement, and refusal when
//! opened under an older minor or on a non-notebook document.

use irondocuments::adf::oplog::Actor;
use irondocuments::adf::{AdfDoc, AdfError, HEADER_LEN, MINOR_WITH_NOTEBOOKS, sha256};
use irondocuments::command::{ChangeSet, EditAuthority};
use irondocuments::compaction;
use irondocuments::doc::{Section, SectionKind};
use irondocuments::document::Document;
use irondocuments::editing::{self, Editor};
use irondocuments::notebook::{Notebook, task_block};
use serde_json::{Value, json};

fn user() -> Actor {
    Actor {
        id: editing::USER_ACTOR,
        name: "user".into(),
        is_agent: false,
    }
}

fn run(editor: &mut Editor, commands: Value) -> Result<ChangeSet, String> {
    let request = json!({"base_revision": editor.revision(), "commands": commands});
    let transaction = editing::request(&request, editing::USER_ACTOR, 1).map_err(|r| r.because)?;
    editor
        .execute(
            user(),
            EditAuthority {
                actor: editing::USER_ACTOR,
                can_edit: true,
            },
            transaction,
        )
        .map_err(|r| r.because)
}

fn blank_notebook(title: &str) -> Editor {
    let bytes = Notebook::new_file(title).unwrap();
    Editor::open(&bytes, Some("notes.adf")).unwrap()
}

#[test]
fn scoped_note_export_renumbers_referenced_footnotes_only() {
    use irondocuments::doc::{Block, Footnote, Inline};
    use irondocuments::notebook::ExportScope;

    let mut notes = Notebook::new_document("Footnote notebook").unwrap();
    notes.sections[1].blocks = vec![Block::Paragraph {
        content: vec![Inline::FootnoteRef { index: 2 }],
        align: Default::default(),
        indent: 0.0,
    }];
    notes.footnotes = vec![
        Footnote {
            label: None,
            blocks: vec![Block::paragraph("Unrelated note")],
        },
        Footnote {
            label: None,
            blocks: vec![Block::paragraph("Nested reference")],
        },
        Footnote {
            label: None,
            blocks: vec![Block::Paragraph {
                content: vec![Inline::FootnoteRef { index: 1 }],
                align: Default::default(),
                indent: 0.0,
            }],
        },
    ];
    let bytes = irondocuments::adf::AdfWriter::new().write(&notes, "adf");
    let document = irondocuments::document::Document::open(&bytes).unwrap();
    let markdown =
        irondocuments::agent_ops::convert_notebook(&document, ExportScope::Page(1), "md").unwrap();
    assert!(markdown.contains("[^1]:"), "{markdown}");
    assert!(markdown.contains("[^2]: Nested reference"), "{markdown}");
    assert!(!markdown.contains("Unrelated note"), "{markdown}");
}

#[test]
fn notebook_round_trips_sections_pages_blocks_tasks_and_tags() {
    let mut editor = blank_notebook("Project notebook");
    run(
        &mut editor,
        json!([
            {"command": "edit_notebook", "edit": "add_section", "title": "Experiments"},
            {"command": "edit_notebook", "edit": "add_page", "section": 2, "title": "Run 1"},
            {"command": "edit_notebook", "edit": "add_page", "section": 2, "title": "Run 2"},
            {"command": "edit_notebook", "edit": "rename_section", "id": 0, "title": "Overview"},
            {"command": "edit_notebook", "edit": "rename_page", "id": 1, "title": "Summary"},
            {"command": "edit_notebook", "edit": "toggle_tag", "id": 3, "tag": "Important"},
            {"command": "insert_block", "section": 3, "block": task_block("Check calibration", false)},
            {"command": "insert_block", "section": 4, "block": {
                "block": "paragraph",
                "content": [{"inline": "run", "text": "Observed granite intrusion."}]
            }}
        ]),
    )
    .unwrap();

    let expected = editor.notebook().unwrap();
    assert_eq!(expected.sections.len(), 2);
    assert_eq!(expected.sections[0].title, "Overview");
    assert_eq!(expected.sections[0].pages.len(), 1);
    assert_eq!(expected.sections[0].pages[0].title, "Summary");
    assert_eq!(expected.sections[1].title, "Experiments");
    assert_eq!(expected.sections[1].pages.len(), 2);
    assert_eq!(expected.sections[1].pages[0].tags, vec!["Important"]);

    let bytes = editor.save("notes.adf").unwrap();
    assert_eq!(
        AdfDoc::open(&bytes).unwrap().header().version_minor,
        MINOR_WITH_NOTEBOOKS
    );

    let reopened = Editor::open(&bytes, Some("notes.adf")).unwrap();
    assert_eq!(reopened.notebook().unwrap(), expected);

    let hits = reopened.search_notebook("granite").unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].section, 2);
    assert_eq!(hits[0].page, 4);
    assert!(hits[0].block.is_some());

    let tag_hits = reopened.search_notebook("important").unwrap();
    assert_eq!(tag_hits.len(), 1);
    assert_eq!(tag_hits[0].page, 3);

    let md = Document::open(&bytes).unwrap().to_markdown();
    assert!(md.contains("- [ ] Check calibration"), "{md}");
    assert!(md.contains("Observed granite intrusion."), "{md}");
}

#[test]
fn notebook_structural_edits_are_undoable_and_redoable() {
    let mut editor = blank_notebook("Lab book");
    let add = run(
        &mut editor,
        json!([
            {"command": "edit_notebook", "edit": "add_section", "title": "Drafts"},
            {"command": "edit_notebook", "edit": "add_page", "section": 2, "title": "Scratch"},
            {"command": "insert_block", "section": 3, "block": {
                "block": "paragraph",
                "content": [{"inline": "run", "text": "Temporary note."}]
            }},
            {"command": "edit_notebook", "edit": "toggle_tag", "id": 3, "tag": "Question"}
        ]),
    )
    .unwrap();
    let populated = editor.notebook().unwrap();

    // Remove the page and verify its blocks vanish from search, then undo and verify they return.
    let remove_page = run(
        &mut editor,
        json!([{"command": "edit_notebook", "edit": "remove_page", "id": 3}]),
    )
    .unwrap();
    assert!(editor.search_notebook("Temporary").unwrap().is_empty());

    let remove_tx = remove_page.transaction.unwrap();
    run(
        &mut editor,
        json!([{"command": "undo", "transaction": remove_tx}]),
    )
    .unwrap();
    assert_eq!(editor.notebook().unwrap(), populated);
    assert_eq!(editor.search_notebook("Temporary").unwrap().len(), 1);

    // Undo the whole initial batch, then redo it.
    let add_tx = add.transaction.unwrap();
    run(
        &mut editor,
        json!([{"command": "undo", "transaction": add_tx}]),
    )
    .unwrap();
    assert_eq!(editor.notebook().unwrap().sections.len(), 1);
    run(
        &mut editor,
        json!([{"command": "redo", "transaction": add_tx}]),
    )
    .unwrap();
    assert_eq!(editor.notebook().unwrap(), populated);
}

#[test]
fn non_notebook_documents_do_not_bump_to_minor_19_and_refuse_notebook_edits() {
    let mut prose = Editor::open(b"# Heading\n\nBody text.\n", Some("note.md")).unwrap();
    let refused = run(
        &mut prose,
        json!([{"command": "edit_notebook", "edit": "add_section", "title": "Extra"}]),
    )
    .unwrap_err();
    assert!(refused.contains("not a notebook"), "{refused}");

    let bytes = prose.save("note.md").unwrap();
    let minor = AdfDoc::open(&bytes).unwrap().header().version_minor;
    assert!(
        minor < MINOR_WITH_NOTEBOOKS,
        "a plain document must keep its older minor, got {minor}"
    );
}

#[test]
fn older_reader_refuses_notebook_file_and_unknown_section_kind() {
    let mut bytes = Notebook::new_file("Refusal check").unwrap();
    assert_eq!(
        AdfDoc::open(&bytes).unwrap().header().version_minor,
        MINOR_WITH_NOTEBOOKS
    );

    // Rewrite header minor to 18 and recompute the header checksum so only the
    // notebook version check can refuse the file.
    bytes[6..8].copy_from_slice(&18u16.to_le_bytes());
    let checksum = sha256::sha256_u64(&bytes[..HEADER_LEN - 8]) as u32;
    bytes[HEADER_LEN - 8..HEADER_LEN - 4].copy_from_slice(&checksum.to_le_bytes());

    let err = AdfDoc::open(&bytes).unwrap().to_semantic().unwrap_err();
    assert!(
        matches!(err, AdfError::Malformed(why) if why.contains("notebook")),
        "{err:?}"
    );

    // Verify section kinds 3 and 4 sit above the pre-1.19 range (0..=2).
    let mut table = irondocuments::adf::codec::StringTable::new();
    let page = Section {
        kind: SectionKind::Page,
        title: Some("P".into()),
        ..Section::default()
    };
    let encoded = irondocuments::adf::codec::encode_section(&page, &mut table);
    assert_eq!(encoded[0], 4, "Page section kind must be tag 4 (> 2)");
}

#[test]
fn notebook_agent_writes_require_a_proposal_and_apply_when_accepted() {
    let mut editor = blank_notebook("Shared notes");
    let agent = editor.agent_actor();
    let request = json!({
        "base_revision": editor.revision(),
        "commands": [
            {"command": "edit_notebook", "edit": "add_page", "section": 0, "title": "Agent draft"}
        ]
    });

    // Direct execution by an agent is refused.
    let direct = editing::request(&request, agent.id, 2).unwrap();
    let refusal = editor
        .execute(
            agent.clone(),
            EditAuthority {
                actor: agent.id,
                can_edit: true,
            },
            direct,
        )
        .unwrap_err();
    assert!(refusal.because.contains("proposal"), "{}", refusal.because);
    assert_eq!(editor.notebook().unwrap().sections[0].pages.len(), 1);

    // Proposing records the change without modifying the notebook.
    let proposed = editing::request(&request, agent.id, 3).unwrap();
    editor
        .propose(
            agent,
            EditAuthority {
                actor: editing::AGENT_ACTOR,
                can_edit: false,
            },
            proposed,
            "add draft page",
        )
        .unwrap();
    assert_eq!(editor.notebook().unwrap().sections[0].pages.len(), 1);

    let proposal_id = editor.proposals()[0].id;
    let saved = editor.save("notes.adf").unwrap();
    assert_eq!(
        AdfDoc::open(&saved).unwrap().header().version_minor,
        MINOR_WITH_NOTEBOOKS
    );

    // Human acceptance applies the proposed page.
    let mut reopened = Editor::open(&saved, Some("notes.adf")).unwrap();
    reopened
        .accept_proposal(
            user(),
            EditAuthority {
                actor: editing::USER_ACTOR,
                can_edit: true,
            },
            proposal_id,
            4,
        )
        .unwrap();
    let pages = &reopened.notebook().unwrap().sections[0].pages;
    assert_eq!(pages.len(), 2);
    assert_eq!(pages[1].title, "Agent draft");
}

#[test]
fn compacting_a_notebook_with_structural_edits_is_refused_with_a_reason() {
    let mut editor = blank_notebook("Compaction check");
    run(
        &mut editor,
        json!([{"command": "edit_notebook", "edit": "add_page", "section": 0, "title": "Page 2"}]),
    )
    .unwrap();
    run(
        &mut editor,
        json!([{"command": "edit_notebook", "edit": "add_page", "section": 0, "title": "Page 3"}]),
    )
    .unwrap();
    let bytes = editor.save("notes.adf").unwrap();
    let err = compaction::compact(&bytes, compaction::Policy { keep_last: 1 }).unwrap_err();
    assert!(
        err.to_string().contains("stable identities"),
        "expected stable-identity refusal, got: {err}"
    );
}
