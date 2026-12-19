# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [2.2.0] - 2026-12-19

### Reader

- **Fit width is the default zoom** (`apps/reader`): documents open scaled to
  the window's width, on the desktop and in the browser. The zoom button
  switches between *Fit width* and *Fit page*, and shows the zoom level after
  zooming in or out, where a click returns to fit width. Agents get a
  `fit_width` command beside `fit_page`; the desktop automation state reports
  `zoom_mode` and `page_scroll`.
- **Scrolling within a page**: a page taller than the window scrolls with the
  mouse wheel and the ↑/↓ keys, with a slim scrollbar, and turns to the next or
  previous page past its bottom or top. Inline editing scrolls the line being
  edited into view.

## [2.1.0] - 2026-12-18

### Render engine completeness

- **Alpha soft masks & transfer functions** (`src/engine.rs`): implemented
  `SoftMaskKind::Alpha` reading fill/stroke alpha, image `/SMask`/alpha + `ca`,
  and `/TR` transfer functions across transparency groups.
- **Soft-masked strokes** (`src/shading.rs`, `src/engine.rs`): exact polyline
  clipping for both strokes inside masked transparency groups and direct page
  strokes under an active soft mask without double-stroking shared grid seams.
- **Text as a clipping path (`Tr` 4–7)** (`src/engine.rs`, `apps/reader/src/canvas.rs`):
  lazily extracts embedded Type 1, TrueType, CFF, Type 0 CID, Type 3, and
  standard-14 glyph outlines into device-space `RenderOp::Clip` polygons on `ET`,
  with polygon scanline fill clipping, polyline stroke clipping, and
  AABB-filtered image masking (retaining safe image-decline fallback when a font
  cannot be resolved).
- **Annotation appearance streams (`/AP /N`)** (`src/engine.rs`): aligns and
  paints visible annotation normal appearance streams (direct Form streams and
  `/AS`/`/V`-keyed subdictionaries for checkboxes and form widgets) via
  ISO 32000-1 §12.5.5, merges `/AcroForm /DR` default resources, surfaces stamp
  and widget images in `extract_page_textures`, skips `Hidden`/`NoView`/`Popup`
  annotations, and softens opaque `/BM /Multiply` `Highlight` fills for
  `src-over` painters.

### Prompt-injection defense & untrusted input bounds

- **Configurable `InjectionPolicy`** (`allow`, `warn`, `strip`, `block` with
  tunable font-size/margin/reason toggles and host-enforced floor clamping via
  `enforce_at_least`) wired through `Document`, `agent_ops`, CLI
  `--injection-policy`, and MCP `injection_policy`.
- **Configurable `ResourceLimits`** (`default` and `strict` presets plus
  per-dimension caps with host ceiling clamping via `clamp_to`) enforced across
  ZIP inflation (defeating lying-header bombs), OLE2 streams, format readers,
  PDF page trees, and typesetter pagination on CLI and MCP.
- **White-on-white & same-colour-on-fill detection** extended across `.odt`,
  `.odp`, `.rtf`, and `.doc` plus footnotes (`src/formats/odf/mod.rs`,
  `src/formats/rtf.rs`, `src/formats/legacy/{sprm,doc}.rs`, `src/doc.rs`),
  tracking run, highlight, paragraph, stylesheet, table-template, cell, shape,
  and slide/page fills with 100% recall on hidden payloads and 0% false
  positives across 38 clean real-producer fixtures.

### Document understanding, writers & pure-Rust OCR

- **Borderless & semi-bordered PDF table reconstruction** (`src/engine.rs`,
  `src/tables.rs`) with exact text-matrix advancement, `TJ` column-gap splitting,
  and hardened vertical-rule coverage.
- **Figure and caption linking & OOXML writers** across PDF (`src/figures.rs`),
  Word (`.docx`), PowerPoint (`.pptx`), and OpenDocument (`.odt`/`.odp`): linked
  DOCX/ODF captions, typeset table captions, DOCX figures and blockquotes, PPTX
  tables and captions, and a Stage 4d independent round-trip validation suite.
- **Pure-Rust OCR codec unification & MCP wiring** (`Cargo.toml`, `src/ocr.rs`,
  `src/engine.rs`, `src/main.rs`, `src/mcp.rs`, `src/ontology.rs`): dropped the
  redundant `image` and `fax` optional crates from `--features ocr` (`ureq`
  only), unified `decode_blob` on the crate's pure-Rust JPEG, JPEG 2000, CCITT
  G3/G4, JBIG2 (+ `/JBIG2Globals`), CMYK, and `/Decode [1 0]` decoders with a
  64 MP pixel cap and pure-Rust grayscale PNG encoding, resolved Form XObject
  nested scans, propagated backend errors, added `apply_ocr_results`,
  `irondoc ocr --pages/--force/--format text|json|markdown`, and the NS-ONTO-001
  declared MCP `ocr` tool with host-pinned `OcrServerConfig` SSRF refusal.

### Human & Agent UI studio polish

- **Promoted child-node editing (`apps/reader/`)**: select, edit, delete, and
  comment on promoted list items, table rows, and table cells by `NodeId`.
- **Desktop Reader (`apps/reader/src/`)**: added accent brand emblem matching
  the browser studio, search-loupe command bar pill, accent-guided command
  palette with keycap shortcut pills and `Agent` action badges, refined active
  tab framing, welcome card accent bar, and card-based Agent panel with a
  one-click jump to pending proposals.
- **Browser Reader (`apps/reader/web/index.html`)**: added hairline toolbar
  dividers, lightweight inline SVG action icons, `Ctrl+K` keycap hint,
  welcome hero capability strip, command palette keyboard legend and one-click
  JSON capability copy, and live `Agent API` readiness pill in the footer while
  preserving exact WCAG AAA contrast and keyboard contracts.
- **WASM Playground & Website**: modernized `irondocuments-rs/demo.html` into
  a dark/light adaptive 17-format WASM inspector (Markdown, tables, chunks,
  injection scan, scanned-page detection, timings), unified the folded-document
  SVG brand mark and `crates.io` link in `website/`, and updated metadata to
  v2.1.0.

### Reliability, CI & Release Engineering

- Hardened hosted CI workflows, deduplicated security workflows, and automated
  reproducible multi-platform Rust CLI binaries (`irondoc`/`idoc`), engine and
  reader WebAssembly bundles, npm tarballs, and `SHA256SUMS.txt` on `v*.*.*`
  tags (`.github/workflows/release.yml`).
- Added ADF backward-compatibility fixtures for minors 22 and 23 and isolated
  per-test temporary directories in `tests/adf_compat.rs` to eliminate parallel
  file-truncation races during CI runs.

## [2.0.0] - 2026-12-16

### Breaking changes

- Public Rust enums gained variants and public structs gained fields, and none
  is marked `#[non_exhaustive]`, so exhaustive `match` expressions and struct
  literals written against earlier source need updating. The enums are
  `adf::oplog::Change` and `command::Command`, which gained the comment, list
  item, table row and table cell operations and commands. The structs are
  `command::Transaction`, `command::ChangeSet`, `history::Entry`,
  `history::Item`, `proposal::Acceptance`, `sheet::Workbook` and
  `adf::oplog::CompactionRecord`.
