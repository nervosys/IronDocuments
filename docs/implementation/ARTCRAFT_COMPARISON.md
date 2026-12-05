<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# ArtCraft / Craft apps: competitive comparison

Updated: 2026-11-06 (competitor facts from the GitHub API and the READMEs and ROADMAPs read that day)

Scope: the office apps from the storytold organisation that compete with IronDocuments
(WordCraft, GridCraft, DeckCraft, PdfCraft; DesignCraft as a borderline layout case) and their
shared libraries (craft-libs, craft-extensions, craft-ai-integrations, craft-wiki). Only their
public docs were read. No competitor source was read, copied or imported. Whether we build any
item below is an owner decision (section 7).

## 0. Conventions

- `[TAG]` points to the source list in section 8. Every competitor claim carries one.
- Readiness percentages, parity counts and effort hours are **self-reported** by the authors
  (their ROADMAP files). They are marked `claimed`. None was checked here.
- `unverified` means stated, with no test, corpus or independent result in the material read.
- Stars and downloads are not evidence and are not used.
- Our statuses come from repo docs (`SUPPORT_MATRIX.md`, `BENCHMARKS.md`, `BUDGETS.md`,
  `REAL_WORKBOOKS.md`, `CROSS_SURFACE.md`, `M1_EXIT_GATE.md`, `COMPLETION_ROADMAP.md`) and
  `irondocuments-rs/src/ontology.rs`. They were not re-run. `not stated` means the docs read
  say nothing either way.

## 1. Repository facts

### 1.1 Competitors (GitHub API, 2026-11-06)

| Repo | Role | Licence files | Last commit (UTC) | Latest release | Open issues / PRs | Stage (own words) | Self-reported readiness |
|---|---|---|---|---|---|---|---|
| wordcraft | word processor | MIT and Apache-2.0 files [WC-LIC] | 2026-11-06 15:07 | v0.15.2, 2026-11-05 | 1,424 / 1,255 | alpha [WC-ROADMAP] | ~60% [WC-ROADMAP] |
| gridcraft | spreadsheet | MIT and Apache-2.0 files [GC-README] | 2026-11-06 13:59 | v0.16.1, 2026-11-05 | 910 / 908 | alpha [GC-ROADMAP] | ~50% [GC-ROADMAP] |
| deckcraft | presentations | MIT and Apache-2.0 files [DC-README] | 2026-11-06 14:00 | v0.15.1, 2026-11-05 | 383 / 395 | alpha [DC-ROADMAP] | ~55% [DC-README] |
| pdfcraft | PDF reader and editor | MIT and Apache-2.0 files [PC-README] | 2026-11-06 13:58 | v0.18.2, 2026-11-05 | 1,821 / 1,460 | alpha [PC-ROADMAP] | ~50% full Acrobat Pro [PC-ROADMAP] |
| designcraft | page layout | MIT and Apache-2.0 files [DS-README] | 2026-11-06 19:28 | v0.17.2, 2026-11-05 | 529 / 337 | pre-alpha [DS-ROADMAP] | ~47% [DS-ROADMAP] |
| craft-libs | shared Rust crates | MIT and Apache-2.0 files [CL-README] | 2026-11-06 15:54 | none | 101 / 195 | n/a | n/a |
| craft-ai-integrations | AI connection layer | MIT and Apache-2.0 files [CAI-README] | 2026-11-06 16:39 | none | 8 / 15 | "APIs still evolving" [CAI-README] | n/a |
| craft-extensions | themes and plug-in store | Apache-2.0 per API; README says MIT or Apache-2.0 [CX-README] | 2026-11-04 17:27 | none | 0 / 0 | "provisional and early" [CX-README] | n/a |
| craft-wiki | docs site (Astro) | **no licence file** (API 404) [CW-README] | 2026-11-06 19:27 | n/a | not checked | "many app guides are scaffolds" [CW-README] | n/a |
| artcraft | AI studio | Apache-2.0 per API [AC-README] | 2026-11-06 17:44 | not checked | not checked | n/a | n/a |

Open issue and PR counts are GitHub search totals on 2026-11-06. Themes are in 1.3.

### 1.2 IronDocuments (this repo, branch `irondocuments-spreadsheets-and-ontology`)

