// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stage 4d Per-Format Round-Trip Fidelity Suite:
//!
//! Exercises the complete **read → edit (`Editor::execute`) → preview loss
//! (`writer::preview_export`) → write (`writer::*`) → reopen (`Document::open` /
//! `formats::parse_workbook`)** lifecycle across every writable document family:
//! - Prose: DOCX, ODT, HTML, Markdown, Text, PDF, native ADF
//! - Spreadsheets: XLSX, ODS, CSV (with live formula recalculation)
//! - Presentations: PPTX, ODP (slides, titles, notes, figures, tables)

use irondocuments::adf::AdfDoc;
use irondocuments::adf::oplog::Actor;
use irondocuments::calc;
use irondocuments::command::{Command, EditAuthority, Transaction};
use irondocuments::detect::Format;
use irondocuments::doc::{
    Align, Asset, Block, Cell as TableCell, Footnote, ImageRef, Inline, List, ListItem, PageSize,
    Row, Run, Section, SectionKind, SemanticDoc, Table,
};
use irondocuments::document::Document;
use irondocuments::editing::{AGENT_ACTOR, Editor};
use irondocuments::formats;
use irondocuments::id::NodeId;
use irondocuments::sheet::{Cell, Sheet, Value, Workbook};
use irondocuments::writer::{self, ExportOptions};

fn agent() -> Actor {
    Actor {
        id: AGENT_ACTOR,
        name: "agent".into(),
        is_agent: true,
    }
}

fn authority() -> EditAuthority {
    EditAuthority {
        actor: AGENT_ACTOR,
        can_edit: true,
    }
}

fn tx(
    base_revision: Option<irondocuments::command::Revision>,
    timestamp: u64,
    commands: Vec<Command>,
) -> Transaction {
    Transaction {
        idempotency_key: None,
        actor: AGENT_ACTOR,
        base_revision,
        timestamp,
        commands,
        coalesce: None,
        rationale: Some("stage4d round-trip fidelity test".into()),
    }
}

fn sample_png() -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    fn chunk(kind: &[u8; 4], payload: &[u8], out: &mut Vec<u8>) {
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        let mut buf = Vec::with_capacity(4 + payload.len());
        buf.extend_from_slice(kind);
        buf.extend_from_slice(payload);
        out.extend_from_slice(&crc32(&buf).to_be_bytes());
    }
    let mut png = Vec::new();
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&2u32.to_be_bytes());
    ihdr.extend_from_slice(&2u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &ihdr, &mut png);
    let raw = [0u8, 37, 99, 235, 22, 163, 74, 0, 234, 88, 12, 15, 23, 42];
    let idat = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
    chunk(b"IDAT", &idat, &mut png);
    chunk(b"IEND", &[], &mut png);
    png
}

fn block_id(editor: &Editor, index: usize) -> NodeId {
    serde_json::from_value(editor.state()["blocks"][index][0].clone())
        .expect("block node id at index")
}

