# Reader GUI plan: one app, four workspaces

Status: plan only. No code changed. Written from a read-only survey of
`irondocuments-rs/apps/reader` and `irondocuments-rs/src` on branch
`irondocuments-spreadsheets-and-ontology` (2026-11-10).

Owner feedback: "The GUI looks terrible. It should be an all-in-one document
editing app for text/Markdown/Typst/PDF/Word documents, Excel/spreadsheets,
OneNote/notes, and PowerPoint/slide decks."

Short answer: the engine already has a usable model for documents and
spreadsheets, and a partial one for slides. It has no notebook model, no Typst,
no PDF or PowerPoint writer, and no PDF editing. The desktop GUI is a viewer
with one editing action (delete block) and a fixed-position toolbar. The web
surface (`apps/reader/web/index.html`) already does more editing than the
desktop. The plan below starts from the desktop shell, because it is the
surface the owner is judging, and ports the web's editing flows into it.

---

## 1. What exists today

### 1.1 Desktop shell (`apps/reader/src/main.rs`, 1126 lines)

- Framework: eframe 0.31 via the Dewey crate (`deweygui`, pinned to rev
  `5906d29`, `Cargo.toml`). Window is fixed at 1400x800 (`main.rs`, `main()`).
- One document at a time: `App.session: Option<Session>`. There are no tabs.
- `Pane` enum (`main.rs:28-34`): `Page`, `Outline`, `Search`. Switching panes
  swaps the whole central area.
- Toolbar (`view_toolbar`, `main.rs:558-676`): a single row of 14 fixed-width
  `Constraint::Length` columns, with labels such as `Page [p]`, `Outline [o]`,
  `Search [/]`, `Prev`, `Next`, `Save [s]`, `New doc`, `New cells`,
  `New slides`, `Export`, `Undo`, `Redo`, `Recover`. This is the layout the
  owner is reacting to: no icons, no grouping, no hierarchy, shortcut hints
  stuck into labels, and buttons that do not reflow.
- Outline pane (`view_outline`, `view_outline_actions`, `main.rs:678-790`):
  a list of blocks, one "Delete block" button, one "Export .md" button, and a
  selection label. Nothing else can be done to a selected block.
- Search pane (`view_search`, `main.rs:791-821`): a text input and a result list.
- Status line is a plain string in `App.status`; there is no status bar.
- Buttons are hand-rolled. Dewey does not dispatch clicks, so `button()` records
  each rectangle in `App.buttons` and `handle_event` matches clicks against it
  (`main.rs:455-506`).
- Keyboard (`handle_event`, `main.rs:462-472`): arrows and PageUp/PageDown for
  pages, `+`/`-` zoom, `/` search, `o` outline, `p` page, `s` save, `r` recover.
  No modifier shortcuts (no Ctrl+S, Ctrl+Z, Ctrl+K). Undo/redo have no key.
- `Event::TextInput(text)` maps to `Msg::SetQuery(text)` (`main.rs:~500`),
  which assigns the query. Check whether typing replaces or appends before
  relying on the search box (see G0 checklist).
- Input sources: command-line path (`main()`) and file drop (`Event::FileDrop`).
  There is no open dialog, no save-as dialog, and no file picker.
- Save: `Session::save_file(None)` (`session.rs:1009`) writes to the opened path,
  and for a new document writes `document.adf` in the current working directory.
- Export: `Msg::Export` (`main.rs:~398`) writes `document.{ext}` in the
  working directory, with a fixed name. Targets offered in the UI: `xlsx` for
  workbooks, `docx` otherwise, plus `.md` from the outline.
- Open while dirty and New while dirty are refused with a status message
  (`main.rs:197-200`, `main.rs:~316`). There is no per-document dirty state to
  consult, because there is only one document.
- Autosave (`autosave.rs`), recovery (`recovery.rs`, `App.recovery`), and
  checkpointing (`checkpoint_current`) exist and are tested in `main.rs` tests.

### 1.2 Canvas and rendering (`apps/reader/src/canvas.rs`, 4406 lines)

- `paint_page(painter, list, transform, textures, fonts)` (`canvas.rs:523`)
  draws a display list through Dewey's `Painter` trait: fills, strokes,
  clipping, glyphs, and images. `Transform::fit` (`canvas.rs:32`) scales the page
  into the area at the session zoom.
- Glyphs come from the document's embedded fonts (`glyphs.rs`, `FontSet`), with
  substitution for named but unembedded faces (`glyphs.rs:142`). Rasterised
  glyph and image textures are budgeted by pixel area (`Session::textures`,
  `session.rs:286`).
- Display lists come from the typesetter (`Document::display_list`,
  `document.rs:388`): a laid-out page for flow documents, or the PDF's own
  content stream for PDFs. Formats with no geometry return an error, and the
  page area says "This page has no geometry".
- `canvas.rs` has no theme code. Colours are the Dewey defaults, and the
  page is painted in the document's own colours.
- The registered widget for the page is `DocumentCanvas`, with agent id
  `page_canvas` (`main.rs:view_page`).

### 1.3 Session and editing (`apps/reader/src/session.rs`, 2298 lines)

- Creation (`Session::create`, `session.rs:121`): kinds `document`,
  `spreadsheet`, `presentation`. Presentation creates a single `Slide` section
  with no blocks.
- Opening: `Session::open_file`, `open_with_hint`. Format detection is in
  `irondocuments/src/detect.rs`.
- Block edits, all through the op log and undoable:
  `insert_block` (`:662`), `replace_block` (`:673`), `delete_block` (`:684`),
  `merge` (`:699`), `undo_or_redo` (`:741`), `apply_commands` (`:765`).
- Workbook edits: `apply_commands` with cell and row/column commands; formulas
  are recalculated and logged.
- Proposals (agent-suggested edits the person accepts or rejects):
  `proposals` (`:569`), `propose_transaction` (`:583`), `accept_proposal`
  (`:603`), `reject_proposal` (`:627`), `withdraw_proposal` (`:648`).
- Sections: `prose_sections()` (`:1073`) returns per-section editability. A
  workbook is one editable section with no blocks.
- Search: `search` (`:420`) and `search_similar` (`:447`, semantic, needs
  embeddings).
- Export: `export(to)` (`:1122`) writes CSV (one sheet), Markdown, HTML, or
  text. `export_xlsx`, `export_ods`, `export_docx` (`:359-378`).
- `verify_node` (`:474`) checks that a search hit's text is still at its node.
- Attribution (`attribution`, `:380`): who wrote a node, and whether it was an
  agent.

### 1.4 Agent actions (`apps/reader/src/actions.rs`, 2218 lines)

- 37 action names are listed in `ACTIONS` (`actions.rs:24-62`): create, open,
  open_bytes, search, search_similar, verify, get_blocks, get_revision,
  get_workbook, get_cell_region, execute_transaction, preview_transaction,
  preview_block_edit, undo, redo, insert_block, replace_block, delete_block,
  goto_page, save, prepare_save, acknowledge_save, cancel_save,
  recovery_snapshot, restore_recovery, recover_file, compact, export,
  list_proposals, preview_proposal, propose_transaction, set_style,
  accept_proposal, reject_proposal, withdraw_proposal, history_conflicts,
  capabilities.
