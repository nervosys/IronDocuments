//! PPTX export: what the crate's own PPTX reader gets back, where frames land in
//! the parts, and what is refused.

use irondocuments::doc::{
    Block, Cell, Frame, PageSize, Row, Section, SectionKind, SemanticDoc, Table, to_markdown,
};
use irondocuments::document::Document;
use irondocuments::writer;

fn page() -> PageSize {
    PageSize {
        width: 720.0,
        height: 540.0,
        margin_left: 27.0,
        margin_right: 27.0,
        margin_top: 27.0,
        margin_bottom: 27.0,
    }
}

fn slide(title: &str, blocks: Vec<Block>, notes: &str) -> Section {
    Section {
        kind: SectionKind::Slide,
        title: Some(title.into()),
        blocks,
        notes: if notes.is_empty() {
            Vec::new()
        } else {
            vec![Block::paragraph(notes)]
        },
        page_size: Some(page()),
    }
}

fn deck(sections: Vec<Section>) -> SemanticDoc {
    SemanticDoc {
        sections,
        ..SemanticDoc::default()
    }
}

fn part(bytes: &[u8], name: &str) -> String {
    let archive = irondocuments::container::zip::ZipArchive::open(bytes).unwrap();
    String::from_utf8(archive.read(name).unwrap()).unwrap()
}

#[test]
fn the_imported_deck_keeps_its_titles_text_and_notes() {
    let path = format!(
        "{}/tests/cross_surface/deck.pptx",
        env!("CARGO_MANIFEST_DIR")
    );
    let source = Document::open(&std::fs::read(path).unwrap())
        .unwrap()
        .semantic_view()
        .into_owned();
    let bytes = writer::pptx(&source).unwrap();
    let back = Document::open(&bytes).unwrap().semantic_view().into_owned();
    assert_eq!(to_markdown(&back), to_markdown(&source));
    let titles = |d: &SemanticDoc| {
        d.sections
            .iter()
            .map(|s| s.title.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(titles(&back), titles(&source));
    assert_eq!(back.sections[1].notes.len(), source.sections[1].notes.len());
}

#[test]
fn frames_are_written_at_their_position_in_drawing_order() {
    let framed = |x, z, words: &str| {
        Block::Frame(Frame {
            x,
            y: 100.0,
            width: 200.0,
            height: 50.0,
            z,
            blocks: vec![Block::paragraph(words)],
        })
    };
    let bytes = writer::pptx(&deck(vec![slide(
        "Placed",
        vec![framed(300.0, 2, "Above"), framed(10.0, 1, "Below")],
        "Say this.",
    )]))
    .unwrap();
    let xml = part(&bytes, "ppt/slides/slide1.xml");
    // 12700 units to the point.
    assert!(
        xml.contains("<a:off x=\"3810000\" y=\"1270000\"/><a:ext cx=\"2540000\" cy=\"635000\"/>"),
        "{xml}"
    );
    assert!(
        xml.find("Below").unwrap() < xml.find("Above").unwrap(),
        "lower z is drawn first"
    );
    assert!(part(&bytes, "ppt/notesSlides/notesSlide1.xml").contains("Say this."));
    assert!(
        part(&bytes, "ppt/presentation.xml").contains("<p:sldSz cx=\"9144000\" cy=\"6858000\"/>")
    );
}

#[test]
fn a_framed_picture_is_stored_once_and_reads_back() {
    let mut document = deck(Vec::new());
    // A one-pixel PNG.
    let png: Vec<u8> = vec![
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240,
        31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let image = document.add_asset("image/png", png.clone());
    let picture = |x| {
        Block::Frame(Frame {
            x,
            y: 90.0,
            width: 100.0,
            height: 100.0,
            z: 0,
            blocks: vec![Block::Figure {
                image: image.clone(),
                caption: None,
            }],
        })
    };
    document.sections = vec![slide("Pictures", vec![picture(20.0), picture(200.0)], "")];
    let bytes = writer::pptx(&document).unwrap();
    let archive = irondocuments::container::zip::ZipArchive::open(&bytes).unwrap();
    assert_eq!(archive.read("ppt/media/image1.png").unwrap(), png);
    assert!(archive.read("ppt/media/image2.png").is_err());
    let back = Document::open(&bytes).unwrap().semantic_view().into_owned();
    let figures = back.sections[0]
        .blocks
        .iter()
        .filter(|b| matches!(b, Block::Figure { .. }))
        .count();
    assert_eq!(figures, 2);
}

#[test]
fn slide_tables_spans_and_captions_round_trip() {
    let mut document = deck(Vec::new());
    let png: Vec<u8> = vec![
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240,
        31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let mut image = document.add_asset("image/png", png);
    image.alt = Some("Architecture overview".into());
    image.width = Some(200.0);
    image.height = Some(120.0);

    let table = Table {
        caption: Some("Table 1: Quarterly KPIs".into()),
        header_rows: 1,
        column_widths: vec![180.0, 120.0],
        rows: vec![
            Row {
                cells: vec![Cell::text("Region"), Cell::text("ARR")],
            },
            Row {
                cells: vec![Cell::text("NA"), Cell::text("$6.8M")],
            },
            Row {
                cells: vec![Cell {
                    blocks: vec![Block::paragraph("Total: $6.8M")],
                    col_span: 2,
                    row_span: 1,
                }],
            },
        ],
    };

    document.sections = vec![slide(
        "Metrics & Diagram",
        vec![
            Block::Table(table),
            Block::Figure {
                image,
                caption: Some("Figure 1: Shared core".into()),
            },
        ],
        "Walk through KPI table and figure.",
    )];

    let bytes = writer::pptx(&document).unwrap();
    let xml = part(&bytes, "ppt/slides/slide1.xml");
    assert!(xml.contains("<p:graphicFrame>"), "{xml}");
    assert!(xml.contains("gridSpan=\"2\""), "{xml}");
    assert!(xml.contains("hMerge=\"1\""), "{xml}");

    let back = Document::open(&bytes).unwrap().semantic_view().into_owned();
    let blocks = &back.sections[0].blocks;
    assert!(
        blocks.iter().any(|b| matches!(
            b,
            Block::Table(t)
                if t.caption.as_deref() == Some("Table 1: Quarterly KPIs")
                    && t.header_rows == 1
                    && t.rows.len() == 3
                    && t.rows[2].cells.len() == 1
                    && t.rows[2].cells[0].col_span == 2
        )),
        "PPTX table with caption and col_span must round-trip: {blocks:?}"
    );
    assert!(
        blocks.iter().any(|b| matches!(
            b,
            Block::Figure { image, caption: Some(cap) }
                if cap == "Figure 1: Shared core"
                    && image.alt.as_deref() == Some("Architecture overview")
        )),
        "PPTX figure with caption and alt text must round-trip: {blocks:?}"
    );
}

#[test]
fn content_pptx_cannot_hold_is_refused_by_name() {
    let refused = |document: &SemanticDoc| writer::pptx(document).unwrap_err().to_string();
    let with = |block| deck(vec![slide("Refused", vec![block], "")]);
    assert!(refused(&with(Block::Divider)).contains("dividers"));
    assert!(
        refused(&with(Block::Quote {
            blocks: vec![Block::paragraph("q")]
        }))
        .contains("quotes")
    );
    let prose = SemanticDoc::new();
    assert!(refused(&prose).contains("every section must be a slide"));
}