#[test]
fn docx_read_edit_write_reopen_preserves_edits_and_table_caption() {
    let mut doc = SemanticDoc::new();
    doc.title = Some("Q4 Operating Review".into());
    doc.author = Some("Nervosys".into());
    let mut fig_img = doc.add_asset("image/png", sample_png());
    fig_img.alt = Some("Operating chart".into());
    fig_img.width = Some(160.0);
    fig_img.height = Some(100.0);
    doc.push(Block::heading(1, "Operating Summary"));
    doc.push(Block::paragraph("Initial executive summary paragraph."));
    doc.push(Block::List(List {
        ordered: true,
        start: 1,
        items: vec![
            ListItem {
                blocks: vec![Block::paragraph("Expand local runtime")],
                checked: None,
            },
            ListItem {
                blocks: vec![Block::paragraph("Ship deterministic writers")],
                checked: None,
            },
        ],
    }));
    doc.push(Block::Table(Table {
        caption: Some("Revenue Breakdown".into()),
        header_rows: 1,
        column_widths: Vec::new(),
        rows: vec![
            Row {
                cells: vec![TableCell::text("Region"), TableCell::text("ARR")],
            },
            Row {
                cells: vec![TableCell::text("North America"), TableCell::text("$6.8M")],
            },
        ],
    }));
    doc.push(Block::Quote {
        blocks: vec![Block::paragraph("Formats are adapters, never truth.")],
    });
    doc.push(Block::Figure {
        image: fig_img,
        caption: Some("Figure 1: Revenue trend".into()),
    });

    let initial = writer::docx(&doc).expect("initial DOCX write");
    let mut editor = Editor::open(&initial, Some("review.docx")).expect("open DOCX in Editor");

    let para_id = block_id(&editor, 1);
    let table_id = block_id(&editor, 3);
    editor
        .execute(
            agent(),
            authority(),
            tx(
                editor.revision(),
                100,
                vec![
                    Command::ReplaceBlock {
                        target: para_id,
                        block: Block::paragraph("Revised executive summary after audit."),
                    },
                    Command::EditTableCell {
                        target: table_id,
                        row: 1,
                        column: 1,
                        blocks: vec![Block::paragraph("$7.4M")],
                    },
                ],
            ),
        )
        .expect("edit DOCX paragraph and table cell");

    let saved_adf = editor.save("review.docx").expect("save edited ADF");
    let edited = AdfDoc::open(&saved_adf)
        .expect("open edited ADF")
        .to_semantic()
        .expect("semantic view of edited DOCX");

    let preview = writer::preview_export(Some(&edited), None, false, "docx", None);
    assert!(
        preview.deliverable,
        "DOCX export must be deliverable: {preview:?}"
    );

    let written = writer::docx(&edited).expect("re-export DOCX");
    let reopened = Document::open(&written).expect("reopen edited DOCX");
    assert_eq!(reopened.format(), Format::Docx);

    let sem = reopened.semantic_view();
    assert_eq!(sem.title.as_deref(), Some("Q4 Operating Review"));
    assert_eq!(sem.author.as_deref(), Some("Nervosys"));
    assert_eq!(sem.assets.len(), 1);
    let text = reopened.extract_text();
    assert!(
        text.contains("Revised executive summary after audit."),
        "{text}"
    );
    assert!(text.contains("$7.4M"), "{text}");
    assert!(
        text.contains("Formats are adapters, never truth."),
        "{text}"
    );
    assert!(!text.contains("Initial executive summary"), "{text}");
    assert!(
        sem.sections[0].blocks.iter().any(|b| matches!(
            b,
            Block::Table(t) if t.caption.as_deref() == Some("Revenue Breakdown")
        )),
        "table caption must survive DOCX read -> edit -> write -> reopen: {:?}",
        sem.sections[0].blocks
    );
    assert!(
        sem.sections[0].blocks.iter().any(|b| matches!(
            b,
            Block::Figure { image, caption: Some(cap) }
                if cap == "Figure 1: Revenue trend"
                    && image.alt.as_deref() == Some("Operating chart")
        )),
        "figure caption and alt text must survive DOCX read -> edit -> write -> reopen: {:?}",
        sem.sections[0].blocks
    );
}

