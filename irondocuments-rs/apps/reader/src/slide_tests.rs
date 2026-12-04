// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a PPTX slide is to the reader today. These tests record the current
//! behaviour (the G6 finding in `docs/implementation/GUI_PLAN.md`), so a change
//! to it is a visible decision rather than an accident.

use irondocuments::doc::SectionKind;
use irondocuments::document::Document;
use irondocuments::engine::RenderOp;

use crate::session::Session;

fn fixture(name: &str) -> Vec<u8> {
    let directory = if name == "deck.pptx" {
        "cross_surface"
    } else {
        "fixtures"
    };
    std::fs::read(format!(
        "{}/../../tests/{directory}/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// The text drawn on each page of a deck, in page order.
fn page_texts(name: &str) -> Vec<Vec<String>> {
    let mut session = Session::open_with_hint(fixture(name), Some(name)).unwrap();
    (1..=session.page_count())
        .map(|page| {
            session.go_to_page(page);
            session
                .display_list()
                .unwrap()
                .ops
                .iter()
                .filter_map(|op| match op {
                    RenderOp::Text { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect()
        })
        .collect()
}

#[test]
fn each_slide_is_one_widescreen_section_and_one_page() {
    let bytes = fixture("deck.pptx");
    let document = Document::open_with_hint(&bytes, Some("deck.pptx")).unwrap();
    let semantic = document.semantic().unwrap();
    assert_eq!(semantic.sections.len(), 2);
    for section in &semantic.sections {
        assert_eq!(section.kind, SectionKind::Slide);
        let size = section.page_size.unwrap();
        assert_eq!((size.width, size.height), (960.0, 540.0));
    }
    let session = Session::open_with_hint(bytes, Some("deck.pptx")).unwrap();
    assert_eq!(session.page_count(), 2, "one page per slide");
}

#[test]
fn a_slide_flows_its_title_and_bullets_with_no_positions() {
    let pages = page_texts("deck.pptx");
    assert_eq!(pages[0][0], "Quarterly Review");
    assert!(pages[0].contains(&"EMEA grew 8 percent".to_string()));
    assert!(
        pages[0].contains(&"•".to_string()),
        "bullets are drawn as a marker run"
    );
}

#[test]
fn speaker_notes_are_kept_but_not_drawn_on_the_slide_page() {
    // The notes live in `Section.notes`. The reader leaves them off the slide
    // so a thumbnail or a full-screen show is only the slide; get_slides and
    // every export still carry them.
    let pages = page_texts("deck.pptx");
    assert!(
        !pages
            .iter()
            .flatten()
            .any(|text| text.contains("Speaker notes"))
    );
    assert!(
        !pages
            .iter()
            .flatten()
            .any(|text| text.contains("lambda tolerance"))
    );
    let mut deck = Some(Session::open_with_hint(fixture("deck.pptx"), Some("deck.pptx")).unwrap());
    let read = crate::actions::execute(&mut deck, "get_slides", &serde_json::json!({}));
    assert_eq!(read["slides"][1]["notes"], "Mention the lambda tolerance.");
    assert!(
        deck.as_ref()
            .unwrap()
            .export("markdown")
            .unwrap()
            .contains("lambda tolerance")
    );
}

#[test]
fn a_table_slide_and_a_title_only_slide_each_keep_their_page() {
    let pages = page_texts("lo/talk.pptx");
    assert_eq!(pages.len(), 4);
    assert!(
        pages[1].contains(&"EMEA".to_string()),
        "the table is drawn as cell text"
    );
    assert_eq!(pages[2], ["Appendix"]);
}

#[test]
fn content_marked_hidden_is_stripped_from_the_slide() {
    let pages = page_texts("hidden.pptx");
    assert!(pages[0].contains(&"Visible body".to_string()));
    assert!(
        !pages
            .iter()
            .flatten()
            .any(|text| text.to_lowercase().contains("hidden"))
    );
}

#[test]
fn get_slides_reads_titles_and_notes_as_json_and_is_empty_for_a_document() {
    use crate::actions::execute;
    let mut deck = Some(Session::open_with_hint(fixture("deck.pptx"), Some("deck.pptx")).unwrap());
    let read = execute(&mut deck, "get_slides", &serde_json::json!({}));
    let slides = read["slides"].as_array().unwrap();
    assert_eq!(slides.len(), 2);
    assert_eq!(slides[0]["title"], "Quarterly Review");
    assert_eq!(slides[0]["page"], 1);
    assert_eq!(slides[1]["notes"], "Mention the lambda tolerance.");

    let mut text = Some(Session::open(b"# Title\n\nBody.\n".to_vec()).unwrap());
    let read = execute(&mut text, "get_slides", &serde_json::json!({}));
    assert!(read["slides"].as_array().unwrap().is_empty());
}

fn deck() -> Option<Session> {
    Some(Session::open_with_hint(fixture("deck.pptx"), Some("deck.pptx")).unwrap())
}

fn slides(deck: &mut Option<Session>) -> serde_json::Value {
    crate::actions::execute(deck, "get_slides", &serde_json::json!({}))["slides"].clone()
}

fn as_person(deck: &mut Option<Session>, command: serde_json::Value) -> serde_json::Value {
    let revision =
        crate::actions::execute(deck, "get_revision", &serde_json::json!({}))["revision"].clone();
    crate::actions::execute_for_person(
        deck,
        "execute_transaction",
        &serde_json::json!({"base_revision": revision, "commands": [command]}),
    )
}

#[test]
fn a_person_moves_a_slide_and_the_page_order_follows() {
    let mut deck = deck();
    let result = as_person(
        &mut deck,
        serde_json::json!({"command":"move_slide","id":0,"to":1}),
    );
    assert!(result.get("error").is_none(), "{result}");
    let read = slides(&mut deck);
    assert_eq!(read[0]["title"], "Outlook");
    assert_eq!(read[0]["id"], 1);
    assert_eq!(read[1]["title"], "Quarterly Review");
    assert_eq!(read[1]["page"], 2);
    // The page the reader draws follows the new order.
    let session = deck.as_mut().unwrap();
    session.go_to_page(1);
    let drawn: Vec<String> = session
        .display_list()
        .unwrap()
        .ops
        .iter()
        .filter_map(|op| match op {
            RenderOp::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(drawn[0], "Outlook");
}

#[test]
fn a_person_adds_retitles_and_removes_a_slide_and_undo_restores_each() {
    let mut deck = deck();
    let added = as_person(
        &mut deck,
        serde_json::json!({"command":"add_slide","at":1,"title":"Agenda"}),
    );
    assert!(added.get("error").is_none(), "{added}");
    assert_eq!(slides(&mut deck).as_array().unwrap().len(), 3);
    assert_eq!(slides(&mut deck)[1]["title"], "Agenda");
    assert_eq!(slides(&mut deck)[1]["id"], 2);
    let note = as_person(
        &mut deck,
        serde_json::json!({"command":"set_slide_notes","id":2,"notes":"Open with the agenda."}),
    );
    assert!(note.get("error").is_none(), "{note}");
    assert_eq!(slides(&mut deck)[1]["notes"], "Open with the agenda.");
    let removed = as_person(
        &mut deck,
        serde_json::json!({"command":"remove_slide","id":0}),
    );
    assert!(removed.get("error").is_none(), "{removed}");
    assert_eq!(slides(&mut deck).as_array().unwrap().len(), 2);
    let revision =
        crate::actions::execute(&mut deck, "get_revision", &serde_json::json!({}))["revision"]
            .clone();
    let undone = crate::actions::execute_for_person(
        &mut deck,
        "undo",
        &serde_json::json!({"base_revision": revision}),
    );
    assert!(undone.get("error").is_none(), "{undone}");
    assert_eq!(slides(&mut deck).as_array().unwrap().len(), 3);
    assert_eq!(slides(&mut deck)[0]["title"], "Quarterly Review");
}

#[test]
fn an_agent_slide_edit_is_a_proposal_that_applies_only_when_accepted() {
    let mut deck = deck();
    let revision =
        crate::actions::execute(&mut deck, "get_revision", &serde_json::json!({}))["revision"]
            .clone();
    let proposed = crate::actions::execute(
        &mut deck,
        "propose_transaction",
        &serde_json::json!({
            "base_revision": revision,
            "commands": [{"command":"move_slide","id":1,"to":0}],
            "rationale": "Lead with the outlook"
        }),
    );
    assert!(proposed.get("error").is_none(), "{proposed}");
    assert_eq!(
        slides(&mut deck)[0]["title"],
        "Quarterly Review",
        "a proposal applies nothing"
    );
    let preview = proposed["proposal"]["preview"]["diff"].clone();
    assert!(preview.is_array(), "{proposed}");
    let accepted = crate::actions::execute_for_person(
        &mut deck,
        "accept_proposal",
        &serde_json::json!({"proposal": proposed["proposal"]["id"]}),
    );
    assert!(accepted.get("error").is_none(), "{accepted}");
    assert_eq!(slides(&mut deck)[0]["title"], "Outlook");
}

#[test]
fn an_export_follows_the_new_slide_order_titles_and_notes() {
    let mut deck = deck();
    as_person(
        &mut deck,
        serde_json::json!({"command":"move_slide","id":0,"to":1}),
    );
    as_person(
        &mut deck,
        serde_json::json!({"command":"set_slide_notes","id":0,"notes":"Open with the outlook"}),
    );
    let session = deck.as_ref().unwrap();
    for format in ["markdown", "html", "text"] {
        let out = session.export(format).unwrap();
        let outlook = out
            .find("Outlook")
            .unwrap_or_else(|| panic!("{format}: {out}"));
        let quarterly = out.find("Quarterly Review").unwrap();
        assert!(outlook < quarterly, "{format} keeps the old order");
        assert!(
            out.contains("Open with the outlook"),
            "{format} drops the edited notes"
        );
    }
}

#[test]
fn duplicating_a_slide_copies_its_blocks_in_order_and_undo_and_redo_hold() {
    let mut deck = deck();
    let text = |deck: &mut Option<Session>, page: usize| -> Vec<String> {
        let session = deck.as_mut().unwrap();
        session.go_to_page(page);
        session
            .display_list()
            .unwrap()
            .ops
            .iter()
            .filter_map(|op| match op {
                RenderOp::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    };
    let original = text(&mut deck, 1);
    assert!(original.len() > 2, "{original:?}");
    let result = as_person(
        &mut deck,
        serde_json::json!({"command":"duplicate_slide","id":0}),
    );
    assert!(result.get("error").is_none(), "{result}");
    assert_eq!(slides(&mut deck).as_array().unwrap().len(), 3);
    assert_ne!(slides(&mut deck)[1]["id"], 0);
    assert_eq!(
        text(&mut deck, 2),
        original,
        "the copy draws the same blocks in the same order"
    );
    assert_eq!(text(&mut deck, 1), original);

    deck.as_mut().unwrap().undo_or_redo(1, false).unwrap();
    assert_eq!(slides(&mut deck).as_array().unwrap().len(), 2);
    deck.as_mut().unwrap().undo_or_redo(1, true).unwrap();
    assert_eq!(slides(&mut deck).as_array().unwrap().len(), 3);
    assert_eq!(
        text(&mut deck, 2),
        original,
        "redo brings the blocks back in order"
    );

    let missing = as_person(
        &mut deck,
        serde_json::json!({"command":"duplicate_slide","id":99}),
    );
    assert!(
        missing["error"]
            .as_str()
            .unwrap()
            .contains("does not exist"),
        "{missing}"
    );
}
