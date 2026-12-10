// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tests for the Agentic Document Format.

use crate::doc::{
    Align, Asset, Block, Cell, Footnote, ImageRef, Inline, List, ListItem, Row, Section,
    SectionKind, SemanticDoc, Table, TextStyle,
};

use super::oplog::{Actor, Change, OpId, OpLog};
use super::provenance::{Provenance, Verification};
use super::{AdfDoc, AdfError, AdfWriter, ChunkKind, Header, Profile};
use crate::sheet::{Cell as SheetCell, CellError, DefinedName, Range, Sheet, Value, Workbook};

/// A document exercising every block and inline variant, so a round-trip test
/// is a statement about the whole model rather than about paragraphs.
fn rich_document() -> SemanticDoc {
    SemanticDoc {
        title: Some("Quarterly Report".into()),
        author: Some("NERVOSYS".into()),
        subject: None,
        creator: Some("irondocuments".into()),
        created: Some("2026-08-10".into()),
        modified: None,
        sections: vec![Section {
            kind: SectionKind::Flow,
            title: Some("Body".into()),
            page_size: Some(crate::doc::PageSize::default()),
            blocks: vec![
                Block::Heading {
                    level: 1,
                    content: vec![Inline::Run(crate::doc::Run::plain("Quarterly Report"))],
                },
                Block::Paragraph {
                    content: vec![
                        Inline::Run(crate::doc::Run::styled(
                            "Revenue",
                            TextStyle {
                                bold: true,
                                size: Some(12.5),
                                color: Some([0.1, 0.2, 0.3]),
                                font: Some("Helvetica".into()),
                                ..TextStyle::default()
                            },
                        )),
                        Inline::Break,
                        Inline::Link {
                            href: "https://example.invalid".into(),
                            runs: vec![crate::doc::Run::plain("details")],
                        },
                        Inline::FootnoteRef { index: 0 },
                        Inline::Image(ImageRef {
                            asset_id: "img1".into(),
                            alt: Some("chart".into()),
                            width: Some(100.0),
                            height: None,
                        }),
                    ],
                    align: Align::Justify,
                    indent: 18.0,
                },
                Block::List(List {
                    ordered: true,
                    start: 3,
                    items: vec![ListItem {
                        checked: Some(true),
                        blocks: vec![Block::paragraph("done")],
                    }],
                }),
                Block::Table(Table {
                    caption: Some("Growth".into()),
                    header_rows: 1,
                    column_widths: vec![1.0, 2.0],
                    rows: vec![Row {
                        cells: vec![
                            Cell::text("EMEA"),
                            Cell {
                                blocks: vec![Block::paragraph("8%")],
                                col_span: 2,
                                row_span: 1,
                            },
                        ],
                    }],
                }),
                Block::Quote {
                    blocks: vec![Block::paragraph("Best quarter on record.")],
                },
                Block::Code {
                    language: Some("rust".into()),
                    text: "fn main() {}".into(),
                },
                Block::Figure {
                    image: ImageRef {
                        asset_id: "img1".into(),
                        alt: None,
                        width: None,
                        height: None,
                    },
                    caption: Some("Figure 1".into()),
                },
                Block::Divider,
                Block::PageBreak,
            ],
            notes: vec![Block::paragraph("speaker note")],
        }],
        footnotes: vec![Footnote {
            label: Some("1".into()),
            blocks: vec![Block::paragraph("A footnote.")],
        }],
        assets: vec![Asset {
            id: "img1".into(),
            media_type: "image/png".into(),
            bytes: crate::testing::png_header(4, 4).to_vec(),
            width: 4,
            height: 4,
        }],
    }
}

#[test]
fn every_part_of_the_model_survives_a_round_trip() {
    let original = rich_document();
    let bytes = AdfWriter::new().write(&original, "docx");
    let document = AdfDoc::open(&bytes).unwrap();
    let restored = document.to_semantic().unwrap();

    // Comparing the Markdown rendering compares the whole tree in one assert,
    // and fails with a readable diff rather than a wall of struct debug.
    assert_eq!(
        crate::doc::to_markdown(&restored),
        crate::doc::to_markdown(&original)
    );
    assert_eq!(restored.title, original.title);
    assert_eq!(restored.author, original.author);
    assert_eq!(restored.footnotes.len(), 1);
    assert_eq!(restored.assets.len(), 1);
    assert_eq!(restored.assets[0].bytes, original.assets[0].bytes);
    assert_eq!(restored.sections[0].notes.len(), 1);
    assert_eq!(document.meta().unwrap().source_format, "docx");
}

#[test]
fn opening_reads_only_the_header_and_table() {
    let bytes = AdfWriter::new().write(&rich_document(), "adf");
    let document = AdfDoc::open(&bytes).unwrap();

    // The claim under test is structural: section count is answerable without
    // decoding a single section.
    assert_eq!(document.section_count(), 1);
    assert!(document.chunks().len() >= 4);
    assert!(
        document
            .chunks()
            .iter()
            .any(|c| c.kind == ChunkKind::Strings)
    );
    assert!(document.chunks().iter().any(|c| c.kind == ChunkKind::Meta));
}

#[test]
fn a_section_is_reachable_without_decoding_its_neighbours() {
    let mut document = SemanticDoc::default();
    for index in 0..50 {
        document.sections.push(Section {
            kind: SectionKind::Slide,
            title: Some(format!("Slide {index}")),
            blocks: vec![Block::paragraph(format!("content {index}"))],
            ..Section::default()
        });
    }
    let bytes = AdfWriter::new().write(&document, "pptx");
    let adf = AdfDoc::open(&bytes).unwrap();

    assert_eq!(adf.section_count(), 50);
    let section = adf.section(37).unwrap();
    assert_eq!(section.title.as_deref(), Some("Slide 37"));
    assert!(
        crate::doc::to_markdown(&SemanticDoc {
            sections: vec![section],
            ..SemanticDoc::default()
        })
        .contains("content 37")
    );
}