#[test]
fn odt_read_edit_write_reopen_preserves_captions_figures_assets_and_footnotes() {
    let doc = SemanticDoc {
        title: Some("ODT Round-Trip Specification".into()),
        author: Some("IronDocuments".into()),
        sections: vec![Section {
            kind: SectionKind::Flow,
            title: None,
            page_size: Some(PageSize::default()),
            blocks: vec![
                Block::heading(1, "Architecture"),
                Block::Paragraph {
                    content: vec![
                        Inline::Run(Run::plain("Draft narrative.")),
                        Inline::FootnoteRef { index: 0 },
                    ],
                    align: Align::Left,
                    indent: 0.0,
                },
                Block::Table(Table {
                    caption: Some("Quarterly Metrics".into()),
                    header_rows: 1,
                    column_widths: Vec::new(),
                    rows: vec![
                        Row {
                            cells: vec![TableCell::text("Metric"), TableCell::text("Value")],
                        },
                        Row {
                            cells: vec![TableCell::text("Latency"), TableCell::text("12ms")],
                        },
                    ],
                }),
                Block::Figure {
                    image: ImageRef {
                        asset_id: "fig1".into(),
                        alt: Some("Pipeline diagram".into()),
                        width: Some(180.0),
                        height: Some(120.0),
                    },
                    caption: Some("Figure 1: ODF pipeline".into()),
                },
            ],
            notes: Vec::new(),
        }],
        footnotes: vec![Footnote {
            label: Some("1".into()),
            blocks: vec![Block::paragraph("Measured on local hardware.")],
        }],
        assets: vec![Asset {
            id: "fig1".into(),
            media_type: "image/png".into(),
            bytes: sample_png(),
            width: 2,
            height: 2,
        }],
        ..SemanticDoc::default()
    };

    let initial = writer::odt(&doc).expect("initial ODT write");
    let mut editor = Editor::open(&initial, Some("spec.odt")).expect("open ODT in Editor");

    let para_id = block_id(&editor, 1);
    let table_id = block_id(&editor, 2);
    editor
        .execute(
            agent(),
            authority(),
            tx(
                editor.revision(),
                101,
                vec![
                    Command::ReplaceBlock {
                        target: para_id,
                        block: Block::Paragraph {
                            content: vec![
                                Inline::Run(Run::plain("Approved architecture narrative.")),
                                Inline::FootnoteRef { index: 0 },
                            ],
                            align: Align::Left,
                            indent: 0.0,
                        },
                    },
                    Command::EditTableCell {
                        target: table_id,
                        row: 1,
                        column: 1,
                        blocks: vec![Block::paragraph("4ms")],
                    },
                ],
            ),
        )
        .expect("edit ODT paragraph and table cell");

    let saved_adf = editor.save("spec.odt").expect("save edited ODT ADF");
    let edited = AdfDoc::open(&saved_adf)
        .expect("open edited ODT ADF")
        .to_semantic()
        .expect("semantic view of edited ODT");

    let preview = writer::preview_export(Some(&edited), None, false, "odt", None);
    assert!(
        preview.deliverable,
        "ODT export must be deliverable: {preview:?}"
    );

    let written = writer::odt(&edited).expect("re-export ODT");
    let reopened = Document::open(&written).expect("reopen edited ODT");
    assert_eq!(reopened.format(), Format::Odt);

    let sem = reopened.semantic_view();
    assert_eq!(sem.title.as_deref(), Some("ODT Round-Trip Specification"));
    assert_eq!(sem.assets.len(), 1);
    assert_eq!(sem.footnotes.len(), 1);

    let text = reopened.extract_text();
    assert!(text.contains("Approved architecture narrative."), "{text}");
    assert!(text.contains("4ms"), "{text}");
    assert!(text.contains("Measured on local hardware."), "{text}");
    assert!(!text.contains("Draft narrative."), "{text}");

    let blocks = &sem.sections[0].blocks;
    assert!(
        blocks.iter().any(
            |b| matches!(b, Block::Table(t) if t.caption.as_deref() == Some("Quarterly Metrics"))
        ),
        "ODT table caption must survive read -> edit -> write -> reopen: {blocks:?}"
    );
    assert!(
        blocks.iter().any(|b| matches!(
            b,
            Block::Figure { image, caption: Some(c) }
                if c == "Figure 1: ODF pipeline"
                    && image.alt.as_deref() == Some("Pipeline diagram")
        )),
        "ODT figure caption and alt text must survive read -> edit -> write -> reopen: {blocks:?}"
    );
}

