<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
# Format support matrix

Per-format support, derived from the source and tests under `irondocuments-rs/`.
Paths are relative to `irondocuments-rs/`. Line numbers are given where easy.
A cell reads `yes`, `partial`, `no` or `unknown`, then evidence.

Conventions used below:
- `write` is `yes` only where a dedicated writer module exists (`writer_docx.rs`, `writer_ods.rs`, `writer.rs` for xlsx/csv, `adf/write.rs`).
- `edit` is generic: `editing.rs:105` (`Editor::save`) always writes ADF with the op log appended, so edits are `partial` for every format that has a semantic model.
- `create` means a writer accepts an in-memory model with no source file.
- `search` relies on `agent_ops.rs:28` plus `tests/search_recall.rs:50`, which checks every word in the corpus is findable.

## Support table

| Format | detect | read | render | search | edit | create | write | round-trip test | known losses |
|---|---|---|---|---|---|---|---|---|---|
| PDF | yes `detect.rs:29` | yes `document.rs:58`, `engine.rs` | yes `document.rs:352` (display list), `tests/real_pdfs.rs` | yes `agent_ops.rs:28` | no `editing.rs:105` (ADF only) | no | no | no | refuses an encrypted document it cannot decrypt, "whether the document is encrypted in a way this cannot read" `engine.rs:875-880`; no other loss stated in source |
| DOCX | yes `detect.rs:145` | yes `formats/ooxml/docx.rs`, `format_tests.rs:63` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:50` | partial `editing.rs:105` | yes `writer_docx.rs:340` | yes `writer_docx.rs:340` | yes `writer_docx.rs:410` (reopens at :471) | refuses unsupported content `writer_docx.rs:504`: images and footnotes `writer_docx.rs:142`, `:342`; task or multi-block list items `:205`; list alignment and indentation `:218`; vertical merges `:289`; quotes, figures and dividers `:331`; authored page geometry `:359`. Read side: not recorded in source |
| XLSX | yes `detect.rs:147` | yes `formats/ooxml/xlsx.rs`, `tests/workbook.rs:80` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:50` | partial `editing.rs:58` (workbook cells) | yes `writer.rs:77` | yes `writer.rs:77` | yes `writer.rs:365` (via `parse_workbook`) | refuses bad names and non-finite cells `writer.rs:392`; cached formula values not verified |
| PPTX | yes `detect.rs:146` | yes `formats/ooxml/pptx.rs`, `tests/real_docs.rs:542` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:50` | partial `editing.rs:105` | no | no | no | table cell fill and borders "have nowhere to go in this model" and theme-referenced text colour is not resolved `pptx.rs:168-170`; charts and diagrams in graphic frames are skipped `pptx.rs:418` |
| DOC | yes `detect.rs` (OLE2 sniff), `document.rs` test near :820 | yes `formats/legacy/doc.rs` | partial (generic `typeset/mod.rs:122`; not in `real_docs.rs:860`) | yes `search_recall.rs:22` (corpus) | partial `editing.rs:105` | no | no | no | not recorded in source |
| XLS | yes `detect.rs` (OLE2 sniff) | yes `formats/legacy/xls.rs` | partial (generic; not in `real_docs.rs:860`) | yes `search_recall.rs:22` (corpus) | no (no cell model) | no | no | no | no typed cells: `formats/mod.rs:52` rejects Xls in `parse_workbook` |
| PPT | yes `detect.rs` (OLE2 sniff) | yes `formats/legacy/ppt.rs:15` | partial (generic; not in `real_docs.rs:860`) | yes `search_recall.rs:22` (corpus) | partial `editing.rs:105` | no | no | no | stale slide copies skipped by walk-back `ppt.rs:15`; forward-walk fallback |
| ODT | yes `detect.rs:148` | yes `formats/odf/mod.rs:43`, `odf/tests.rs:61` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:22` | partial `editing.rs:105` | no | no | no | hidden text flagged `real_docs.rs:642`; not recorded in source otherwise |
| ODS | yes `detect.rs:149` | yes `formats/odf/workbook.rs:463` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:22` | partial `formats/mod.rs:70`, `IMPLEMENTATION_COMPLETION_PLAN.md:60` | yes `writer_ods.rs:42` | yes `writer_ods.rs:42` | yes `writer_ods.rs:296` (reopens) | styled cells, OpenFormula, merges, validation refused on typed path; original package objects not exported `IMPLEMENTATION_COMPLETION_PLAN.md:71` |
| ODP | yes `detect.rs:150` | yes `formats/odf/mod.rs:43` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:22` | partial `editing.rs:105` | no | no | no | not recorded in source |
| EPUB | yes `detect.rs:154` | yes `formats/epub.rs:34`, `tests/real_docs.rs:314` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:22` | partial `editing.rs:105` | no | no | no | spine read capped at `MAX_SPINE_ITEMS` 5,000 `epub.rs:30`, a cap on "chapters read", so later chapters are not read |
| RTF | yes `detect.rs:155` | yes `formats/rtf.rs:35`, `tests/real_docs.rs:214` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:22` | partial `editing.rs:105` | no | no | no | hidden text flagged `real_docs.rs:253`; not recorded in source otherwise |
| HTML | yes `detect.rs:156` | yes `formats/html.rs:230`, `tests/real_docs.rs:90` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:22` | partial `editing.rs:105` | no | partial `document.rs:229` (`to_html`, one-way) | no | hidden HTML text flagged `real_docs.rs:821`; script and style bodies skipped wholesale `html.rs:35`; CSS selectors it cannot resolve are ignored `html.rs:2409` |
| Markdown | yes `detect.rs:157` | yes `formats/text.rs:154`, `tests/real_docs.rs:145` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:22` | partial `editing.rs:105` | partial `doc.rs:948` (`to_markdown` over `SemanticDoc`) | partial `document.rs:198` | yes `tests/real_docs.rs:145` (output stable on reread) | footnotes and inline HTML covered by `text.rs:1047`; reference-style links, HTML blocks and footnote definitions "are out of scope" `text.rs:12-13` (conflicts with the footnote coverage, see unclear list) |
| CSV | yes `detect.rs:158` | yes `formats/text.rs:51`, `tests/real_docs.rs:175` | yes `tests/real_docs.rs:860` | yes `search_recall.rs:22` | partial `editing.rs:105` | yes `writer.rs:20` (from `Workbook`) | yes `writer.rs:20` | no (`writer.rs:381` asserts the string only) | unbounded sparse grids refused `writer.rs:381`; hidden rows and columns excluded and formulas exported as cached values `writer.rs:19`; export warning: "Types, formatting, links, workbook structure and edit history are not preserved" `apps/reader/src/actions.rs:458` |
| Text | yes `detect.rs:159` | yes `formats/text.rs:27` | partial (generic; not in `real_docs.rs:860`) | yes `search_recall.rs:22` (corpus `rich.txt`) | partial `editing.rs:105` | no | partial `document.rs:237` (`extract_text`, one-way) | no | not recorded in source |
| ADF | yes `detect.rs:160` | yes `adf/read.rs:42`, `formats/mod.rs:136` | partial (`formats/mod.rs:136` then typeset; not in `real_docs.rs:860`) | yes `adf/read.rs:347` | yes `editing.rs:105`, `tests/editing.rs:232` | yes `adf/write.rs:91`, `agent_ops.rs:297` | yes `adf/write.rs:91`, `adf/write.rs:128` | yes `adf/tests.rs:120`, `adf/tests.rs:862`, `tests/workbook.rs:177` | refuses an unsupported major version `adf/mod.rs:356`, `:399-400`; no other loss stated in source |