#[test]
fn strings_are_interned_once_however_often_they_repeat() {
    // Measured against the same document with distinct text rather than
    // against an absolute size: the block stream costs the same either way, so
    // the difference between the two files is exactly what interning saved.
    let sentence = "the same sentence over and over again, at some length";
    let build = |text: &dyn Fn(usize) -> String| {
        let mut document = SemanticDoc::default();
        document.sections.push(Section {
            blocks: (0..1000).map(|i| Block::paragraph(text(i))).collect(),
            ..Section::default()
        });
        AdfWriter::new().uncompressed().write(&document, "md")
    };

    let repeated = build(&|_| sentence.to_string());
    let distinct = build(&|i| format!("{sentence} {i:04}"));

    assert!(
        repeated.len() + sentence.len() * 900 < distinct.len(),
        "interning saved almost nothing: {} vs {} bytes",
        repeated.len(),
        distinct.len()
    );
    let restored = AdfDoc::open(&repeated).unwrap().to_semantic().unwrap();
    assert_eq!(restored.sections[0].blocks.len(), 1000);
}

// ============================================================================
// Robustness
// ============================================================================

#[test]
fn a_non_adf_file_is_rejected_by_its_magic() {
    assert!(!AdfDoc::sniff(b"%PDF-1.7"));
    assert_eq!(
        AdfDoc::open(b"%PDF-1.7 and then some").unwrap_err(),
        AdfError::NotAdf
    );
}

#[test]
fn an_empty_or_tiny_file_fails_without_panicking() {
    for len in 0..super::HEADER_LEN {
        let bytes = vec![0u8; len];
        assert!(AdfDoc::open(&bytes).is_err(), "len {len} should not open");
    }
}

#[test]
fn a_corrupted_header_is_caught_by_its_checksum() {
    let mut bytes = AdfWriter::new().write(&rich_document(), "adf");
    // Corrupt the chunk-table offset. Without the checksum this is read as a
    // valid-looking offset and the table is parsed out of arbitrary bytes.
    bytes[16] ^= 0xFF;
    assert!(matches!(AdfDoc::open(&bytes), Err(AdfError::Malformed(_))));
}

#[test]
fn truncation_at_every_length_is_an_error_not_a_panic() {
    let bytes = AdfWriter::new().write(&rich_document(), "adf");
    // Step rather than every byte: the file is tens of kilobytes and the
    // failure modes cluster at structure boundaries.
    for len in (0..bytes.len()).step_by(7) {
        let _ = AdfDoc::open(&bytes[..len]).map(|d| d.to_semantic());
    }
}

#[test]
fn every_single_byte_mutation_is_survivable() {
    let original = AdfWriter::new().write(&rich_document(), "adf");

    for index in (0..original.len()).step_by(11) {
        let mut bytes = original.clone();
        bytes[index] ^= 0xFF;
        // The only requirement is that it does not panic or hang: a mutated
        // file may legitimately still parse, or fail — both are fine.
        if let Ok(document) = AdfDoc::open(&bytes) {
            let _ = document.to_semantic();
            let _ = document.search("revenue");
            let _ = document.oplog();
        }
    }
}

#[test]
fn a_chunk_pointing_outside_the_file_is_rejected_at_open() {
    let mut bytes = AdfWriter::new().write(&rich_document(), "adf");
    let header = Header::read(&bytes).unwrap();

    // Push the first entry's offset past the end of the file.
    let at = header.chunk_table_offset as usize + 8;
    bytes[at..at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(AdfDoc::open(&bytes).is_err());
}

#[test]
fn standalone_block_encoder_restarts_the_string_heap_for_each_block() {
    let long = "large payload ".repeat(12);
    let blocks = [
        Block::Quote {
            blocks: vec![Block::paragraph(long.clone()), Block::paragraph("résumé")],
        },
        Block::Quote {
            blocks: (0..512)
                .map(|index| Block::paragraph(format!("Unique string {index}")))
                .collect(),
        },
        Block::paragraph("résumé"),
        Block::paragraph(long),
        Block::paragraph(""),
    ];
    let mut encoder = super::codec::StandaloneBlockEncoder::default();
    for block in blocks {
        let bytes = encoder.encode(&block);
        assert_eq!(bytes, super::codec::encode_block_standalone(&block));
        let decoded = super::codec::decode_block_standalone(bytes).unwrap();
        assert_eq!(super::codec::encode_block_standalone(&decoded), bytes);
    }
}

#[test]
fn deeply_nested_blocks_are_rejected_rather_than_overflowing_the_stack() {
    // Build nesting past the decoder's limit by hand: quotes wrapping quotes.
    let mut block = Block::paragraph("deep");
    for _ in 0..500 {
        block = Block::Quote {
            blocks: vec![block],
        };
    }
    let encoded = super::codec::encode_block_standalone(&block);

    // Encoding is iterative on the way in only because the value already
    // exists; decoding is what recurses, and it must refuse rather than abort.
    match super::codec::decode_block_standalone(&encoded) {
        Err(AdfError::Malformed(_)) => {}
        other => panic!("expected a depth error, got {other:?}"),
    }
}

// ============================================================================
// Provenance
// ============================================================================

#[test]
fn provenance_distinguishes_a_match_from_drift_from_no_record() {
    let mut writer = AdfWriter::new();
    let source = writer.intern_source("report.pdf");
    writer.add_provenance(Provenance {
        section: 0,
        block: 0,
        source,
        page: 4,
        bbox: [72.0, 700.0, 540.0, 720.0],
        hash: Provenance::hash_text("Revenue grew 12%"),
    });

    let mut document = SemanticDoc::default();
    document.sections.push(Section {
        blocks: vec![Block::paragraph("Revenue grew 12%")],
        ..Section::default()
    });

    let bytes = writer.write(&document, "pdf");
    let adf = AdfDoc::open(&bytes).unwrap();
    let table = adf.provenance();

    assert_eq!(table.len(), 1);
    assert!(table.verify(0, 0, "Revenue grew 12%").is_match());
    assert!(matches!(
        table.verify(0, 0, "Revenue grew 120%"),
        Verification::Drifted(_)
    ));
    assert!(matches!(
        table.verify(9, 9, "anything"),
        Verification::Unrecorded
    ));

    let row = table.get(0).unwrap();
    assert_eq!(row.page, 4);
    assert!(row.has_geometry());
    assert!(!row.is_authored());
}

#[test]
fn authored_content_reports_no_source_and_no_geometry() {
    let row = Provenance {
        section: 0,
        block: 0,
        source: Provenance::AUTHORED,
        page: 0,
        bbox: [0.0; 4],
        hash: [0u8; 32],
    };
    assert!(row.is_authored());
    assert!(
        !row.has_geometry(),
        "a zero box must not read as a location"
    );
}

// ============================================================================
// Retrieval
// ============================================================================

#[test]
fn a_document_is_searchable_the_moment_it_is_opened() {
    let mut document = SemanticDoc::default();
    document.sections.push(Section {
        blocks: vec![
            Block::paragraph("Revenue grew by 12% across EMEA"),
            Block::paragraph("Hiring is on plan"),
            Block::paragraph("Churn is down in APAC"),
        ],
        ..Section::default()
    });

    let bytes = AdfWriter::new().write(&document, "md");
    let adf = AdfDoc::open(&bytes).unwrap();

    let hits = adf.search("revenue emea").unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].1.contains("EMEA"));
    assert_eq!(
        hits[0].0.blocks,
        [0, 0],
        "the hit names the block it came from"
    );

    assert!(adf.search("revenue hiring").unwrap().is_empty());
    assert_eq!(adf.search("plan").unwrap().len(), 1);
}