- `sheet::Sheet::cells` is now a `CellStore` instead of a `Vec<Cell>`. It can be
  indexed, iterated and built from a `Vec<Cell>`, but has no `Vec` methods such
  as `push`, `retain` or `sort`.
- A file that holds a comment is written as ADF 1.21, one in which a list's
  items have been edited as 1.22, and one in which a table's rows or cells have
  been edited as 1.23. Ordinary edits reach these versions. Earlier builds
  refuse to open such files ("unknown operation tag").
- A workbook on the 1904 date system carries a flag that earlier builds do not
  read. They open the file without warning and show its dates on the 1900
  system, about four years off.
- CLI, MCP and reader edits are recorded under an actor for each device instead
  of the fixed actors 1 and 2, so workspace policies keyed by actor 1 or 2 no
  longer match them. When no local state folder can be found, CLI and MCP edits
  are refused and the desktop reader does not start.
- Merging two copies that use one operation id for different edits is now
  refused. Such merges used to succeed and silently lose one copy's edits.
- When a copy from an earlier build replaces a whole list or table that the
  other copy has split into items, the merge now reports a conflict where it
  used to report none.

### Merging copies and comment threads (ADF 1.21)

- Merge two copies of the same document with `irondoc merge`, the MCP
  `merge_documents` tool or the library. Edits made apart are combined, and
  edits that collide are reported. The merged file is always a new file.
- A merge report names what collided: a block, a cell, a delete against an
  edit, a style, a formula, a picture or a moved slide frame. Each conflict
  names the person or agent whose edit was kept and whose was overridden.
  Copies of different documents are refused.
- Each device now edits under its own identity, so copies edited on two
  machines merge with both sets of edits. The CLI and MCP keep this identity in
  the local, non-roaming state folder; `IRONDOC_STATE_DIR` moves that folder and
  `IRONDOC_REPLICA` pins the identity. The desktop, browser and Android readers
  keep their own. Reading a document never creates the file.
- Comment threads can be attached to a block, a cell range, a PDF region or the
  whole document, with replies, `@mentions`, citations and a link to a proposal.
  A thread whose block is deleted is marked orphaned. Use `irondoc comments`,
  the MCP `list_comments`, `add_comment`, `reply_comment` and `resolve_comment`
  tools, or the reader. Comments do not change the document's revision, and
  they survive compaction and merges.
- **Compatibility:** a file that holds a comment is stamped ADF 1.21. Earlier
  builds refuse to open it ("unknown operation tag"). Other files are written
  as before.

### Item-level editing of lists and tables (ADF 1.22, 1.23)

- New transaction commands edit inside a block: `edit_table_cell`,
  `insert_table_row`, `delete_table_row`, `edit_list_item`, `insert_list_item`,
  `delete_list_item`, `edit_nested_block` (quotes and frames), `edit_inline_run`
  and `set_block_style`. Each is undoable.
- The first edit to a list's items, or to a table's rows or cells, gives each
  item, row and cell an identity of its own. Two people editing different items
  or different cells, even in the same row, now merge with no conflict. Edits
  to the same item or cell still conflict, and the report names it.
- Undo works per item and per cell, and is not blocked by a later edit to a
  different one. Sending a whole list or table still changes only what
  differs.
- `set_table_attributes` sets a table's caption, header-row count and column
  widths without touching its cells. `set_block_style` sets a list's numbering
  and start number.
- Editor state lists the ids of items, rows and cells. `verify --node`, the MCP
  `verify` tool and comments accept them, so an agent can cite a single cell. A
  citation survives rows inserted above it and reports that the cell moved.
- When a copy edited by an earlier build replaces a whole list or table that
  the other copy has already split into items, the merge reports a conflict
  instead of dropping the older edit silently.
- **Compatibility:** a file in which a list's items have been edited is stamped
  ADF 1.22, and one in which a table's rows or cells have been edited is
  stamped 1.23. Earlier builds refuse to open them ("unknown operation tag").
  Lists and tables nobody edits keep the file's earlier version.

### Live sync relay

- `irondoc serve <FILE>` runs a relay on the local network (127.0.0.1:4180 by
  default). Connected peers exchange edits, which are checked before they are
  passed on, and refused if they belong to a different document.
- With `--token`, peers must present the pairing token, and others are refused
  with 401.
- Presence, and requests to cancel a running agent task, are relayed in memory
  only and never change the file. The browser reader shows who is present and
  offers a one-tap Cancel for an agent at work.

### Reviewing agent proposals

- Accept only some of a proposal's changes: the browser reader shows a
  checkbox per change, and the reader's `accept_proposal` takes
  `selected_commands`. The chosen changes apply as one undoable transaction.
- A proposal made against an older revision is still refused by default.
  `repreview_stale_proposal` (MCP and reader) shows whether later edits touched
  the same content and gives a fresh before/after. A reviewer can then accept it
  against the current revision; it is refused again if another edit landed in
  between.
- Transactions and proposals can carry a rationale. `transaction --rationale`
  and `style --rationale` no longer require `--propose`, and the rationale is
  kept in history and shown in receipts.

### Agent roles, safer queries and automation

- Workspace policies give agents a role (viewer, reviewer, research, drafting
  or formatting agent) limited to named sections, sheets and commands. The
  library enforces a policy on execute and propose. `irondoc policy`, the MCP
  `evaluate_policy` tool and the reader report what a role may do. Running
  macros is refused for every role.
- `search`, `chunk`, `text` and `markdown` (and the matching MCP tools) take a
  visibility policy:
  `visible` (the default) leaves out hidden text, hidden sheets, rows and
  columns, and off-page PDF text. `hidden` and `forensic` include them and mark
  the result as untrusted document data.
- `irondoc macros` and `irondoc links` (MCP and reader `inspect_macros` and
  `inspect_links`) list a file's macros, scripts and PDF actions, and its
  external links. Nothing is run and no link is fetched.
- Search, chunk and `state` results can be paged with `offset` and `limit` (at
  most 500 per page). Given an expected revision, search, chunk and verify
  explain why a result is stale: which transactions changed it, who made them,
  and whether the block moved.
- `irondoc automate` and the MCP `run_automation` tool run a plugin request
  against a versioned (1.0) manifest. A plugin is confined to the capabilities
  it declares, the workspace policy and the host's resource limits, and each
  request is audited.
- Library callers can set resource limits per call (input size, archive
  entries, pages, commands per transaction, export size), with a strict preset
  for untrusted uploads. A failed write when the disk is full leaves no
  partial file behind.
- `irondoc describe --format` also writes the capability description as
  N-Quads, as JSON-LD or as a short descriptor.

### Citations and receipts

- `verify --doc-id` (and `doc_id` on MCP and the reader) refuses a citation
  checked against a different document.
- The library reports a node's original imported text alongside its current
  text, whether it has been edited since import, who last edited it and how
  many times, including for deleted nodes.
- Transaction receipts say what an edit invalidated (sections, sheets, slides,
  pages, layout, search index) and what recalculation did.
- Library callers can cancel a running transaction, preview, recalculation or
  export; a cancelled call changes nothing.

### Templates

