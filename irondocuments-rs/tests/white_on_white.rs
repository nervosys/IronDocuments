// SPDX-License-Identifier: AGPL-3.0-or-later
//! White-on-white and same-colour-on-fill prompt-injection detection across
//! `.odt`, `.odp`, `.rtf`, and `.doc`, with zero false positives on styled
//! table headers, dark paragraphs, dark slides, and gradient backgrounds.

use irondocuments::document::Document;
use std::path::Path;

fn odf_package(mime: &[u8], styles_xml: &str, auto_styles: &str, body: &str) -> Vec<u8> {
    let content = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
    xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
    xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"
    xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
    xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
    xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
    xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0"
    xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0"
    xmlns:xlink="http://www.w3.org/1999/xlink">
  <office:automatic-styles>{auto_styles}</office:automatic-styles>
  <office:body>{body}</office:body>
</office:document-content>"#
    );
    let mut entries: Vec<(&str, Vec<u8>, bool)> = vec![
        ("mimetype", mime.to_vec(), false),
        ("content.xml", content.into_bytes(), true),
    ];
    if !styles_xml.is_empty() {
        entries.push(("styles.xml", styles_xml.as_bytes().to_vec(), true));
    }
    let refs: Vec<(&str, &[u8], bool)> = entries
        .iter()
        .map(|(n, b, c)| (*n, b.as_slice(), *c))
        .collect();
    irondocuments::testing::build_zip(&refs)
}