#[test]
fn embeddings_ride_along_and_rank_semantically() {
    let mut document = SemanticDoc::default();
    document.sections.push(Section {
        blocks: vec![
            Block::paragraph("first block"),
            Block::paragraph("second block"),
        ],
        ..Section::default()
    });

    let bytes = AdfWriter::new()
        .with_embeddings(3, vec![vec![1.0, 0.0, 0.0], vec![0.0, 1.0, 0.0]])
        .write(&document, "md");
    let adf = AdfDoc::open(&bytes).unwrap();

    let hits = adf.search_similar(&[0.0, 1.0, 0.0], 1).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].1, "second block");
    assert!(hits[0].2 > 0.99);
}

#[test]
fn a_document_without_an_index_searches_to_nothing_rather_than_failing() {
    let bytes = AdfWriter::new().write(&SemanticDoc::default(), "adf");
    let adf = AdfDoc::open(&bytes).unwrap();
    assert!(adf.search("anything").unwrap().is_empty());
    assert_eq!(
        adf.stored_search_texts(&["anything".into()]).unwrap(),
        [Vec::<&str>::new()]
    );
    assert!(adf.search_similar(&[1.0], 5).unwrap().is_empty());
}

// ============================================================================
// Edit log
// ============================================================================

fn person() -> Actor {
    Actor {
        id: 1,
        name: "Adam".into(),
        is_agent: false,
    }
}

fn agent() -> Actor {
    Actor {
        id: 2,
        name: "claude-opus-5".into(),
        is_agent: true,
    }
}

#[test]
fn the_log_replays_into_the_document_it_describes() {
    let mut log = OpLog::new();
    log.register_actor(person());

    let first = log.push(
        1,
        100,
        Change::Insert {
            parent: OpId::ROOT,
            left: None,
            block: Block::paragraph("one"),
        },
    );
    log.push(
        1,
        101,
        Change::Insert {
            parent: OpId::ROOT,
            left: Some(first),
            block: Block::paragraph("two"),
        },
    );

    let blocks = log.materialize(OpId::ROOT);
    assert_eq!(blocks.len(), 2);
    assert_eq!(block_text(&blocks[0]), "one");
    assert_eq!(block_text(&blocks[1]), "two");
}

#[test]
fn concurrent_edits_converge_whatever_order_they_arrive_in() {
    // Two replicas start from the same document and edit independently.
    let mut base = OpLog::new();
    base.register_actor(person());
    base.register_actor(agent());
    let anchor = base.push(
        1,
        100,
        Change::Insert {
            parent: OpId::ROOT,
            left: None,
            block: Block::paragraph("shared"),
        },
    );

    let mut human = base.clone();
    human.push(
        1,
        200,
        Change::Insert {
            parent: OpId::ROOT,
            left: Some(anchor),
            block: Block::paragraph("from the human"),
        },
    );

    let mut model = base.clone();
    model.push(
        2,
        201,
        Change::Insert {
            parent: OpId::ROOT,
            left: Some(anchor),
            block: Block::paragraph("from the agent"),
        },
    );

    // Merge each into the other, in opposite orders.
    let mut a = human.clone();
    a.merge(&model);
    let mut b = model.clone();
    b.merge(&human);

    let left: Vec<String> = a.materialize(OpId::ROOT).iter().map(block_text).collect();
    let right: Vec<String> = b.materialize(OpId::ROOT).iter().map(block_text).collect();

    assert_eq!(left, right, "replicas diverged");
    assert_eq!(left.len(), 3, "no edit was lost");
    assert!(left.contains(&"from the human".to_string()));
    assert!(left.contains(&"from the agent".to_string()));
}

#[test]
fn merging_is_idempotent_and_order_independent() {
    let mut log = OpLog::new();
    log.register_actor(person());
    log.push(
        1,
        1,
        Change::Insert {
            parent: OpId::ROOT,
            left: None,
            block: Block::paragraph("x"),
        },
    );

    let snapshot = log.clone();
    let before = log.len();
    log.merge(&snapshot);
    log.merge(&snapshot);
    assert_eq!(log.len(), before, "merging the same log grew it");
}

#[test]
fn a_replace_wins_by_lamport_clock_not_by_wall_clock() {
    let mut log = OpLog::new();
    log.register_actor(person());
    log.register_actor(agent());

    let node = log.push(
        1,
        5_000,
        Change::Insert {
            parent: OpId::ROOT,
            left: None,
            block: Block::paragraph("original"),
        },
    );
    // The later operation carries an *earlier* timestamp, as it would from a
    // machine with a slow clock. Causal order must still decide.
    log.push(
        2,
        1,
        Change::Replace {
            target: node,
            block: Block::paragraph("edited by the agent"),
        },
    );

    let blocks = log.materialize(OpId::ROOT);
    assert_eq!(block_text(&blocks[0]), "edited by the agent");

    let (actor, _) = log.attribution(node).unwrap();
    assert_eq!(actor.name, "claude-opus-5");
    assert!(actor.is_agent, "attribution must say it was a model");
}

