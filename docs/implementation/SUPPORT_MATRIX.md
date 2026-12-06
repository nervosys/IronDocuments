<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
# Format support matrix

Per-format support, derived from the source and tests under `irondocuments-rs/`.
Paths are relative to `irondocuments-rs/`. Line numbers are given where easy.
A cell reads `yes`, `partial`, `no` or `unknown`, then evidence.

Conventions used below:
- `write` covers supported output to that format. A partial writer covers a subset or exports source only.
- `edit` covers the supported transactions on imported or native content.
  The editor saves those transactions and their history to ADF. Exchange
  writers have their own limits in the `write` column.
- `create` means a writer accepts an in-memory model with no source file.
- `search` relies on `agent_ops.rs:28` plus `tests/search_recall.rs:50`, which checks every word in the corpus is findable.

## First-release scope

Save editable work as `.adf`. The document and workbook profiles share the
same container. Slide sections and fixed-layout PDF overlays also use ADF.
The proposed `.adoc` and separate spreadsheet extensions are deferred.

| Content | Supported workflow | Deferred |
|---|---|---|
| Prose | Import or create a supported document, edit supported blocks and styles, save and reopen ADF, and verify prose citations by node ID. Export the declared DOCX subset or use a text-based writer. [CLI and MCP acceptance](M1_EXIT_GATE.md) | Full Word layout and original-package preservation, including comments, tracked changes, and unsupported parts. |
| Workbooks | Import supported cells and formulas, edit and recalculate values, save and reopen ADF, and export supported XLSX, ODS, or CSV. [Workbook acceptance](M1_EXIT_GATE.md) · [Producer coverage](REAL_WORKBOOKS.md) | General Excel formula and feature parity, including pivot tables, array formulas, conditional formatting, and macros. |
| Slides | Import PPTX, edit supported slide content and speaker notes in ADF, and export the supported PPTX subset with positioned text and pictures. [Slide transaction tests](../../irondocuments-rs/tests/slide_surfaces.rs) · [PPTX export tests](../../irondocuments-rs/tests/pptx_export.rs) | Chart and diagram editing, animations, transitions, and full PowerPoint fidelity. |
| Fixed-layout PDF | Read, render, and search. Save highlights and notes in a separate, source-bound ADF overlay. CLI and MCP agents propose the annotations for review. [Cross-surface tests](../../irondocuments-rs/tests/cross_surface.rs) | PDF-native annotation output, form filling, page operations, and PDF creation. |

Legacy DOC, XLS, PPT, and EPUB are read/convert formats for this release.
Supported imported content can be edited after conversion to native ADF.