- HEAD `4d2dea1`, committed 2026-11-06. Working tree was clean when this task started.
- Crate `irondocuments-rs` 1.0.0, tag `v1.0.0`. npm `irondocuments` 1.0.0 (TypeScript, PDF only).
- Licence: AGPL-3.0-or-later (`LICENSE`, `LICENSE-AGPL.txt`).
- 17 detectable formats (`SUPPORT_MATRIX.md`).
- Reader app at `irondocuments-rs/apps/reader/`: desktop, WASM web build, and an Android project
  (`apps/reader/android/`). No iOS project (`BUDGETS.md`). `COMPLETION_ROADMAP.md` writes these
  paths without the `irondocuments-rs/` prefix.
- Agent surface: CLI `irondoc`, MCP server (`mcp.rs`), 30 machine invocations declared in
  `ontology.rs`, reader actions, WASM build.
- Roadmap state (`COMPLETION_ROADMAP.md`): Stage 0 unticked; Stage 1 partly (budgets proposed,
  not signed off); Stage 2 partly (cross-surface equivalence ticked); Stage 3 partly (ODS formulas,
  merges, structural edits; typed XLS not done); Stages 4 to 7 unticked.

### 1.3 Open-issue themes (first 8 to 40 titles per repo)

- **WordCraft:** pagination and header layout differing from LibreOffice; `.odt` header pictures;
  printing; Windows crashes and lost unsaved work; Linux display; Markdown export numbering. [WC-ISSUES]
- **GridCraft:** Save As without a file-name field; PDF export options; PivotTable fields; zoom;
  PDF table import requested. [GC-ISSUES]
- **DeckCraft:** system clipboard; picture crop; Wingdings symbols drawn as missing glyphs; Korean
  IME on macOS; full-screen playback at about 2 fps; a file-loss report (slides dropped on
  re-save). [DC-ISSUES]
- **PdfCraft:** text-editing and redaction edge cases; renderer wrong characters; print quality;
  digital certificates requested. [PC-ISSUES]
- **DesignCraft:** index export to EPUB and HTML; IDML frame-fitting loss; "Shared Libraries"
  requested. [DS-ISSUES]
- **craft-libs:** hardening (unbounded XML parse); font-catalog tests failing on Windows; a
  cross-app sync RFC (CraftLink) still open. [CL-ISSUES]

## 2. Per-app capture

### 2.1 WordCraft (word processor) [WC-README] [WC-ROADMAP]

- **Formats:** reads and writes `.docx`; opens legacy `.doc`; import and export for `.odt`,
  `.rtf`, `.html`, `.md`, `.tex`, `.txt`; PDF export with selectable text, links and bookmarks;
  page images. Writing `.doc` or `.pptx` is not claimed.
- **Features:** ribbon, styles, lists, tables, sections, pictures and shapes, TOC, footnotes,
  citations, track changes, comments, spelling (English and Polish), mail merge from CSV.
- **Maturity:** alpha. "97.0% of the ribbon and menu catalogue has commands" (own measure).
  The authors state that DOCX "has never been tested on real-world files" [WC-ROADMAP].
- **Performance:** one figure: paragraph re-layout about 1.4 ms in a 188-page document
  [claimed, unverified].
- **Platforms:** macOS, Windows, Linux, FreeBSD, web. No mobile. Native egui, not Electron.
- **Agent surface:** command ids; "422 commands" (README) or "433" (ROADMAP, 2026-10-10). CLI,
  MCP server (`execute`, `batch`, `inspect_document`, `render_page`, `save_document`), JSON
  control channel, macros. Headless MCP confined by read and write roots. No document AI features
  described.
- **Collaboration:** not stated. **Offline:** spelling works offline; no telemetry claim found.
- **Test and fidelity evidence:** `cargo xtask ci` (fmt, clippy, tests, layering, wasm). Test
  counts: about 800 (README) and 855 (ROADMAP). Layout fidelity self-estimated at 55%. An open
  issue reports pagination differing from LibreOffice [WC-ISSUES].

### 2.2 GridCraft (spreadsheet) [GC-README] [GC-ROADMAP]

- **Formats:** XLSX read and write, stated as round-tripping styles, formulas, dynamic arrays,
  tables, validation, charts, pictures, sparklines, pivots and print settings [claimed; no test
  cited]. CSV and TSV read and write. Legacy `.xls` opens values, formulas and number formats
  (not formatting). XLSB and ODS: saved values only. PDF export. No ODS export claimed.
- **Features:** 513 standard worksheet functions plus LET, LAMBDA, MAP, REDUCE, SCAN; dynamic
  arrays; structured references; 17 chart types; pivots; Flash Fill; data validation; form
  controls; equations; Python cells. Function coverage "96.6% measured" (own measure).