- Seven built-in templates: executive brief, technical spec, meeting notes,
  budget model, KPI tracker, pitch deck and research notebook. Spreadsheet
  templates arrive with working formulas, names, styles and frozen headers.
- `irondoc templates` lists them and `irondoc new --template <id> --output
  <path> [--param KEY=VALUE]` creates a document, never overwriting an existing
  file. MCP offers `list_templates` and `create_from_template`, and the browser
  reader has a template gallery.

### PDF, ODT and ODP export

- `convert --to pdf`, MCP `convert` and the reader write PDF 1.7 with
  searchable text, vector graphics, JPEG and PNG pictures, links and document
  information. The PDF is untagged, and text outside the Western (WinAnsi)
  character set is written as `?`.
- `convert --to odt` and `--to odp`, MCP `convert` and the reader write
  OpenDocument text and presentations: formatted text, links, headings,
  nested and task lists, tables with merged cells, pictures with alt text,
  footnotes, slide frames and speaker notes.
- Before exporting, the reader's `preview_export` lists what each format will
  drop or refuse, and the export dialog shows these as warnings or blockers.
  Export responses carry the same list.

### Spreadsheet depth

- `irondoc structural_edit` and the MCP `structural_edit` tool insert or delete
  rows and columns. Formula references, merges, names, frozen panes, sizes,
  hidden flags and styles follow. `--preview` and `--propose` work as for
  other edits.
- Recalculation after an edit only reevaluates the formulas that depend on
  it. Large sheets edit much faster: on a million-cell sheet, 10,000 scattered
  cell writes take tens of milliseconds instead of about a minute.
- New functions: `ERROR.TYPE`, `NORMSDIST` and `NORM.S.DIST`.
- The 1904 date system is read from XLSX, XLS and ODS workbooks and kept in
  XLSX, ODS and ADF. Date functions and displayed dates follow it.
- **Compatibility:** earlier builds open a 1904-date ADF workbook but show its
  dates on the 1900 system, about four years off.
- The desktop grid draws font sizes, indents, vertical alignment and the
  standard indexed colors, and the status strip notes anything lost on import.

### Accessibility

- High Contrast Light and High Contrast Dark themes (7:1 contrast or better) on
  the desktop and in the browser. The browser also follows the system's
  contrast, forced-colors and reduced-motion settings.
- Screen readers can read the page text on the desktop and in the browser, and
  hear page, zoom and theme changes.
- The browser reader adds a Readable text view (Alt+R) that reflows the
  document, Read Aloud (Alt+S) with speed control, text scaling up to 175%,
  wider text spacing, a skip link and labeled landmarks.

### Browser workspace

- Open several documents in tabs, with a prompt before closing unsaved work,
  a recent-documents list and multi-file drag and drop.
- Ctrl/Cmd+K opens a command palette and Ctrl/Cmd+P a print preview. The edit
  history is shown as a timeline, and views adapt to the document: page,
  readable, outline, cells, slides and PDF inspector.
- A refreshed toolbar with a light/dark switch, a welcome page, a two-column
  editor and review queue, and an export dialog. The desktop reader's status
  bar shows unsaved changes and the number of pending proposals.
- Reader capabilities now report a runtime interface version (1.0).

### Android reader

- Opening and rendering pages no longer block the screen; a 17 MB PDF opens
  without freezing the app.
- The reader opens files shared from other apps, such as "Open with" from the
  Files app.

### History compaction

- Compact a document's history from the desktop File menu. The compacted copy
  is written beside the document, which is left unchanged.
- After compaction, `verify --node` reports a node deleted before the
  compaction as deleted, and similarity search keeps the vectors of chunks
  whose text did not change.

### Usage telemetry now reaches the server

- Usage telemetry now works. Before this release, the TypeScript library posted
  its own JSON format to `https://telemetry.nervosys.ai/v1/events`. That address
  returns 404, so every event was lost. The Rust tools sent nothing.
- `irondoc`/`idoc`, `irondoc mcp` and the desktop reader now send opt-out usage
  telemetry. Each report is an OTLP/HTTP JSON trace sent to
  `https://telemetry.nervosys.ai/v1/traces` with a token for the install, which
  the install requests once from `/v1/register`. A report contains:
  - the command, MCP tool or reader action that ran, and whether it succeeded;
  - the input and output format ids and a size bucket;
  - the version, OS, CPU architecture and locale;
  - a random install id;
  - once per run, Basic device and network data: OS version, CPU model and
    core counts, memory rounded to whole GiB, and the connection type
    (`wired`, `wifi`, `cell`).

  It never contains document content, file names, paths, arguments or error
  text, or a name, hostname, serial number or other identifier besides the
  random install id. The server, though, records the IP address each report
  comes from and the country it resolves to. Reports are sent from a
  background thread. A CLI command waits at most 1 second for its report, and
  a failed report never changes an exit code. The Rust tools use the shared
  NERVOSYS client, `irontelemetry`, rather than a client of their own.
- The TypeScript library uses the same protocol under Node: registration, then
  OTLP traces with the install's token. In browsers and Deno it never sends.
- Turn telemetry off with `IRONDOCUMENTS_NO_TELEMETRY=1`,
  `IRONDOCUMENTS_OFFLINE=1` or `DO_NOT_TRACK=1`. It is also off whenever `CI` is
  set. In the TypeScript library, `Telemetry.enable()` no longer overrides an
  environment opt-out.
- The new `telemetry` cargo feature is on by default. Build with
  `--no-default-features --features cli` to leave it out. The library API never
  sends anything, and the WebAssembly, Android and iOS builds don't include
  telemetry. See README "Privacy & Telemetry".
- `SECURITY_AUDIT.md` called telemetry opt-in and off by default. That was wrong
  and is now corrected.

### Fixed

- Merging two copies that reused the same operation ids for different edits
  lost one copy's edits without reporting a conflict. Such merges are now
  refused with a message naming the reused id.
- The relay's refusals (401 for a missing token, 413 for an oversized body)
  now reach the client instead of a connection reset on Windows.
- In the desktop reader, a heading, style or insert button could act on the
  wrong block after an agent inserted a block above the selection. The
  selection now follows its block, and acts on nothing if the block is gone.
- PDF figure and table captions are read with their whole number (`Figure 2-1`,
  `Table 2.1`, `Table 20a`), so tables in one chapter no longer collide.
  Sentences that mention a figure are no longer taken for its caption.
- Spreadsheet cells with built-in date or number formats showed raw serial
  numbers in the reader. They now show formatted values.
- Android's next and previous page buttons always went to page 2 or page 1.
- In the browser, an unsaved tab's label overflowed narrow windows at large
  text sizes.

### Maintenance

- ADF backward-compatibility fixtures, written by the command-line tool of each
  format version's own era, check that every version still reads as it did,
  saves cleanly and takes an edit.
- New end-to-end tests drive an agent through MCP and the CLI across prose,
  spreadsheets and slides, and check that merges converge in either order.
- Faster single-cell transactions and history compaction on large workbooks;
  native builds use RustCrypto SHA-256. The reader caps its page-image cache
  at 64 MiB.
- Updated `serde_json` to 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650) and
  pinned patched `glob` and `minimatch` versions; `npm audit` reports none.