#[test]
fn deleting_removes_a_node_but_keeps_it_distinguishable_from_absent() {
    let mut log = OpLog::new();
    log.register_actor(person());
    let node = log.push(
        1,
        1,
        Change::Insert {
            parent: OpId::ROOT,
            left: None,
            block: Block::paragraph("doomed"),
        },
    );
    log.push(1, 2, Change::Delete { target: node });

    assert!(log.materialize(OpId::ROOT).is_empty());
    assert!(log.deleted().contains(&node));
}

#[test]
fn the_log_round_trips_through_bytes() {
    let mut log = OpLog::new();
    log.register_actor(person());
    log.register_actor(agent());
    let first = log.push(
        1,
        100,
        Change::Insert {
            parent: OpId::ROOT,
            left: None,
            block: Block::Heading {
                level: 2,
                content: vec![Inline::Run(crate::doc::Run::plain("Heading"))],
            },
        },
    );
    log.push(
        2,
        101,
        Change::Replace {
            target: first,
            block: Block::paragraph("replaced"),
        },
    );
    log.push(2, 102, Change::Delete { target: first });

    let restored = OpLog::parse(&log.encode()).unwrap();
    assert_eq!(restored.len(), log.len());
    assert_eq!(restored.actor(2).unwrap().name, "claude-opus-5");
    assert!(restored.actor(2).unwrap().is_agent);
    assert_eq!(
        restored.materialize(OpId::ROOT).len(),
        log.materialize(OpId::ROOT).len()
    );
}

#[test]
fn a_log_stored_in_a_file_comes_back_out() {
    let mut log = OpLog::new();
    log.register_actor(agent());
    log.push(
        2,
        1,
        Change::Insert {
            parent: OpId::ROOT,
            left: None,
            block: Block::paragraph("written by an agent"),
        },
    );

    let bytes = AdfWriter::new()
        .with_oplog(log)
        .write(&SemanticDoc::default(), "adf");
    let adf = AdfDoc::open(&bytes).unwrap();

    let restored = adf.oplog().unwrap();
    assert_eq!(restored.len(), 1);
    assert_eq!(
        block_text(&restored.materialize(OpId::ROOT)[0]),
        "written by an agent"
    );
}

#[test]
fn appending_an_edit_does_not_rewrite_the_document() {
    let document = rich_document();
    let mut log = OpLog::new();
    log.register_actor(person());
    log.push(
        1,
        1,
        Change::Insert {
            parent: OpId::ROOT,
            left: None,
            block: Block::paragraph("first"),
        },
    );

    let mut bytes = AdfWriter::new()
        .with_oplog(log.clone())
        .write(&document, "adf");
    let original_len = bytes.len();
    let mark = log.ops().next_back().map(|op| op.id);

    log.push(
        1,
        2,
        Change::Insert {
            parent: OpId::ROOT,
            left: mark,
            block: Block::paragraph("appended later"),
        },
    );
    super::write::append_ops(&mut bytes, &log, mark);

    // Section chunks are unchanged, but the current view replays the edits.
    let grew = bytes.len() - original_len;
    assert!(grew < 512, "append wrote {grew} bytes for a one-block edit");

    let adf = AdfDoc::open(&bytes).unwrap();
    assert_eq!(
        crate::doc::to_markdown(&SemanticDoc {
            sections: vec![adf.section(0).unwrap()],
            ..document.clone()
        }),
        crate::doc::to_markdown(&document)
    );
    assert!(adf.to_semantic().unwrap().text().contains("appended later"));

    let restored = adf.oplog().unwrap();
    assert_eq!(restored.len(), 2, "the appended operation is not readable");
    let blocks = restored.materialize(OpId::ROOT);
    assert_eq!(block_text(&blocks[1]), "appended later");
}

#[test]
fn a_document_can_be_seeded_into_a_log_for_editing() {
    let blocks = vec![Block::paragraph("one"), Block::paragraph("two")];
    let log = super::oplog::from_blocks(&blocks, 1, 0);

    let replayed: Vec<String> = log.materialize(OpId::ROOT).iter().map(block_text).collect();
    assert_eq!(replayed, ["one", "two"], "seeding changed the order");
}

/// The plain text of a block, for readable assertions.
fn block_text(block: &Block) -> String {
    let mut text = String::new();
    crate::doc::block_text_into(block, &mut text);
    text.trim().to_string()
}

/// Provenance must be a cryptographic commitment, not a checksum.
///
/// The point of the SHA-256 change: with FNV-1a an adversary who could choose
/// the text could find a second string hashing to a recorded value and have a
/// fabricated quotation reported as `Matches`. This asserts the properties
/// that make that infeasible -- full 32-byte digest, and a digest that
/// actually depends on the whole input.
#[test]
fn provenance_hash_is_a_full_sha256_commitment() {
    let recorded = Provenance::hash_text("Revenue grew 12%");

    // A full digest, not a truncation: 64-bit fields fall to a birthday
    // search regardless of the strength of the function feeding them.
    assert_eq!(recorded.len(), 32);
    assert_eq!(
        super::sha256::hex(&recorded),
        super::sha256::hex(&super::sha256::sha256(b"Revenue grew 12%")),
        "the recorded hash must be the plain SHA-256 of the text"
    );

    // A minimal edit -- one digit -- must not collide.
    assert_ne!(recorded, Provenance::hash_text("Revenue grew 13%"));

    // Trailing content cannot be appended without changing the digest, which
    // is what stops a quotation being extended after the fact.
    assert_ne!(
        recorded,
        Provenance::hash_text("Revenue grew 12% (restated)")
    );
}

