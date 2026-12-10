// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stage 4d PDF 1.7 writer integration tests:
//!   - Shared display list -> PDF 1.7 -> reopen via `Document::open`
//!   - Searchable text, vector tables, clickable URI links, and embedded RGBA PNG image XObject
//!   - All 7 built-in templates exporting cleanly to PDF
//!   - Structured `preview_export("pdf")` loss reporting (untagged/PDF-UA disclosure)
//!   - CLI and MCP binary PDF export parity + stdout safety guard

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use irondocuments::detect::Format;
use irondocuments::doc::{
    Asset, Block, Cell as TableCell, ImageRef, Inline, Row, Run, Section, SectionKind, SemanticDoc,
    Table, TextStyle,
};
use irondocuments::document::Document;
use irondocuments::templates;
use irondocuments::writer::{self, ExportSeverity};
use serde_json::json;

fn scratch_dir(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "irondoc-pdfw-{label}-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Build a valid 2x2 RGBA PNG in pure Rust so tests need no external fixture files.
fn make_2x2_rgba_png() -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in bytes {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if (crc & 1) != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&2u32.to_be_bytes()); // width
    ihdr.extend_from_slice(&2u32.to_be_bytes()); // height
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    push_chunk(&mut png, b"IHDR", &ihdr);

    // 2 scanlines, filter=0 (None), 2 RGBA pixels each
    let raw = vec![
        0, 37, 99, 235, 255, 6, 118, 71, 200, // row 0
        0, 180, 35, 24, 255, 26, 31, 40, 255, // row 1
    ];
    let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
    push_chunk(&mut png, b"IDAT", &compressed);
    push_chunk(&mut png, b"IEND", &[]);
    png
}

#[test]
fn pdf_writer_round_trips_searchable_text_tables_links_and_embedded_png_image() {
    let png_bytes = make_2x2_rgba_png();
    let doc = SemanticDoc {
        title: Some("IronDocuments Quarterly Review".into()),
        author: Some("Ada Lovelace".into()),
        subject: Some("PDF Writer Verification".into()),
        creator: Some("IronDocuments Test".into()),
        created: None,
        modified: None,
        sections: vec![Section {
            kind: SectionKind::Flow,
            title: None,
            page_size: None,
            blocks: vec![
                Block::heading(1, "Quarterly Executive Summary"),
                Block::Paragraph {
                    content: vec![
                        Inline::Run(Run {
                            text: "Revenue grew 28 percent — visit ".into(),
                            style: TextStyle::default(),
                        }),
                        Inline::Link {
                            href: "https://nervosys.com/irondocuments".into(),
                            runs: vec![Run {
                                text: "Nervosys Portal".into(),
                                style: TextStyle {
                                    underline: true,
                                    ..TextStyle::default()
                                },
                            }],
                        },
                        Inline::Run(Run {
                            text: " for full provenance.".into(),
                            style: TextStyle::default(),
                        }),
                    ],
                    align: Default::default(),
                    indent: 0.0,
                },
                Block::Table(Table {
                    caption: Some("Regional Breakdown".into()),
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
                                    blocks: vec![Block::paragraph("Revenue")],
                                    col_span: 1,
                                    row_span: 1,
                                },
                            ],
                        },
                        Row {
                            cells: vec![
                                TableCell {
                                    blocks: vec![Block::paragraph("EMEA")],
                                    col_span: 1,
                                    row_span: 1,
                                },
                                TableCell {
                                    blocks: vec![Block::paragraph("$4.2M")],
                                    col_span: 1,
                                    row_span: 1,
                                },
                            ],
                        },
                    ],
                }),
                Block::Figure {
                    image: ImageRef {
                        asset_id: "chart_01".into(),
                        alt: Some("Revenue chart".into()),
                        width: Some(120.0),
                        height: Some(80.0),
                    },
                    caption: Some("Figure 1: Quarterly chart".into()),
                },
                Block::PageBreak,
                Block::heading(2, "Appendix Page Two"),
                Block::paragraph("Second page searchable text verification."),
            ],
            notes: Vec::new(),
        }],
        footnotes: Vec::new(),
        assets: vec![Asset {
            id: "chart_01".into(),
            media_type: "image/png".into(),
            bytes: png_bytes,
            width: 2,
            height: 2,
        }],
    };

    // Pre-flight preview_export reports untagged accessibility honestly
    let preview = writer::preview_export(Some(&doc), None, false, "pdf", None);
    assert!(preview.deliverable);
    assert!(
        preview.losses.iter().any(|l| {
            l.code == "pdf_untagged_accessibility" && l.severity == ExportSeverity::Info
        }),
        "Expected pdf_untagged_accessibility info loss, got {:?}",
        preview.losses
    );

    let pdf_bytes = writer::pdf(&doc).expect("write PDF 1.7");
    assert!(pdf_bytes.starts_with(b"%PDF-1.7\n"));
    let ascii = String::from_utf8_lossy(&pdf_bytes);
    assert!(
        ascii.contains("/Subtype /Image"),
        "must embed image XObject"
    );
    assert!(
        ascii.contains("/SMask "),
        "RGBA PNG must include alpha SMask"
    );
    assert!(
        ascii.contains("/Subtype /Link") && ascii.contains("https://nervosys.com/irondocuments"),
        "must embed clickable URI link annotation"
    );
    assert!(ascii.contains("%%EOF"));

    // Round-trip directly back through IronDocuments' own PDF parser!
    let reopened = Document::open(&pdf_bytes).expect("reopen generated PDF");
    assert_eq!(reopened.format(), Format::Pdf);
    assert_eq!(reopened.page_count(), 2);

    let extracted = reopened.extract_text();
    for needle in [
        "Quarterly Executive Summary",
        "Nervosys Portal",
        "EMEA",
        "$4.2M",
        "Appendix Page Two",
        "Second page searchable text verification.",
    ] {
        assert!(
            extracted.contains(needle),
            "reopened PDF missing '{needle}' in extracted text:\n{extracted}"
        );
    }

    let annots = &reopened.geometric().annotations;
    assert!(
        annots
            .iter()
            .any(|a| a.uri.as_deref() == Some("https://nervosys.com/irondocuments")),
        "reopened PDF did not preserve URI link annotation: {annots:?}"
    );
}