Notes: `detect.rs:189` `is_supported()` returns `true` for every variant, and `real_docs.rs:999` asserts every detectable format has a parser.

## Implemented vs externally verified

| Format | Implemented (repo evidence) | Externally verified in an independent producer or reader |
|---|---|---|
| PDF | Yes, see table | not recorded |
| DOCX | Yes; reads and writes with tests | not recorded. `IMPLEMENTATION_COMPLETION_PLAN.md:279` says no Word/LibreOffice visual acceptance was performed, but the section subject is not confirmed |
| XLSX | Yes; reads and writes with tests | not recorded |
| PPTX | Read only | not recorded |
| DOC / XLS / PPT | Read only | not recorded |
| ODT / ODP | Read only | not recorded |
| ODS | Read and write | partial: "ODS export was independently inspected with Python ZIP/XML readers" `IMPLEMENTATION_COMPLETION_PLAN.md:71`. LibreOffice and ODF schema validation are explicitly not claimed |
| EPUB / RTF / HTML / Markdown / CSV / Text | Read; Markdown and CSV have writers | not recorded |
| ADF | Read, write, edit | not recorded (ADF is this project's own format) |

No test or doc in the repo says any format is verified against Office, LibreOffice or another independent producer. `tests/real_docs.rs:1045` (`real_producer_fixtures_parse_when_present`) only reads optional fixtures and skips when none are present. `IMPLEMENTATION_COMPLETION_PLAN.md:482` lists "expand independent-producer tests beyond current Office/LibreOffice coverage" as open work.

## Unclear / needs human check

- `tests/fixtures/lo/` holds files named like LibreOffice output, but no repo file records their producer. Treat as not recorded.
- Whether `IMPLEMENTATION_COMPLETION_PLAN.md:279` refers to DOCX or another format.
- "Known losses" cells that read `not recorded in source` (DOC, ODP, Text, and the non-hidden-text parts of ODT and RTF) have no loss statement in their parser or writer source. Do not infer losses for them from general knowledge of the formats.
- PDF's loss cell covers only the encrypted-document refusal (`engine.rs:875-880`). The source states no other PDF loss. PPTX's cell covers only what its reader says it skips (`pptx.rs:168-170`, `pptx.rs:418`).
- Markdown: `text.rs:12-13` says footnote definitions are out of scope, but `text.rs:1047` and the footnote coverage cited in the table say footnotes are read. Confirm which is current.
- Typesetter (`typeset/mod.rs:665`) draws an inline image as its alt text, and image pixels are not decoded outside the `ocr` feature (`typeset/mod.rs:1513`). The source does not say whether this applies to every format that renders through it, so it is not recorded as a loss for any row.
- Cached formula values in XLSX output were not verified by a test.
- Whether `Markdown` and `Text` should count as `write yes`. This matrix uses `partial` because the serializers live in `document.rs` and `doc.rs`, not in a writer module.
- ADF render is `partial` because no test in `real_docs.rs:860` covers ADF; the path goes through the semantic model.
- Whether `editing.rs` edits on PPTX and the legacy formats are meaningful, since the editor works on the first prose section.