- Moved to Jest 30 and ESLint 9 with a flat config.
- A self-hosted CI runner runs the Rust and Node checks; CodeQL findings in
  the local development servers were fixed; the dependency security workflow
  installs packages before auditing them; a timing test allows for
  unoptimized builds.
- Dependency updates: actions/checkout 7, actions/setup-node 7,
  actions/upload-artifact 7, gitleaks-action 3, trufflehog 3.97.1 and
  protobufjs 7.6.6.
- The NS-ONTO-001 vocabulary is compiled into the `irondocuments` crate as
  `ontology::ns_onto` instead of being a separate package reached by a path
  dependency. The public path is unchanged.
- The CLI's `--version` and `info`, the `describe` output and the MCP server
  report the crate's own version instead of a fixed `1.0.0`.


### Reader polish and parity

- Browser, Android, and iOS reader chrome follow the platform's light or dark
  preference using the desktop Office colors.
- The desktop palette keeps every keyboard-selected command in view. View >
  Reduce motion steadies the editing caret. The browser's Open and Search
  controls work from the keyboard.
- The desktop reader exposes labeled controls and command palette actions to
  native assistive technology through AccessKit.
- The CLI and MCP can search the text of an original PDF.

### PDF annotations (ADF 1.20)

- Drag to highlight a PDF region or click the page to place a note. Save the
  overlay as ADF to keep the annotations, their history, and the exact source
  PDF together.
- Use the review queue to propose adding, updating, or removing annotations
  through the CLI, MCP, and reader actions.

### Typst markup conversion

- Markdown, HTML and text conversion recognize common Typst markup, including
  headings, emphasis, lists and raw blocks. Diagnostics name unsupported syntax.
- Structured prose can export to the Typst subset. Typst source exports keep
  their exact bytes, and agents propose source edits for human review.

### Notes workspace (ADF 1.19)

- Create notebooks with named sections and pages. Write notes in the shared
  page editor, check off tasks, add page tags, and search across the notebook.
  Ctrl+Alt+N adds a page to the current section.
- The CLI and MCP can create notebooks, read their hierarchy, and search page
  titles, tags, and content. Agent edits use the review queue.
- Export a note page or a notebook section to Markdown or HTML from File.
  The CLI and MCP accept stable page and section IDs for these exports.
- Notebook files use ADF 1.19 and require a reader with notebook support.

### Slide frames and PowerPoint export (ADF 1.18)

- A slide can hold frames: boxes at a stated position holding text, a picture or
  a table. `insert_block` adds one and the new `place_frame` command moves or
  resizes it as one undo step, on the CLI, MCP and the reader. The reader's
  `get_slides` reads each frame's position back.
- The reader's slide view picks a frame, moves and resizes it by dragging or with
  the arrow keys, adds a text box, edits its words and deletes it.
- `convert --to pptx`, MCP `convert` and the reader's "Export as PowerPoint"
  write titles, text, pictures, frames and speaker notes. Tables, quotes,
  dividers, page breaks, hidden text, highlighting and picture captions are
  refused by name, so a deck holding one cannot be exported yet.
- **Compatibility:** an ADF file that holds a frame, as content, as a proposed
  change or in its history, is stamped 1.18. Earlier builds refuse to open it
  ("unknown block tag"). Other files are written as before.

### Cell looks in the reader grid

- Numbers show in their number format, text and numbers align as the cell says
  (or as a spreadsheet does by default), wrapped text wraps, and borders are no
  longer covered by neighbouring cells.
- The desktop reader displays bold and italic text, including in the grid.
- The ribbon's scroll arrows no longer go dead after scrolling past the end.

### Worksheet order, visibility and sizes (ADF 1.17)

- New commands, on the CLI, MCP and the reader: `move_sheet`, `set_sheet_hidden`
  and `resize` (row heights and column widths). Each is undoable.
- The reader has Move sheet, Hide sheet, Unhide sheet, Row height and Column
  width buttons, and draws rows and columns at their sizes.
- **Compatibility:** an ADF file that holds one of these edits is stamped 1.17.
  Earlier builds refuse to open it ("invalid sheet operation"). Other files are
  written as before.
- XLSX export no longer writes a column with no stated width as width zero.

### Browser grid keyboard navigation

- Added merge-aware arrow movement, Home/End and visible-window corner shortcuts with a single Tab stop and visible focus.
- Navigation skips hidden gaps, preserves logical position across merges and refuses movement while a draft is pending.

### Browser merged-grid presentation

- Workbook merges now display actual row/column spans with headers, clipped-view labels and explicit unavailable anchors.
- Merged regions remain read-only; invalid/incomplete geometry is labeled, and inspected covered-cell data is rendered safely as text.

### ODS merge preservation

- Added bounded rectangular merge import/export and native persistence with exact covered-cell marker validation.
- Refuse overlapping ranges, missing anchors and covered modeled data instead of silently discarding content; merged regions remain read-only in the browser.

### ODS fixed-decimal formats

- Added ODS export and typed reimport preservation for `0` through six fixed decimal places, including formatting-only empty cells.
- Simple numeric data styles are resolved from package styles; unsupported format codes and richer cell styling remain refused.

### Typed literal ODS import

- Supported literal ODS workbooks now reopen as editable typed cells across the shared runtime, preserving types, whitespace, links, sparse positions and hidden content.
- Added bounded repeat expansion and visibility-style inheritance, with explicit typed-import refusals for unsupported styles, formulas and structures.
- Browser edit/undo/redo and native save/reopen retain transaction history; unsupported ODS files remain available through document reading.

### Literal-cell ODS export

- Added bounded OpenDocument spreadsheet output for literal typed cells, hyperlinks and worksheet/row/column visibility across shared reader, browser, CLI and MCP conversion surfaces.
- Unsupported formulas, formats and workbook structures are refused explicitly. ODS reopening remains document reading; typed ODS editing is unfinished.

### Unified browser exchange export

- Added a single export panel for XLSX, CSV, DOCX, Markdown, HTML and plain text, with format limitations and review before delivery.
- CSV supports selecting a visible worksheet; shared export responses include snapshot revisions.
- Download and file-picker delivery preserve native unsaved state, history, recovery, pending save tokens and uncommitted drafts.

### Browser rectangular range drafts

- Added bounded tab-separated range paste with literal, typed-value and explicit formula modes, and whole-cell range clearing.
- Range batches reuse revision-bound review/apply and atomic history; paste retains formats and links, while hidden/merged/incomplete ranges are guarded.

### Browser workbook editing

- Added bounded sparse workbook inspection with explicit hidden-content access.
- Added a cell grid, A1 navigation and typed cell drafts with before/after transaction review, formula recalculation, stale revision refusal and undo/redo.
- Value edits preserve number formats and links; explicit clearing removes the entire cell. Merged cells remain read-only in this UI.


### Browser autosave recovery checkpoints

- Shared checkpoint/restore actions preserve native history without clearing unsaved state or invalidating save-delivery tokens; restore validates schema, checksum, revision, and size.
- Browser dirty work is checkpointed to IndexedDB with restore/discard controls, separate page-instance records, metadata-only listing, and explicit storage budgets.
- Atomic storage failures retain prior checkpoints and pending edits. Confirmed delivery clears only the current/restored record, preserving other tabs' recoveries.
- Committed snapshots retain IDs and undo/redo after reload; guaranteed crash/power-loss durability and native/mobile autosave remain unfinished.

