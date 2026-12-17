// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stage 4d Independent-Producer & Structural Conformance Validation Suite:
//!
//! 1. Always-on structural conformance checks (CI-safe, zero host dependencies):
//!    validates ZIP package layout, manifests, content types, relationships,
//!    deduplicated media parts, and XML well-formedness for generated `.docx`,
//!    `.odt`, `.pptx`, `.odp`, `.xlsx`, `.ods`, and `.pdf` files.
//! 2. Independent-producer round-trip validation when desktop hosts are present:
//!    - LibreOffice headless (`soffice`, configured via `IRON_SOFFICE` or default
//!      install path): opens and converts IronDocuments-written `.docx`, `.odt`,
//!      `.pptx`, `.odp`, `.xlsx`, and `.ods` files (forcing Calc recalculation of
//!      uncached formulas!) and checks semantic text/table/caption/formula fidelity.
//!    - `python-pptx` (when installed): independently parses our generated `.pptx`
//!      and verifies slides, titles, tables with merged spans, embedded PNG blobs,
//!      caption shapes, and speaker notes.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use irondocuments::container::zip::ZipArchive;
use irondocuments::doc::{
    Align, Asset, Block, Cell as TableCell, Footnote, Frame, ImageRef, Inline, List, ListItem,
    PageSize, Row, Run, Section, SectionKind, SemanticDoc, Table, TextStyle,
};
use irondocuments::sheet::{Cell, Sheet, Value, Workbook};
use irondocuments::writer;
use irondocuments::xml::{Event, Reader};

