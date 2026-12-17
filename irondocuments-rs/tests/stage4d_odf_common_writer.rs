// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stage 4d Integration Suite:
//!   - Pure-Rust OpenDocument 1.3 Text (`.odt`) round-trip with rich formatting,
//!     tables/spans, lists, links, embedded PNG images, footnotes, and metadata
//!   - Pure-Rust OpenDocument 1.3 Presentation (`.odp`) round-trip with slides,
//!     titles, positioned frames, embedded PNG images, and speaker notes
//!   - Common writer interface (`writer::export_with_options`) progress,
//!     cooperative `CancelToken`, and structured loss preview across all formats
//!   - CLI and MCP `convert --to odt|odp` parity and binary stdout guard

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::process::{Command as ProcCommand, Stdio};

use irondocuments::command::CancelToken;
use irondocuments::container::zip::ZipArchive;
use irondocuments::detect::Format;
use irondocuments::doc::{
    Align, Asset, Block, Cell as TableCell, Footnote, Frame, ImageRef, Inline, List, ListItem,
    PageSize, Row, Run, Section, SectionKind, SemanticDoc, Table, TextStyle,
};
use irondocuments::document::Document;
use irondocuments::templates;
use irondocuments::writer::{self, ExportOptions, ExportProgress, ExportSeverity};
use serde_json::{Value, json};

fn make_sample_png() -> Vec<u8> {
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
        let mut crc_buf = Vec::with_capacity(4 + payload.len());
        crc_buf.extend_from_slice(kind);
        crc_buf.extend_from_slice(payload);
        out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
    }
    let mut png = Vec::new();
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&2u32.to_be_bytes());
    ihdr.extend_from_slice(&2u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
    chunk(b"IHDR", &ihdr, &mut png);
    let raw = [0u8, 37, 99, 235, 22, 163, 74, 0, 234, 88, 12, 15, 23, 42];
    let idat = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
    chunk(b"IDAT", &idat, &mut png);
    chunk(b"IEND", &[], &mut png);
    png
}