### Browser save delivery acknowledgement

- Shared reader actions prepare frozen native save bytes with a token, revision, and checksum, then separately acknowledge or cancel delivery. Preparation keeps pending edits unsaved.
- Stale/superseded/unknown tokens are refused; duplicate acknowledgements cannot clear subsequent edits. One prepared snapshot is retained per session.
- Browser saves acknowledge completed write streams or request explicit download confirmation; cancelled/failed writes and stale callbacks retain pending edits.
- Legacy `WebReader.save()` now prepares bytes without clearing dirty state and exposes its token through `save_token()`. Browser open refuses to replace dirty sessions.

### Native reader save targets and conflict recovery

- Desktop controls and native reader agents share retained save paths and open/last-save content baselines. Opened ADF files save to their own paths; imports use sibling `.adf` files.
- Guarded saves refuse intervening disk changes and existing unowned destinations. Failed writes preserve source bytes, history, saved markers, format, pending edits, and destination tracking.
- Native save-as to an absent path preserves local edits after conflict and updates the current destination. Serialized output is validated before writing and session state is acknowledged only after successful replacement.
- Opening or creating another document is refused while unsaved edits remain. Browser saves continue to return bytes; save-as picker UI and export guards remain outstanding.

### Guarded native transaction output

- CLI/MCP transaction commits acquire nonblocking cooperative destination locks before reading their source; contending writers are refused without document replacement.
- Destination existence and chunked content fingerprints are checked after staging/flush and before rename. External changes cause refusal and staging cleanup while preserving newer work.
- Locks use persistent hidden sibling files ignored by Git; guarded destinations and lock paths refuse symlinks. Previews and edit-state queries create no lock files.
- Cooperative guards do not prevent the final verification/rename race with programs ignoring locks; desktop/export adapters remain atomic-only.

### Durable idempotent transactions

- Shared runtime, reader, CLI, and MCP transactions accept optional actor-scoped idempotency keys, persisted with request fingerprints and receipt details in native history.
- Recognized retries retain original operation/transaction IDs, report `replayed: true` and the current revision, and append no edits even after reopen, later work, or undo.
- Key reuse with different commands/base revisions, invalid keys, keyed no-op batches, unauthorized calls, and divergent merged key records are refused atomically.
- Reader retries retain clean saved state; CLI/MCP retries against the committed native file preserve its bytes. Keyed reader undo/redo requires an explicit transaction ID.

### Semantic transaction preview diffs

- Reader, CLI, and MCP previews expose one shared structured diff of net block and typed-cell changes, with complete before/after content and explicit absence.
- Repeated edits are combined by identity/address; restoring the initial modeled content produces no diff while retaining operation receipts and history.
- Block diffs include root indexes; cell diffs retain formulas, formats, hyperlinks, and cached values. Undo/redo previews use the same reporting path.

### Durable transaction undo/redo

- Every nonempty runtime commit records a native transaction group with inverse/redo edits and modeled-state fingerprints. Receipts expose the transaction ID separately from content operation IDs.
- Undo/redo append compensating edits and survive native reopen. Restored blocks keep their IDs and ordering; cell undo restores full values/formulas/formats/caches and removes newly created cells.
- JSON history decoding preserves exact floating-point cell values, covered by native save/reopen and undo regression tests.
- Divergent later work on touched content is refused atomically. Unrelated edits remain intact and consecutive undo/redo works after restoration.
- Reader history queries, revision-aware agent actions, desktop buttons, and existing CLI/MCP transaction paths share this behavior.
- ADF 1.4 adds restore/clear/history operation tags. History metadata is compressed and bounded to 64 MiB decoded per record. Legacy ADF files remain readable; older decoders cannot replay new tags.

### Shared CLI/MCP editing lifecycle

- Headless engine editing shares history initialization, request decoding, actor assignment, and command execution with the reader.
- CLI `state` and `transaction` provide revision-aware inspection, previews, and explicit native ADF commits. MCP offers equivalent `edit_state`, `preview_transaction`, and `execute_transaction` tools.
- File edits preserve original import provenance and append history, so edited quotations report drift after reopening.
- Commits use atomic output; MCP confines both source and destination paths. Stale and invalid requests and out-of-root outputs leave files unchanged.
- Reader initialization now reports corrupt native history instead of silently replacing it. Existing agent attribution is retained across file edits.

### Transaction previews and revision correctness

- Shared transaction previews validate and calculate proposed prose/cell changes without modifying live history, actor records, cells, or reader dirty state.
- Reader `preview_transaction` returns proposed content and receipts and uses the same authority and staging code as commit.
- Revision tokens now include a SHA-256 fingerprint of complete canonical history. Merging older unseen operations invalidates stale requests even when the largest operation ID stays unchanged.
- Reader transaction schema 2 refuses old operation-ID-only revision tokens; clients must query a fresh revision. ADF wire encoding is unchanged.
- No-op batches no longer register actors. Preview staging avoids a redundant copy of the entire history/workbook.

### DOCX exchange

- Shared DOCX output now supports prose headings, paragraphs, character styles, hidden runs, hyperlinks, line/page breaks, simple lists, and tables with horizontal spans.
- CLI, MCP, reader protocol, and desktop export use the same writer. Binary output requires an output path on CLI/MCP and returns bytes through the portable reader protocol.
- Unsupported modeled content is refused explicitly. Images, footnotes, complex lists, vertical table merges, authored page geometry, and original package preservation remain unimplemented.

### Workbook editing and exchange

- Atomic typed transactions support cell assignment and explicit recalculation, changed-cell receipts, revision checks, rollback, and calculation warnings.
- ADF 0.3 stores typed cell operations; workbook sessions replay saved edits and merged history without dropping formulas or cached values.
- The unified reader creates documents, workbooks, and presentations. Desktop export writes a file; browser save returns the serialized bytes.
- Shared CSV/XLSX writers are available through reader, CLI, and MCP conversion. XLSX preserves modeled formulas, values, number formats, hyperlinks, names, merges, panes, visibility, and widths. Unmodeled charts, drawings, macros, pivots, and package parts are not preserved.
- Local reader, CLI, and MCP output uses staged atomic replacement. Failed reader writes restore the unsaved state.

### Shared block-editing runtime

- Runtime `NodeId` now backs the existing `OpId` alias without changing the ADF operation wire encoding.
- Typed block transactions validate actor authority, insertion anchors, live targets, and base revisions before committing an atomic batch. Receipts name operation IDs and changed node IDs; refusals explain `because`.
- Reader UI and agent block mutations use the same executor. `get_blocks` includes a revision, and `execute_transaction` accepts that revision plus typed commands. The reader capability description declares the new action.
- Reader `insert_block`, `replace_block`, and `delete_block` now return `Result`; callers must handle refusals rather than assuming an invalid edit succeeded.
- Native documents replay their first-section block log when opened through the engine. Repeated saves retain earlier changes, clean saves add no segment, concurrent operations below the saved clock are retained, and newly joining actors keep attribution.
- Native files without a log seed editable history. Multi-section imports retain later sections instead of duplicating their content into the first section.
- Edits refresh derived layout. Text search uses current content; the ADF API rejects embedding queries when the persisted embedding index describes an older snapshot.