- **Maturity:** alpha, "about 50% ready for real work" [claimed]. Their own beta gates include
  "XLSX fidelity on a real-world corpus, with Excel opening our output without repair", "100 MB
  workbooks, 1M rows, multi-threaded recalc", and `.xls` import [GC-ROADMAP]. Not done per them.
- **Performance:** "fast", copy-on-write undo, incremental recalc, virtualised grid. No numbers
  found [unverified].
- **Platforms:** macOS, Windows, Linux, BSD, web. No mobile [GC-README].
- **Agent surface:** every command is drivable via JSON control channel (with real pointer and
  keyboard input), MCP (`read_range`, `write_range`, `set_cell`, `evaluate_formula`,
  `execute_command`, and others), and CLI (`eval`, `run`, `cat`, `commands`). No document AI.
- **Collaboration:** not stated (listed as a future item). **Offline:** "no licence server, no
  telemetry" [claimed].
- **Test evidence:** `cargo xtask ci`. The authors caution that function parity "is a parity
  inventory, not a count of working implementations" [GC-README].

### 2.3 DeckCraft (presentations) [DC-README] [DC-ROADMAP]

- **Formats:** `.pptx` open and save; native `.deckcraft`; PDF export (slides, notes, handouts);
  PNG, JPEG, animated GIF, outlines. Audio and video: MP3, AAC, FLAC, Ogg, WAV, H.264, HEVC, VP9,
  AV1 [DC-README].
- **Features:** masters and 11 layouts, 8 themes, sections, notes, 150+ shapes with connectors,
  tables, native charts, SmartArt basics, transitions including Morph, entrance, emphasis and
  exit animations, presenter view, rehearse timings, AutoRecover.
- **Maturity:** alpha, heading to beta. "84% of tracked features by breadth (92% of core, measured)"
  and "about 55% ready" [claimed]. Parity target: PowerPoint for Mac [DC-ROADMAP].
- **Performance:** not stated in the README. An open issue reports about 2 fps in full screen
  [DC-ISSUES].
- **Platforms:** macOS, Windows, Linux, FreeBSD, web. No mobile.
- **Agent surface:** "200+ commands with undo", CLI, JSON control channel, MCP with the same
  read and write confinement as WordCraft [DC-README].
- **Collaboration:** not stated; a read-only web host session is requested [DC-ISSUES].
- **Test evidence:** parity measured against a feature list, not a file corpus. No corpus of real
  `.pptx` files was found in the material read.

### 2.4 PdfCraft (PDF reader and editor) [PC-README] [PC-ROADMAP]

- **Formats:** PDF only. Open, render, search, edit, save (incremental update by default, atomic
  writes), page PNG export, `pdfcraft-cli` JSON tools. Office import and export are not present;
  "office-document-to-PDF and a .docx export that keeps layout" is listed as next [PC-README].
- **Features:** page organise, combine and split; bookmarks and page labels; comments (highlight,
  note, ink, text box, replies); interactive forms (fill and author, sandboxed JavaScript);
  passwords; redaction and sanitising; basic digital signatures; printing; accessibility checker;
  OCR on request. Listed as thin or missing: editing existing text (especially CJK and
  right-to-left), OCR beyond Latin, office conversion, Preflight and PDF/X, XFA forms.
- **Maturity:** alpha. "57% unweighted, 423 shipped and 75 partial of 808" features against an
  Acrobat Pro list (own tracker). About 50% ready for full Acrobat, about 66% for an essentials
  user [claimed].
- **Rendering:** pages drawn by the third-party `hayro` crate "while our own renderer is built"
  [PC-README].
- **Performance:** "opens instantly" [claimed]. "Quality has not yet been benchmarked side by side"
  [PC-README].
- **Platforms:** macOS, Windows (x64, x86, ARM64), Linux, FreeBSD, web. No mobile.
- **Agent surface:** the strongest of the five. One JSON-Schema tool table shared by CLI, MCP and
  the Rust API; `run` and `--script` with `--report`; opt-in MCP confined by `--root`; `--compact`
  MCP mode with about ten core tools plus `tool_search` and `tool_call`; desktop control channel
  on loopback with an owner-only control file [PC-README].