#[test]
fn odt_round_trips_rich_prose_tables_links_lists_images_and_footnotes() {
    let png = make_sample_png();
    let doc = SemanticDoc {
        title: Some("OpenDocument 1.3 Fidelity Brief".into()),
        author: Some("Nervosys Engineering".into()),
        subject: Some("Stage 4d ODT Writer".into()),
        creator: Some("IronDocuments".into()),
        created: Some("2026-12-10T10:00:00Z".into()),
        modified: Some("2026-12-10T12:00:00Z".into()),
        sections: vec![Section {
            kind: SectionKind::Flow,
            title: None,
            page_size: Some(PageSize::default()),
            blocks: vec![
                Block::heading(1, "OpenDocument Executive Brief"),
                Block::Paragraph {
                    content: vec![
                        Inline::Run(Run {
                            text: "Key finding: ".into(),
                            style: TextStyle {
                                bold: true,
                                ..TextStyle::default()
                            },
                        }),
                        Inline::Link {
                            href: "https://nervosys.com/odf".into(),
                            runs: vec![Run::plain("OpenDocument Portal")],
                        },
                        Inline::FootnoteRef { index: 0 },
                    ],
                    align: Align::Left,
                    indent: 0.0,
                },
                Block::List(List {
                    ordered: true,
                    start: 1,
                    items: vec![
                        ListItem {
                            blocks: vec![Block::paragraph("Deterministic local packaging")],
                            checked: None,
                        },
                        ListItem {
                            blocks: vec![Block::paragraph("Zero cloud dependency")],
                            checked: None,
                        },
                    ],
                }),
                Block::Table(Table {
                    caption: Some("Quarterly Metrics".into()),
                    header_rows: 1,
                    column_widths: Vec::new(),
                    rows: vec![
                        Row {
                            cells: vec![
                                TableCell {
                                    blocks: vec![Block::paragraph("Region")],
                                    col_span: 1,
                                    row_span: 1,
                                },
                                TableCell {
                                    blocks: vec![Block::paragraph("ARR")],
                                    col_span: 1,
                                    row_span: 1,
                                },
                            ],
                        },
                        Row {
                            cells: vec![
                                TableCell {
                                    blocks: vec![Block::paragraph("North America")],
                                    col_span: 1,
                                    row_span: 1,
                                },
                                TableCell {
                                    blocks: vec![Block::paragraph("$6.8M")],
                                    col_span: 1,
                                    row_span: 1,
                                },
                            ],
                        },
                    ],
                }),
                Block::Quote {
                    blocks: vec![Block::paragraph("Formats are adapters, never truth.")],
                },
                Block::Figure {
                    image: ImageRef {
                        asset_id: "fig1".into(),
                        alt: Some("Architecture chart".into()),
                        width: Some(180.0),
                        height: Some(120.0),
                    },
                    caption: Some("Figure 1: ODF pipeline".into()),
                },
                Block::PageBreak,
                Block::heading(2, "Appendix"),
                Block::Code {
                    language: Some("rust".into()),
                    text: "let bytes = writer::odt(&doc)?;".into(),
                },
            ],
            notes: Vec::new(),
        }],
        footnotes: vec![Footnote {
            label: Some("1".into()),
            blocks: vec![Block::paragraph("Verified against ODF 1.3 Part 2.")],
        }],
        assets: vec![Asset {
            id: "fig1".into(),
            media_type: "image/png".into(),
            bytes: png,
            width: 2,
            height: 2,
        }],
    };

    let bytes = writer::odt(&doc).expect("write ODT");
    // OpenDocument 1.3 Part 2 §3.3 requires uncompressed `mimetype` first.
    let archive = ZipArchive::open(&bytes).expect("valid ZIP");
    assert_eq!(
        archive.read("mimetype").unwrap(),
        b"application/vnd.oasis.opendocument.text"
    );
    let manifest = String::from_utf8(archive.read("META-INF/manifest.xml").unwrap()).unwrap();
    assert!(manifest.contains("Pictures/img1.png"));

    let reopened = Document::open(&bytes).expect("reopen generated ODT");
    assert_eq!(reopened.format(), Format::Odt);
    let sem = reopened.semantic_view();
    assert_eq!(
        sem.title.as_deref(),
        Some("OpenDocument 1.3 Fidelity Brief")
    );
    assert_eq!(sem.author.as_deref(), Some("Nervosys Engineering"));
    assert_eq!(sem.assets.len(), 1, "embedded PNG asset must round-trip");
    assert_eq!(sem.footnotes.len(), 1, "footnote must round-trip");

    let text = reopened.extract_text();
    for needle in [
        "OpenDocument Executive Brief",
        "OpenDocument Portal",
        "Deterministic local packaging",
        "Quarterly Metrics",
        "North America",
        "$6.8M",
        "Formats are adapters, never truth.",
        "Figure 1: ODF pipeline",
        "Verified against ODF 1.3 Part 2.",
        "let bytes = writer::odt(&doc)?;",
    ] {
        assert!(
            text.contains(needle),
            "reopened ODT missing '{needle}':\n{text}"
        );
    }

    // Structural caption round-trip: both table and figure captions must reattach.
    let blocks = &sem.sections[0].blocks;
    assert!(
        blocks.iter().any(
            |b| matches!(b, Block::Table(t) if t.caption.as_deref() == Some("Quarterly Metrics"))
        ),
        "reopened ODT table must preserve caption structurally: {blocks:?}"
    );
    assert!(
        blocks.iter().any(|b| matches!(
            b,
            Block::Figure { image, caption: Some(c) }
                if c == "Figure 1: ODF pipeline"
                    && image.alt.as_deref() == Some("Architecture chart")
        )),
        "reopened ODT figure must preserve caption and alt text structurally: {blocks:?}"
    );
}

