//! Slide frames (ADF 1.18): stored, laid out where they say, moved as one undo
//! step, proposed without being applied, and refused where they do not belong.

use irondocuments::adf::oplog::{Actor, OpId as NodeId};
use irondocuments::adf::{AdfDoc, MINOR_WITH_FRAMES};
use irondocuments::command::{ChangeSet, EditAuthority};
use irondocuments::editing::{self, Editor};
use serde_json::{Value, json};

fn deck() -> Editor {
    let path = format!(
        "{}/tests/cross_surface/deck.pptx",
        env!("CARGO_MANIFEST_DIR")
    );
    Editor::open(&std::fs::read(path).unwrap(), Some("deck.pptx")).unwrap()
}

fn user() -> Actor {
    Actor {
        id: editing::USER_ACTOR,
        name: "user".into(),
        is_agent: false,
    }
}

fn run(editor: &mut Editor, commands: Value) -> Result<ChangeSet, String> {
    let revision = editor.state()["revision"].clone();
    let request = json!({"base_revision": revision, "commands": commands});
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

fn text_box(x: f64, y: f64, words: &str) -> Value {
    json!({"block": "frame", "x": x, "y": y, "width": 200.0, "height": 80.0,
           "blocks": [{"block": "paragraph", "content": [{"inline": "run", "text": words}]}]})
}

/// Every frame of every slide, as the state reports it.
fn frames(editor: &Editor) -> Vec<(NodeId, Value)> {
    editor.state()["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|section| section["blocks"].as_array().unwrap())
        .filter(|entry| entry[1]["block"] == "frame")
        .map(|entry| {
            (
                serde_json::from_value(entry[0].clone()).unwrap(),
                entry[1].clone(),
            )
        })
        .collect()
}

fn add_box(editor: &mut Editor) -> NodeId {
    run(
        editor,
        json!([{"command": "insert_block", "block": text_box(100.0, 120.0, "Boxed")}]),
    )
    .unwrap();
    frames(editor)[0].0
}

#[test]
fn a_frame_is_saved_reopened_and_stamps_the_file_for_newer_readers() {
    let mut editor = deck();
    add_box(&mut editor);
    let expected = frames(&editor);
    let bytes = editor.save("deck.pptx").unwrap();
    assert_eq!(
        AdfDoc::open(&bytes).unwrap().header().version_minor,
        MINOR_WITH_FRAMES
    );
    let reopened = Editor::open(&bytes, Some("deck.adf")).unwrap();
    assert_eq!(frames(&reopened), expected);
    assert_eq!(expected[0].1["x"], 100.0);
}

#[test]
fn placing_a_frame_keeps_its_content_and_is_one_undo_step() {
    let mut editor = deck();
    let target = add_box(&mut editor);
    let before = frames(&editor);
    let receipt = run(
        &mut editor,
        json!([{"command": "place_frame", "target": target, "x": 40.0, "y": 50.0, "width": 300.0, "height": 90.0}]),
    )
    .unwrap();
    let after = frames(&editor);
    assert_eq!(
        (after[0].1["x"].as_f64(), after[0].1["width"].as_f64()),
        (Some(40.0), Some(300.0))
    );
    assert_eq!(after[0].1["blocks"], before[0].1["blocks"]);
    let transaction = receipt.transaction.unwrap();
    run(
        &mut editor,
        json!([{"command": "undo", "transaction": transaction}]),
    )
    .unwrap();
    assert_eq!(frames(&editor), before);
    run(
        &mut editor,
        json!([{"command": "redo", "transaction": transaction}]),
    )
    .unwrap();
    assert_eq!(frames(&editor), after);
}

#[test]
fn a_proposed_move_applies_nothing_until_it_is_accepted() {
    let mut editor = deck();
    let target = add_box(&mut editor);
    let before = frames(&editor);
    let request = json!({"base_revision": editor.state()["revision"], "commands":
        [{"command": "place_frame", "target": target, "x": 10.0, "y": 10.0, "width": 50.0, "height": 50.0}]});
    let agent = editor.agent_actor();
    let transaction = editing::request(&request, agent.id, 2).unwrap();
    let authority = EditAuthority {
        actor: agent.id,
        can_edit: false,
    };
    editor
        .propose(agent, authority, transaction, "tidy")
        .unwrap();
    assert_eq!(frames(&editor), before);
    let id = editor.proposals()[0].id;
    let bytes = editor.save("deck.pptx").unwrap();
    assert_eq!(
        AdfDoc::open(&bytes).unwrap().header().version_minor,
        MINOR_WITH_FRAMES
    );
    let mut reopened = Editor::open(&bytes, Some("deck.adf")).unwrap();
    let authority = EditAuthority {
        actor: editing::USER_ACTOR,
        can_edit: true,
    };
    reopened.accept_proposal(user(), authority, id, 3).unwrap();
    assert_eq!(frames(&reopened)[0].1["x"], 10.0);
}

#[test]
fn unsound_and_misplaced_frames_are_refused_and_change_nothing() {
    let mut editor = deck();
    let target = add_box(&mut editor);
    let before = frames(&editor);
    let place = |width: f64| json!([{"command": "place_frame", "target": target, "x": 0.0, "y": 0.0, "width": width, "height": 10.0}]);
    for width in [0.0, -1.0, 1.0e9] {
        run(&mut editor, place(width)).unwrap_err();
    }
    let mut nested = text_box(0.0, 0.0, "outer");
    nested["blocks"] = json!([text_box(0.0, 0.0, "inner")]);
    let refused = run(
        &mut editor,
        json!([{"command": "insert_block", "block": nested}]),
    )
    .unwrap_err();
    assert!(refused.contains("frame"), "{refused}");
    let quoted = json!({"block": "quote", "blocks": [text_box(0.0, 0.0, "hidden in a quote")]});
    let refused = run(
        &mut editor,
        json!([{"command": "insert_block", "block": quoted}]),
    )
    .unwrap_err();
    assert!(refused.contains("directly on a slide"), "{refused}");
    assert_eq!(frames(&editor), before);

    let mut prose = Editor::open(b"# Title\n\nBody.\n", Some("a.md")).unwrap();
    let refused = run(
        &mut prose,
        json!([{"command": "insert_block", "block": text_box(1.0, 1.0, "x")}]),
    )
    .unwrap_err();
    assert!(refused.contains("slides"), "{refused}");
}

#[test]
fn a_slide_draws_a_frame_where_it_says_and_leaves_the_flow_alone() {
    use irondocuments::doc::{Block, Frame, PageSize, Section, SectionKind, SemanticDoc};
    let page = PageSize {
        width: 720.0,
        height: 540.0,
        margin_left: 36.0,
        margin_right: 36.0,
        margin_top: 36.0,
        margin_bottom: 36.0,
    };
    let slide = |blocks| {
        let mut document = SemanticDoc::default();
        document.sections.push(Section {
            kind: SectionKind::Slide,
            title: None,
            blocks,
            notes: Vec::new(),
            page_size: Some(page),
        });
        irondocuments::typeset::typeset(&document)
    };
    let at = |output: &irondocuments::typeset::Typeset, word: &str| {
        let found = output.pages[0]
            .text_content
            .iter()
            .find(|t| t.text.contains(word))
            .unwrap();
        (found.x, found.y)
    };
    let flow = Block::paragraph("Flowing");
    let frame = Block::Frame(Frame {
        x: 300.0,
        y: 200.0,
        width: 150.0,
        height: 60.0,
        z: 0,
        blocks: vec![Block::paragraph("Boxed")],
    });
    let alone = slide(vec![flow.clone()]);
    let both = slide(vec![frame, flow]);
    assert_eq!(both.pages.len(), 1);
    assert_eq!(
        at(&both, "Flowing"),
        at(&alone, "Flowing"),
        "a frame takes no room in the flow"
    );
    let (x, y) = at(&both, "Boxed");
    assert!((x - 300.0).abs() < 0.5, "x {x}");
    // PDF y runs up from the bottom: the first line sits just under the top edge.
    assert!(y < 540.0 - 200.0 && y > 540.0 - 200.0 - 30.0, "y {y}");
}