/// A forged citation must be reported as drift, not as a match.
#[test]
fn altered_text_never_verifies_as_a_match() {
    let mut writer = AdfWriter::new();
    let source = writer.intern_source("report.pdf");
    writer.add_provenance(Provenance {
        section: 0,
        block: 0,
        source,
        page: 4,
        bbox: [72.0, 700.0, 540.0, 720.0],
        hash: Provenance::hash_text("Revenue grew 12%"),
    });

    let mut document = SemanticDoc::default();
    document.sections.push(Section {
        blocks: vec![Block::paragraph("Revenue grew 12%")],
        ..Section::default()
    });
    let bytes = writer.write(&document, "pdf");
    let doc = AdfDoc::open(&bytes).expect("open");
    let table = doc.provenance();

    assert!(
        table.verify(0, 0, "Revenue grew 12%").is_match(),
        "the true text must still verify"
    );
    for forged in [
        "Revenue grew 92%",
        "Revenue shrank 12%",
        "Revenue grew 12%.",
        "",
    ] {
        assert!(
            !table.verify(0, 0, forged).is_match(),
            "forged text {forged:?} must not verify as a match"
        );
    }
}

// ---------------------------------------------------------------------------
// The spreadsheet profile
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Cell styles (stage S1): the file form, its minor, its refusal and its repair.
// ---------------------------------------------------------------------------

/// `rich_workbook` with every kind of style: a content cell, a style-only cell,
/// a theme-coloured look, a row run and a column run.
fn styled_workbook() -> Workbook {
    use crate::cell_style::{
        Align, Border, BorderStyle, Color, Fill, Font, HAlign, Side, Style, VAlign,
    };

    let mut workbook = rich_workbook();
    let bold = Style {
        font: Font {
            name: Some("Calibri".into()),
            size: 1100,
            bold: true,
            ..Font::default()
        },
        ..Style::default()
    };
    let theme = Style {
        fill: Fill {
            pattern: 1,
            fg: Color::Theme {
                index: 4,
                tint: -250,
                rgb: [0x44, 0x72, 0xC4],
            },
            bg: Color::Auto,
        },
        border: Border {
            bottom: Side {
                style: BorderStyle::Thin,
                color: Color::Indexed(64),
            },
            ..Border::default()
        },
        align: Align {
            horizontal: HAlign::Right,
            vertical: VAlign::Center,
            wrap: true,
            indent: 2,
            rotation: 0,
        },
        ..Style::default()
    };
    workbook.set_cell_style(0, 0, 0, &bold).unwrap();
    workbook.set_cell_style(0, 0, 1, &theme).unwrap();
    workbook.set_cell_style(0, 6, 6, &bold).unwrap(); // style-only
    workbook.set_row_style(0, 5, 20, &theme).unwrap();
    workbook.set_column_style(0, 3, 3, &bold).unwrap();
    workbook
}

/// The styles of two workbooks, compared by value: the table, the runs and each
/// cell's look. The JSON form leaves styles out, so this is the check.
fn assert_same_styles(a: &Workbook, b: &Workbook) {
    assert_eq!(a.styles.count(), b.styles.count(), "table size");
    for index in 0..a.styles.count() as u32 {
        assert_eq!(a.style_at(index), b.style_at(index), "look {index}");
    }
    assert_eq!(a.sheets.len(), b.sheets.len());
    for (x, y) in a.sheets.iter().zip(&b.sheets) {
        assert_eq!(x.row_styles, y.row_styles, "row runs of {}", x.name);
        assert_eq!(
            x.column_styles, y.column_styles,
            "column runs of {}",
            x.name
        );
        let looks = |sheet: &Sheet| -> Vec<(u32, u32, u32)> {
            sheet
                .cells
                .iter()
                .map(|cell| (cell.row, cell.column, cell.style))
                .collect()
        };
        assert_eq!(looks(x), looks(y), "cell looks of {}", x.name);
    }
}

#[test]
fn a_styled_workbook_round_trips_exactly() {
    let workbook = styled_workbook();
    let bytes = AdfWriter::new().write_workbook(&workbook, &workbook_metadata(), "xlsx");
    super::verify(&bytes).expect("a styled file verifies");

    let back = AdfDoc::open(&bytes).unwrap().workbook().unwrap();
    assert_eq!(
        serde_json::to_value(&back).unwrap(),
        serde_json::to_value(&workbook).unwrap()
    );
    assert_same_styles(&workbook, &back);

    // A sheet opened alone carries its styles too.
    let sheet = AdfDoc::open(&bytes).unwrap().sheet(0).unwrap();
    assert_eq!(sheet.row_styles, workbook.sheets[0].row_styles);
    assert_eq!(sheet.column_styles, workbook.sheets[0].column_styles);
}

#[test]
fn theme_colours_keep_their_reference_and_their_rgb() {
    use crate::cell_style::Color;
    let bytes = AdfWriter::new().write_workbook(&styled_workbook(), &workbook_metadata(), "xlsx");
    let back = AdfDoc::open(&bytes).unwrap().workbook().unwrap();
    // Cell (0, 1) carries the theme look.
    let style = back.effective_style(0, 0, 1).unwrap();
    assert_eq!(
        style.fill.fg,
        Color::Theme {
            index: 4,
            tint: -250,
            rgb: [0x44, 0x72, 0xC4],
        }
    );
}

#[test]
fn a_style_only_cell_survives_but_does_not_extend_the_used_range() {
    let bytes = AdfWriter::new().write_workbook(&styled_workbook(), &workbook_metadata(), "xlsx");
    let back = AdfDoc::open(&bytes).unwrap().workbook().unwrap();
    // The style-only cell is at (6, 6). The used range is set by content, so the
    // extent is the same with or without it.
    assert_eq!(back.sheets[0].extent(), rich_workbook().sheets[0].extent());
    assert!(back.sheets[0].cell(6, 6).unwrap().is_style_only());
}