The [roadmap](../../ROADMAP.md#compatibility) records the TypeScript package
and aPDF migration policy.

## Support table

| Format | detect | read | render | search | edit | create | write | round-trip test | known losses |
|---|---|---|---|---|---|---|---|---|---|
| PDF | yes `src/detect.rs` | yes `src/document.rs`, `src/engine.rs` | yes display lists, `tests/real_pdfs.rs` | yes `src/agent_ops.rs` | partial highlights and notes saved as ADF, `src/pdf_overlay.rs` | no PDF creation | no PDF writer | yes for exact source bytes and annotations through ADF, `tests/cross_surface.rs` | annotation coordinates and history live in the ADF overlay. Unreadable encrypted PDFs are refused. |
| DOCX | yes `detect.rs:145` | yes `formats/ooxml/docx.rs`, `format_tests.rs:63` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:50` | partial `editing.rs:105` | yes `writer_docx.rs:340` | yes `writer_docx.rs:340` | yes `writer_docx.rs:410` (reopens at :471) | refuses unsupported content `writer_docx.rs:504`: images and footnotes `writer_docx.rs:142`, `:342`; task or multi-block list items `:205`; list alignment and indentation `:218`; vertical merges `:289`; quotes, figures and dividers `:331`; authored page geometry `:359`. Read side: not recorded in source |
| XLSX | yes `detect.rs:147` | yes `formats/ooxml/xlsx.rs`, `tests/workbook.rs:80` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:50` | partial `editing.rs:58` (workbook cells) | yes `writer.rs:77` | yes `writer.rs:77` | yes `writer.rs:365` (via `parse_workbook`) | Import stops at 2,000,000 cell records per sheet. The ZIP reader caps expanded members at 128 MiB. Export refuses bad names and non-finite cells `writer.rs:392`. Cached formula values need verification. |
| PPTX | yes `src/detect.rs` | yes `src/formats/ooxml/pptx.rs` | yes `apps/reader/src/slide_tests.rs` | yes `tests/search_recall.rs` | partial slide text, order, speaker notes, and frames saved as ADF, `tests/slide_surfaces.rs`, `tests/slide_frames.rs` | yes `src/writer_pptx.rs` | partial titles, text, pictures, frames, and notes | yes `tests/pptx_export.rs` reopens the exported deck | Imported slide content can flow without its original positions. The importer skips chart and diagram frames. The writer reports unsupported content by name. |
| DOC | yes `detect.rs` (OLE2 sniff), `document.rs` test near :820 | yes `formats/legacy/doc.rs` | partial (generic `typeset/mod.rs:122`; not in `real_docs.rs:860`) | yes `search_recall.rs:22` (corpus) | partial `editing.rs:105` | no | no | no | not recorded in source |
| XLS | yes OLE2 sniff, `src/detect.rs` | yes typed cells, formulas, styles, and names, `src/formats/legacy/xls_cells.rs` | partial typed workbook view | yes `tests/search_recall.rs` | partial after import into the ADF workbook | no XLS creation | no XLS writer | typed import compared with LibreOffice's XLSX exports in `tests/xls_import.rs` | The import report names unsupported features. Some formulas are kept as values. See `tests/silent_losses.rs` and `tests/xls_import.rs`. |
| PPT | yes `detect.rs` (OLE2 sniff) | yes `formats/legacy/ppt.rs:15` | partial (generic; not in `real_docs.rs:860`) | yes `search_recall.rs:22` (corpus) | partial `editing.rs:105` | no | no | no | stale slide copies skipped by walk-back `ppt.rs:15`; forward-walk fallback |
| ODT | yes `detect.rs:148` | yes `formats/odf/mod.rs:43`, `odf/tests.rs:61` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:22` | partial `editing.rs:105` | no | no | no | hidden text flagged `real_docs.rs:642`; not recorded in source otherwise |
| ODS | yes `src/detect.rs` | yes `src/formats/odf/workbook.rs` | yes typed workbook view | yes `tests/search_recall.rs` | partial ADF workbook edits, `tests/workbook.rs` | yes `src/writer_ods.rs` | yes for supported formulas, styles, formats, names, merges, and dimensions | yes `tests/ods_column_runs.rs`, `tests/ods_cell_styles.rs`, and `tests/fraction_fill_ods.rs` | Iterative calculation and unsupported spreadsheet structures are refused. ODS export regenerates the package from the workbook model. |
| ODP | yes `detect.rs:150` | yes `formats/odf/mod.rs:43` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:22` | partial `editing.rs:105` | no | no | no | not recorded in source |
| EPUB | yes `detect.rs:154` | yes `formats/epub.rs:34`, `tests/real_docs.rs:314` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:22` | partial `editing.rs:105` | no | no | no | spine read capped at `MAX_SPINE_ITEMS` 5,000 `epub.rs:30`, a cap on "chapters read", so later chapters are not read |
| RTF | yes `detect.rs:155` | yes `formats/rtf.rs:35`, `tests/real_docs.rs:214` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:22` | partial `editing.rs:105` | no | no | no | hidden text flagged `real_docs.rs:253`; not recorded in source otherwise |
| HTML | yes `detect.rs:156` | yes `formats/html.rs:230`, `tests/real_docs.rs:90` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:22` | partial `editing.rs:105` | no | partial `document.rs:229` (`to_html`, one-way) | no | hidden HTML text flagged `real_docs.rs:821`; script and style bodies skipped wholesale `html.rs:35`; CSS selectors it cannot resolve are ignored `html.rs:2409` |
| Markdown | yes `detect.rs:157` | yes `formats/text.rs:154`, `tests/real_docs.rs:145` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:22` | partial `editing.rs:105` | partial `doc.rs:948` (`to_markdown` over `SemanticDoc`) | partial `document.rs:198` | yes `tests/real_docs.rs:145` (output stable on reread) | footnotes and inline HTML covered by `text.rs:1047`; reference-style links, HTML blocks and footnote definitions "are out of scope" `text.rs:12-13` (conflicts with the footnote coverage, see unclear list) |
| CSV | yes `detect.rs:158` | yes `formats/text.rs:51`, `tests/real_docs.rs:175` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:22` | partial `editing.rs:105` | yes `writer.rs:20` (from `Workbook`) | yes `writer.rs:20` | no (`writer.rs:381` asserts the string only) | unbounded sparse grids refused `writer.rs:381`; hidden rows and columns excluded and formulas exported as cached values `writer.rs:19`; export warning: "Types, formatting, links, workbook structure and edit history are not preserved" `apps/reader/src/actions.rs:458` |
| Text | yes `detect.rs:159` | yes `formats/text.rs:27` | partial (generic; not in `real_docs.rs:860`) | yes `search_recall.rs:22` (corpus `rich.txt`) | partial `editing.rs:105` | no | partial `document.rs:237` (`extract_text`, one-way) | no | not recorded in source |
| Typst | yes by `.typ` hint, `src/detect.rs` | yes UTF-8 source and a structured markup subset, `src/formats/source.rs`, `src/formats/typst.rs` | partial source view and desktop preview with a configured compiler | yes source search | partial source edits saved as ADF. Agent edits use proposals. | yes from supported prose markup | partial exact source or supported markup output | yes exact source through ADF and subset conversion, `src/formats/source.rs`, `tests/cross_surface.rs` | Conversion names unsupported constructs. Compiled preview requires an external compiler. |
| LaTeX | yes by `.tex` or `.latex` hint, `src/detect.rs` | yes UTF-8 source, `src/formats/source.rs` | partial source view and desktop preview with a configured compiler | yes source search | partial source edits saved as ADF | no structured prose writer | partial export of a single matching source block | yes exact source through ADF, `src/formats/source.rs` | LaTeX stays in a source block. Compiled preview requires an external compiler. |
| ADF | yes `src/detect.rs` | yes `src/adf/read.rs` | yes reader workspaces for supported ADF profiles | yes `src/adf/read.rs` | yes guarded transactions, `src/editing.rs` | yes `src/adf/write.rs`, `src/notebook.rs` | yes `src/adf/write.rs` | yes `tests/workbook.rs`, `tests/notebook.rs`, `tests/cross_surface.rs` | Readers must support the profile and file version. ADF 1.19 adds notebooks and 1.20 adds PDF overlays. |

Notes: `detect.rs:189` `is_supported()` returns `true` for every variant, and `real_docs.rs:999` asserts every detectable format has a parser.

## Implemented vs externally verified

| Format | Implemented (repo evidence) | Externally verified in an independent producer or reader |
|---|---|---|
| PDF | Read, render, search, and edit annotations in ADF | Rendering comparisons against PDF.js are recorded in [ROADMAP.md](../../ROADMAP.md). Overlay tests use a tracked source PDF and verify its bytes and display list through ADF. |
| DOCX | Subset reads and writes with round-trip tests | python-docx and lxml validated the emitted package, metadata, text, styles, links, list starts, and table structure. Word and LibreOffice visual acceptance is open. [DOCX exchange progress](IMPLEMENTATION_COMPLETION_PLAN.md#docx-exchange-progress--2026-10-03) |
| XLSX | Read and write supported workbooks | `tests/single_export.rs` uses LibreOffice to check displayed values for a specific formula fixture. The test records the `SINGLE` difference. |
| PPTX | Read, edit in ADF, and export supported decks | G7 records a LibreOffice check of exported PPTX. PowerPoint acceptance remains unverified. [GUI plan](GUI_PLAN.md#g7-engine-positioned-frames-52-and-pptx-writer-54) |
| DOC / PPT | Read and convert | not recorded |
| XLS | Typed import, ADF edits, and exchange conversion | `tests/xls_import.rs` compares representative LibreOffice-written workbooks and recalculated cells against LibreOffice. |
| ODT / ODP | Read only | not recorded |
| ODS | Read and write supported workbooks | `tests/ods_column_runs.rs` compares the cell text displayed by LibreOffice for selected originals and exports. The Windows runs in the [completion roadmap](COMPLETION_ROADMAP.md) include style and number-format checks. |
| EPUB / RTF / HTML / Markdown / CSV / Text | Read; Markdown and CSV have writers | not recorded |
| Typst / LaTeX | Exact source preservation, with subset conversion for Typst | `src/formats/source.rs` checks source preservation. `tests/cross_surface.rs` checks Typst conversion. Compiler fidelity across a source corpus is unverified. |
| ADF | Read, write, edit | Cross-surface verification uses the same Rust engine. |

Independent verification applies to the specific fixtures and properties listed. The optional corpus in `tests/real_docs.rs` exercises reading when the files are present. Per-format release acceptance and broader producer coverage remain open.

## Unclear / needs human check

- "Known losses" cells that read `not recorded in source` (DOC, ODP, Text, and the non-hidden-text parts of ODT and RTF) have no loss statement in their parser or writer source. Do not infer losses for them from general knowledge of the formats.
- Markdown: `text.rs:12-13` says footnote definitions are out of scope, but `text.rs:1047` and the footnote coverage cited in the table say footnotes are read. Confirm which is current.
- Typesetter (`typeset/mod.rs:665`) draws an inline image as its alt text, and image pixels are not decoded outside the `ocr` feature (`typeset/mod.rs:1513`). The source does not say whether this applies to every format that renders through it, so it is not recorded as a loss for any row.
- Cached formula values in XLSX output were not verified by a test.
- Whether `Markdown` and `Text` should count as `write yes`. This matrix uses `partial` because the serializers live in `document.rs` and `doc.rs`, not in a writer module.
- Legacy DOC and PPT edits still need format-specific lifecycle evidence.