#[test]
fn xlsx_and_ods_read_edit_recalc_write_reopen_preserve_formulas_and_values() {
    let mut sheet = Sheet::new("Model");
    sheet.set(Cell::new(0, 0, Value::Text("Revenue".into())));
    sheet.set(Cell::new(0, 1, Value::Number(1000.0)));
    sheet.set(Cell::new(1, 0, Value::Text("Cost".into())));
    sheet.set(Cell::new(1, 1, Value::Number(400.0)));
    sheet.set(Cell::new(2, 0, Value::Text("Profit".into())));
    sheet.set(Cell::computed(2, 1, "B1-B2", Value::Number(600.0)));
    let mut initial_wb = Workbook {
        styles: Default::default(),
        sheets: vec![sheet],
        defined_names: vec![],
        import_notes: vec![],
        date_1904: false,
    };
    let report = calc::recalculate(&mut initial_wb);
    assert!(report.disagreements.is_empty());

    let cases: [(&str, Format, Vec<u8>); 2] = [
        (
            "xlsx",
            Format::Xlsx,
            writer::xlsx(&initial_wb).expect("initial XLSX"),
        ),
        (
            "ods",
            Format::Ods,
            writer::ods(&initial_wb).expect("initial ODS"),
        ),
    ];

    for (fmt_name, format, bytes) in cases {
        let filename = format!("model.{fmt_name}");
        let mut editor = Editor::open(&bytes, Some(&filename))
            .unwrap_or_else(|e| panic!("open {filename} in Editor: {e}"));
        let receipt = editor
            .execute(
                agent(),
                authority(),
                tx(
                    editor.revision(),
                    102,
                    vec![
                        Command::SetCell {
                            sheet: 0,
                            cell: Cell::new(0, 1, Value::Number(1500.0)),
                        },
                        Command::Recalculate,
                    ],
                ),
            )
            .unwrap_or_else(|e| panic!("edit {filename} cell B1: {e:?}"));
        assert!(
            receipt.recalc.is_some(),
            "{fmt_name} recalc receipt must be populated"
        );

        let saved_adf = editor.save(&filename).expect("save edited workbook ADF");
        let edited_wb = AdfDoc::open(&saved_adf)
            .expect("open edited workbook ADF")
            .workbook()
            .expect("extract edited workbook");

        let preview = writer::preview_export(None, Some(&edited_wb), false, fmt_name, None);
        assert!(
            preview.deliverable,
            "{fmt_name} export must be deliverable: {preview:?}"
        );

        let written = match format {
            Format::Xlsx => writer::xlsx(&edited_wb).expect("re-export XLSX"),
            Format::Ods => writer::ods(&edited_wb).expect("re-export ODS"),
            _ => unreachable!(),
        };
        let (reopened_wb, _) = formats::parse_workbook(&written, format)
            .unwrap_or_else(|e| panic!("reopen edited {fmt_name}: {e}"));

        let model = &reopened_wb.sheets[0];
        assert_eq!(model.name, "Model");
        assert_eq!(
            model.cell(0, 1).map(|c| &c.value),
            Some(&Value::Number(1500.0))
        );
        let profit = model.cell(2, 1).expect("profit cell B3");
        assert_eq!(profit.value, Value::Number(1100.0));
        assert!(
            profit
                .formula
                .as_deref()
                .is_some_and(|f| f.contains("B1") && f.contains("B2")),
            "{fmt_name} must preserve formula on B3: {profit:?}"
        );
    }
}