- **Collaboration:** not stated. **Offline:** "no account, no telemetry, no cloud" [claimed].
- **Test and fidelity evidence (self-reported):** "of the 983 pdf.js test files, 963 open and
  render cleanly, with 0 crashes"; 958 round trips succeed; output checked against hayro and qpdf
  in CI and poppler on demand. Fuzzing "still turns up crashes and hangs on hostile files"
  [PC-README].

### 2.5 DesignCraft (page layout; borderline) [DS-README] [DS-ROADMAP]

- **Formats:** native `.designcraft`; IDML import and export; INDD import (via `indd-utils`);
  editable `.pptx` export; PNG; PDF/X-4 and PDF/A-2b; EPUB; place SVG, PSD and PDF; text import.
- **Features:** spreads and parent pages, threaded frames, paragraph and character styles,
  Knuth-Plass composer, hyphenation, baseline grid, GREP find and change.
- **Maturity:** pre-alpha; "fails one of InDesign's core workflows" (threading text by hand).
  "About 80% feature breadth" [claimed].
- **Performance:** "typing in a frame repaints in under a millisecond" [claimed, unverified].
- **Platforms:** Windows, macOS, Linux, FreeBSD, web. No mobile.
- **Agent surface:** every menu item and gesture over JSON control channel and MCP [DS-README].
- **Test evidence:** "line breaks identical on screen and in PDF" [claimed]. No external corpus
  or independent PDF or IDML check found.

### 2.6 Shared libraries and AI layer

- **craft-libs** [CL-README]: MIT or Apache-2.0 crates. Relevant as architecture: `craft-pdf`
  (optional reader and guarded writer), `craft-atomic` (staged writes, directory fsync, fault
  injection), `craft-settings` (atomic saves, migrations), `craft-proof` (spelling, hyphenation),
  `craft-i18n`, `craft-print`, `craft-cms` (ICC colour), `craft-docpath` (refuses document-stored
  paths outside the local folder or share). Use by apps is claimed; no crate test results read.
- **craft-extensions** [CX-README]: plug-in and theme store, "provisional and early". Themes carry
  no code; plug-ins get no files, network or clock in v1 and an empty permissions list. Third-party
  publishing sits behind a feature flag no release enables. **The plug-in model is not shipped.**
- **craft-ai-integrations** [CAI-README]: one AI connection layer with connections, tool-to-model
  binding, consent and jobs. Adapters for OpenAI-compatible text and images, FLUX, Vertex Gemini,
  Seedance video, ArtCraft Omni, local ComfyUI and SAM 3. The README says no hosted service has
  been verified. Its focus is generative media. No document AI feature (summarise, extract, cite)
  appears in any office app.
- **craft-wiki** [CW-README]: Astro site at craft.wiki. Many app guides are scaffolds. **No licence
  file**, so its text cannot be reused.
- **artcraft** [AC-README]: AI studio, outside the office scope.
- **Shared architecture:** all five use engine-first workspaces with enforced layering, a swappable
  egui front end, and CLI and MCP on top (same pattern as ours). Each repo carries a clean-room
  rule. The ArtCraft name and logos are excluded from the code licence and must be removed from
  forks [WC-README, GC-README, DC-README, PC-README, DS-README].

## 3. Feature matrix

Our column is repo evidence. Competitor columns are README or ROADMAP claims. "not stated" means
the docs read did not say.