- Every action calls the same `Session` method the buttons call. This is the
  rule that keeps the agent and the GUI on one implementation. A GUI feature
  should go through the same `Session` method, and only then get a widget.
- `set_style` and its read-back exist (`actions.rs:954`, tests at `:1532`).
  Nothing in the desktop GUI calls them.
- `ontology.rs` (reader, 266 lines) registers the action vocabulary with
  Dewey's ontology registry so an agent can call `query_ontology`. The
  company ontology in `irondocuments-rs/vendor/nervosys-ontology` is separate.

### 1.5 Crate: formats, models, writers

Formats (`irondocuments-rs/src/detect.rs:29-65`, 17 variants): PDF, DOCX,
PPTX, XLSX, ODT, ODS, ODP, DOC, XLS, PPT, EPUB, RTF, HTML, Markdown, CSV, Text,
ADF.

| Format | Read | Edit (in ADF) | Write / export | Notes |
|---|---|---|---|---|
| PDF | yes (`engine.rs`, display list) | no | no | No PDF writer or incremental update exists. `SUPPORT_MATRIX.md` says "edit: no". |
| DOCX | yes (`formats/ooxml/docx.rs`) | partial | yes (`writer_docx.rs:340`) | Writer refuses images and footnotes (`writer_docx.rs:142, :342`). Opening a Word file and saving writes ADF, not Word. |
| XLSX | yes (`formats/ooxml/xlsx.rs`) | partial (cells) | yes (`writer.rs:82`) | Charts, pivots, macros are not in the model and are lost. |
| ODS | yes (`formats/odf/workbook.rs`) | partial | yes (`writer_ods.rs:366`) | |
| ODT | yes | partial | no | `SUPPORT_MATRIX` does not mark a writer. |
| PPTX | yes (`formats/ooxml/pptx.rs`) | not verified | no | Shape geometry preservation is not confirmed in this survey. |
| ODP | read path present | no | no | |
| PPT (legacy) | yes (`formats/legacy/ppt.rs`) | partial | no | |
| DOC / XLS (legacy) | yes | partial | no | |
| Markdown | yes (`formats/text.rs`) | partial | partial (`doc.rs:948` `to_markdown`, `doc.rs` `to_html`) | Footnote support is inconsistent between `text.rs:12-13` and `text.rs:1047`. Confirm before claiming. |
| HTML | yes (`formats/html.rs`) | partial | `to_html` | |
| CSV | yes | via workbook | yes (`writer.rs:25`) | |
| Text | yes | partial | via `semantic.text()` | |
| EPUB, RTF | yes | partial | no | |
| ADF | yes, native | yes (`editing.rs:105`, op log) | yes (`adf/write.rs`) | The only native format. |

Models (`irondocuments-rs/src/doc.rs`):