Block editing still addresses the first section. Structural workbook transactions, model-wide identity, undo, additional exchange writers, and complete interface editing remain tracked in `docs/implementation/IMPLEMENTATION_COMPLETION_PLAN.md`.

### Added

#### NS-ONTO-001 conformance (`irondocuments-rs/src/ontology.rs`)

The engine now declares itself under the company capability standard, so what
it does, what a caller must hold to ask, and whether an autonomous caller
should are three stated facts rather than three inferences from a command name.

- **A manifest** declaring 26 capabilities with effect, authority,
  agent-safety, reversibility, refusals and evidence; the concepts they return;
  the three surfaces they are reachable on; and `unmapped` naming what this
  declaration leaves out — `.ods`/`.xls` cell reading, spreadsheet writing, VBA
  execution, the deliberately small formula library, and the argument parser's
  own `help`.
- **Evidence is real here rather than nominal.** NS-ONTO-001 defines evidence
  as the command that re-derives a claim independently, which is exactly what
  `verify` is, so `search` and `chunk` declare it with the command that checks
  their output.
- **The vocabulary is vendored** at `irondocuments-rs/vendor/nervosys-ontology`
  rather than depended on across repositories. NS-ONTO-001 §7.1 makes the copy
  the delivery mechanism: re-vendoring brings new normative clauses in as
  failing tests here, which is the earliest they can be learned without
  watching the hub. A path dependency on a sibling checkout was tried and
  removed — CI checks out this repository alone, so it built on a developer's
  machine and nowhere else. The copy is compiled into this crate as the module
  `ontology::ns_onto`, because crates.io refuses path dependencies;
  `scripts/revendor-ontology.sh` re-vendors it, and its own tests run with the
  crate's.
- **A conformance test** (`tests/ontology.rs`) holding the declaration to the
  running product in both directions: every declared invocation must be
  reachable on the surface it claims, and every entry point the engine serves
  must be declared or named in `unmapped`. It reads the command line from the
  binary's own `--help` and the tools from the MCP tool table, so neither is a
  list maintained beside the code.

### Fixed

- **`sheet` and `recalc` were unreachable over MCP.** They were added to the
  command line and to the `describe` ontology and not to the tool table, which
  is how agents actually reach this engine, so the entire spreadsheet surface
  was invisible to them. Found by the conformance test above on its first run.
- The command line and the MCP server now load a workbook through one function
  (`agent_ops::workbook_of`) rather than two implementations of the same
  question.


#### ADF profiles, and the spreadsheet profile (`irondocuments-rs/src/sheet.rs`)

ADF now says in its header what *kind* of document it holds, so one container
and one extension cover the document types an office suite needs. Format
version 1.2.

- **`Profile` in the header** — `document` (the default, and what every file
  written so far is) or `spreadsheet`. It occupies the word the v1.1 header
  reserved, so existing files read back as `document` and a v1.1 reader opens a
  v1.2 file with the chunks it does not know skipped. An unrecognised profile
  from a future build is carried rather than rejected.
- **A spreadsheet model** — sparse cells sorted by `(row, column)`, each with a
  typed value (number, text, boolean or one of the seven spreadsheet errors),
  the formula behind it *and* the result the source cached, its number format,
  and its hyperlink. Plus merges, frozen panes, column widths and defined
  names.