| Capability | IronDocuments | WordCraft | GridCraft | DeckCraft | PdfCraft | DesignCraft |
|---|---|---|---|---|---|---|
| Maturity | v1.0.0 tag; roadmap Stages 0 to 7, most unticked | alpha | alpha | alpha | alpha | pre-alpha |
| Self-reported readiness | not stated | ~60% | ~50% | ~55% | ~50% (full Acrobat) | ~47% |
| DOCX read | yes | yes | no | no | no | not stated |
| DOCX write | partial; refuses images, footnotes, some lists and merges | yes | no | no | no | not stated |
| XLSX read / write | yes / yes | no | yes / yes | no | no | no |
| XLS legacy read | yes; no typed cells, refused by `parse_workbook` | no | values and formulas, no formats | no | no | no |
| ODS read / write | yes / yes | no | import of saved values | no | no | no |
| ODT read / write | yes / no | import and export | no | no | no | no |
| ODP read | yes | no | no | no | no | no |
| PPTX read / write | yes / no | no | no | yes / yes | no | export only |
| DOC, PPT legacy | read; no write | `.doc` read | no | no | no | no |
| CSV, TSV | read; CSV write | CSV as merge source | read / write | no | no | no |
| Markdown, HTML, RTF, TXT, EPUB | read; Markdown and CSV write; HTML write one-way | `.md` `.html` `.rtf` `.txt` `.tex` read and write | no | no | no | EPUB export; text import |
| IDML / INDD | no | no | no | no | no | IDML read and write; INDD read |
| Native format | ADF: read, write, edit, op log | DOCX | XLSX | `.deckcraft` | PDF | `.designcraft` |
| PDF read and render | yes (display list) | not stated | no | no | yes (hayro) | yes (hayro, placed PDF) |
| PDF edit, annotate, forms | no | no | no | no | yes | no |
| PDF written from document | no | yes | yes | yes | yes (save) | yes (PDF/X-4, PDF/A-2b) |
| Presentation model | no | no | no | yes | no | export only |
| Spreadsheet functions | partial; unimplemented ones reported | n/a | 513 standard (claimed) | n/a | n/a | n/a |
| Charts | not stated | round-trip open [WC-ROADMAP] | 17 types | native | n/a | not stated |
| Track changes, comments | not stated | both | comments | comments | comments | not stated |
| Agent surface | CLI, MCP, reader actions, 30 declared machine invocations | CLI, MCP, control channel | CLI, MCP, control channel | CLI, MCP, control channel | CLI, MCP (`--compact`), control channel, Rust API | MCP, control channel |
| Receipts, idempotent retry, stale-base refusal | yes (`CROSS_SURFACE.md`, `M1_EXIT_GATE.md`) | not stated | not stated | not stated | not stated | not stated |
| Citation check by node | yes; chunks still positional | no | no | no | no | no |
| Cross-surface equivalence test | yes: library, CLI, MCP, native, WASM; zero open divergences | not stated | not stated | not stated | not stated | not stated |
| Collaboration | op log; no multi-user sync (Stage 7) | not stated | not stated | not stated | not stated | not stated |
| Offline, no telemetry | file-based; not audited | offline spelling | claimed | not stated | claimed | claimed |
| Desktop platforms | Windows exercised; CI and release workflows present | macOS, Windows, Linux, BSD | macOS, Windows, Linux, BSD | macOS, Windows, Linux, FreeBSD | macOS, Windows (x64, x86, ARM64), Linux, FreeBSD | Windows, macOS, Linux, FreeBSD |
| Web (WASM) | yes | yes | yes | yes | yes | yes |
| Android | project present; runs on emulator (`BUDGETS.md`) | no | no | no | no | no |
| iOS | none | no | no | no | no | no |
| Performance evidence | measured, desktop-ref only | one figure, claimed | "fast", unverified | none found | "not benchmarked side by side" | one figure, claimed |
| Fidelity evidence | 22-file real-workbook sweep, 0 round-trip differences, 5 disagreements; no independent-producer result for prose | "never tested on real-world DOCX" (own statement) | XLSX real-world corpus is an open gate | no file corpus found | pdf.js corpus 963 of 983 open, 0 crashes, claimed | no external corpus found |
| Licence | AGPL-3.0-or-later | MIT or Apache-2.0, trademark carve-out | same | same | same | same |
| Open issues / PRs | not checked | 1,424 / 1,255 | 910 / 908 | 383 / 395 | 1,821 / 1,460 | 529 / 337 |

## 4. Where they lead us today

1. **Write paths.** WordCraft writes DOCX and ODT and exports PDF. GridCraft writes XLSX and exports
   PDF. DeckCraft writes PPTX and PDF. DesignCraft writes PDF/X-4, PDF/A-2b and PPTX. We write DOCX
   (partial), XLSX, ODS, CSV, Markdown and ADF. We write no PDF and no PPTX.
2. **Presentations.** DeckCraft has a deck model, PPTX round trip, transitions, animations and
   slide show. We read PPTX only (`COMPLETION_ROADMAP.md` Stage 4b unticked).
3. **PDF editing.** PdfCraft edits annotations, forms and pages, and redacts. We render and search
   PDF only (Stage 4c unticked).
4. **Desktop product.** Each competitor has a native app with menus, ribbons, dialogs, shortcuts,
   print and a web build. Our reader is a shell with actions; Stage 6 is unticked.
5. **Packaging.** Signed installers and packages on each desktop platform. We have a tag and a
   release workflow; no artifact was checked here.
6. **Feature depth.** Their lists (styles, track changes, mail merge, pivots) are larger. Their
   counts are self-measured against Office, Acrobat and InDesign lists, so they are not comparable
   across products. We have no comparable user-facing feature set in any format.