- `SemanticDoc` holds `sections: Vec<Section>`. `Section` (`doc.rs:~48-60`)
  has `kind`, `title`, `blocks`, `notes: Vec<Block>` ("speaker notes, presentations
  only"), and `page_size`.
- `SectionKind` (`doc.rs:65-73`): `Flow`, `Slide`, `Sheet`. There is no notebook,
  page, or frame kind.
- `Block` (`doc.rs:116` onward): Heading, Paragraph, List, Table, Quote, Code,
  Figure, Divider, PageBreak, and others. Paragraphs carry `align` and `indent`.
  There is no positioned shape, text box, or ink stroke.
- Workbook model (`sheet.rs`): `Workbook`, `Sheet`, cells, merges, hidden rows
  and columns, formulas (`formula.rs`, `odf_formula.rs`), and styles
  (`cell_style.rs`: `StyleTable`, `set_cell_style`, `set_row_style`,
  `set_column_style`, `resolved_style`). Cell styles are in the model and in ADF
  (`adf/styles.rs`) and survive ODS and XLSX export (commits `06372c0`,
  `9f379c3`).
- Typesetter (`typeset/`, `layout.rs`): flow layout for documents. It is not
  known from this survey whether a `Slide` section is laid out as one page with
  positioned content. It is treated as "one slide on one page, flowed" until
  checked (G6 checklist).

### 1.6 Does not exist (verified by search)

- **Typst.** No references in `irondocuments-rs/src` or `apps/reader`.
- **Notes or OneNote model.** Hits for "onenote" or "notebook" are in
  `html.rs`, `legacy/ppt.rs`, and `odf/workbook.rs` and are incidental. There is
  no notebook, section-of-pages, ink, or stroke type.
- **PowerPoint writer.** No `writer_pptx`. Reading exists; writing does not.
  ODP writing does not exist either.
- **PDF writer and PDF editing.** `editing.rs:105` saves ADF only. Nothing
  writes PDF, and no annotation layer exists.
- **Slide layout model.** A slide is a `Section` with `kind: Slide` and flowed
  blocks. There are no shapes, frames, placeholders, masters, or transitions.
- **Desktop UI for:** proposals, cell styles, history conflicts, compaction,
  sections, search-by-similarity, verify, the agent activity feed, or the
  ontology. All exist as actions or `Session` methods, and none has a widget.

### 1.7 The web surface is ahead of the desktop for editing

`apps/reader/web/index.html` (777 lines) plus `editor.js`, `workbook-editor.js`,
`proposals.js`, `recovery.js`, `autosave.js`, `export.js`, `grid.js`,
`range-draft.js` provide, by button label:

- "Edit document blocks", "Edit workbook cells" (with a cell grid, `grid.js`),
  Preview changes / Apply draft / Discard draft for edits, "Preview paste",
  "Preview clear range", Undo, Redo, Save, Export with a "Prepare export /
  Write export / Confirm download saved" flow, "Compact history", recovery
  restore and discard, "Proposed by agents" with accept and reject.
- Its CSS sets dark variables at `:root` (`--bg: #1b1b1f`, `--accent: #4a9eff`)
  and `color-scheme: light dark`, with no `prefers-color-scheme` block (count 0).
  It is effectively dark-only.

The web flows are the reference for the desktop's editing and review model.
Some of its JavaScript is pure logic (`range-draft.js`, `proposals.js`,
`autosave.js`) that could be mirrored as Rust tests rather than re-implemented.

### 1.8 Mobile

- Android: `apps/reader/android/app/src/main/java/ai/nervosys/irondoc/`
  (`MainActivity.kt`, `PageView.kt`, `Reader.kt`), JNI via `jni` crate.
- iOS: `apps/reader/ios/Reader/` (`AppDelegate.swift`, `PageView.swift`,
  `Reader.swift`, `ViewController.swift`). Built as a static library.
- Both read through the portable core (`session.rs`, `actions.rs`). The mobile
  UIs are outside this plan's first stages. See `MOBILE_` notes in
  `apps/reader/*/README.md`.

---

## 2. Verdict on the current GUI

- It is a page viewer with a delete button, a search box, and an export that
  writes to a fixed file in the working directory.
- The two big usability gaps are that a user cannot type into a document in the
  desktop app, and cannot open or save anywhere but the working directory.
- The visual problems are structural, not cosmetic: fixed-width toolbar,
  shortcut letters in labels, no theme, no icons, no status bar, no tabs.
- The engine is ahead of the GUI on: undo/redo, proposals, cell styles,
  workbook editing, sections, export, and recovery. The GUI should expose these
  rather than add engine work first. Engine work is needed for notes, slides,
  Typst, PDF output, and PPTX output.

---

## 3. Target shape

### 3.1 Shell

```
+--------------------------------------------------------------------------+
| [logo] File  Edit  View  Insert  Tools      [ Ctrl+K  Search or command ] |  menu/command bar, 36px
+------+----------------------------------------------------+--------------+
| Docs |  tab: Report.docx x | tab: Budget.xlsx x | +      |  Outline     |
| Sheet|  ------------------------------------------------- |  History     |  right panel,
| Notes|  toolbar (contextual per workspace), 32px          |  Proposals   |  collapsible,
| Slide|                                                    |  Agent       |  280px
|      |  canvas / grid / note page / slide canvas          |              |
|      |                                                    |              |
+------+----------------------------------------------------+--------------+
| 12 words · Page 2/9 · 100% · Saved · ADF · Agent idle                   |  status bar, 24px
+--------------------------------------------------------------------------+
```

- **Left rail (48px):** four workspace icons (Documents, Spreadsheets, Notes,
  Slides). The rail selects the workspace for new files and filters the
  command palette. A tab carries its own workspace, so the rail is a switcher
  for the active tab only.
- **Tabs:** one `Vec<OpenDoc>` instead of `Option<Session>`. Each tab owns its
  `Session`, dirty state, save target, selection, and undo timeline. Closing a
  dirty tab asks Save / Discard / Cancel. This replaces the current "refuse to
  open while dirty" rule.
- **Command palette (Ctrl+K):** built from one registry of commands. The
  registry should be generated from `actions::ACTIONS` plus GUI-only commands,
  so a command cannot drift from the agent's action list.
- **Right panel:** Outline (headings or sheets or slides or notebook pages),
  History (undo timeline, from `session.log`/`history`), Proposals (from
  `session.proposals()`), Agent (attributions, last action, ontology).
- **Status bar:** word or cell or slide count, page position, zoom, save state
  (Saved / Edited / Saving / Save failed), format and ADF target, agent state.
- **Menus** use real labels and shortcuts. The current `[p]` / `[o]` style is
  dropped.
- **File:** open and save-as use native dialogs (see owner question Q1),
  Recent files, and drag and drop onto the window or a tab strip. Save writes to
  the tab's own target. New document asks for a workspace and a name.
- **Export:** a dialog listing only formats the crate can write for this
  workspace (see section 5), with the output path chosen by the person.

### 3.2 Visual design direction

Principles: quiet chrome, the document is the content, one accent colour,
predictable spacing, icons not words where a meaning is shared, no placeholder
labels.

- **Theme tokens** in one Rust module (`theme.rs`, new): `bg`, `surface`,
  `surface_raised`, `border`, `text`, `text_muted`, `accent`, `accent_text`,
  `danger`, `success`, `warn`, `selection`, `focus_ring`. Two sets, `light` and
  `dark`, switched by system preference by default with an explicit override in
  View. Colours are chosen so both sets pass WCAG AA for text (4.5:1) on their
  own surface. The check is a unit test over the token table, not a visual
  judgement.
- **Accent:** one hue, used only for the active tab indicator, primary buttons,
  selection, and focus. The current web accent `#4a9eff` is a reasonable starting
  point for the owner to accept or reject (Q4).
- **Document canvas background:** a neutral workspace grey in both themes, page
  always white or the document's own colour, with a subtle drop shadow. Pages
  are never tinted by the theme. This keeps the visual result the same as the
  typeset output.
- **Typography:** chrome in the system UI font (Segoe UI on Windows, SF on
  macOS, Roboto on Android) at 13px body, 12px labels, 15px tab titles. Document
  text uses the document's own embedded fonts, falling back to a bundled
  open-licence font when none are embedded. Spreadsheet cells use 13px tabular
  figures. Notes and slide text use the document font, not the chrome font.
- **Spacing:** 4px grid. Toolbar 32px, tab strip 36px, status bar 24px, rail
  48px, right panel 280px (min 220, max 420), list rows 24px, grid rows 22px
  with 8px horizontal padding.
- **Icons:** one monoline icon set, rendered as vector paths through
  `Painter::fill_path` / `stroke_path`, so they scale with DPI. Choose a set
  with a permissive licence (Q5). No emoji anywhere in the UI.
- **Focus and selection:** a 2px focus ring in `focus_ring`. Selection is a
  tinted fill, never colour alone (an outline or a bold label is also used).
- **States:** every panel has an empty state with one sentence and one action
  (for example "No proposals from agents yet."), never a blank area.
- **Motion:** none beyond a 120ms fade on palette and panel open.

### 3.3 Workspaces

Each workspace is one `Workspace` enum variant and one view module. They share
the shell, the Session, the command registry, and the panels. They differ in
the canvas, the toolbar, and the outline.

---

### 3.4 Agentic-first rule (hard, owner requirement)

"Every document format and operation should also be agentic-first." This
applies to every workspace (Documents, Spreadsheets, Notes, Slides) and every
GUI operation. A GUI feature that fails any clause does not ship.

1. **Declared capability.** Every operation is a declared capability in
   `irondocuments-rs/src/ontology.rs` (the manifest; `tests/ontology.rs` checks
   every declared invocation is reachable and every served entry point is
   declared or listed as unmapped) and in `apps/reader/src/ontology.rs`. It is
   reachable from the CLI, from MCP, and from the reader `Session` action
   (`apps/reader/src/actions.rs`, `ACTIONS`, 37 names today). The GUI is one
   more client calling the same `Session` method. A GUI-only exclusion must be
   recorded in the manifest's unmapped list with a reason, and needs owner
   sign-off.
2. **Agent write authority and review.** Agents can submit proposals for human
   review. The queue records the preview digest and the decision. Human edits
   apply directly and record the human actor. Under the owner-approved Q11
   exception, trusted automation can apply existing direct transactions for
   prose, spreadsheets, and slides with host-granted editing authority and
   recorded actor identity. Native output paths remain subject to host
   authorization. Agent edits to notebooks, Typst, and PDF annotations require
   proposals. The agent-facing `set_style` action also submits a proposal.
3. **Structured read-back, undo, revision checks.** Reads return structured
   JSON (`edit_state`, `get_blocks`, `get_workbook`, `get_cell_region`,
   `markdown`, `extract_all`). Every edit, human or agent, is undoable
   (`undo`, `redo`, `history_conflicts`). Every write carries `base_revision`,
   and a stale batch is refused, not merged.
4. **Cross-surface test.** No GUI-only feature ships without its machine
   surface and a headless test that the CLI, MCP and reader agree on the same
   input (same bytes, same revision, same digest). Precedent:
   `session.rs` test `reader_and_headless_clients_share_import_ids_revisions_and_semantics`
   and `tests/ontology.rs`. Each format lists its agent operations in 4.5.

### 3.5 Stage-gate item (every G-stage)

Each stage in section 6 carries an **[A] agentic gate** line. The stage is not
done until the [A] line is satisfied: capabilities declared in both ontologies,
agent path is propose-only, read-back is JSON, the operation is undoable and
revision-checked, and the cross-surface test passes.

---

## 4. Per-workspace feature lists

Legend: MVP = needed for the first usable release of that workspace. Later =
after MVP. "Engine" marks features that need crate work before the GUI.

### 4.1 Documents (text, Markdown, Typst, PDF, Word)

| Feature | Stage | Status today |
|---|---|---|
| Open and render DOCX, ODT, RTF, HTML, Markdown, EPUB, text | MVP | Read exists; page view exists |
| Open PDF and view pages, zoom, search | MVP | Exists (page view) |
| Edit paragraphs and headings inline (type into a block) | MVP | Engine has `replace_block`; GUI has no text editing |
| Insert paragraph, heading, list item, quote, code block, table (basic) | MVP | Engine has `insert_block`; GUI has no insert |
| Delete, move block up and down | MVP | Delete exists; move: engine work (`apply_commands` may suffice; check) |
| Undo, redo (keys and buttons) | MVP | Engine exists; GUI has buttons only, no keys |
| Save as ADF, export to Markdown, HTML, text | MVP | Exists (fixed paths today) |
| Export to DOCX | MVP | Exists, refuses images and footnotes (`writer_docx.rs:142`) |
| Outline from headings, click to navigate | MVP | Outline lists blocks, not headings |
| Find and replace | MVP | Search exists; replace: GUI work over `replace_block` |
| Preview proposed edits from agents, accept, reject | MVP | Engine exists; no GUI |
| Typst source as a document type | Later | **Does not exist.** Needs a parser (see 4.1a) |
| Typst preview (rendered) | Later | Does not exist |
| PDF highlight and note | Implemented in G9 | ADF overlay anchored to the original PDF page |
| PDF ink | Later | Freehand strokes are outside the G9 overlay |
| PDF export of an edited document | Later | **Does not exist.** Needs a PDF writer |
| Word editing with tracked changes | Later | Does not exist |
| Footnotes and images in DOCX export | Later | Writer refuses today |
| Comments | Later | Does not exist in model |

4.1a Typst. Two options, decided at G9 (owner Q3). (a) Read Typst as a
structured text source (`= Heading`, `*bold*`, `_italic_`, lists, raw blocks)
into the existing `SemanticDoc`, and write it back as Typst text. This keeps the
engine one model and needs no new dependency for MVP, but it is a Typst subset.
(b) Embed the Typst compiler to render pages. This is faithful but adds a large
dependency and a second layout path. The plan recommends (a) for MVP.

### 4.2 Spreadsheets

| Feature | Stage | Status today |
|---|---|---|
| Open XLSX, ODS, CSV; new workbook | MVP | Exists in engine; GUI shows a page, not a grid |
| Grid view: virtualised, sticky headers, column and row resize | MVP | **Does not exist in GUI.** `grid.js` is the web reference. `workbook_view.rs` caps windows at 50 rows, 25 columns, 500 cells per query |
| Sheet tabs: add, rename, delete, reorder, hide | MVP | Engine has sheets; GUI does not |
| Select cell or range; type value or formula | MVP | Engine: `apply_commands` with cell commands. GUI: none |
| Formula bar | MVP | Engine has formulas and recalculation logged |
| Undo, redo per workbook | MVP | Engine exists |
| Cell formats: bold, italic, fill, font colour, borders, alignment, number format | MVP | Engine has `cell_style.rs`, `set_style` action. GUI: none, read-back only via action |
| Insert and delete rows and columns | MVP | Engine: row and column commands exist |
| Merge cells | MVP | Engine: merge command exists |
| Copy and paste range | Later | Web has paste preview; desktop needs clipboard |
| Sort and filter | Later | Not verified in engine |
| Charts | Later | **Does not exist.** XLSX charts are lost on import |
| Pivot tables | Later | Does not exist |
| Hidden row and column inspection | Later | Engine supports it with explicit flag (`workbook_view.rs`) |

### 4.3 Notes (OneNote-style)

Notes are the biggest new model. Nothing in the crate supports them.

| Feature | Stage | Status today |
|---|---|---|
| Notebook > section > page hierarchy | MVP | **Does not exist.** Engine work (see 5.3) |
| Typed text pages (reuse flow blocks) | MVP | Blocks exist; page wrapper needed |
| Quick note: new page in current section | MVP | Depends on model |
| Tags, to-do checkboxes | MVP | Checkbox is a block variant (engine: new); tags as metadata |
| Search across notebook | MVP | Search exists per document; notebook search needs a multi-section index |
| Export a page or section to Markdown or HTML | MVP | Available through File, CLI, and MCP |
| Freeform ink (pen strokes on a page) | Later | **Does not exist.** Engine work |
| Drawing canvas with positioned text boxes | Later | Does not exist (same work as slide frames) |
| Attachments (files embedded in a page) | Later | Does not exist |
| Sync between devices | Later | Out of scope; ADF op log is the basis |

### 4.4 Slides (PowerPoint)

| Feature | Stage | Status today |
|---|---|---|
| Open PPTX, ODP, PPT (read); show each slide | MVP | PPTX read exists; fidelity not verified |
| New deck with a blank slide | MVP | Exists (`Session::create("presentation")`) |
| Slide navigator (thumbnails, reorder, add, delete) | MVP | **Does not exist in GUI.** Thumbnails from display lists |
| Slide canvas: edit title and body text | MVP | Needs positioned frames (engine) for real layout |
| Speaker notes pane | MVP | `Section.notes` exists; no GUI |
| Present mode (full screen, next and previous) | MVP | Does not exist; GUI work |
| Export PPTX | MVP | **Does not exist.** Engine writer (see 5.4) |
| Export PDF of deck | Later | Does not exist |
| Layouts and masters | Later | Does not exist |
| Shapes, images, text boxes positioned freely | Later | Does not exist (frames, see 5.4) |
| Transitions and animation | Later | Out of scope unless the owner asks |

---

### 4.5 Format x agent operation matrix

G10 audit of the implemented reader, CLI, and MCP entry points. The [reader
registry](../../irondocuments-rs/apps/reader/src/ontology.rs) records the
binding and reason for each presentation-only command. The [engine
manifest](../../irondocuments-rs/src/ontology.rs) declares its served actions.

| Format | Read (structured) | Search / retrieve | Edit | Propose | Export |
|---|---|---|---|---|---|
| ADF prose and Markdown | `edit_state`, `get_blocks`, `markdown`, `extract_all` | `search`, `chunk`, `verify`; embeddings for `search_similar` | Typed block transactions save as ADF. Trusted automation can apply them directly under Q11 | `propose_transaction`, `list_proposals`, and reviewer resolution | ADF, Markdown, HTML, text, and DOCX for supported blocks |
| Typst | Exact source and structured markup through `convert` | `search` over source | The reader edits source. Agents propose changes | Typed source-block proposals | Exact source export and subset conversion to Markdown, HTML, and text |
| PDF and ADF overlay | `layout`, `annotations`, `images`, `outline`; overlay IDs in `edit_state` and `get_pdf_annotations` | CLI, MCP, and reader search the PDF's text | Human annotation transactions store page-anchored highlights and notes in ADF | Agents propose `set_pdf_annotation` and `remove_pdf_annotation` | Text and Markdown, ADF overlay, and original PDF bytes in the desktop reader |
| Word (DOCX) | `structure`, `extract_all`, and block state | `search` | Typed block edits via import to ADF | Block proposals via ADF | `convert docx` with diagnostics for unsupported blocks |
| Spreadsheet (XLSX, ODS, CSV) | `sheet`, `edit_state`, `get_cell_region`, `get_workbook` | `search` | Cells, sheet layout, structural edits, merges, and formulas save as ADF | Typed proposals, including cell looks via `set_style` | XLSX, literal ODS, and selected-sheet CSV |
| Notes (notebook) | `get_notebook` and page blocks keyed by stable IDs | `search_notebook` across page titles and content | Hierarchy, page content, tags, and tasks through typed ADF transactions | Agent edits use proposals | Markdown and HTML for an entire notebook or a scoped page or section |
| Slides (PPTX, ODP, PPT read; Slide section) | `get_slides` in the reader and structured sections in engine state | Reader search includes speaker notes | Typed slide, note, and frame operations save as ADF | Slide and frame proposals | PPTX for supported slide content, plus text formats |

The owner approved the following registered GUI-only exclusions for G10.
Document edits reached through these views use the typed operations above.

| Approved controls | Rationale |
|---|---|
| `show_page`, `show_outline`, `show_search`, `toggle_inspector`, `toggle_page_numbers`, `toggle_margin_guides`, `toggle_document_details`, `ribbon_pin` | Window and pane presentation |
| `zoom_in`, `zoom_out`, `fit_page`, `theme_dark`, `reduce_motion`, `choose_color_theme`, `doc_show_marks`, `doc_show_markup` | Viewport and display preferences |
| `ws_documents`, `ws_spreadsheets`, `ws_notes`, `ws_slides` | Workspace selection in the window |
| `slide_from_start`, `slide_from_current` | Full-screen slideshow launch |
| `command_palette` | Opens the window's list of registered commands |
| `tab_close` | Per-tab button for the same operation as `close(index)` |

---

## 5. Engine gaps that block workspaces

Each gap says which crate change is needed, in what ADF form, and what must be
true before the GUI relies on it. None of these should be built in the GUI.

### 5.1 Blocks GUI editing and everything notes-related: stable block addressing for the GUI

- Today: `Session::replace_block`, `insert_block`, `delete_block` take an `OpId`.
  `Session::blocks()` returns `(OpId, Block)`. This is enough.
- Needed: a `move_block` (or reorder via `apply_commands`) and a
  `replace_text` that edits a run inside a paragraph without rebuilding the
  block. Without it, typing in a paragraph replaces the whole block on every
  keystroke. Accept that the first version commits on blur or Enter, and
  coalesces keystrokes into one op.
- Gate: a headless test that edits a paragraph through the same path the GUI
  will use and checks one undo step.

### 5.2 Slides need positioned frames (blocks Slides beyond read-only)

- Today: a `Slide` section holds a flow of blocks. It has no geometry for
  children.
- ADF form: add a block variant `Frame { x, y, width, height, z, blocks }`
  inside `Block`, with coordinates in points relative to the slide. A slide's
  `page_size` (already in `Section`) is the frame of reference. Frames can hold
  any existing block, so text boxes, images, and shapes are all frames.
- Versioning: a new `Block` variant is a format change. Old readers must refuse
  the file, not drop frames silently. Use the ADF major or minor version check
  (`adf/mod.rs:356, :399`), bumped together with the variant, and a test that
  an old reader refuses a frame-bearing file.
- Typesetting: `typeset/` gets a "place frames on the page" path for `Slide`
  sections. Flow blocks in a slide keep working as today.
- Gate: slide display list places a frame at its coordinates (test on
  `display_list`), and round-trip through ADF keeps coordinates.

### 5.3 Notes need a notebook model (new section kind or wrapper)

- Today: `SectionKind` is `Flow | Slide | Sheet`.
- ADF form, recommended: add `SectionKind::Page` (one note page, flow content)
  and a `Notebook` wrapper that holds `Section`s of `Page`s, plus `Section`
  metadata (colour, title). Alternative: keep `Flow` and mark pages with a
  `kind` metadata field. The variant is cleaner but is a format change, so the
  same refusal rule as 5.2 applies.
- Ink (later): a `Block::Ink { strokes: Vec<Stroke> }` where a stroke is a point
  list with pressure and colour, stored in ADF as a binary chunk. Not MVP.
- Checkbox (MVP): `Block::Task { checked, content }`. Simple, round-trips to
  Markdown as `- [ ]`.
- Gate: notebook round-trip (create, add page, add task, save, reopen,
  identical), and a refusal test for an old reader.

### 5.4 PowerPoint writer and PDF writer (outputs)

- PPTX writer (`writer_pptx.rs`, new): emits `ppt/presentation.xml`, one slide
  part per `Slide` section, text and picture frames, and speaker notes parts.
  Start with text and images. Refuse, with a named reason, anything else
  (the DOCX writer already does this: `writer_docx.rs:504`).
- PDF writer (`writer_pdf.rs`, new): serialises the typeset display list to PDF
  (fonts, glyphs, images, paths). This is substantial work and the most
  uncertain item. The MVP should export PDF only for Documents and Slides via
  a print-to-PDF path if one is accepted (Q7), and defer a general PDF writer.
- Gate for PPTX: open the written file in a second reader (the crate's own
  PPTX reader is the minimum; LibreOffice or PowerPoint verification is a
  manual gate, not automated).

### 5.5 PDF editing (later, and a decision)

- The crate has no PDF write path. An honest MVP does not edit PDFs. It views,
  searches, and annotates in an ADF overlay. Real PDF edit (text replacement in
  the content stream) is a large project and should not be promised.

### 5.6 Typst (decided at G9, see 4.1a)

- Option (a): Typst subset parser to `SemanticDoc`, writer back to Typst text.
  Needs a new `formats/typst.rs` and a `Format::Typst` variant (detect.rs).
  Adding a variant to `Format` is a public API change: check the CLI and wasm
  consumers (`detect.rs` `id()`, `extensions()`) when adding it.

### 5.7 Cell styles and proposals need GUI, not engine

- Cell styles, proposals, history conflicts, and compaction are complete in the
  engine and actions. Their GUI stages (G4, G5) are presentation work. Do not
  add engine work for them.

---

## 6. Staged checklist

Each stage ends with: `cargo test -p irondoc-reader` green (headless where
possible), plus a screenshot check. The screenshot check uses the procedure in
the project's running-the-desktop-app notes: launch with `Start-Process`, drive
clicks, capture with `PrintWindow`, and save to the scratchpad directory, never
to the repo. Each stage has one visible outcome the owner can judge.

Notation: [H] headless test, [S] screenshot check, [M] manual check.

### G0. Theme and layout skeleton (no behaviour change)
- Add `theme.rs` with light and dark tokens. [H] test that every text token
  passes 4.5:1 on its surface. [S] same window, new palette, both themes.
- Replace the fixed 14-column toolbar with: a top bar (File, Edit, View,
  Insert, Tools menus; command button), a left rail (four workspace icons,
  placeholder icons acceptable), a right panel container, and a status bar.
  Every existing action still reachable. [H] layout unit test: rectangles
  partition the window with no overlap at 1400x800 and 900x600. [S] window at
  both sizes.
- Verify the search box behaviour (`Event::TextInput` replaces or appends).
  Fix in this stage if it replaces. [H] test on `App::update` with a
  `SetQuery` sequence.
- [A] Agentic gate: new chrome commands are registry entries; each is either a
  declared capability or a recorded GUI-only exclusion in the manifest. No
  state change, so no proposal. [H] palette enumeration matches the manifest.
- Exit: the window looks like an app shell; no behaviour changed; all existing
  reader tests pass.

### G1. Tabs, file dialogs, command palette, real shortcuts
- `App` holds `Vec<OpenDoc>` and an active index. Each tab owns its `Session`,
  save target, dirty flag, and selection. Closing a dirty tab asks Save /
  Discard / Cancel. [H] tests: two tabs edited, one saved, the other still
  dirty; closing without save is refused until confirmed.
- Native open and save-as dialogs (Q1). Save writes to the tab's own target;
  a new document asks for a name. Remove the fixed `document.adf` and
  `document.{ext}` paths. [H] test: save to a chosen path, reopen, identical
  bytes. [M] dialog works.
- Ctrl+O, Ctrl+S, Ctrl+Shift+S, Ctrl+W, Ctrl+Z, Ctrl+Shift+Z, Ctrl+Y,
  Ctrl+K (palette), Ctrl+Tab. [H] key mapping test using the existing
  `KeyEvent` test helpers in `main.rs` tests (`a_key_release_does_not_repeat_the_action`).
- Command palette built from `actions::ACTIONS` plus GUI commands. [H] test
  that every ACTIONS name is either in the palette or on an explicit exclusion
  list (the same discipline as `every_advertised_action_is_dispatchable`).
- [A] Agentic gate: open, new, save, save-as, close and tab operations are
  declared in both ontologies and reachable from CLI and MCP. [H] cross-surface
  test: reader save and `irondoc` save of the same session give identical bytes;
  close-while-dirty refusal is the same error on every surface.
- Exit: a person can open, edit, save, and close several files with the
  keyboard, and every saved file reopens.

### G2. Documents workspace MVP (read, edit prose, export)
- Outline shows headings with nesting; click navigates. [H] test on heading
  extraction from `blocks()`.
- Inline paragraph editing: click a block, type, commit on blur or Enter.
  Engine: `replace_block`, one undo step per commit (5.1 gate). [H] edit,
  undo, redo, reopen. [S] editing state visible.
- Insert block menu (paragraph, heading 1-3, list, quote, code, divider,
  page break). [H] each inserts a real block (not text) and survives save.
- Find and replace (current match, all). [H] replace all is one undo step.
- Export dialog: Markdown, HTML, text, DOCX, ADF. Refuse and explain
  unsupported writes (images in DOCX). [H] export refuses DOCX with an image
  and names the reason.
- [A] Agentic gate: inline edit, insert, replace and find-replace are declared
  capabilities. The agent path is `propose_transaction` (never direct
  `execute_transaction`, per 3.4 rule 2). The GUI shows the proposal diff.
  Every commit carries `base_revision` and is one undo step. [H] cross-surface
  test: the same transaction via CLI preview, MCP propose and reader action
  gives the same digest.
- Exit: a Word or Markdown document can be edited and exported without
  leaving the app.

### G3. Spreadsheets MVP (grid and cells)
- Grid view over `get_cell_region`-style windows, virtualised, sticky
  headers. Use `workbook_view::query` limits. [H] window math test; [S] 10,000
  rows scroll.
- Cell selection, type to edit, Enter and Tab movement, formula bar. Engine:
  `apply_commands` with cell commands. [H] type a formula, recalc logged, undo
  restores.
- Sheet tabs: add, rename, delete, reorder, hide. [H] each is one undo step.
- Row and column insert and delete, resize, merge. [H] existing engine tests
  reused through the GUI command path.
- [A] Agentic gate: cell edit, formula entry, sheet add, rename, delete, reorder,
  hide, row and column insert and delete, and merge are declared. Agent path is
  propose-only. Read-back via `edit_state` and `get_cell_region` returns the
  recalculated values. [H] cross-surface test on a recalc result.
- Exit: an XLSX can be opened, edited, and saved, and the file opens in
  LibreOffice (manual).

**Status (2026-11-30).** Built. Row height, column width and sheet reorder and
hide came with ADF 1.17, which the owner approved; a file is stamped 1.17 only
when it holds one of them. Row and column hide and AutoFit are not part of it.
Cells are typed in a dialog, not in the cell itself. Agents can
still write with `execute_transaction`; making them propose-only is an open
owner decision. The exit was checked once by hand: a workbook edited in the
window and exported as XLSX opened in LibreOffice with the edit and every
other cell intact.

### G4. Right panels: proposals, history, agent
- Proposals panel: list, preview (diff from `preview_proposal`), accept,
  reject, withdraw. Port the review model from `proposals.js`. [H] accept
  applies once; reject leaves document unchanged. [S] panel with a proposal.
- History panel: undo timeline from the op log, `history_conflicts` shown
  as warnings. [H] timeline length equals op count.
- Agent panel: attribution of selected block (`attribution`), last agent
  action, ontology summary from `ontology::capabilities`.
- [A] Agentic gate: accept, reject and withdraw are declared with human-only
  authority, matching MCP `resolve_proposal`, which already refuses accept and
  reject for agents. [H] cross-surface test: accept in the reader and accept via
  `irondoc proposals` produce the same document bytes and revision.
- Exit: agent-made edits are visible, attributed, and reviewable in the app.

**Status (2026-11-30).** Built. The panel has no Withdraw button: only a
proposal's proposer may withdraw it, and the person at the window proposes
nothing, so they reject instead (stale proposals included). `withdraw_proposal`
stays an agent action. Cross-surface acceptance is compared by revision and
content, not bytes, because each acceptance records its own time.

### G5. Cell styles in the grid
- Format toolbar for cells: bold, italic, fill, font colour, borders,
  alignment, number format. Engine: `set_cell_style` path via `set_style`
  action semantics. [H] set a style, save, reopen, `get_workbook` reads it back.
- Style proposals from agents shown as proposals (G4 panel). [H] reuse
  `a_style_is_proposed_by_the_agent_applied_by_the_person_and_read_back_the_same`.
- [A] Agentic gate: cell look edits are declared and propose-only (`set_style`
  already is in MCP). Read-back of the look is structured via `get_workbook`.
  [H] cross-surface test: style proposed via MCP, accepted in the reader, read
  back identically on the CLI.
- Exit: spreadsheets look like spreadsheets in the app and in ODS/XLSX export.

**Status (2026-12-02).** The desktop grid draws bold and italic through
the egui painter. The ribbon and XLSX export have these limits:
- Font colour and fill are one preset each (red, yellow), and neither can be
  cleared from the ribbon.
- XLSX export of a look that states no font face or size writes none, and
  LibreOffice shows such a cell in another typeface. Writing Calibri 11 would
  stop the look reading back as it was set.

### G6. Slides MVP (read and text edit, speaker notes, present)
**Finding (recorded by `apps/reader/src/slide_tests.rs`, 5 tests):**
- A PPTX slide is one `Section` of kind `Slide`, 960 x 540 points, and one page.
- The typesetter flows the title, then bullets (a marker run plus the text),
  then tables as cell text. No frame has a position, which is the G7 work.
- Speaker notes are held in `Section.notes` but are drawn on the slide page
  under a "Speaker notes" heading. Present mode and thumbnails must not show
  them, so G6 separates them from the page first.
- Content marked hidden is stripped before layout.
- A slide with no title, or with a title only, is still a page.
- Confirm current `Slide` layout behaviour (typeset path). Write the finding
  into this doc before coding. [H] a test that records what a PPTX slide
  looks like through `display_list` today.
- Slide navigator with thumbnails from display lists, add, reorder, delete.
  [H] reorder is one undo step. [S] navigator with 5 slides.
- Edit slide title and body text (flow blocks, no free positioning yet).
  [H] edit, undo, save, reopen.
- Speaker notes pane bound to `Section.notes`. [H] notes round-trip.
- Present mode: full screen, arrow keys, Esc. [M] only.
- [A] Agentic gate: slide add, delete, reorder, title and body edit, and notes
  edit are declared. Agent path is propose-only. A slide-structure read in JSON
  is NEW and must be added (the matrix shows it missing). [H] cross-surface test
  on slide order and notes round-trip.
- Exit: a deck can be opened, reviewed, lightly edited, and presented. Free
  positioning waits for G7.

### G7. Engine: positioned frames (5.2) and PPTX writer (5.4)
- Land `Block::Frame` with ADF version bump and refusal test (5.2 gate).
- Teach the Slide typesetter to place frames. [H] frame coordinates land in
  the display list.
- Slide canvas: select, move, resize frames; add text box and picture.
  [H] move is one undo step; [S] a slide with two frames.
- `writer_pptx.rs` for text, picture frames, and notes. [H] written PPTX
  re-reads with the crate's PPTX reader, same text and notes. [M] open in
  PowerPoint or LibreOffice.
- [A] Agentic gate: frame add, move and resize are declared; frame geometry is
  read back as JSON; `convert pptx` is a declared export. Agent path is
  propose-only. [H] cross-surface test: CLI convert and reader export of the same
  deck produce the same PPTX parts.
- Exit: decks made in the app can be exported to PPTX with the layout kept
  for the supported subset.

**Status (2026-12-01).** Built (ADF 1.18), with these limits:
- Adding a picture to a slide is not built: no command stores a new image in a
  document. Pictures a document already holds can be framed and exported.
- The PPTX writer refuses tables, quotes, dividers, page breaks, hidden text,
  highlighting and captions, so an imported deck holding a table cannot be
  exported.
- An imported PPTX keeps no shape positions. Its content flows, and export
  stacks it from the top of the slide at estimated line heights.
- The window's text-box editor handles unstyled paragraphs only. It refuses a
  box with formatting rather than flatten it.
- Checked in LibreOffice. Not opened in PowerPoint.

### G8. Engine: notebook model (5.3) and Notes workspace
- Land `SectionKind::Page` and `Notebook` wrapper, ADF version bump, refusal
  test. [H] notebook round-trip.
- Task block variant. [H] Markdown round-trip of `- [ ]`.
- Notes workspace: notebook list (left), section tabs, page list, page canvas
  (reuses Documents editing). Quick note key. [H] create notebook, two
  sections, three pages, reopen. [S] notes view.
- Notebook search across pages. [H] hit in a non-open page.
- [A] Agentic gate: notebook, section, page, task and notebook-search operations
  are declared and mirrored as new MCP tools and CLI subcommands (none exist
  today). Page edits are propose-only. Hierarchy read-back is JSON. [H]
  cross-surface test on the notebook tree and a search hit in a closed page.
- Exit: notes work as a workspace, with the ADF form in place.

**Status (2026-12-02).** The Notes workspace creates and renames sections and
pages, edits page text, toggles Markdown-compatible tasks, and adds Important
and Question tags. Search includes closed pages and opens the page of a
selected hit. The ADF 1.19 hierarchy uses stable page IDs and normal block
transactions for content.

The CLI and MCP expose `create_notebook`, `get_notebook`, and
`search_notebook`. Use the transaction proposal queue to change the hierarchy
with `edit_notebook` or to edit page content and task state.

File exports the current page or section to Markdown or HTML. CLI `convert`
accepts `--note-page` or `--note-section` with a stable ID from `get_notebook`.
MCP `convert` takes `note_page` or `note_section`. Compaction refuses a notebook
with hierarchy edits because rewriting its snapshot could change stable page IDs.

### G9. Typst (decided option, 4.1a) and PDF viewing polish
- Option (a): `formats/typst.rs` subset reader and writer, `Format::Typst`,
  extension `.typ`. [H] round-trip of headings, emphasis, lists, raw blocks.
  Refuse unsupported Typst constructs with the construct named.
- PDF: annotation overlay (highlight, note) in ADF. [H] annotation survives
  save and reopen; the PDF bytes are not modified.
- [A] Agentic gate: Typst read, search, edit (propose-only), and export are
  declared and exposed through `convert` and MCP; PDF annotation is a declared
  ADF overlay operation with propose-only writes. [H] cross-surface test: a
  Typst round-trip through CLI, MCP and reader gives the same text and revision.
- Exit: Typst files open and save in the Documents workspace; PDF is viewed
  and annotated, not edited.

**Typst conversion (2026-12-03).** Markdown, HTML and text conversion read the
markup subset. Typst export writes that subset from structured prose and keeps
exact source for Typst files. The Documents workspace keeps its source editor
and compiler preview. Agent edits to Typst source use the proposal queue.

**PDF annotation overlay.** The Documents workspace can highlight a region and
place, edit, or remove a note. Save as ADF to keep the original PDF and the
annotation history in the same file. Page coordinates are normalized from the
lower-left corner of the rendered page. The CLI and MCP expose annotations in
edit state, and the reader exposes them through `get_pdf_annotations`. Agents
send `set_pdf_annotation` and `remove_pdf_annotation` to the proposal queue.

### G10. Polish and parity
- Web surface: align its tokens with `theme.rs` (light mode added, its
  `:root` palette reused). [H] `test-web.mjs` still green. [S] both themes.
- Mobile shells: adopt the same tokens; no new mobile features.
- Accessibility: keyboard reachability for every command; screen reader
  labels via Dewey `UiNode` roles; reduced motion. [H] every palette command
  reachable by keyboard only (test that enumerates commands).
- [A] Agentic gate: audit every workspace operation against the manifest and the
  matrix in 4.5. Every GUI-only exclusion is listed with an owner decision. Web
  proposal and edit flows are covered by the same cross-surface tests. No
  operation ships without its machine surface.

The browser and phone shells use the Office light and dark chrome colors. The
desktop palette scrolls with keyboard selection and exposes labeled Dewey
nodes. View > Reduce motion keeps the editing caret steady. Browser proposal
review runs against the same acceptance fixture as the CLI and reader.
The desktop host publishes Dewey's labeled nodes through AccessKit. Modal
views expose their own controls, and assistive activation follows the
reader's normal input route. Windows UI Automation verified page and button
labels and invoked the focused palette command. The owner approved the Q11
trusted-automation policy and the 24 GUI-only controls listed in 4.5.

---

## 7. Risks

1. **Scope.** Four workspaces plus Typst plus PDF is more than a single
   release. Mitigation: each workspace ships MVP alone, in the order G2, G3,
   G6, G8, with the owner choosing which comes first (Q2).
2. **Format changes.** Frames (5.2) and notebook (5.3) change ADF. Old readers
   will refuse newer files. Mitigation: explicit version bump, refusal test,
   and a note in the release notes. Do not ship a variant without the refusal
   test.
3. **Round-trip loss.** Opening a DOCX and saving writes ADF, so a Word user
   can lose images or footnotes on export (the DOCX writer refuses them). The
   app must say so at export, and must not imply Word fidelity it does not
   have. Mitigation: export dialog lists what will be dropped (G2).
4. **PDF writer.** It is large and uncertain. Mitigation: MVP exports via
   print-to-PDF or defers PDF output (Q7). Do not promise PDF editing.
5. **Dewey.** The GUI depends on a pinned git rev of Dewey. Widgets used are
   `Label`, `TextInput`, `List`, `Layout`, `Painter`, `UiNode`. A grid widget,
   tabs, menus, dialogs, and icons may not exist in that rev. Mitigation:
   check the Dewey API at the pinned rev in G0; if missing, build the widget in
   `apps/reader/src/widgets/` rather than bump the rev (a bump changes every
   pixel and needs its own review). Verify this before estimating G3.
6. **Click and hit-testing.** Dewey does not dispatch clicks, so each widget
   has hand-written hit tests. A grid of 10,000 rows multiplies that risk.
   Mitigation: one hit-test function per widget with unit tests, and the
   existing `buttons` pattern kept for chrome only.
7. **Typesetting slides.** Current `Slide` behaviour is not verified. G6 starts
   with a finding, and the design depends on it.
8. **Performance.** Canvas paints from a display list each frame; large sheets
   and decks need textures and grid windows budgeted (`Session::textures`,
   `workbook_view` limits). Watch frame time in the G3 and G6 screenshot runs.
9. **Font licensing.** Bundled chrome and fallback fonts and an icon set need
   licences that allow redistribution in a desktop, mobile, and web build (Q5).
10. **Machine state.** The C: drive is tight. Build artefacts from G0 onward
    are large. Use `CARGO_TARGET_DIR` on a drive with space, and do not delete
    anything without asking.
11. **Scope of direct agent writes.** The Q11 exception covers trusted
    automation using the existing authorized transaction paths. Host authority,
    actor attribution, and revision checks apply to those writes. Cross-surface
    tests exercise the exception and the proposal-only formats.
12. **Missing agent surfaces for notes and slides.** No MCP tool or CLI
    subcommand exists for notebooks, pages, frames, or slide structure. Each is
    engine and tooling work before its GUI stage (5.2, 5.3, section 6 G6 to G8).
13. **Test drift.** A command palette or menu built by hand drifts from
    `actions::ACTIONS`. Mitigation: the palette is generated from the registry,
    and a test enumerates both (G1).

---

## 8. Owner questions

- **Q1. File dialogs.** May the desktop app add a native file dialog crate
  (for example `rfd`)? It is a new dependency for desktop only. Without it the
  app keeps command-line and drag-and-drop open, and a typed path for save-as.
- **Q2. Order of workspaces.** Which workspace first? This plan proposes
  Documents (G2), then Spreadsheets (G3), then Slides (G6), then Notes (G8).
  Notes and Slides need engine format changes, so they are the riskiest.
- **Q3. Typst depth.** Is a Typst subset (read and write the common
  constructs, refuse the rest) acceptable for MVP, or is faithful Typst
  rendering required? Faithful rendering means embedding the Typst compiler.
- **Q4. Visual identity.** Is one accent colour the right direction, and is
  `#4a9eff` acceptable? Is a branded logo wanted in the top bar, or none?
- **Q5. Icons and fonts.** Which licence is acceptable for bundled icons and
  chrome font? This plan assumes an open-licence set (for example Lucide, ISC,
  and a system-UI-first font stack). Confirm before G0.
- **Q6. Notes scope.** Is OneNote-style freeform ink required for MVP, or is a
  typed notebook with tasks enough for the first release? Ink is a large
  addition (5.3).
- **Q7. PDF output.** Is PDF export required in the first release? If yes, is
  print-to-PDF (system print driver) acceptable as a stop-gap, or must the
  engine write PDF itself?
- **Q8. Word fidelity.** When a DOCX is opened and saved, is ADF the expected
  output, or should the app keep DOCX as the save format for Word files (which
  needs the writer to cover images and footnotes first)?
- **Q9. Mobile.** Should the mobile shells get the same four workspaces, or stay
  viewer-only for now?
- **Q10. Agent visibility.** Should the agent panel show every action the agent
  takes (noisy), or only proposals and destructive actions?
- **Q11. Agent writes (decided).** The owner approved existing direct writes
  for trusted automation editing prose, spreadsheets, and slides. The host
  grants write authority and records the actor. Proposal-only operations are
  listed in 3.4.

---

## 9. Verification commands (for the stages, not run now)

These run only when a stage is started. Nothing in this plan requires a build
now.

- Unit and headless tests: `cargo test -p irondoc-reader` from
  `irondocuments-rs`.
- Crate tests for new formats: `cargo test -p irondocuments` with the relevant
  module filter.
- Screenshot check: launch the desktop binary with `Start-Process`, drive with
  clicks, capture with `PrintWindow` into the scratchpad directory. Follow the
  running-the-desktop-app notes in the project memory.
- Web tests after G10: `node apps/reader/web/test-web.mjs` and the other
  `test-*.mjs` files.
