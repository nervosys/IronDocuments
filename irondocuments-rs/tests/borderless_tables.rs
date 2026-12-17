// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for borderless and semi-bordered PDF table reconstruction
//! across raw PDF byte streams, the `Document` facade, CLI (`irondoc table`),
//! and real repository PDFs (`sample.pdf`, `shannon1948.pdf`).

use std::path::Path;

use irondocuments::document::Document;
use irondocuments::tables;

/// Assemble a valid single-page PDF with Helvetica font and custom content stream.
fn build_pdf_page(content_stream: &str) -> Vec<u8> {
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = Vec::new();
    let objects: Vec<String> = vec![
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".into(),
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".into(),
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n".into(),
        "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".into(),
        format!(
            "5 0 obj\n<< /Length {} >>\nstream\n{}endstream\nendobj\n",
            content_stream.len(),
            content_stream
        ),
    ];
    for obj in &objects {
        offsets.push(pdf.len());
        pdf.extend_from_slice(obj.as_bytes());
    }
    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            objects.len() + 1,
            xref_offset
        )
        .as_bytes(),
    );
    pdf
}

#[test]
fn pdf_borderless_table_with_tj_column_jumps_is_reconstructed() {
    // Emulates LaTeX/ReportLab borderless table using TJ negative kerning jumps
    // (no ruling lines anywhere on the page).
    let stream = concat!(
        "BT /F1 11 Tf 72 720 Td (Quarterly revenue breakdown by segment:) Tj ET\n",
        "BT /F1 10 Tf 72 680 Td [(Segment) -4500 (FY24) -3200 (FY25) -3200 (Delta)] TJ ET\n",
        "BT /F1 10 Tf 72 664 Td [(Cloud) -5600 (120.4) -2800 (158.9) -2800 (+32%)] TJ ET\n",
        "BT /F1 10 Tf 72 648 Td [(Enterprise) -3600 (88.0) -3300 (95.5) -3300 (+8.5%)] TJ ET\n",
        "BT /F1 10 Tf 72 632 Td [(Services) -4400 (41.2) -3300 (44.0) -3300 (+6.8%)] TJ ET\n",
        "BT /F1 11 Tf 72 590 Td (All revenue figures are reported in millions of dollars.) Tj ET\n"
    );
    let pdf = build_pdf_page(stream);
    let doc = Document::open(&pdf).expect("open borderless pdf");
    let found = doc.tables();
    assert_eq!(found.len(), 1, "expected 1 borderless table: {found:?}");
    let t = &found[0];
    assert_eq!((t.rows, t.cols), (4, 4));
    assert_eq!(t.cells[0], vec!["Segment", "FY24", "FY25", "Delta"]);
    assert_eq!(t.cells[1], vec!["Cloud", "120.4", "158.9", "+32%"]);
    assert_eq!(t.cells[3], vec!["Services", "41.2", "44.0", "+6.8%"]);

    let md = tables::to_markdown(&found);
    assert!(md.contains("| Segment | FY24 | FY25 | Delta |"), "{md}");
    assert!(md.contains("| Cloud | 120.4 | 158.9 | +32% |"), "{md}");
}

#[test]
fn pdf_single_header_rule_and_shaded_header_tables_are_reconstructed() {
    // Table 1: single horizontal underline rule below the header row.
    // Table 2: filled header background rectangle only, unruled body below.
    let stream = concat!(
        // Single header-underline table (2 rows x 3 cols — rule lowers min_rows to 2).
        "BT /F1 10 Tf 72 700 Td (Plan) Tj 120 0 Td (Users) Tj 100 0 Td (Price) Tj ET\n",
        "72 694 m 340 694 l S\n",
        "BT /F1 10 Tf 72 678 Td (Starter) Tj 120 0 Td (10) Tj 100 0 Td ($49) Tj ET\n",
        // Shaded header-bar table (3 rows x 3 cols).
        "0.9 0.9 0.9 rg 72 595 270 16 re f 0 0 0 rg\n",
        "BT /F1 10 Tf 72 600 Td (Region) Tj 120 0 Td (Orders) Tj 100 0 Td (Status) Tj ET\n",
        "BT /F1 10 Tf 72 580 Td (West) Tj 120 0 Td (412) Tj 100 0 Td (Active) Tj ET\n",
        "BT /F1 10 Tf 72 564 Td (East) Tj 120 0 Td (389) Tj 100 0 Td (Active) Tj ET\n"
    );
    let pdf = build_pdf_page(stream);
    let doc = Document::open(&pdf).expect("open semi-bordered pdf");
    let found = doc.tables();
    assert_eq!(found.len(), 2, "expected 2 semi-bordered tables: {found:?}");
    assert_eq!((found[0].rows, found[0].cols), (2, 3));
    assert_eq!(found[0].cells[0], vec!["Plan", "Users", "Price"]);
    assert_eq!(found[0].cells[1], vec!["Starter", "10", "$49"]);
    assert_eq!((found[1].rows, found[1].cols), (3, 3));
    assert_eq!(found[1].cells[0], vec!["Region", "Orders", "Status"]);
    assert_eq!(found[1].cells[2], vec!["East", "389", "Active"]);
}