7. **Users.** Their issue and PR counts are large (1.1). That is not evidence of quality, but it
   means they have many users reporting bugs. This repo has none of that feedback on record.

## 5. Where we lead (only what the repo evidences)

1. **Receipts and revision tokens.** Each transaction returns a receipt; the revision token is
   clock-free (schema 3); retries are idempotent; a stale base revision is refused without writing
   (`CROSS_SURFACE.md`, `M1_EXIT_GATE.md`). No competitor doc describes any of this.
2. **Cross-surface equivalence as a test.** One scenario runs through library, CLI, MCP, native
   reader and browser WASM, and all agree on receipts, revision tokens and content
   (`CROSS_SURFACE.md`: 14 steps, two lanes, golden file). Caveats: small scenario; the browser
   does not compare the log.
3. **Citations that can be checked.** `verify --node` checks a quote against recorded provenance
   and returns matched, drifted or unrecorded (`ontology.rs`; `COMPLETION_ROADMAP.md` 2a). Chunks
   are still positional, so this lead is partial.
4. **Declared capability manifest.** `ontology.rs` declares each machine invocation with refusals
   and reversibility. Reachability tests (Stage 5) are not done, so it is a declaration, not yet a
   checked contract.
5. **One engine for 17 formats read.** One reader covers PDF, Office, OpenDocument, EPUB, HTML,
   Markdown, CSV, RTF, text and ADF (`SUPPORT_MATRIX.md`). Each competitor centres on one or two
   families. Caveat: most reads have no loss statement.
6. **Refusal before write.** The DOCX writer refuses unsupported content, and the engine reports
   functions it cannot compute (`SUPPORT_MATRIX.md`, `REAL_WORKBOOKS.md`). PdfCraft also reports
   limits, so this is a matter of degree.
7. **Published performance at named scales.** Timings for 1M-cell sheets, persistence and
   compaction, including misses (`BENCHMARKS.md`, `BUDGETS.md`). Competitors publish few or none.
   Caveat: budgets are proposed and three rows miss them.
8. **Licence.** AGPL-3.0-or-later against their MIT or Apache-2.0. This is a difference in terms,
   not quality. It affects who may embed us.

Not leads: crash-safe saves (their `craft-atomic` and PdfCraft's atomic writes look comparable on
paper; behaviour not compared), honest status labels (all say "alpha"), and layering rules (same
pattern).

## 6. Prioritised "beat them" plan

Each gate needs a number from our own run. Copying a competitor's number does not satisfy a gate.
Items are ordered by value against sections 3 to 5.

### P0. Trustworthy baseline (Stages 0 and 1)
- **Why:** every later claim needs a clean tree, green CI and signed-off budgets.
- **Work:** tick Stage 0 items with evidence; enable branch protection on `master`; name the
  reference devices (low-ref, mobile-ref, wasm-ref) in `BUDGETS.md`; owner signs off the numbers.
- **Gate:** `BUDGETS.md` status is ACCEPTED with device names; every row has a measured value on
  desktop-ref and low-ref.

### P1. Public-corpus open and render rate (Stages 4c and 7)
- **Why:** PdfCraft publishes 963 of 983 pdf.js test files opening and rendering with 0 crashes
  [PC-README]. It is a public corpus, so the number is directly comparable.
- **Work:** run `compare_corpus` over the same corpus; publish open, render and crash counts and
  the failure list.
- **Gate:** at least 963 of 983 open and render with 0 crashes on desktop-ref; failure list
  published; run recorded with its commit hash.

### P2. DOCX fidelity with an independent producer (Stages 4a and 4d)
- **Why:** WordCraft says its DOCX is untested on real files [WC-ROADMAP]. We have a DOCX writer
  with a refusal list. Real evidence here is an opening.
- **Work:** at least 30 DOCX files from real producers (Word and LibreOffice, sources noted); read,
  write, reopen, and open the output in LibreOffice headless.
- **Gate:** every output opens in LibreOffice without error; every dropped or refused element is in
  the loss report; no silent text loss (paragraph text compared before and after); refusals happen
  before any file is written.

### P3. Spreadsheet at the budgets (Stage 3)
- **Why:** GridCraft lists 100 MB workbooks, 1M rows and multi-threaded recalc as beta gates
  [GC-ROADMAP]. Ours are measured, but three rows miss budget (`BENCHMARKS.md`): 10k scattered
  edits at 1M cells 74 s against 60 s; reopen at 1M 8.4 s against 5 s; compaction at 1M 66 s
  against 60 s.