#[test]
fn all_seven_builtin_templates_export_to_valid_searchable_pdf() {
    for spec in templates::list_templates() {
        let created = templates::instantiate(&spec.id, &BTreeMap::new()).unwrap();
        let doc = Document::open(&created.bytes).unwrap();
        let pdf_bytes = writer::pdf(&doc.semantic_view())
            .unwrap_or_else(|e| panic!("PDF export failed for template {}: {e}", spec.id));
        assert!(pdf_bytes.starts_with(b"%PDF-1.7\n"));
        let reopened = Document::open(&pdf_bytes)
            .unwrap_or_else(|e| panic!("reopen PDF failed for template {}: {e}", spec.id));
        assert_eq!(reopened.format(), Format::Pdf);
        assert!(
            reopened.page_count() >= 1,
            "template {} PDF must have >= 1 page",
            spec.id
        );
        assert!(
            !reopened.extract_text().trim().is_empty(),
            "template {} PDF must contain searchable text",
            spec.id
        );
    }
}

#[test]
fn cli_and_mcp_convert_to_pdf_and_refuse_binary_stdout() {
    let dir = scratch_dir("cli-mcp");
    let src = dir.join("brief.adf");
    let created = templates::instantiate("exec_brief", &BTreeMap::new()).unwrap();
    fs::write(&src, &created.bytes).unwrap();

    let bin = env!("CARGO_BIN_EXE_irondoc");

    // 1. CLI refuses binary PDF to stdout without --output
    let no_out = Command::new(bin)
        .args(["convert", src.to_str().unwrap(), "--to", "pdf"])
        .output()
        .unwrap();
    assert!(
        !no_out.status.success(),
        "CLI must refuse writing binary PDF to stdout"
    );

    // 2. CLI writes valid PDF to --output
    let cli_pdf = dir.join("cli-out.pdf");
    let ok = Command::new(bin)
        .args([
            "convert",
            src.to_str().unwrap(),
            "--to",
            "pdf",
            "--output",
            cli_pdf.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "CLI convert --to pdf failed: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let cli_doc = Document::open(&fs::read(&cli_pdf).unwrap()).unwrap();
    assert_eq!(cli_doc.format(), Format::Pdf);
    assert!(cli_doc.extract_text().contains("Executive"));

    // 3. MCP `convert` writes identical valid PDF to confined output
    let mcp_pdf = dir.join("mcp-out.pdf");
    let mut child = Command::new(bin)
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
                "params": {
                    "name": "convert",
                    "arguments": {
                        "path": "brief.adf",
                        "to": "pdf",
                        "output": "mcp-out.pdf"
                    }
                }
            })
        )
        .unwrap();
    }
    let mcp_out = child.wait_with_output().unwrap();
    assert!(mcp_out.status.success());
    let resp: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&mcp_out.stdout).trim()).unwrap();
    assert!(resp["result"].get("isError").is_none(), "{resp}");
    let mcp_doc = Document::open(&fs::read(&mcp_pdf).unwrap()).unwrap();
    assert_eq!(mcp_doc.format(), Format::Pdf);
    assert_eq!(mcp_doc.extract_text(), cli_doc.extract_text());

    let _ = fs::remove_dir_all(&dir);
}
