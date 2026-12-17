# Stage 4d Per-Format Writer & Round-Trip Fidelity Results

Measured on `master` (2026-12-17) across IronDocuments' pure-Rust writers and readers,
with independent-producer verification against **LibreOffice 26.8 headless** and
**`python-pptx`**.

## Per-Format Matrix

| Format | Direction | IronDocuments Round-Trip (`read → edit → write → reopen`) | Structural Package / XML Check | Independent Producer Check | Known Honest Boundaries (`writer::preview_export`) |
| --- | --- | --- | --- | --- | --- |
| **ADF** (`.adf`) | Native | Pass (`stage4d_roundtrip_fidelity`) | Pass (checksummed binary sections + schema-3 OpLog) | Native canonical format | None (lossless canonical store) |
| **DOCX** (`.docx`) | Read + Write | Pass — headings, styled/hidden runs, links, lists, quotes, tables + `<w:tblCaption>` + `Caption` style, embedded PNG/JPEG/GIF/BMP/TIFF figures + captions, inline images | Pass (`stage4d_independent_validation`) | Pass — LibreOffice 26.8 Writer (`--convert-to fodt`) preserves headings, links, quotes, table caption, merged spans, and figure caption | Refuses `Block::Divider`, footnotes, task checkboxes, vertical table merges, authored page geometry |
| **ODT** (`.odt`) | Read + Write | Pass — headings, styled/hidden runs, links, lists, quotes, tables with spans + `Table` caption style, embedded pictures + `Illustration` captions + alt text, footnotes, metadata | Pass (`stage4d_independent_validation`, ODF 1.3 `mimetype` + manifest) | Pass — LibreOffice 26.8 Writer (`--convert-to fodt`) preserves prose, quotes, table caption, figure caption, and footnotes | Flattens spreadsheet formulas when converting a workbook to prose |
| **PPTX** (`.pptx`) | Read + Write | Pass — slide titles, rich runs, lists, links, native `<p:graphicFrame>` tables (`gridSpan`/`rowSpan` + `hMerge`/`vMerge`) + table captions, embedded pictures + figure captions + alt text, positioned frames, speaker notes | Pass (`stage4d_independent_validation`) | Pass — LibreOffice 26.8 Impress (`--convert-to fodp`) **and** `python-pptx` independently verify slide count, titles, 3×2 table with merged origin cell, embedded PNG blob, captions, and speaker notes | Refuses quotes, dividers, page breaks, footnotes, hidden runs; unmodeled animations/masters omitted |
| **ODP** (`.odp`) | Read + Write | Pass — slide titles, text, positioned frames (`z`-ordered), tables + captions, embedded pictures + captions + alt text, speaker notes | Pass (`stage4d_independent_validation`, ODF 1.3 `mimetype` + manifest) | Pass — LibreOffice 26.8 Impress (`--convert-to fodp`) preserves titles, positioned frames, table + figure captions, and speaker notes | Unmodeled animations and transitions omitted |
| **XLSX** (`.xlsx`) | Read + Write | Pass — typed cells, live formulas + `Command::Recalculate`, styles, merges, frozen panes, defined names | Pass (`stage4d_independent_validation`) | Pass — LibreOffice 26.8 Calc (`--convert-to csv`) evaluates uncached `=B1-B2` (`1500 - 400 = 1100`); `SINGLE` verified in `tests/single_export.rs` | Unmodeled charts, macros, pivots, and drawings omitted (surfaced via `import_notes`) |
| **ODS** (`.ods`) | Read + Write | Pass — typed cells, live formulas + `Command::Recalculate`, styles, links, visibility, merges, frozen panes, supported number formats | Pass (`stage4d_independent_validation`, ODF 1.3 `mimetype` + manifest) | Pass — LibreOffice 26.8 Calc (`--convert-to csv`) evaluates uncached `=B1-B2` (`1500 - 400 = 1100`); currency locales and `SINGLE` verified in `tests/currency_locales_ods.rs` and `tests/single_export.rs` | Refuses unexpressible number formats and non-wrapping `SINGLE` by name |
| **CSV** (`.csv`) | Read + Write | Pass (`stage4d_roundtrip_fidelity`) — RFC 4180 single visible sheet, hidden rows/cols excluded | Pass | RFC 4180 plain text | Single worksheet; formulas flattened to cached values; merges/styles omitted |
| **PDF** (`.pdf`) | Read + Write | Pass (`writer_pdf_roundtrip`, `stage4d_roundtrip_fidelity`) — searchable text, headings, tables + table captions, embedded PNG/JPEG figures + captions, clickable URI links, metadata | Pass (`%PDF-1.7` + `%%EOF`, xref verified) | Verified through IronDocuments PDF parser (`Document::open`); independent PDF.js viewer check pending | Standard-14 WinAnsi fonts only; untagged PDF (no `/StructTreeRoot` / PDF/UA), disclosed via `pdf_untagged_accessibility` |
| **HTML** (`.html`) | Read + Write | Pass (`stage4d_roundtrip_fidelity`) — headings, prose, `<table><caption>`, `<figure><figcaption>` | Pass | Standard HTML5 | Native ADF history omitted |
| **Markdown** (`.md`) | Read + Write | Pass (`stage4d_roundtrip_fidelity`) — GFM headings, lists, pipe tables, code fences | Pass | Standard GFM | Native ADF history and layout geometry omitted |
| **Text** (`.txt`) | Read + Write | Pass (`stage4d_roundtrip_fidelity`) | Pass | Plain UTF-8 text | Formatting, links, and table structure omitted |
| **Typst / LaTeX** (`.typ`, `.tex`) | Read + Write | Verified via `writer::export_with_options` (`stage4d_odf_common_writer`) | Pass | Plain-text source formats | Native ADF history omitted; unsupported blocks refused by name |

## CI & Local Verification Suites

- **Always-on CI tests (`cargo test`):**
  - `irondocuments-rs/tests/stage4d_roundtrip_fidelity.rs` — full `read → Editor::execute → writer::preview_export → write → reopen` lifecycle across DOCX, ODT, XLSX, ODS, PPTX, ODP, HTML, Markdown, CSV, Text, PDF, and ADF.
  - `irondocuments-rs/tests/stage4d_odf_common_writer.rs` — common writer interface (`writer::export_with_options`), progress callbacks, `CancelToken`, ODT/ODP structural caption round-trip, and CLI/MCP binary stdout guards.
  - `irondocuments-rs/tests/stage4d_independent_validation.rs` — always-on OOXML/ODF/PDF package and XML well-formedness checks, plus automatic LibreOffice headless + `python-pptx` verification whenever those hosts are present (`IRON_SOFFICE`).
  - `irondocuments-rs/tests/pptx_export.rs`, `irondocuments-rs/tests/writer_pdf_roundtrip.rs`, `irondocuments-rs/tests/single_export.rs`, `irondocuments-rs/tests/currency_locales_ods.rs`.
- **Desktop real-document gate (`IRON_REAL_DOCS=... cargo test --test real_documents -- --ignored`):**
  - 20 of 33 stored DOCX/PPTX files match LibreOffice 26.8 line-for-line (4 of 10 independent DOCX, 16 of 22 project fixtures), 0 panics, 0 unexpected differences (see `docs/implementation/REAL_DOCUMENTS.md`).