#[test]
fn odp_round_trips_slides_titles_positioned_frames_images_and_notes() {
    let png = make_sample_png();
    let slide_size = PageSize {
        width: 720.0,
        height: 405.0,
        margin_left: 36.0,
        margin_right: 36.0,
        margin_top: 28.0,
        margin_bottom: 28.0,
    };
    let deck = SemanticDoc {
        title: Some("Stage 4d Strategy Deck".into()),
        author: Some("Leadership".into()),
        sections: vec![
            Section {
                kind: SectionKind::Slide,
                title: Some("Q4 Platform Overview".into()),
                page_size: Some(slide_size),
                blocks: vec![
                    Block::paragraph(
                        "Deterministic document runtime across desktop, web, and mobile.",
                    ),
                    Block::Frame(Frame {
                        x: 60.0,
                        y: 180.0,
                        width: 280.0,
                        height: 110.0,
                        z: 2,
                        blocks: vec![Block::paragraph("Positioned callout box text.")],
                    }),
                ],
                notes: vec![Block::paragraph(
                    "Speaker note: emphasize local-first offline safety.",
                )],
            },
            Section {
                kind: SectionKind::Slide,
                title: Some("Architecture Visual".into()),
                page_size: Some(slide_size),
                blocks: vec![
                    Block::Table(Table {
                        caption: Some("Slide Metrics".into()),
                        header_rows: 1,
                        column_widths: Vec::new(),
                        rows: vec![
                            Row {
                                cells: vec![TableCell::text("KPI"), TableCell::text("Status")],
                            },
                            Row {
                                cells: vec![TableCell::text("Fidelity"), TableCell::text("Green")],
                            },
                        ],
                    }),
                    Block::Figure {
                        image: ImageRef {
                            asset_id: "slide_pic".into(),
                            alt: Some("Runtime architecture diagram".into()),
                            width: Some(300.0),
                            height: Some(180.0),
                        },
                        caption: Some("Shared Rust core".into()),
                    },
                ],
                notes: vec![Block::paragraph("Slide 2 presenter reminder.")],
            },
        ],
        assets: vec![Asset {
            id: "slide_pic".into(),
            media_type: "image/png".into(),
            bytes: png,
            width: 2,
            height: 2,
        }],
        ..SemanticDoc::default()
    };

    let bytes = writer::odp(&deck).expect("write ODP");
    let archive = ZipArchive::open(&bytes).expect("valid ZIP");
    assert_eq!(
        archive.read("mimetype").unwrap(),
        b"application/vnd.oasis.opendocument.presentation"
    );

    let reopened = Document::open(&bytes).expect("reopen generated ODP");
    assert_eq!(reopened.format(), Format::Odp);
    let sem = reopened.semantic_view();
    assert_eq!(sem.sections.len(), 2);
    assert_eq!(
        sem.sections[0].title.as_deref(),
        Some("Q4 Platform Overview")
    );
    assert_eq!(
        sem.sections[1].title.as_deref(),
        Some("Architecture Visual")
    );
    assert_eq!(sem.assets.len(), 1);
    assert!(!sem.sections[0].notes.is_empty());

    let text = reopened.extract_text();
    for needle in [
        "Q4 Platform Overview",
        "Deterministic document runtime",
        "Positioned callout box text.",
        "emphasize local-first offline safety.",
        "Architecture Visual",
        "Slide Metrics",
        "Shared Rust core",
        "Slide 2 presenter reminder.",
    ] {
        assert!(
            text.contains(needle),
            "reopened ODP missing '{needle}':\n{text}"
        );
    }

    let slide2 = &sem.sections[1].blocks;
    assert!(
        slide2
            .iter()
            .any(|b| matches!(b, Block::Table(t) if t.caption.as_deref() == Some("Slide Metrics"))),
        "reopened ODP slide table must preserve caption: {slide2:?}"
    );
    assert!(
        slide2.iter().any(|b| matches!(
            b,
            Block::Figure { image, caption: Some(c) }
                if c == "Shared Rust core"
                    && image.alt.as_deref() == Some("Runtime architecture diagram")
        )),
        "reopened ODP slide figure must preserve caption and alt text: {slide2:?}"
    );
}

#[test]
fn common_writer_interface_supports_progress_cancellation_and_all_exchange_formats() {
    let brief_adf = templates::instantiate("exec_brief", &BTreeMap::new())
        .unwrap()
        .bytes;
    let brief_doc = Document::open(&brief_adf).unwrap();
    let brief_sem = brief_doc.semantic_view();

    let budget_adf = templates::instantiate("budget_model", &BTreeMap::new())
        .unwrap()
        .bytes;
    let budget_doc = Document::open(&budget_adf).unwrap();
    let budget_sem = budget_doc.semantic_view();
    let budget_wb = irondocuments::agent_ops::workbook_of(&budget_adf, &budget_doc).unwrap();

    let deck_adf = templates::instantiate("pitch_deck", &BTreeMap::new())
        .unwrap()
        .bytes;
    let deck_doc = Document::open(&deck_adf).unwrap();
    let deck_sem = deck_doc.semantic_view();

    // 1. Progress callback fires deterministically on prose formats (pdf, odt, odp, html, markdown, text)
    for fmt in ["pdf", "odt", "odp", "html", "markdown", "text"] {
        let mut stages: Vec<&'static str> = Vec::new();
        let mut cb = |p: ExportProgress| stages.push(p.stage);
        let res = writer::export_with_options(
            Some(&brief_sem),
            None,
            fmt,
            ExportOptions {
                on_progress: Some(&mut cb),
                ..ExportOptions::default()
            },
        )
        .unwrap_or_else(|e| panic!("common writer failed for {fmt}: {e}"));
        assert_eq!(stages, vec!["preflight", "encode", "complete"]);
        assert!(res.preview.deliverable);
        assert!(!res.bytes.is_empty());
    }

    // 2. Workbook formats (xlsx, ods, csv, pdf, odt)
    for fmt in ["xlsx", "ods", "csv", "pdf", "odt"] {
        let res = writer::export_with_options(
            Some(&budget_sem),
            Some(&budget_wb),
            fmt,
            ExportOptions {
                sheet_index: Some(0),
                ..ExportOptions::default()
            },
        )
        .unwrap_or_else(|e| panic!("workbook common writer failed for {fmt}: {e}"));
        assert!(!res.bytes.is_empty());
        if fmt == "odt" || fmt == "pdf" {
            assert!(
                res.preview
                    .losses
                    .iter()
                    .any(|l| l.code == "workbook_flattened_to_text"
                        && l.severity == ExportSeverity::Warning)
            );
        }
    }

    // 3. Presentation formats (pptx, odp, pdf)
    for fmt in ["pptx", "odp", "pdf"] {
        let res = writer::export_with_options(Some(&deck_sem), None, fmt, ExportOptions::default())
            .unwrap_or_else(|e| panic!("deck common writer failed for {fmt}: {e}"));
        assert!(!res.bytes.is_empty());
    }

    // 4. Cooperative CancelToken aborts cleanly before writing bytes
    let token = CancelToken::new();
    token.cancel();
    let err = writer::export_with_options(
        Some(&brief_sem),
        None,
        "odt",
        ExportOptions {
            cancel: Some(&token),
            ..ExportOptions::default()
        },
    )
    .expect_err("cancelled export must abort");
    assert!(
        err.to_string().contains("cancelled"),
        "expected cancelled error, got: {err}"
    );
}