- **Gate:** all three within budget on desktop-ref, then re-measured on low-ref after P0.

### P4. Typed XLS and a real workbook corpus (Stage 3)
- **Why:** GridCraft reads `.xls` values and formulas and lists full `.xls` import as open. We
  refuse BIFF because we have no typed cells (`SUPPORT_MATRIX.md`).
- **Gate:** the `REAL_WORKBOOKS` sweep imports BIFF with typed cells; zero refusals the docs do not
  explain; disagreements only where documented; Excel-authored files checked against Excel output
  (needs Excel, question 4), not only against cached values.

### P5. Presentations (Stage 4b): the largest gap against DeckCraft
- **Why:** DeckCraft reads and writes PPTX with a full deck model. We read PPTX only.
- **Work:** `Profile::Presentation` (or a recorded decision to reuse `SectionKind::Slide`); PPTX
  import with slide identity; PPTX export; loss report for unsupported animation, media and
  transitions.
- **Gate:** at least 20 real `.pptx` files: slide count, titles and text equal after import;
  exported PPTX converts in LibreOffice headless without error; every unsupported element is in the
  loss report.

### P6. PDF editing and PDF output (Stages 4c and 4d)
- **Why:** PdfCraft edits and redacts; WordCraft, GridCraft, DeckCraft and DesignCraft export PDF.
  We do neither.
- **Work:** annotations, form fill, page rotate, delete and insert through the command path; PDF
  output from the shared display list with embedded fonts, links and searchable text.
- **Gate:** each edit type opens in qpdf (`--check`) and pdf.js without error; `pdftotext` returns
  the expected text; unsupported edits are refused before any change (Stage 4c exit).

### P7. An agent surface that costs less to drive (Stage 5)
- **Why:** PdfCraft's `--compact` MCP mode exposes about ten tools plus discovery to save tokens
  [PC-README]. Our 30 machine invocations sit in one manifest; their tool-list cost is not measured.
- **Work:** measure the byte and token size of our MCP `tools/list`; add a compact mode with
  discovery tools; reachability tests in both directions; the Stage 5 demonstration (an agent using
  public tools only edits across formats and verifies from receipts).
- **Gate:** compact `tools/list` at or under a size target we set and record; every declared
  invocation reachable from CLI and MCP by test; the demonstration passes with no UI-only path.

### P8. Keep and extend the cross-surface lead (Stages 2b, 4, 6)
- **Why:** the clearest lead (5.2), and small today.
- **Work:** extend the scenario to presentation and PDF lanes once P5 and P6 land; add the desktop
  and Android shells.
- **Gate:** zero divergences on every canonical field for every lane on every surface.

### P9. Provenance that survives edits (Stages 2a and 5)
- **Why:** the citation check is the strongest differentiator in our docs and is partial.
- **Work:** move chunks and search hits to node ids; drift tests: an edit elsewhere leaves a
  citation `matched`; an edit inside it makes it `drifted`.
- **Gate:** drift tests pass for prose and sheets; no positional ids left (`IDENTITY_SURVEY.md`).

### P10. Collaboration after P0 to P9 (Stage 7)
- **Why:** no competitor shows multi-user sync, so this is a later differentiator.
- **Gate:** offline divergent-edit convergence tests for prose and sheets pass, including delete,
  style, formula and asset conflicts, with attribution kept (Stage 7, first two items).

### P11. Mobile proof (Stage 6)
- **Why:** none of the five ships mobile. Android is the lead to prove; iOS is unverified.
- **Gate:** an automated test opens, edits, saves and reopens a document on the Android emulator.
  The iOS gate waits for a macOS host and stays unverified until then.

### Not chasing
- Full ribbon, Acrobat or InDesign parity. Their own percentages are against lists they chose.
- Animation and video breadth (DeckCraft), typographic layout (DesignCraft), OCR in many scripts
  (PdfCraft).

## 7. Open questions for the owner

1. **Bar.** Do we measure "beat them" by their self-reported percentages (not comparable) or by
   external corpora and gates P1 to P4 (comparable)? This document assumes the second.
2. **v1 scope.** Are presentations (P5) and PDF writing (P6) in the first release, or after Stage
   4 with a stated subset? The Stage 1 first-release decision is unticked.