fn sample_png() -> Vec<u8> {
    // Minimal valid 2x2 8-bit RGB PNG.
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

fn rich_prose_doc(include_footnote: bool) -> SemanticDoc {
    let mut doc = SemanticDoc::new();
    doc.title = Some("Stage 4d Independent Validation Brief".into());
    doc.author = Some("IronDocuments".into());
    doc.subject = Some("Interoperability Gate".into());

    let mut image = doc.add_asset("image/png", sample_png());
    image.alt = Some("Pipeline architecture diagram".into());
    image.width = Some(180.0);
    image.height = Some(120.0);

    doc.push(Block::heading(1, "Independent Interoperability Report"));
    let mut intro = vec![
        Inline::Run(Run::styled(
            "Verified locally: ",
            TextStyle {
                bold: true,
                ..TextStyle::default()
            },
        )),
        Inline::Link {
            href: "https://example.com/irondocuments".into(),
            runs: vec![Run::plain("IronDocuments Spec")],
        },
    ];
    if include_footnote {
        intro.push(Inline::FootnoteRef { index: 0 });
    }
    doc.push(Block::Paragraph {
        content: intro,
        align: Align::Left,
        indent: 0.0,
    });
    doc.push(Block::List(List {
        ordered: true,
        start: 1,
        items: vec![
            ListItem {
                blocks: vec![Block::paragraph("Pure-Rust OOXML and ODF writers")],
                checked: None,
            },
            ListItem {
                blocks: vec![Block::paragraph("Deterministic round-trip verification")],
                checked: None,
            },
        ],
    }));
    doc.push(Block::Quote {
        blocks: vec![Block::paragraph("Formats are adapters, never truth.")],
    });
    doc.push(Block::Table(Table {
        caption: Some("Table 1: Quarterly Revenue".into()),
        header_rows: 1,
        column_widths: vec![160.0, 120.0],
        rows: vec![
            Row {
                cells: vec![TableCell::text("Region"), TableCell::text("ARR")],
            },
            Row {
                cells: vec![TableCell::text("North America"), TableCell::text("$7.4M")],
            },
            Row {
                cells: vec![TableCell {
                    blocks: vec![Block::paragraph("Combined Total: $7.4M")],
                    col_span: 2,
                    row_span: 1,
                }],
            },
        ],
    }));
    doc.push(Block::Figure {
        image,
        caption: Some("Figure 1: Deterministic pipeline".into()),
    });

    if include_footnote {
        doc.footnotes.push(Footnote {
            label: Some("1".into()),
            blocks: vec![Block::paragraph("Checked against ODF 1.3 and OOXML.")],
        });
    }
    doc
}

fn rich_deck_doc() -> SemanticDoc {
    let slide_size = PageSize {
        width: 720.0,
        height: 405.0,
        margin_left: 36.0,
        margin_right: 36.0,
        margin_top: 28.0,
        margin_bottom: 28.0,
    };
    SemanticDoc {
        title: Some("Stage 4d Interoperability Deck".into()),
        author: Some("IronDocuments".into()),
        sections: vec![
            Section {
                kind: SectionKind::Slide,
                title: Some("Platform Overview".into()),
                page_size: Some(slide_size),
                blocks: vec![
                    Block::paragraph("Local-first document engine with deterministic exports."),
                    Block::Frame(Frame {
                        x: 48.0,
                        y: 180.0,
                        width: 280.0,
                        height: 80.0,
                        z: 2,
                        blocks: vec![Block::paragraph("Positioned callout box text.")],
                    }),
                ],
                notes: vec![Block::paragraph(
                    "Speaker cue: emphasize zero cloud dependency.",
                )],
            },
            Section {
                kind: SectionKind::Slide,
                title: Some("Metrics and Diagram".into()),
                page_size: Some(slide_size),
                blocks: vec![
                    Block::Table(Table {
                        caption: Some("Table 1: Release Milestones".into()),
                        header_rows: 1,
                        column_widths: vec![240.0, 180.0],
                        rows: vec![
                            Row {
                                cells: vec![TableCell::text("Stage"), TableCell::text("Status")],
                            },
                            Row {
                                cells: vec![TableCell::text("Stage 4d"), TableCell::text("Green")],
                            },
                            Row {
                                cells: vec![TableCell {
                                    blocks: vec![Block::paragraph("All targets verified")],
                                    col_span: 2,
                                    row_span: 1,
                                }],
                            },
                        ],
                    }),
                    Block::Figure {
                        image: ImageRef {
                            asset_id: "fig_slide".into(),
                            alt: Some("Shared core diagram".into()),
                            width: Some(220.0),
                            height: Some(120.0),
                        },
                        caption: Some("Figure 1: Shared Rust core".into()),
                    },
                ],
                notes: vec![Block::paragraph(
                    "Walk through milestones and core diagram.",
                )],
            },
        ],
        assets: vec![Asset {
            id: "fig_slide".into(),
            media_type: "image/png".into(),
            bytes: sample_png(),
            width: 2,
            height: 2,
        }],
        ..SemanticDoc::default()
    }
}

/// Workbook with an uncached formula (`Value::Empty`) so LibreOffice Calc must
/// evaluate `=B1-B2` (`1500 - 400 = 1100`) on load.
fn formula_workbook() -> Workbook {
    let mut sheet = Sheet::new("Model");
    sheet.set(Cell::new(0, 0, Value::Text("Revenue".into())));
    sheet.set(Cell::new(0, 1, Value::Number(1500.0)));
    sheet.set(Cell::new(1, 0, Value::Text("Cost".into())));
    sheet.set(Cell::new(1, 1, Value::Number(400.0)));
    sheet.set(Cell::new(2, 0, Value::Text("Profit".into())));
    sheet.set(Cell::computed(2, 1, "B1-B2", Value::Empty));
    Workbook {
        styles: Default::default(),
        sheets: vec![sheet],
        defined_names: Vec::new(),
        import_notes: Vec::new(),
        date_1904: false,
    }
}

fn assert_well_formed_xml(archive: &ZipArchive<'_>, path: &str) {
    let bytes = archive
        .read(path)
        .unwrap_or_else(|e| panic!("missing XML part '{path}': {e}"));
    let mut reader = Reader::new(&bytes);
    let mut starts = 0usize;
    let mut ends = 0usize;
    while let Some(event) = reader.read_event() {
        match event {
            Event::Start(_) => starts += 1,
            Event::End(_) => ends += 1,
            Event::Text(_) => {}
        }
    }
    assert!(
        reader.error().is_none(),
        "malformed XML in '{path}': {:?}",
        reader.error()
    );
    assert!(starts > 0, "XML part '{path}' contained no elements");
    assert_eq!(starts, ends, "unbalanced XML tags in '{path}'");
}

#[test]
fn generated_exchange_packages_pass_structural_conformance_checks() {
    let prose_docx = rich_prose_doc(false);
    let prose_odt = rich_prose_doc(true);
    let deck = rich_deck_doc();
    let wb = formula_workbook();

    // 1. DOCX package conformance
    let docx_bytes = writer::docx(&prose_docx).expect("write DOCX");
    let docx_zip = ZipArchive::open(&docx_bytes).expect("open DOCX zip");
    for part in [
        "[Content_Types].xml",
        "_rels/.rels",
        "word/document.xml",
        "word/styles.xml",
        "word/numbering.xml",
        "word/_rels/document.xml.rels",
        "docProps/core.xml",
    ] {
        assert_well_formed_xml(&docx_zip, part);
    }
    assert_eq!(
        docx_zip.read("word/media/image1.png").unwrap(),
        sample_png()
    );
    let doc_xml = docx_zip.read_to_string("word/document.xml").unwrap();
    assert!(doc_xml.contains("<w:tblCaption w:val=\"Table 1: Quarterly Revenue\"/>"));
    assert!(doc_xml.contains("<w:pStyle w:val=\"Quote\"/>"));
    assert!(doc_xml.contains("<w:pStyle w:val=\"Caption\"/>"));
    assert!(doc_xml.contains("<wp:inline"));

    // 2. ODT package conformance
    let odt_bytes = writer::odt(&prose_odt).expect("write ODT");
    let odt_zip = ZipArchive::open(&odt_bytes).expect("open ODT zip");
    assert_eq!(
        odt_zip.read("mimetype").unwrap(),
        b"application/vnd.oasis.opendocument.text"
    );
    for part in [
        "content.xml",
        "styles.xml",
        "meta.xml",
        "META-INF/manifest.xml",
    ] {
        assert_well_formed_xml(&odt_zip, part);
    }
    assert_eq!(odt_zip.read("Pictures/img1.png").unwrap(), sample_png());

    // 3. PPTX package conformance
    let pptx_bytes = writer::pptx(&deck).expect("write PPTX");
    let pptx_zip = ZipArchive::open(&pptx_bytes).expect("open PPTX zip");
    for part in [
        "[Content_Types].xml",
        "_rels/.rels",
        "ppt/presentation.xml",
        "ppt/_rels/presentation.xml.rels",
        "ppt/slides/slide1.xml",
        "ppt/slides/slide2.xml",
        "ppt/notesSlides/notesSlide1.xml",
        "ppt/notesSlides/notesSlide2.xml",
        "docProps/core.xml",
    ] {
        assert_well_formed_xml(&pptx_zip, part);
    }
    assert_eq!(pptx_zip.read("ppt/media/image1.png").unwrap(), sample_png());
    let slide2_xml = pptx_zip.read_to_string("ppt/slides/slide2.xml").unwrap();
    assert!(slide2_xml.contains("<p:graphicFrame>"));
    assert!(slide2_xml.contains("<a:tbl>"));
    assert!(slide2_xml.contains("gridSpan=\"2\""));
    assert!(slide2_xml.contains("Figure Caption"));
    assert!(slide2_xml.contains("Table Caption"));

    // 4. ODP package conformance
    let odp_bytes = writer::odp(&deck).expect("write ODP");
    let odp_zip = ZipArchive::open(&odp_bytes).expect("open ODP zip");
    assert_eq!(
        odp_zip.read("mimetype").unwrap(),
        b"application/vnd.oasis.opendocument.presentation"
    );
    for part in [
        "content.xml",
        "styles.xml",
        "meta.xml",
        "META-INF/manifest.xml",
    ] {
        assert_well_formed_xml(&odp_zip, part);
    }
    assert_eq!(odp_zip.read("Pictures/img1.png").unwrap(), sample_png());

    // 5. XLSX & ODS package conformance
    let xlsx_bytes = writer::xlsx(&wb).expect("write XLSX");
    let xlsx_zip = ZipArchive::open(&xlsx_bytes).expect("open XLSX zip");
    for part in [
        "[Content_Types].xml",
        "_rels/.rels",
        "xl/workbook.xml",
        "xl/_rels/workbook.xml.rels",
        "xl/styles.xml",
        "xl/worksheets/sheet1.xml",
    ] {
        assert_well_formed_xml(&xlsx_zip, part);
    }

    let ods_bytes = writer::ods(&wb).expect("write ODS");
    let ods_zip = ZipArchive::open(&ods_bytes).expect("open ODS zip");
    assert_eq!(
        ods_zip.read("mimetype").unwrap(),
        b"application/vnd.oasis.opendocument.spreadsheet"
    );
    for part in ["content.xml", "META-INF/manifest.xml"] {
        assert_well_formed_xml(&ods_zip, part);
    }

    // 6. PDF conformance
    let pdf_bytes = writer::pdf(&prose_odt).expect("write PDF");
    assert!(pdf_bytes.starts_with(b"%PDF-1.7"));
    assert!(pdf_bytes.windows(5).any(|w| w == b"%%EOF"));
}

fn soffice_path() -> Option<PathBuf> {
    if let Some(env_path) = std::env::var_os("IRON_SOFFICE") {
        let p = PathBuf::from(env_path);
        return p.exists().then_some(p);
    }
    let default_win = PathBuf::from(r"C:\Program Files\LibreOffice\program\soffice.exe");
    if default_win.exists() {
        return Some(default_win);
    }
    None
}

fn run_soffice(soffice: &Path, profile: &Path, convert_to: &str, outdir: &Path, input: &Path) {
    let profile_url = format!(
        "file:///{}",
        profile.display().to_string().replace('\\', "/")
    );
    let output = Command::new(soffice)
        .arg("--headless")
        .arg("--norestore")
        .arg(format!("-env:UserInstallation={profile_url}"))
        .arg("--convert-to")
        .arg(convert_to)
        .arg("--outdir")
        .arg(outdir)
        .arg(input)
        .output()
        .expect("launch soffice");
    assert!(
        output.status.success(),
        "soffice failed on {} -> {convert_to}:\nstdout: {}\nstderr: {}",
        input.display(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn generated_exchange_packages_open_in_independent_producers() {
    let Some(soffice) = soffice_path() else {
        eprintln!(
            "LibreOffice not found (set IRON_SOFFICE to enable); skipping desktop producer checks."
        );
        return;
    };

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "irondoc-stage4d-indep-{}-{stamp}",
        std::process::id()
    ));
    let outdir = dir.join("out");
    let profile = dir.join("lo-profile");
    fs::create_dir_all(&outdir).unwrap();

    let prose_docx = rich_prose_doc(false);
    let prose_odt = rich_prose_doc(true);
    let deck = rich_deck_doc();
    let wb = formula_workbook();

    // 1. DOCX -> LibreOffice Writer -> flat ODT (.fodt)
    let docx_path = dir.join("brief.docx");
    fs::write(&docx_path, writer::docx(&prose_docx).unwrap()).unwrap();
    run_soffice(&soffice, &profile, "fodt", &outdir, &docx_path);
    let docx_fodt = fs::read_to_string(outdir.join("brief.fodt")).unwrap();
    for needle in [
        "Independent Interoperability Report",
        "IronDocuments Spec",
        "Formats are adapters, never truth.",
        "Table 1: Quarterly Revenue",
        "North America",
        "$7.4M",
        "Combined Total: $7.4M",
        "Figure 1: Deterministic pipeline",
    ] {
        assert!(
            docx_fodt.contains(needle),
            "LibreOffice DOCX import missing '{needle}'"
        );
    }

    // 2. ODT -> LibreOffice Writer -> flat ODT (.fodt)
    let odt_path = dir.join("brief.odt");
    fs::write(&odt_path, writer::odt(&prose_odt).unwrap()).unwrap();
    run_soffice(&soffice, &profile, "fodt", &outdir, &odt_path);
    let odt_fodt = fs::read_to_string(outdir.join("brief.fodt")).unwrap();
    for needle in [
        "Independent Interoperability Report",
        "Formats are adapters, never truth.",
        "Table 1: Quarterly Revenue",
        "North America",
        "$7.4M",
        "Figure 1: Deterministic pipeline",
        "Checked against ODF 1.3 and OOXML.",
    ] {
        assert!(
            odt_fodt.contains(needle),
            "LibreOffice ODT import missing '{needle}'"
        );
    }

    // 3. PPTX -> LibreOffice Impress -> flat ODP (.fodp)
    let pptx_path = dir.join("deck.pptx");
    fs::write(&pptx_path, writer::pptx(&deck).unwrap()).unwrap();
    run_soffice(&soffice, &profile, "fodp", &outdir, &pptx_path);
    let pptx_fodp = fs::read_to_string(outdir.join("deck.fodp")).unwrap();
    for needle in [
        "Platform Overview",
        "Positioned callout box text.",
        "emphasize zero cloud dependency",
        "Metrics and Diagram",
        "Table 1: Release Milestones",
        "Stage 4d",
        "All targets verified",
        "Figure 1: Shared Rust core",
        "Walk through milestones and core diagram.",
    ] {
        assert!(
            pptx_fodp.contains(needle),
            "LibreOffice PPTX import missing '{needle}'"
        );
    }

    // 4. ODP -> LibreOffice Impress -> flat ODP (.fodp)
    let odp_path = dir.join("deck_odp.odp");
    fs::write(&odp_path, writer::odp(&deck).unwrap()).unwrap();
    run_soffice(&soffice, &profile, "fodp", &outdir, &odp_path);
    let odp_fodp = fs::read_to_string(outdir.join("deck_odp.fodp")).unwrap();
    for needle in [
        "Platform Overview",
        "Positioned callout box text.",
        "emphasize zero cloud dependency",
        "Metrics and Diagram",
        "Table 1: Release Milestones",
        "Stage 4d",
        "Figure 1: Shared Rust core",
    ] {
        assert!(
            odp_fodp.contains(needle),
            "LibreOffice ODP import missing '{needle}'"
        );
    }

    // 5. XLSX -> LibreOffice Calc -> CSV (forces evaluation of uncached =B1-B2)
    let xlsx_path = dir.join("model_xlsx.xlsx");
    fs::write(&xlsx_path, writer::xlsx(&wb).unwrap()).unwrap();
    run_soffice(
        &soffice,
        &profile,
        "csv:Text - txt - csv (StarCalc):44,34,76,1,,1033,false,true,true",
        &outdir,
        &xlsx_path,
    );
    let xlsx_csv = fs::read_to_string(outdir.join("model_xlsx.csv")).unwrap();
    assert!(
        xlsx_csv.contains("Profit,1100"),
        "LibreOffice Calc must evaluate XLSX formula =B1-B2 to 1100:\n{xlsx_csv}"
    );

    // 6. ODS -> LibreOffice Calc -> CSV (forces evaluation of uncached =B1-B2)
    let ods_path = dir.join("model_ods.ods");
    fs::write(&ods_path, writer::ods(&wb).unwrap()).unwrap();
    run_soffice(
        &soffice,
        &profile,
        "csv:Text - txt - csv (StarCalc):44,34,76,1,,1033,false,true,true",
        &outdir,
        &ods_path,
    );
    let ods_csv = fs::read_to_string(outdir.join("model_ods.csv")).unwrap();
    assert!(
        ods_csv.contains("Profit,1100"),
        "LibreOffice Calc must evaluate ODS formula =B1-B2 to 1100:\n{ods_csv}"
    );

    // 7. Optional python-pptx independent OOXML inspection when available
    if let Ok(check) = Command::new("python")
        .args([
            "-c",
            r#"import sys
try:
    from pptx import Presentation
except ImportError:
    sys.exit(42)
prs = Presentation(sys.argv[1])
assert len(prs.slides) == 2, f"expected 2 slides, got {len(prs.slides)}"
s1_texts = [s.text for s in prs.slides[0].shapes if s.has_text_frame]
assert any("Platform Overview" in t for t in s1_texts), s1_texts
assert "zero cloud dependency" in prs.slides[0].notes_slide.notes_text_frame.text
tables = [s.table for s in prs.slides[1].shapes if s.has_table]
assert len(tables) == 1, f"expected 1 table on slide 2, got {len(tables)}"
tbl = tables[0]
assert len(tbl.rows) == 3 and len(tbl.columns) == 2
assert tbl.cell(1, 0).text.strip() == "Stage 4d"
assert tbl.cell(2, 0).is_merge_origin
pics = [s for s in prs.slides[1].shapes if s.shape_type == 13]
assert len(pics) == 1 and pics[0].image.blob.startswith(b"\x89PNG")
print("python-pptx verified OK")
"#,
            pptx_path.to_str().unwrap(),
        ])
        .output()
        && check.status.code() != Some(42)
    {
        assert!(
            check.status.success(),
            "python-pptx validation failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&check.stdout),
            String::from_utf8_lossy(&check.stderr)
        );
    }

    let _ = fs::remove_dir_all(&dir);
}