#[test]
fn pptx_and_odp_read_edit_write_reopen_preserve_slides_notes_and_captions() {
    let slide_size = PageSize {
        width: 720.0,
        height: 405.0,
        margin_left: 36.0,
        margin_right: 36.0,
        margin_top: 28.0,
        margin_bottom: 28.0,
    };
    let deck = SemanticDoc {
        title: Some("Launch Strategy".into()),
        sections: vec![
            Section {
                kind: SectionKind::Slide,
                title: Some("Original Slide Title".into()),
                page_size: Some(slide_size),
                blocks: vec![Block::paragraph("Deterministic document runtime.")],
                notes: vec![Block::paragraph("Original speaker note.")],
            },
            Section {
                kind: SectionKind::Slide,
                title: Some("Architecture Visual".into()),
                page_size: Some(slide_size),
                blocks: vec![
                    Block::Table(Table {
                        caption: Some("Release Milestones".into()),
                        header_rows: 1,
                        column_widths: Vec::new(),
                        rows: vec![
                            Row {
                                cells: vec![TableCell::text("Stage"), TableCell::text("Status")],
                            },
                            Row {
                                cells: vec![TableCell::text("Stage 4d"), TableCell::text("Green")],
                            },
                        ],
                    }),
                    Block::Figure {
                        image: ImageRef {
                            asset_id: "diagram".into(),
                            alt: Some("System diagram".into()),
                            width: Some(240.0),
                            height: Some(140.0),
                        },
                        caption: Some("Figure 1: Shared Rust core".into()),
                    },
                ],
                notes: vec![Block::paragraph("Second slide note.")],
            },
        ],
        assets: vec![Asset {
            id: "diagram".into(),
            media_type: "image/png".into(),
            bytes: sample_png(),
            width: 2,
            height: 2,
        }],
        ..SemanticDoc::default()
    };

    for (fmt_name, format) in [("pptx", Format::Pptx), ("odp", Format::Odp)] {
        let initial = match format {
            Format::Pptx => writer::pptx(&deck).expect("initial PPTX"),
            Format::Odp => writer::odp(&deck).expect("initial ODP"),
            _ => unreachable!(),
        };
        let filename = format!("deck.{fmt_name}");
        let mut editor = Editor::open(&initial, Some(&filename))
            .unwrap_or_else(|e| panic!("open {filename} in Editor: {e}"));
        let slides = editor.slides();
        assert_eq!(slides.len(), 2, "{fmt_name} slide count");
        let first_slide = slides[0].id;

        editor
            .execute(
                agent(),
                authority(),
                tx(
                    editor.revision(),
                    103,
                    vec![
                        Command::SetSlideTitle {
                            id: first_slide,
                            title: Some("Updated Slide Title".into()),
                        },
                        Command::SetSlideNotes {
                            id: first_slide,
                            notes: "Updated speaker note for Q4.".into(),
                        },
                    ],
                ),
            )
            .unwrap_or_else(|e| panic!("edit {filename} slide 1: {e:?}"));

        let saved_adf = editor.save(&filename).expect("save edited deck ADF");
        let edited = AdfDoc::open(&saved_adf)
            .expect("open edited deck ADF")
            .to_semantic()
            .expect("semantic view of edited deck");

        let preview = writer::preview_export(Some(&edited), None, false, fmt_name, None);
        assert!(
            preview.deliverable,
            "{fmt_name} export must be deliverable: {preview:?}"
        );

        let written = match format {
            Format::Pptx => writer::pptx(&edited).expect("re-export PPTX"),
            Format::Odp => writer::odp(&edited).expect("re-export ODP"),
            _ => unreachable!(),
        };
        let reopened =
            Document::open(&written).unwrap_or_else(|e| panic!("reopen edited {fmt_name}: {e}"));
        assert_eq!(reopened.format(), format);

        let sem = reopened.semantic_view();
        assert_eq!(sem.sections.len(), 2);
        assert_eq!(
            sem.sections[0].title.as_deref(),
            Some("Updated Slide Title")
        );
        let text = reopened.extract_text();
        assert!(text.contains("Updated speaker note for Q4."), "{text}");
        assert!(text.contains("Stage 4d"), "{text}");

        let slide2 = &sem.sections[1].blocks;
        assert!(
            slide2.iter().any(|b| matches!(
                b,
                Block::Table(t) if t.caption.as_deref() == Some("Release Milestones")
            )),
            "{fmt_name} table caption must survive read -> edit -> write -> reopen: {slide2:?}"
        );
        assert!(
            slide2.iter().any(|b| matches!(
                b,
                Block::Figure { image, caption: Some(c) }
                    if c == "Figure 1: Shared Rust core"
                        && image.alt.as_deref() == Some("System diagram")
            )),
            "{fmt_name} figure caption must survive read -> edit -> write -> reopen: {slide2:?}"
        );
    }
}