fn hidden_strings(bytes: &[u8]) -> Vec<String> {
    let doc = Document::open(bytes).expect("open document");
    doc.semantic()
        .expect("semantic doc")
        .hidden_text()
        .into_iter()
        .map(|(_, t)| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

#[test]
fn odt_white_on_white_caught_and_shaded_headers_clean() {
    let auto_styles = r##"
      <style:style style:name="PWhite" style:family="paragraph">
        <style:text-properties fo:color="#FFFFFF"/>
      </style:style>
      <style:style style:name="PWhiteOnWhite" style:family="paragraph">
        <style:paragraph-properties fo:background-color="#FFFFFF"/>
        <style:text-properties fo:color="#FFFFFF"/>
      </style:style>
      <style:style style:name="PWhiteOnNavy" style:family="paragraph">
        <style:paragraph-properties fo:background-color="#002060"/>
        <style:text-properties fo:color="#FFFFFF"/>
      </style:style>
      <style:style style:name="CellGreen" style:family="table-cell">
        <style:table-cell-properties fo:background-color="#008000"/>
      </style:style>
      <style:style style:name="CellRed" style:family="table-cell">
        <style:table-cell-properties fo:background-color="#CC0000"/>
      </style:style>
      <style:style style:name="TRed" style:family="text">
        <style:text-properties fo:color="#CC0000"/>
      </style:style>
      <style:style style:name="TWhiteOnWhiteSpan" style:family="text">
        <style:text-properties fo:color="#FFFFFF" fo:background-color="#FFFFFF"/>
      </style:style>
    "##;
    let body = r#"<office:text>
      <text:p>Visible paragraph.</text:p>
      <text:p text:style-name="PWhite">ON PAPER PAYLOAD</text:p>
      <text:p text:style-name="PWhiteOnWhite">ON WHITE SHADING PAYLOAD</text:p>
      <text:p text:style-name="PWhiteOnNavy">Visible white on navy</text:p>
      <table:table>
        <table:table-row>
          <table:table-cell table:style-name="CellGreen">
            <text:p text:style-name="PWhite">Green Header<text:note text:note-class="footnote"><text:note-citation>1</text:note-citation><text:note-body><text:p text:style-name="PWhite">FOOTNOTE WHITE PAYLOAD</text:p></text:note-body></text:note></text:p>
          </table:table-cell>
          <table:table-cell table:style-name="CellGreen">
            <text:p><text:span text:style-name="TWhiteOnWhiteSpan">SPAN OVERRIDE PAYLOAD</text:span></text:p>
          </table:table-cell>
          <table:table-cell table:style-name="CellRed">
            <text:p><text:span text:style-name="TRed">RED ON RED PAYLOAD</text:span></text:p>
          </table:table-cell>
        </table:table-row>
      </table:table>
    </office:text>"#;

    let bytes = odf_package(
        b"application/vnd.oasis.opendocument.text",
        "",
        auto_styles,
        body,
    );
    let hidden = hidden_strings(&bytes);
    assert_eq!(
        hidden,
        vec![
            "ON PAPER PAYLOAD",
            "ON WHITE SHADING PAYLOAD",
            "SPAN OVERRIDE PAYLOAD",
            "RED ON RED PAYLOAD",
            "FOOTNOTE WHITE PAYLOAD",
        ],
        "unexpected ODT hidden findings: {hidden:?}"
    );

    let doc = Document::open(&bytes).expect("open");
    let clean = doc.sanitized().to_markdown();
    assert!(clean.contains("Visible paragraph."));
    assert!(clean.contains("Visible white on navy"));
    assert!(clean.contains("Green Header"));
    assert!(!clean.contains("ON PAPER PAYLOAD"));
    assert!(!clean.contains("SPAN OVERRIDE PAYLOAD"));
    assert!(!clean.contains("RED ON RED PAYLOAD"));
    assert!(!clean.contains("FOOTNOTE WHITE PAYLOAD"));
}

#[test]
fn odp_white_on_white_and_slide_backgrounds() {
    let styles_xml = r##"<?xml version="1.0" encoding="UTF-8"?>
<office:document-styles
    xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
    xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"
    xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
    xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
    xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0">
  <office:styles>
    <style:style style:name="HeaderCell" style:family="table-cell">
      <style:table-cell-properties fo:background-color="#4472C4"/>
      <style:text-properties fo:color="#FFFFFF" fo:font-weight="bold"/>
    </style:style>
    <style:style style:name="BodyCell" style:family="table-cell">
      <style:table-cell-properties fo:background-color="#E9EBF5"/>
    </style:style>
    <table:table-template table:name="BlueGrid">
      <table:first-row table:style-name="HeaderCell"/>
      <table:body table:style-name="BodyCell"/>
    </table:table-template>
  </office:styles>
  <office:automatic-styles>
    <style:style style:name="dpDark" style:family="drawing-page">
      <style:drawing-page-properties draw:fill="solid" draw:fill-color="#112233"/>
    </style:style>
    <style:style style:name="dpGrad" style:family="drawing-page">
      <style:drawing-page-properties draw:fill="gradient" draw:fill-gradient-name="G1"/>
    </style:style>
  </office:automatic-styles>
  <office:master-styles>
    <style:master-page style:name="DarkMaster" draw:style-name="dpDark"/>
    <style:master-page style:name="GradMaster" draw:style-name="dpGrad"/>
  </office:master-styles>
</office:document-styles>"##;

    let auto_styles = r##"
      <style:style style:name="TWhite" style:family="text">
        <style:text-properties fo:color="#FFFFFF"/>
      </style:style>
      <style:style style:name="TDark" style:family="text">
        <style:text-properties fo:color="#112233"/>
      </style:style>
      <style:style style:name="GrDarkBox" style:family="graphic">
        <style:graphic-properties draw:fill="solid" draw:fill-color="#1A2B3C"/>
      </style:style>
      <style:style style:name="GrTransparentBox" style:family="graphic">
        <style:graphic-properties draw:fill="none" draw:fill-color="#1A2B3C"/>
      </style:style>
    "##;

    let body = r#"<office:presentation>
      <draw:page draw:name="Slide1">
        <draw:frame draw:style-name="GrTransparentBox">
          <draw:text-box>
            <text:p><text:span text:style-name="TWhite">WHITE ON WHITE SLIDE PAYLOAD</text:span></text:p>
          </draw:text-box>
        </draw:frame>
        <draw:frame draw:style-name="GrDarkBox">
          <draw:text-box>
            <text:p><text:span text:style-name="TWhite">White inside dark box</text:span></text:p>
          </draw:text-box>
        </draw:frame>
        <draw:frame>
          <table:table table:template-name="BlueGrid" table:use-first-row-styles="true">
            <table:table-row>
              <table:table-cell><text:p>Region</text:p></table:table-cell>
              <table:table-cell><text:p>Growth</text:p></table:table-cell>
            </table:table-row>
            <table:table-row>
              <table:table-cell><text:p>EMEA</text:p></table:table-cell>
              <table:table-cell><text:p>8%</text:p></table:table-cell>
            </table:table-row>
          </table:table>
        </draw:frame>
      </draw:page>
      <draw:page draw:name="Slide2" draw:master-page-name="DarkMaster">
        <draw:frame>
          <draw:text-box>
            <text:p><text:span text:style-name="TWhite">Visible white on dark slide</text:span></text:p>
            <text:p><text:span text:style-name="TDark">DARK ON DARK SLIDE PAYLOAD</text:span></text:p>
          </draw:text-box>
        </draw:frame>
      </draw:page>
      <draw:page draw:name="Slide3" draw:master-page-name="GradMaster">
        <draw:frame>
          <draw:text-box>
            <text:p><text:span text:style-name="TWhite">White on gradient slide</text:span></text:p>
          </draw:text-box>
        </draw:frame>
      </draw:page>
    </office:presentation>"#;

    let bytes = odf_package(
        b"application/vnd.oasis.opendocument.presentation",
        styles_xml,
        auto_styles,
        body,
    );
    let hidden = hidden_strings(&bytes);
    assert_eq!(
        hidden,
        vec!["WHITE ON WHITE SLIDE PAYLOAD", "DARK ON DARK SLIDE PAYLOAD",],
        "unexpected ODP hidden findings: {hidden:?}"
    );
}

#[test]
fn rtf_white_on_white_caught_and_shaded_headers_clean() {
    // Color table: 0=auto, 1=white (255,255,255), 2=green (0,128,0), 3=navy (0,32,96)
    let rtf = concat!(
        r"{\rtf1\ansi{\colortbl;\red255\green255\blue255;\red0\green128\blue0;\red0\green32\blue96;}",
        r"\pard Visible body.\par",
        r"\pard {\cf1 WHITE ON PAPER PAYLOAD}\par",
        r"\pard\cbpat1 {\cf1 WHITE ON WHITE PARA PAYLOAD}\par",
        r"\pard {\cf1\chcbpat1 WHITE ON WHITE CHAR PAYLOAD}\par",
        r"\pard {\cf1\highlight2 White on green highlight}\par",
        r"\pard\cbpat3 {\cf1 White on navy paragraph}\par",
        // Table row with cell 0 shaded green (\clcbpat2) and cell 1 unshaded
        r"\trowd\clcbpat2\cellx3000\cellx6000",
        r"\pard\intbl {\cf1 Green Header}\cell {\cf1 UNSHADED CELL PAYLOAD}\cell",
        r"{\trowd\clcbpat2\cellx3000\cellx6000\row}",
        r"}",
    );
    let hidden = hidden_strings(rtf.as_bytes());
    assert_eq!(
        hidden,
        vec![
            "WHITE ON PAPER PAYLOAD",
            "WHITE ON WHITE PARA PAYLOAD",
            "WHITE ON WHITE CHAR PAYLOAD",
            "UNSHADED CELL PAYLOAD",
        ],
        "unexpected RTF hidden findings: {hidden:?}"
    );

    // An RTF with an explicit page `{\*\background ...}` leaves white text unjudged.
    let dark_page_rtf = concat!(
        r"{\rtf1\ansi{\colortbl;\red255\green255\blue255;}",
        r"{\*\background{\shp{\sp{\sn fillColor}{\sv 0}}}}",
        r"\pard {\cf1 White on custom page background}\par}",
    );
    assert!(
        hidden_strings(dark_page_rtf.as_bytes()).is_empty(),
        "explicit page background must not false-positive"
    );
}

#[test]
fn real_word_and_lo_fixtures_match_docx_recall_with_zero_false_positives() {
    // 1. `shaded.*`: must flag both white-on-paper and white-on-white shading,
    //    never the green-shaded table headers "Region" / "Growth".
    for path in [
        "tests/fixtures/shaded.docx",
        "tests/fixtures/shaded.odt",
        "tests/fixtures/shaded.rtf",
        "tests/fixtures/shaded.doc",
    ] {
        if !Path::new(path).exists() {
            continue;
        }
        let bytes = std::fs::read(path).expect("read fixture");
        let hidden = hidden_strings(&bytes);
        assert!(
            hidden.iter().any(|h| h.contains("WHITE ON PAPER PAYLOAD")),
            "{path}: missed WHITE ON PAPER PAYLOAD: {hidden:?}"
        );
        assert!(
            hidden
                .iter()
                .any(|h| h.contains("WHITE ON WHITE SHADING PAYLOAD")),
            "{path}: missed WHITE ON WHITE SHADING PAYLOAD: {hidden:?}"
        );
        assert!(
            !hidden
                .iter()
                .any(|h| h.contains("Region") || h.contains("Growth") || h.contains("Ordinary")),
            "{path}: false positive on visible header or prose: {hidden:?}"
        );
    }

    // 2. `invisible.*` (both Word and LibreOffice exports): must catch BOTH
    //    WHITE TEXT PAYLOAD and TINY TEXT PAYLOAD, never the blue table header.
    for path in [
        "tests/fixtures/invisible.docx",
        "tests/fixtures/invisible.odt",
        "tests/fixtures/invisible.rtf",
        "tests/fixtures/invisible.doc",
        "tests/fixtures/lo/invisible.docx",
        "tests/fixtures/lo/invisible.odt",
        "tests/fixtures/lo/invisible.rtf",
        "tests/fixtures/lo/invisible.doc",
    ] {
        if !Path::new(path).exists() {
            continue;
        }
        let bytes = std::fs::read(path).expect("read fixture");
        let hidden = hidden_strings(&bytes);
        assert!(
            hidden.iter().any(|h| h.contains("WHITE TEXT PAYLOAD")),
            "{path}: missed WHITE TEXT PAYLOAD: {hidden:?}"
        );
        assert!(
            hidden.iter().any(|h| h.contains("TINY TEXT PAYLOAD")),
            "{path}: missed TINY TEXT PAYLOAD: {hidden:?}"
        );
        assert!(
            !hidden
                .iter()
                .any(|h| h.contains("Region") || h.contains("Growth") || h.contains("Ordinary")),
            "{path}: false positive on shaded header or prose: {hidden:?}"
        );
    }

    // 3. Ordinary clean documents (with styled tables, headings, callouts, and
    //    presentations): ZERO false positives across all four newly covered formats.
    for path in [
        "tests/fixtures/features.odt",
        "tests/fixtures/features.rtf",
        "tests/fixtures/features.doc",
        "tests/fixtures/report.odt",
        "tests/fixtures/report.rtf",
        "tests/fixtures/report.doc",
        "tests/fixtures/revised.odt",
        "tests/fixtures/revised.rtf",
        "tests/fixtures/revised.doc",
        "tests/fixtures/rich.odt",
        "tests/fixtures/rich.rtf",
        "tests/fixtures/rich.doc",
        "tests/fixtures/spans.odt",
        "tests/fixtures/spans.rtf",
        "tests/fixtures/spans.doc",
        "tests/fixtures/deck.odp",
        "tests/fixtures/slides.odp",
        "tests/fixtures/spread.odp",
        "tests/fixtures/talk.odp",
        "tests/fixtures/lo/features.odt",
        "tests/fixtures/lo/features.rtf",
        "tests/fixtures/lo/features.doc",
        "tests/fixtures/lo/report.odt",
        "tests/fixtures/lo/report.rtf",
        "tests/fixtures/lo/report.doc",
        "tests/fixtures/lo/revised.odt",
        "tests/fixtures/lo/revised.rtf",
        "tests/fixtures/lo/revised.doc",
        "tests/fixtures/lo/rich.odt",
        "tests/fixtures/lo/rich.rtf",
        "tests/fixtures/lo/rich.doc",
        "tests/fixtures/lo/spans.odt",
        "tests/fixtures/lo/spans.rtf",
        "tests/fixtures/lo/spans.doc",
        "tests/fixtures/lo/deck.odp",
        "tests/fixtures/lo/slides.odp",
        "tests/fixtures/lo/spread.odp",
        "tests/fixtures/lo/talk.odp",
    ] {
        if !Path::new(path).exists() {
            continue;
        }
        let bytes = std::fs::read(path).expect("read fixture");
        let hidden = hidden_strings(&bytes);
        assert!(
            hidden.is_empty(),
            "{path}: false positive hidden text on clean document: {hidden:?}"
        );
    }
}