- **Two chunk kinds** — `Workbook` (the directory: sheet names and defined
  names) and `Sheet` (one worksheet's cells). Listing a workbook reads the
  directory and nothing else; opening one sheet decodes one chunk.
- **`.xlsx` imports as cells**, keeping what the text reader discards: the type
  of every value, the `<f>` element it used to skip, and the number format that
  is the only thing distinguishing a date from its serial number.
- **`irondoc sheet <file>`** — read a spreadsheet as cells, in text or JSON,
  whole or one sheet at a time. Reads `.xlsx` directly and `.adf` under the
  spreadsheet profile. Listed in the `describe` ontology.
- **`convert --to adf` imports a spreadsheet as cells** rather than as a table
  of text, through the CLI and the MCP surface alike.
- **Retrieval and provenance at row granularity** — a search hit names the
  sheet and the row, and `verify` checks a quoted row against what was
  imported, so a figure taken from a spreadsheet is as checkable as a sentence
  quoted from a report.
- **Hidden sheets, rows and columns are kept in the cells and kept out of the
  text.** Dropping them would make a conversion silently lose part of the
  workbook it read; rendering them would surface what the author concealed.

#### Recalculation (`irondocuments-rs/src/calc.rs`)

A formula evaluator, so a stored formula can be checked rather than only
displayed.

- **`irondoc recalc <file>`** reports cells whose stored result no longer
  follows from their own formula. Nothing is written back — overwriting the
  cached values would destroy the evidence that they had drifted. Listed in the
  `describe` ontology.
- **Dependencies decide evaluation order**, not position, so a total above its
  inputs is as correct as one below them.
- Arithmetic with the usual precedence (`^` right-associative), comparisons,
  `&`, percentages, absolute and sheet-qualified references, ranges and defined
  names; functions `SUM`, `PRODUCT`, `AVERAGE`, `MIN`, `MAX`, `COUNT`,
  `COUNTA`, `IF`, `IFERROR`, `AND`, `OR`, `NOT`, `ABS`, `SQRT`, `INT`, `ROUND`,
  `LEN`, `LEFT`, `RIGHT`, `MID`, `UPPER`, `LOWER`, `TRIM`, `CONCAT`, `NA`.
- **Cycles are reported, not resolved**; the cell keeps its cached value. An
  unknown function is `#NAME?` and the rest of the sheet still computes. A
  formula that will not parse is reported rather than swallowed. Nesting past
  64 deep is refused rather than overflowing the stack.
- Numbers compare with a relative tolerance, so a workbook storing `0.3` for
  `0.1 + 0.2` is not reported as drifted.

Not implemented: `.ods` and `.xls` still take the text path rather than
producing cells. Nothing writes `.xlsx` back out; ADF remains the only format
this engine writes. The function library is small by design — anything outside
it answers `#NAME?`.

### Added

#### ADF — the Agentic Document Format (`irondocuments-rs/src/adf/`)

The engine's own binary format, and the only one it writes as well as reads.
Designed for retrieval and agent editing rather than for a printer:

- **Seek, don't scan.** A 64-byte header and a fixed-stride chunk table; a
  section, page, asset or embedding is found by offset. Opening a large
  document to answer a question about one page touches three chunks.
- **The index travels with the document.** Retrieval chunks, an inverted term
  index and optional embeddings live *in* the file, so a document is
  searchable the moment it opens and the index cannot drift from its content.
- **Provenance.** Every imported block keeps a content hash and its source
  document, page and bounding box. A quotation is reported as matching,
  drifted, or unrecorded — never guessed.
- **Append-only CRDT edit log.** Concurrent human and agent edits merge by set
  union (block granularity, RGA ordering, last-writer-wins by Lamport clock).
  Every operation records its author, including whether it was a model.
  Appending an edit to a large document writes the edit, not the document.

Detection, `formats::parse` and the CLI all accept `.adf`; `irondoc convert <file>
--to adf --output out.adf` writes it.

#### The reader app (`irondocuments-rs/apps/reader/`)

An agentic-first document reader and editor built on
[Dewey](https://github.com/nervosys/Dewey), NERVOSYS's Rust GUI framework.

- Reads all 17 formats; edits and round-trips ADF; exports Markdown, HTML, text.
- **One command vocabulary.** The desktop UI, the browser, Android and any agent
  all call the same 12 actions through one `Session`. A capability cannot exist
  for one caller and not the others.
- **Agent surface is an ontology**, not a chat box: Dewey's `OntologyRegistry`
  plus `execute_action`, discoverable with `irondoc-reader --capabilities`.
- **Platforms.** Desktop (egui) and Android (JNI, three ABIs) run; mobile web
  runs as a wasm bundle; iOS compiles but has not been built or run — that
  needs macOS.
- Page painting is shared: `paint_page` emits through Dewey's `Painter`, and
  each platform either rasterises it directly or replays a recorded form of it.

### Changed

- `Format` gained an `Adf` variant; `irondoc convert` gained an `adf` target and
  now writes bytes rather than text.
- `irondocuments-rs` is now a Cargo workspace, with the library as its root
  package and the app as a member.

### Security

Remediation of the 2026-08-11 audit (CVE/CVSS, MITRE ATT&CK, NIST FIPS 140-3,
CMMC 2.0 Level 2).

- **MCP file access is confined to a set of roots.** The server previously read
  and wrote any path the process could reach while the *model* chose that path,
  and a document can carry text arguing for a particular one — a confused deputy
  holding its operator's privileges. `irondoc text <any file>` returned the bytes
  verbatim (ATT&CK **T1005**) and `convert --output` silently overwrote an
  existing file (**T1565.001**). The default root is now the working directory
  the operator chose to serve from; `APDF_MCP_ROOTS` sets the list and `*`
  disables confinement deliberately. Enforcement is by canonicalization, so
  `..` traversal and symlinks planted inside a root are both refused. The CLI
  is deliberately unchanged — a person running it already has a shell.
- **ADF provenance and integrity now use SHA-256 instead of FNV-1a.** FNV has
  no collision or preimage resistance, so a fabricated citation could be made
  to report as `Matches`; provenance rows carry a full 32-byte digest and the
  stride grows 48 → 64 bytes (`VERSION_MINOR` 0 → 1, no migration — ADF is
  unreleased). FNV-1a was deleted rather than kept for cheap cases.
- **Production dependency CVEs cleared: 26 → 0**, including the critical
  `protobufjs` arbitrary code execution (GHSA-xq3m-2v4x-88gg), by upgrading the
  OpenTelemetry SDK from 0.57/1.30 to 0.221/2.10. SDK 2.x replaced the
  `Resource` class with `resourceFromAttributes`; both spellings are accepted,
  and a failed OTEL start now warns instead of silently falling back to no-op,
  which is how such a break disables audit records unnoticed.
- **CI hardening.** Re-enabled the three security workflows, which had been
  `disabled_inactivity` since 2026-08-04, leaving CodeQL, Trivy, Semgrep,
  gitleaks and TruffleHog configured but not running; fixed the TruffleHog step
  that made every one of those runs fail (base and head were both `master` on a
  push); pinned `trivy-action@master` and `trufflehog@main` to commit SHAs; and
  added `permissions: contents: read` to `ci.yml` and `rust.yml`.

### Fixed

- **PDF text is now drawn with the document's own fonts.** The renderer used a
  substitute face, whose advances differ from the document's, so runs ran into
  one another and sentences overlapped. `/FontFile` programs are now decoded
  into glyph outlines and rasterised, which is what PDF.js and Okular do and
  the only way the page matches: correct letterforms, real italics, and
  spacing that is the document's rather than an approximation. Fonts that are
  not embedded — the standard fourteen — still fall back to laying the run out
  and fitting it to the width the document reserved.
- **PDFs could not be converted to ADF, and opened as an empty document in the
  reader.** `Document::semantic()` is `None` for PDF by design — it carries
  geometry, not authored structure — and every caller that took that option and
  gave up silently excluded the format the project is named after. `convert
  --to adf` refused it outright, the reader's block view came up empty, and
  in-app search found nothing. `Document::semantic_view()` now derives a
  semantic view from page geometry via the existing `layout` heuristics,
  borrowing where the structure was authored so formats that carry real
  structure never have inference substituted for what the author wrote.
- **Every keyboard shortcut in the reader fired twice.** The backend reports a
  key pressed and released; `handle_event` matched on the code alone, so one
  press of Right advanced two pages.
- The reader showed "Untitled" for documents that name themselves in container
  metadata, such as most PDFs.

- **The `apdf` / `irondocuments` CLI could not start when installed.** `cli.js`
  launches `cli.ts` through `tsx`, but `tsx` was declared nowhere in
  `package.json` — it worked only where an extraneous copy happened to be
  present. It is now a real dependency. `cli.js` also resolves it through
  Node's module resolution instead of a hardcoded
  `<pkg>/node_modules/tsx/dist/cli.mjs`, which missed whenever npm hoisted the
  dependency to the top level, i.e. in every real installation.
- The CLI integration suites had failed on CI since 2026-06-04 with
  `spawn tsx ENOENT` for the same reason: `npm ci` installs from the manifest,
  so it pruned the undeclared tsx.
- Two tests failed on Node 18, which the above had masked. `File` only became
  a global in Node 20, so the test mock now takes it from `node:buffer`
  (exported there since 18.13) when the global is absent. The library is
  unaffected — it uses `File` only as a type.

### Upstream (Dewey)

Three additions, all as default trait methods so existing backends are
unaffected: `Painter::fill_path` / `stroke_path` / `draw_image` (with an
`ImageData` type), and `Model::execute_action`, which lets an agent *act* on an
application rather than only inspect it.

### Native desktop recovery checkpoints

- Checkpoint dirty desktop revisions separately from confirmed saves, using bounded atomic native records and cooperative store locking.
- Restore latest or selected records explicitly with checksum/history validation; retain dirty state and independent-window checkpoints.
- Expose native recovery listing, selection and discard; preserve prior records on lock/budget/write refusal and report failures in desktop status.

### Mobile save delivery lifecycle

- Keep mobile edits dirty until a completed host write is acknowledged; expose token-bearing delivery through JNI, C, Swift and Kotlin adapters.
- Guard unsaved mobile opens, refuse malformed parameters, and freeze compatibility size/fill save bytes without acknowledging persistence.
- Write Android app-private copies atomically with sync/read-back checks, and iOS app Documents copies atomically before separate sharing.

### Mobile persistent recovery

- Persist dirty mobile drafts through the shared bounded atomic native recovery store without acknowledging document saves.
- Configure app-private recovery from JNI/C platform entry points; expose checkpoint status, listing, explicit restore/discard and background flush hooks.
- Preserve previous records and pending edits on storage refusal; keep independent session checkpoints and clear only owned records after confirmed saves.
- Keep unreadable checkpoint headers visible by ID for explicit discard while refusing untrusted checkpoint size accounting.

### Browser human block editor and review

- Add new-document and Markdown block drafting with read-only previews, explicit apply/discard, stale-revision refusal and undo/redo.
- Route human and agent clients through one executor while preserving host-selected user/agent attribution and exact reviewed retryable requests.
- Protect pending drafts during lifecycle replacement, show safe before/after summaries, and reject unsupported browser identifier ranges.

## [1.0.0] - 2026-04-01

### Added

#### Core Library (`irondocuments.ts`)
- **Streaming-First Architecture**: `streamText()`, `streamSemanticChunks()` for memory-efficient processing
- **AI-Native Design**: Semantic chunking, structural analysis, embedding provider interface
- **Canvas Rendering**: PDF-to-canvas with text, images, vector graphics, form XObjects
- **Complete Extraction**: Text, images, forms, annotations, metadata
- **Zero Dependencies**: Single TypeScript file, no runtime deps
- **Web Worker Support**: CPU-intensive operations offloaded to workers
- **Memory Management**: Configurable limits, lazy loading, automatic cleanup
- **Multi-format Export**: Text, HTML, Markdown, JSON, aPDF

#### PretextLayout Engine
- Native multiline text layout (inspired by [pretext](https://github.com/chenglou/pretext))
- Grapheme-aware line breaking via `Intl.Segmenter`
- CJK support with per-character breakable segments
- Canvas/OffscreenCanvas measurement with LRU cache (10K entries)
- Server-side heuristic fallback when canvas is unavailable

#### PDF Writing & Modification
- Incremental save (append-only, preserves signatures)
- Page management: insert, delete, reorder
- Annotation persistence: text, highlight, link annotations
- Digital signature preparation and application
- PDF/A compliance validation and XMP metadata generation

#### AI & RAG Enhancements
- Embedding generator with custom provider interface
- Vector store helper for semantic search indexing
- Document differ for PDF comparison
- Summarization pipeline (extractive, no external services)
- Structured data extraction (invoices, papers, resumes)

#### aPDF Binary Format (v1.1)
- Custom binary container: `%aPDF-1.1` magic, JSON metadata + PDF data
- LZ77 compression with full round-trip fidelity
- Security: 2GB size caps, bounded metadata, `JSON.parse` safety
- CLI support: `irondoc generate -i paper.pdf -o paper.apdf`

#### Ontology & Agent Discovery
- `IronDocuments.describe()` returns full JSON-LD ontology
- `IronDocuments.getCapabilities()` organized by category
- `IronDocuments.getMethodSignatures()` for code generation
- `IronDocuments.getWorkflows()` — 16 pre-built workflow templates
- Instance-level `pdf.describeDocument()` for loaded documents

#### Unified Agentic Ingestion
- `pdf.ingest(options?)` — single call returns metadata, structure, semantic chunks, and stats
- `pdf.streamIngest(options?)` — streaming NDJSON variant (header → chunks → footer)
- `IronDocuments.describeForAgent(format?)` — full introspection payload (ontology + tools + schemas + guidance)
- `IronDocuments.getToolSchemas(format)` — OpenAI, Anthropic, and generic function-calling schemas
- `IronDocuments.getMCPManifest()` — MCP server manifest for MCP-compatible agents
- `IronDocuments.getJSONSchemas()` — JSON schemas for all library types
- CLI `irondoc ingest` command with `--ndjson`, `--include-text`, `--chunk-size` flags
- CLI `irondoc tool-schema` command with `--tool-schema openai|anthropic|generic|mcp`
- 34 tool definitions, 43 JSON schemas, skill handler for agentic workflows

#### Rust CLI (`irondocuments-rs/`)
- Native `apdf` binary (801 KB release build, opt-level "z", LTO, stripped)
- 10 commands: `text`, `meta`, `annotations`, `outline`, `images`, `chunk`, `all`, `describe`, `info`, `generate`
- `irondoc describe` outputs full JSON-LD ontology (673 lines)
- Parser: annotation extraction, recursive outline parsing, font name detection
- 10 Rust tests, zero warnings

#### OpenTelemetry Integration
- `@opentelemetry/api` integration in `Telemetry` class
- Lazy resolution — activated only when OTEL packages are present
- Span emission for tracked operations; counter and histogram metrics
- Standalone `otel.ts` module for full SDK bootstrap
- `.env` / `.env.example` for OTEL configuration
- Graceful degradation to no-ops when OTEL is unavailable

#### Website
- Next.js 15.3 + React 19.1 + Tailwind CSS 4.1
- Shiki 4.0 syntax highlighting for all code examples
- Dark/light theme support

#### Theme Toggle & Modern UI
- Built-in dark/light mode for PDF viewers
- Theme persistence via localStorage
- Responsive design with auto-fitting viewers

#### Interactive Demos
- Full PDF viewer (`demos/pdf-viewer.html`)
- Render engine demo with sidebar controls
- Theme toggle showcase
- API explorer with interactive examples

#### Developer Experience
- CLI: `apdf` / `irondocuments` commands via npm bin
- TypeScript examples in `examples/` (8 scenarios)
- Jest test suite: **950 tests** across 25 suites — all passing
- GitHub Actions CI on Node 18/20/22
- Automated release workflow with npm provenance

### Security

Three comprehensive security audit passes (25+ total fixes):

#### Pass 1 (12 fixes)
- SSRF protocol validation on `fromUrl()`
- Path traversal prevention in file operations
- Replaced `Math.random` with cryptographic PRNG
- XSS sanitization in HTML export
- ReDoS-safe regex patterns
- Prototype pollution protection in object merging
- Bounded streaming (max buffer sizes)
- Recursion depth limits in PDF object parsing
- aPDF metadata size limits
- Error message information disclosure prevention
- Fixed duplicate TypeScript exports (TS2484)

#### Pass 2 (13 findings, 10 code fixes)
- SSRF private IP blocking (RFC 1918, link-local, loopback)
- HTTP redirect validation (limit count, block protocol downgrade)
- Telemetry endpoint exfiltration prevention
- YAML frontmatter injection sanitization
- CSV formula injection prevention in exports
- PKCS#7 padding oracle mitigation (constant-time validation)
- aPDF v1.0 entry size limits
- `JSON.parse` safety wrappers
- Demo DOM XSS fixes (input sanitization)
- Worker URL validation (same-origin, blob/data only)

#### Pass 3 — 4-Framework Audit (CVE, MITRE ATT&CK, NIST FIPS 140-3, CMMC 2.0 Level 2)
- CLI path traversal hardening (`validateOutputPath()` on all write operations)
- `crypto.getRandomValues()` for all ID generation (replaced remaining `Math.random` usage)
- ReDoS guard with 64-char limit on user-supplied regex
- Regex special character escaping for whole-word search
- Security headers in `server.cjs` (`X-Content-Type-Options`, `X-Frame-Options`, `Referrer-Policy`)

### Technical Specifications

- **Node.js**: >= 18.0.0
- **TypeScript**: 5.9.3
- **Tests**: 950 across 25 suites
- **License**: AGPL-3.0-or-later
- **Architecture**: Single file (`irondocuments.ts`), optional `otel.ts` module
- **Browser Support**: ES2022+

---

For more details about any release, please see the [GitHub releases page](https://github.com/nervosys/IronDocuments/releases).