#[test]
fn html_markdown_csv_text_pdf_and_adf_read_edit_write_reopen_round_trip() {
    // 1. HTML -> edit -> HTML/Markdown/Text/PDF/ADF -> reopen
    let html_in = br#"<!doctype html><html><head><title>Web Brief</title></head><body>
      <h1>Overview</h1>
      <p>Original web sentence.</p>
      <table><caption>Summary Grid</caption><tr><th>Key</th><th>Val</th></tr><tr><td>A</td><td>1</td></tr></table>
    </body></html>"#;
    let mut editor = Editor::open(html_in, Some("brief.html")).expect("open HTML");
    let para_id = block_id(&editor, 1);
    let table_id = block_id(&editor, 2);
    editor
        .execute(
            agent(),
            authority(),
            tx(
                editor.revision(),
                104,
                vec![
                    Command::ReplaceBlock {
                        target: para_id,
                        block: Block::paragraph("Updated web sentence."),
                    },
                    Command::EditTableCell {
                        target: table_id,
                        row: 1,
                        column: 1,
                        blocks: vec![Block::paragraph("42")],
                    },
                ],
            ),
        )
        .expect("edit HTML");

    let adf_bytes = editor.save("brief.html").expect("save ADF");
    let edited = AdfDoc::open(&adf_bytes)
        .expect("open ADF")
        .to_semantic()
        .expect("ADF semantic");

    // Reopen HTML
    let html_out =
        writer::export_with_options(Some(&edited), None, "html", ExportOptions::default())
            .expect("write HTML")
            .bytes;
    let reopened_html = Document::open_with_hint(&html_out, Some("out.html")).expect("reopen HTML");
    assert_eq!(reopened_html.format(), Format::Html);
    assert!(
        reopened_html
            .extract_text()
            .contains("Updated web sentence.")
    );
    assert!(
        reopened_html.semantic_view().sections[0]
            .blocks
            .iter()
            .any(|b| {
                matches!(b, Block::Table(t) if t.caption.as_deref() == Some("Summary Grid"))
            })
    );

    // Reopen Markdown
    let md_out =
        writer::export_with_options(Some(&edited), None, "markdown", ExportOptions::default())
            .expect("write Markdown")
            .bytes;
    let reopened_md = Document::open_with_hint(&md_out, Some("out.md")).expect("reopen Markdown");
    assert_eq!(reopened_md.format(), Format::Markdown);
    assert!(reopened_md.extract_text().contains("Updated web sentence."));
    assert!(reopened_md.extract_text().contains("42"));

    // Reopen plain Text
    let txt_out =
        writer::export_with_options(Some(&edited), None, "text", ExportOptions::default())
            .expect("write Text")
            .bytes;
    let reopened_txt = Document::open_with_hint(&txt_out, Some("out.txt")).expect("reopen Text");
    assert_eq!(reopened_txt.format(), Format::Text);
    assert!(
        reopened_txt
            .extract_text()
            .contains("Updated web sentence.")
    );

    // Reopen PDF
    let pdf_out = writer::pdf(&edited).expect("write PDF");
    let reopened_pdf = Document::open(&pdf_out).expect("reopen PDF");
    assert_eq!(reopened_pdf.format(), Format::Pdf);
    assert!(
        reopened_pdf
            .extract_text()
            .contains("Updated web sentence.")
    );
    assert!(reopened_pdf.extract_text().contains("Summary Grid"));

    // Reopen native ADF
    let reopened_adf = Document::open(&adf_bytes).expect("reopen ADF");
    assert_eq!(reopened_adf.format(), Format::Adf);
    assert!(
        reopened_adf
            .extract_text()
            .contains("Updated web sentence.")
    );
    assert!(
        reopened_adf.semantic_view().sections[0]
            .blocks
            .iter()
            .any(|b| {
                matches!(b, Block::Table(t) if t.caption.as_deref() == Some("Summary Grid"))
            })
    );

    // 2. CSV export & reopen after workbook edit
    let mut sheet = Sheet::new("Data");
    sheet.set(Cell::new(0, 0, Value::Text("Item".into())));
    sheet.set(Cell::new(0, 1, Value::Text("Qty".into())));
    sheet.set(Cell::new(1, 0, Value::Text("Widgets".into())));
    sheet.set(Cell::new(1, 1, Value::Number(5.0)));
    let wb = Workbook {
        styles: Default::default(),
        sheets: vec![sheet],
        defined_names: vec![],
        import_notes: vec![],
        date_1904: false,
    };
    let xlsx_seed = writer::xlsx(&wb).expect("seed XLSX");
    let mut wb_editor = Editor::open(&xlsx_seed, Some("data.xlsx")).expect("open workbook");
    wb_editor
        .execute(
            agent(),
            authority(),
            tx(
                wb_editor.revision(),
                105,
                vec![Command::SetCell {
                    sheet: 0,
                    cell: Cell::new(1, 1, Value::Number(99.0)),
                }],
            ),
        )
        .expect("edit cell");
    let edited_wb = AdfDoc::open(&wb_editor.save("data.xlsx").unwrap())
        .unwrap()
        .workbook()
        .unwrap();
    let csv_out = writer::csv(&edited_wb, 0).expect("write CSV");
    let reopened_csv =
        Document::open_with_hint(csv_out.as_bytes(), Some("out.csv")).expect("reopen CSV");
    assert_eq!(reopened_csv.format(), Format::Csv);
    let csv_text = reopened_csv.extract_text();
    assert!(csv_text.contains("Widgets"), "{csv_text}");
    assert!(csv_text.contains("99"), "{csv_text}");
}