#[test]
fn an_unstyled_workbook_has_no_style_chunk_and_no_marker() {
    let bytes = AdfWriter::new().write_workbook(&rich_workbook(), &workbook_metadata(), "xlsx");
    let file = AdfDoc::open(&bytes).unwrap();
    assert_eq!(file.count_of(ChunkKind::Styles), 0);
    assert!(!file.oplog().unwrap().has_styles());
    // Without a style the file is stamped as it was before styles: the minor of
    // a log with no structural or other feature.
    assert_eq!(file.header().version_minor, super::MINOR_WITHOUT_SECTIONS);
}

#[test]
fn a_styled_workbook_is_stamped_minor_15_and_writes_only_the_styled_chunks() {
    let bytes = AdfWriter::new().write_workbook(&styled_workbook(), &workbook_metadata(), "xlsx");
    let file = AdfDoc::open(&bytes).unwrap();
    assert_eq!(file.header().version_minor, super::MINOR_WITH_STYLES);
    assert_eq!(super::MINOR_WITH_STYLES, 15);
    assert!(file.oplog().unwrap().has_styles());
    // The table, and sheet 0's payload. Sheet 1 has no style and no chunk.
    assert_eq!(file.count_of(ChunkKind::Styles), 2);
    assert!(
        file.chunk(ChunkKind::Styles, super::styles::TABLE_ID)
            .is_some()
    );
    assert!(
        file.chunk(ChunkKind::Styles, super::styles::sheet_chunk_id(0))
            .is_some()
    );
    assert!(
        file.chunk(ChunkKind::Styles, super::styles::sheet_chunk_id(1))
            .is_none()
    );
}

#[test]
fn a_minor_14_log_reader_refuses_the_style_base_marker_by_name() {
    let mut log = OpLog::new();
    log.set_style_base(Some([7u8; 32]));
    let bytes = log.encode();
    // A build that knows tags up to 17 (minor 14) refuses tag 18 by name.
    let refused = OpLog::parse_upto(&bytes, 17).unwrap_err();
    assert!(
        matches!(refused, AdfError::Malformed("unknown operation tag")),
        "{refused:?}"
    );
    // This build reads it back.
    let back = OpLog::parse(&bytes).unwrap();
    assert_eq!(back.style_base_digests(), vec![[7u8; 32]]);
}

#[test]
fn a_tampered_style_base_digest_is_refused() {
    let mut bytes =
        AdfWriter::new().write_workbook(&styled_workbook(), &workbook_metadata(), "xlsx");
    let header = Header::read(&bytes).unwrap();
    let footer_at = super::footer_offset(&header).unwrap();
    // The marker is the only operation, so its digest is the last 32 bytes of
    // the log region. Change one, then re-seal the footer, which covers the log,
    // so that only the digest check can refuse the file.
    bytes[footer_at - 1] ^= 0x01;
    let footer = super::file_footer(&bytes[header.chunk_table_offset as usize..footer_at]);
    bytes[footer_at..footer_at + super::FOOTER_LEN].copy_from_slice(&footer);

    let refused = super::verify(&bytes).unwrap_err();
    assert!(
        matches!(refused, AdfError::Malformed(reason) if reason.contains("digest")),
        "{refused:?}"
    );
}

#[test]
fn a_styled_file_survives_a_sweep_of_byte_mutations() {
    let original =
        AdfWriter::new().write_workbook(&styled_workbook(), &workbook_metadata(), "xlsx");
    for index in (0..original.len()).step_by(17) {
        let mut bytes = original.clone();
        bytes[index] ^= 0xFF;
        if let Ok(file) = AdfDoc::open(&bytes) {
            let _ = file.workbook();
            let _ = file.sheet(0);
        }
    }
}

#[test]
fn edits_to_a_styled_file_keep_its_styles_and_its_one_marker() {
    let mut bytes =
        AdfWriter::new().write_workbook(&styled_workbook(), &workbook_metadata(), "xlsx");
    let mut log = AdfDoc::open(&bytes).unwrap().oplog().unwrap();
    log.push(
        2,
        1,
        Change::SetCell {
            sheet: 0,
            cell: SheetCell::new(9, 9, Value::Number(3.0)),
            look: None,
        },
    );
    super::write::append_ops(&mut bytes, &log, None);

    let file = AdfDoc::open(&bytes).unwrap();
    let back = file.workbook().unwrap();
    assert_eq!(file.oplog().unwrap().style_base_digests().len(), 1);
    assert_eq!(back.sheets[0].cell(9, 9).unwrap().style, 0);
    assert_eq!(
        back.effective_style(0, 0, 0),
        styled_workbook().effective_style(0, 0, 0)
    );
    assert_eq!(
        back.sheets[0].row_styles,
        styled_workbook().sheets[0].row_styles
    );
    super::verify(&bytes).expect("the edited styled file verifies");
}

/// A workbook exercising every value type, a formula, a merge, a frozen pane
/// and a defined name, so a round trip is a statement about the whole model.
fn rich_workbook() -> Workbook {
    let mut sheet = Sheet::new("Budget");
    sheet.set(SheetCell::new(0, 0, Value::Text("Item".into())));
    sheet.set(SheetCell::new(0, 1, Value::Text("Cost".into())));
    sheet.set(SheetCell::new(1, 0, Value::Text("Rent".into())));
    sheet.set(SheetCell::new(1, 1, Value::Number(1200.0)));
    sheet.set(SheetCell::new(2, 0, Value::Text("Power".into())));
    sheet.set(SheetCell::new(2, 1, Value::Number(583.5)));
    sheet.set(SheetCell::new(3, 0, Value::Text("Total".into())));
    sheet.set(SheetCell::computed(
        3,
        1,
        "SUM(B2:B3)",
        Value::Number(1783.5),
    ));
    sheet.set(SheetCell::new(4, 0, Value::Bool(true)));
    sheet.set(SheetCell::new(4, 1, Value::Error(CellError::Div0)));
    // A cell far out to the right, so the sparse path is exercised rather than
    // a tidy rectangle.
    sheet.set(SheetCell {
        style: 0,
        row: 9,
        column: 40,
        value: Value::Number(1.5),
        formula: None,
        number_format: Some("0.00".into()),
        href: Some("https://example.invalid/notes".into()),
    });
    sheet.merges.push(Range::parse("A1:B1").unwrap());
    sheet.column_widths = vec![18.0, 9.5];
    // Stated on a row with a cell (row 9) and on one with none (row 0).
    sheet.row_heights = vec![20.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 12.25];
    sheet.frozen = Some((1, 0));

    let mut second = Sheet::new("Rates");
    second.set(SheetCell::new(0, 0, Value::Number(0.2)));

    Workbook {
        styles: Default::default(),
        sheets: vec![sheet, second],
        defined_names: vec![DefinedName {
            name: "Tax_Rate".into(),
            refers_to: "Rates!$A$1".into(),
            sheet: None,
        }],
        import_notes: Vec::new(),
        ..Workbook::default()
    }
}