3. **Budgets.** Who names low-ref, mobile-ref and wasm-ref, and signs the `BUDGETS.md` numbers?
   Only desktop-ref has been measured.
4. **Independent producers.** Do we have Microsoft Office (COM or a runner) and LibreOffice on a gate
   host? Stage 4d asks for Office COM, LibreOffice, openpyxl and PDF.js. Without Office, Word and
   Excel claims stay at LibreOffice level.
5. **Licences.** Their crates are MIT or Apache-2.0; ours is AGPL-3.0-or-later. Combining
   permissive code into an AGPL work is a legal question, and no policy exists yet for consuming
   `craft-atomic`, `craft-pdf`, `craft-proof` or `craft-i18n`. This document imports nothing.
   Recommend a written decision before any import. `craft-wiki` has no licence and is not reusable.
6. **Trademark.** The Craft and ArtCraft names are trademarks with a carve-out. This document uses
   them only to identify the products. Confirm our copy never uses them as ours.
7. **Telemetry.** Three competitors (GridCraft, PdfCraft, DesignCraft) claim "no telemetry". Confirm
   our default telemetry posture before any matching line appears in our copy.
8. **Document AI.** No competitor office app ships document-level AI; their AI layer is for image
   and video. Is an LLM feature (summarise, extract, cite) in scope, or is the differentiator only
   "bring your own agent through MCP"?
9. **Mobile host.** Can we get a macOS host for the iOS gate (P11)?
10. **Branch order.** `COMPLETION_ROADMAP.md` Phase 0 asks for the merge order of
    `ns-onto-001-multi-surface`, `sovereign-frontier` and this branch. Not decided here.

## 8. Sources

Read on 2026-11-06 through the GitHub API (`gh`) and the repos' own files. The marketing sites
were not fetched.

| Tag | URL |
|---|---|
| WC-README, WC-ROADMAP | https://github.com/storytold/wordcraft ; https://github.com/storytold/wordcraft/blob/main/ROADMAP.md |
| WC-LIC | https://github.com/storytold/wordcraft/blob/main/LICENSE-MIT ; .../LICENSE-APACHE |
| WC-ISSUES | https://github.com/storytold/wordcraft/issues |
| GC-README, GC-ROADMAP | https://github.com/storytold/gridcraft ; https://github.com/storytold/gridcraft/blob/main/ROADMAP.md |
| GC-ISSUES | https://github.com/storytold/gridcraft/issues |
| DC-README, DC-ROADMAP | https://github.com/storytold/deckcraft ; https://github.com/storytold/deckcraft/blob/main/ROADMAP.md |
| DC-ISSUES | https://github.com/storytold/deckcraft/issues |
| PC-README, PC-ROADMAP | https://github.com/storytold/pdfcraft ; https://github.com/storytold/pdfcraft/blob/main/ROADMAP.md |
| PC-ISSUES | https://github.com/storytold/pdfcraft/issues |
| DS-README, DS-ROADMAP | https://github.com/storytold/designcraft ; https://github.com/storytold/designcraft/blob/main/ROADMAP.md |
| DS-ISSUES | https://github.com/storytold/designcraft/issues |
| CL-README, CL-ISSUES | https://github.com/storytold/craft-libs ; https://github.com/storytold/craft-libs/issues |
| CX-README | https://github.com/storytold/craft-extensions |
| CAI-README, CAI-ISSUES | https://github.com/storytold/craft-ai-integrations ; .../issues |
| CW-README | https://github.com/storytold/craft-wiki (published site https://craft.wiki, not fetched) |
| AC-README | https://github.com/storytold/artcraft (https://getartcraft.com not fetched) |
| Releases | https://github.com/storytold/<repo>/releases/latest |

## 9. What could not be accessed or verified

- **Not read:** competitor `docs/` folders linked from the READMEs (gaps, parity checklists, MCP
  and control-protocol docs); craft-wiki app pages; craft-libs crate READMEs; full issue lists.
  Claims that depend on them are `unverified`.
- **Not run:** no competitor app, test or benchmark was run; no artifact was downloaded.
- **Partial:** issue themes come from 8 to 40 sampled titles per repo; counts are search totals.
  Licence status is from API metadata and file presence, not full texts.
- **Our statuses** come from repo docs dated 2026-10-10 to 2026-11-06 and were not re-run.
- **Inconsistencies, not resolved:** WordCraft's command count (422 README, 433 ROADMAP) and test
  count (about 800 README, 855 ROADMAP).