#[test]
fn cli_and_mcp_convert_to_odt_and_odp_and_refuse_binary_stdout() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "irondoc-stage4d-odf-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let bin = env!("CARGO_BIN_EXE_irondoc");

    let brief_path = dir.join("brief.adf");
    let deck_path = dir.join("deck.adf");
    fs::write(
        &brief_path,
        templates::instantiate("exec_brief", &BTreeMap::new())
            .unwrap()
            .bytes,
    )
    .unwrap();
    fs::write(
        &deck_path,
        templates::instantiate("pitch_deck", &BTreeMap::new())
            .unwrap()
            .bytes,
    )
    .unwrap();

    // CLI binary stdout guards for odt & odp
    for fmt in ["odt", "odp"] {
        let out = ProcCommand::new(bin)
            .args(["convert", brief_path.to_str().unwrap(), "--to", fmt])
            .output()
            .unwrap();
        assert!(!out.status.success(), "CLI must refuse {fmt} to stdout");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("--output"),
            "expected --output refusal, got: {stderr}"
        );
    }

    // CLI write to explicit files
    let odt_out = dir.join("cli-brief.odt");
    let odp_out = dir.join("cli-deck.odp");
    assert!(
        ProcCommand::new(bin)
            .args([
                "convert",
                brief_path.to_str().unwrap(),
                "--to",
                "odt",
                "--output",
                odt_out.to_str().unwrap(),
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        ProcCommand::new(bin)
            .args([
                "convert",
                deck_path.to_str().unwrap(),
                "--to",
                "odp",
                "--output",
                odp_out.to_str().unwrap(),
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(
        Document::open(&fs::read(&odt_out).unwrap())
            .unwrap()
            .format(),
        Format::Odt
    );
    assert_eq!(
        Document::open(&fs::read(&odp_out).unwrap())
            .unwrap()
            .format(),
        Format::Odp
    );

    // MCP convert to odt & odp
    let mut child = ProcCommand::new(bin)
        .arg("mcp")
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "convert", "arguments": { "path": "brief.adf", "to": "odt", "output": "mcp-brief.odt" } }
            })
        )
        .unwrap();
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": "convert", "arguments": { "path": "deck.adf", "to": "odp", "output": "mcp-deck.odp" } }
            })
        )
        .unwrap();
    }
    let mcp_out = child.wait_with_output().unwrap();
    assert!(mcp_out.status.success());
    let responses: Vec<Value> = String::from_utf8_lossy(&mcp_out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(responses.len(), 2);
    for resp in &responses {
        assert!(resp["result"].get("isError").is_none(), "MCP error: {resp}");
    }
    assert_eq!(
        Document::open(&fs::read(dir.join("mcp-brief.odt")).unwrap())
            .unwrap()
            .format(),
        Format::Odt
    );
    assert_eq!(
        Document::open(&fs::read(dir.join("mcp-deck.odp")).unwrap())
            .unwrap()
            .format(),
        Format::Odp
    );

    let _ = fs::remove_dir_all(&dir);
}
