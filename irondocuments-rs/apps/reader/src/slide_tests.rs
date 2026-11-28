// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a PPTX slide is to the reader today. These tests record the current
//! behaviour (the G6 finding in `docs/implementation/GUI_PLAN.md`), so a change
//! to it is a visible decision rather than an accident.

use irondocuments::doc::SectionKind;
use irondocuments::document::Document;
use irondocuments::engine::RenderOp;

use crate::session::Session;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/../../tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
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
    assert!(pages[0].contains(&"•".to_string()), "bullets are drawn as a marker run");
}

#[test]
fn speaker_notes_are_drawn_on_the_slide_page_today() {
    // The notes live in `Section.notes`, but the typesetter lays them out on
    // the slide itself under a "Speaker notes" heading. Present mode must not
    // show them, so G6 has to separate them from the page.
    let pages = page_texts("deck.pptx");
    assert!(pages[1].contains(&"Speaker notes".to_string()));
    assert!(pages[1].contains(&"Mention the lambda tolerance.".to_string()));
    assert!(!pages[0].contains(&"Speaker notes".to_string()));
}

#[test]
fn a_table_slide_and_a_title_only_slide_each_keep_their_page() {
    let pages = page_texts("lo/talk.pptx");
    assert_eq!(pages.len(), 4);
    assert!(pages[1].contains(&"EMEA".to_string()), "the table is drawn as cell text");
    assert_eq!(pages[2], ["Appendix"]);
}

#[test]
fn content_marked_hidden_is_stripped_from_the_slide() {
    let pages = page_texts("hidden.pptx");
    assert!(pages[0].contains(&"Visible body".to_string()));
    assert!(!pages.iter().flatten().any(|text| text.to_lowercase().contains("hidden")));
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