#[test]
fn pdf_non_tabular_layouts_produce_zero_false_positives() {
    // Two-column prose + numbered list + dot-leader TOC + numbered equations.
    let stream = concat!(
        // Two-column wrapped prose at top.
        "BT /F1 10 Tf 54 720 Td (Modern document pipelines extract structured text) Tj ET\n",
        "BT /F1 10 Tf 320 720 Td (while preserving reading order and bounding boxes) Tj ET\n",
        "BT /F1 10 Tf 54 706 Td (across heterogeneous office formats without heavy) Tj ET\n",
        "BT /F1 10 Tf 320 706 Td (so downstream agents can verify every quotation) Tj ET\n",
        "BT /F1 10 Tf 54 692 Td (dependencies or brittle layout assumptions that) Tj ET\n",
        "BT /F1 10 Tf 320 692 Td (against recorded provenance in native archival) Tj ET\n",
        "BT /F1 10 Tf 54 678 Td (break on ordinary multi-column scientific papers.) Tj ET\n",
        "BT /F1 10 Tf 320 678 Td (containers without inventing spurious tables.) Tj ET\n",
        // Numbered list below.
        "BT /F1 10 Tf 72 620 Td (1.) Tj 24 0 Td (First ordered requirement in the spec) Tj ET\n",
        "BT /F1 10 Tf 72 604 Td (2.) Tj 24 0 Td (Second ordered requirement in the spec) Tj ET\n",
        "BT /F1 10 Tf 72 588 Td (3.) Tj 24 0 Td (Third ordered requirement in the spec) Tj ET\n",
        // Numbered equations below.
        "BT /F1 10 Tf 160 520 Td (E = mc^2) Tj 340 0 Td ((1)) Tj ET\n",
        "BT /F1 10 Tf 160 500 Td (F = ma) Tj 340 0 Td ((2)) Tj ET\n",
        "BT /F1 10 Tf 160 480 Td (a^2 + b^2 = c^2) Tj 340 0 Td ((3)) Tj ET\n"
    );
    let pdf = build_pdf_page(stream);
    let doc = Document::open(&pdf).expect("open prose pdf");
    let found = doc.tables();
    assert!(
        found.is_empty(),
        "non-tabular PDF must produce 0 tables, got: {found:?}"
    );
}

#[test]
fn real_sample_pdf_recovers_all_five_tables_without_false_positives() {
    let path = Path::new("../demos/sample.pdf");
    if !path.exists() {
        return;
    }
    let data = std::fs::read(path).unwrap();
    let doc = Document::open(&data).unwrap();
    let found = doc.tables();

    // All 5 real tables in sample.pdf sit on pages 4 and 5; zero false positives
    // on title/affiliation (page 1), algorithm pseudocode (page 3), or prose pages.
    assert_eq!(found.len(), 5, "expected exactly 5 tables: {found:?}");
    assert!(
        found
            .iter()
            .all(|t| t.page_number == 4 || t.page_number == 5),
        "unexpected table page numbers: {:?}",
        found.iter().map(|t| t.page_number).collect::<Vec<_>>()
    );

    // Table 1 (page 4): 3x6 accuracy/ASR table.
    let t1 = &found[0];
    assert_eq!((t1.page_number, t1.rows, t1.cols), (4, 3, 6));
    assert_eq!(
        t1.cells[0],
        vec!["Metric", "d 0.5", "d 0.8", "d 1", "c 5", "c 7"]
    );
    assert_eq!(
        t1.cells[1],
        vec![
            "Clean Accuracy (%)",
            "90.88",
            "90.46",
            "91.62",
            "90.61",
            "91.74"
        ]
    );
    assert_eq!(
        t1.cells[2],
        vec!["ASR (%)", "100", "100", "100", "99.23", "98.13"]
    );

    // Table 2 (page 4): 6x3 blacklist threshold table.
    let t2 = &found[1];
    assert_eq!((t2.page_number, t2.rows, t2.cols), (4, 6, 3));
    assert_eq!(
        t2.cells[0],
        vec!["Threshold", "Positive Tokens", "Negative Tokens"]
    );
    assert_eq!(t2.cells[1], vec!["0.85", "1789", "727"]);
    assert_eq!(t2.cells[5], vec!["0.65", "10148", "3028"]);

    // Tables 3, 4, 5 on page 5.
    assert_eq!(found[2].page_number, 5);
    assert_eq!(found[3].page_number, 5);
    assert_eq!((found[3].rows, found[3].cols), (9, 4));
    assert_eq!(
        (found[4].page_number, found[4].rows, found[4].cols),
        (5, 4, 3)
    );
    assert_eq!(found[4].cells[0], vec!["Rank", "d 0.5", "c 5"]);
}

#[test]
fn real_shannon1948_pdf_recovers_borderless_tables_with_zero_equation_false_positives() {
    let path = Path::new("../website/out/shannon1948.pdf");
    if !path.exists() {
        return;
    }
    let data = std::fs::read(path).unwrap();
    let doc = Document::open(&data).unwrap();
    let found = doc.tables();

    // Across all 54 pages of dense mathematical equations and proofs, every
    // recovered table belongs to pages 6 and 18 (zero math false positives).
    assert_eq!(
        found.len(),
        5,
        "expected 5 real tables in shannon1948.pdf: {found:?}"
    );
    assert!(
        found
            .iter()
            .all(|t| t.page_number == 6 || t.page_number == 18),
        "unexpected pages: {:?}",
        found.iter().map(|t| t.page_number).collect::<Vec<_>>()
    );
    // Borderless 4x4 word-probability table on page 6.
    assert!(found.iter().any(|t| {
        t.page_number == 6 && t.rows == 4 && t.cols == 4 && t.cells[0][0].contains(".10 A")
    }));
    // Borderless 4x2 prefix-code table on page 18.
    assert!(found.iter().any(|t| {
        t.page_number == 18
            && t.rows == 4
            && t.cols == 2
            && t.cells[0] == vec!["A", "0"]
            && t.cells[3] == vec!["D", "111"]
    }));
}