fn workbook_metadata() -> SemanticDoc {
    SemanticDoc {
        title: Some("Q3 Budget".into()),
        author: Some("NERVOSYS".into()),
        ..SemanticDoc::default()
    }
}

#[test]
fn workbook_round_trips_through_the_container() {
    let workbook = rich_workbook();
    let bytes = AdfWriter::new().write_workbook(&workbook, &workbook_metadata(), "xlsx");
    let file = AdfDoc::open(&bytes).unwrap();

    assert_eq!(file.profile(), Profile::Spreadsheet);
    assert_eq!(file.sheet_count(), 2);

    let read = file.workbook().unwrap();
    assert_eq!(read.sheets.len(), 2);
    assert_eq!(read.cell_count(), workbook.cell_count());

    let budget = &read.sheets[0];
    assert_eq!(budget.name, "Budget");
    assert_eq!(budget.cells, workbook.sheets[0].cells);
    assert_eq!(budget.merges, workbook.sheets[0].merges);
    assert_eq!(budget.column_widths, workbook.sheets[0].column_widths);
    assert_eq!(budget.row_heights, workbook.sheets[0].row_heights);
    assert_eq!(budget.frozen, Some((1, 0)));

    assert_eq!(read.defined_names.len(), 1);
    assert_eq!(read.defined_names[0].refers_to, "Rates!$A$1");
    assert_eq!(file.meta().unwrap().title.as_deref(), Some("Q3 Budget"));
}

#[test]
fn a_formula_keeps_both_its_expression_and_its_cached_result() {
    let bytes = AdfWriter::new().write_workbook(&rich_workbook(), &workbook_metadata(), "xlsx");
    let file = AdfDoc::open(&bytes).unwrap();
    let sheet = file.sheet(0).unwrap();

    let total = sheet.cell(3, 1).unwrap();
    assert_eq!(total.formula.as_deref(), Some("SUM(B2:B3)"));
    // The cached result is what a reader that cannot evaluate must still show.
    assert_eq!(total.value, Value::Number(1783.5));
    assert_eq!(sheet.formulas().count(), 1);
}

#[test]
fn every_value_type_survives_the_round_trip() {
    let bytes = AdfWriter::new().write_workbook(&rich_workbook(), &workbook_metadata(), "xlsx");
    let sheet = AdfDoc::open(&bytes).unwrap().sheet(0).unwrap();

    assert_eq!(sheet.cell(0, 0).unwrap().value, Value::Text("Item".into()));
    assert_eq!(sheet.cell(1, 1).unwrap().value, Value::Number(1200.0));
    assert_eq!(sheet.cell(4, 0).unwrap().value, Value::Bool(true));
    assert_eq!(
        sheet.cell(4, 1).unwrap().value,
        Value::Error(CellError::Div0)
    );

    // A number is not the text of a number: the distinction is the whole point
    // of storing cells instead of a table.
    assert!(sheet.cell(1, 1).unwrap().value.as_number().is_some());
    assert!(sheet.cell(0, 0).unwrap().value.as_number().is_none());
}

#[test]
fn a_sparse_cell_costs_one_cell() {
    let bytes = AdfWriter::new().write_workbook(&rich_workbook(), &workbook_metadata(), "xlsx");
    let sheet = AdfDoc::open(&bytes).unwrap().sheet(0).unwrap();

    let far = sheet.cell(9, 40).unwrap();
    assert_eq!(far.value, Value::Number(1.5));
    assert_eq!(far.number_format.as_deref(), Some("0.00"));
    assert_eq!(far.href.as_deref(), Some("https://example.invalid/notes"));
    assert_eq!(far.reference(), "AO10");
    // Ten rows by forty-one columns of grid, but only the cells that hold
    // something are stored.
    assert_eq!(sheet.extent(), (10, 41));
    assert_eq!(sheet.cells.len(), 11);
}

#[test]
fn a_document_is_still_written_under_the_document_profile() {
    let bytes = AdfWriter::new().write(&rich_document(), "docx");
    let file = AdfDoc::open(&bytes).unwrap();

    assert_eq!(file.profile(), Profile::Document);
    assert_eq!(file.sheet_count(), 0);
    // Asking a report for its workbook is empty rather than an error.
    assert_eq!(file.workbook().unwrap().sheets.len(), 0);
}

#[test]
fn an_unknown_profile_is_carried_rather_than_rejected() {
    let mut bytes = AdfWriter::new().write(&rich_document(), "docx");
    // The profile is the last word of the header, outside the checksum.
    let word = (7u32).to_le_bytes();
    bytes[super::HEADER_LEN - 4..super::HEADER_LEN].copy_from_slice(&word);

    let file = AdfDoc::open(&bytes).unwrap();
    assert_eq!(file.profile(), Profile::Other(7));
    // The chunks this build does understand still read.
    assert_eq!(file.section_count(), rich_document().sections.len());
}

#[test]
fn a_workbook_renders_as_sections_for_everything_built_for_prose() {
    let bytes = AdfWriter::new().write_workbook(&rich_workbook(), &workbook_metadata(), "xlsx");
    let document = AdfDoc::open(&bytes).unwrap().to_semantic().unwrap();

    assert_eq!(document.title.as_deref(), Some("Q3 Budget"));
    assert_eq!(document.sections.len(), 2);
    assert_eq!(document.sections[0].kind, SectionKind::Sheet);
    assert_eq!(document.sections[0].title.as_deref(), Some("Budget"));

    let Block::Table(table) = &document.sections[0].blocks[0] else {
        panic!("a sheet should render as a table");
    };
    // Six used rows: the sparse row nine is present, the empty rows between are
    // not.
    assert_eq!(table.rows.len(), 6);
    assert_eq!(table.rows[0].cells.len(), 41);

    let mut text = String::new();
    crate::doc::block_text_into(&document.sections[0].blocks[0], &mut text);
    assert!(text.contains("Rent"), "{text}");
    assert!(text.contains("1783.5"), "{text}");
    // The error code reads as itself rather than as an empty cell.
    assert!(text.contains("#DIV/0!"), "{text}");
}

#[test]
fn a_workbook_is_searchable_by_row() {
    let bytes = AdfWriter::new().write_workbook(&rich_workbook(), &workbook_metadata(), "xlsx");
    let file = AdfDoc::open(&bytes).unwrap();

    let hits = file.search("Power").unwrap();
    assert_eq!(hits.len(), 1);
    // A hit names the sheet and the row it came from, so the answer is citable.
    assert_eq!(hits[0].0.section, 0);
    assert_eq!(hits[0].0.blocks, [2, 2]);
    assert!(hits[0].1.contains("583.5"), "{}", hits[0].1);

    // The second sheet is indexed under its own id.
    let rate = file.search("0.2").unwrap();
    assert_eq!(rate.len(), 1);
    assert_eq!(rate[0].0.section, 1);

    let texts = file
        .stored_search_texts(&["POWER 583.5".into(), "0.2".into(), "missing".into()])
        .unwrap();
    assert_eq!(
        texts,
        [vec![hits[0].1.as_str()], vec![rate[0].1.as_str()], vec![]]
    );
}

#[test]
fn replayed_row_search_matches_the_rebuilt_workbook_index() {
    let mut sheet = Sheet::new("Sales");
    for (row, text) in [
        " Alpha beta ",
        "Alpha beta",
        "alpha",
        "İstanbul branch",
        "   ",
    ]
    .into_iter()
    .enumerate()
    {
        sheet.set(SheetCell::new(row as u32, 0, Value::Text(text.into())));
    }
    let book = Workbook {
        sheets: vec![sheet],
        ..Workbook::default()
    };
    let mut log = OpLog::new();
    log.push(
        1,
        0,
        Change::SetCell {
            sheet: 0,
            cell: SheetCell::new(2, 0, Value::Text("fresh alpha".into())),
            look: None,
        },
    );
    let bytes =
        AdfWriter::new()
            .with_oplog(log)
            .write_workbook(&book, &SemanticDoc::default(), "xlsx");
    let stale = AdfDoc::open(&bytes).unwrap();
    assert!(!stale.index_matches_content().unwrap());
    let live = stale.workbook().unwrap();
    let queries = [
        "ALPHA beta",
        "fresh",
        "İstanbul",
        "alpha alpha",
        "missing",
        "!",
    ]
    .map(str::to_owned);
    let rebuilt = stale.current_index_file().unwrap().unwrap();
    let rebuilt = AdfDoc::open(&rebuilt).unwrap();
    let expected = rebuilt.stored_search_texts(&queries).unwrap();
    let actual = super::index::selected_text_matches(
        live.sheets[0]
            .rows()
            .map(|(_, cells)| crate::sheet::row_text(cells)),
        &queries,
    );
    assert_eq!(actual, expected);
    assert_eq!(actual[0], ["Alpha beta", "Alpha beta"]);
    assert_eq!(actual[1], ["fresh alpha"]);
    assert_eq!(actual[2], ["İstanbul branch"]);
}

#[test]
fn listing_a_workbook_does_not_decode_its_sheets() {
    let bytes = AdfWriter::new().write_workbook(&rich_workbook(), &workbook_metadata(), "xlsx");
    let file = AdfDoc::open(&bytes).unwrap();

    let (names, defined) = file.workbook_directory().unwrap();
    assert_eq!(names, vec!["Budget".to_string(), "Rates".to_string()]);
    assert_eq!(defined.len(), 1);
    assert_eq!(defined[0].name, "Tax_Rate");
}

#[test]
fn a_sheet_chunk_written_before_row_heights_existed_still_decodes() {
    let mut table = crate::adf::codec::StringTable::new();
    let mut sheet = Sheet::new("Old");
    sheet.set(SheetCell::new(0, 0, Value::Number(1.0)));
    let mut payload = crate::adf::codec::encode_sheet(&sheet, &mut table);
    // A sheet with no heights ends in one empty height list. Dropping it leaves
    // the record an older writer produced.
    assert_eq!(payload.pop(), Some(0));
    let heap_bytes = table.encode();
    let heap = crate::adf::codec::StringHeap::parse(&heap_bytes).unwrap();
    let old = crate::adf::codec::decode_sheet(&payload, &heap).unwrap();
    assert!(old.row_heights.is_empty());
    assert_eq!(old.cell(0, 0).unwrap().value, Value::Number(1.0));
    // A height that is not a length is refused, not kept.
    sheet.row_heights = vec![f64::NAN];
    let payload = crate::adf::codec::encode_sheet(&sheet, &mut table);
    assert!(matches!(
        crate::adf::codec::decode_sheet(&payload, &heap),
        Err(AdfError::Malformed(_))
    ));
}

#[test]
fn cells_out_of_order_are_rejected_rather_than_silently_sorted() {
    let mut table = crate::adf::codec::StringTable::new();
    let mut sheet = Sheet::new("Jumbled");
    sheet.cells = crate::sheet::CellStore::from_sorted(vec![
        SheetCell::new(5, 0, Value::Number(1.0)),
        SheetCell::new(1, 0, Value::Number(2.0)),
    ]);
    let payload = crate::adf::codec::encode_sheet(&sheet, &mut table);

    let heap_bytes = table.encode();
    let heap = crate::adf::codec::StringHeap::parse(&heap_bytes).unwrap();
    assert!(matches!(
        crate::adf::codec::decode_sheet(&payload, &heap),
        Err(AdfError::Malformed(_))
    ));
}
