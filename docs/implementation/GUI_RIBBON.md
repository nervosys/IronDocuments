# Reader GUI ribbon: Office-standard buttons, agentic-first

Status: plan only. No code changed. Survey taken 2026-11-24 on branch
`irondocuments-spreadsheets-and-ontology` against the working tree, which has
uncommitted edits in `apps/reader/src/chrome.rs`, `main.rs`, `ontology.rs` and
`theme.rs`. Line numbers are from that tree.

Owner requirement: "Ensure the GUI has all of the standard Office suite buttons
for human users." Standing rule (`GUI_PLAN.md` 3.4 and 3.5): every button is a
client of a declared ontology capability, reachable from the CLI, MCP and the
reader `Session` action. The only GUI-only items are recorded exclusions with a
reason (zoom, theme, panes). Agent writes go through the proposal queue.

---

## 0. Legend

| Status | Meaning |
|---|---|
| **Action** | Reachable today as a reader action (`actions.rs` `ACTIONS`, 40 names) or an MCP tool. The button can call it. |
| **Crate** | The engine has the model or `Command`, but no reader action or MCP route. Needs a small action to expose it. |
| **Partial** | Some of the feature works (usually block-level, or whole-cell, not range or run level). |
| **Missing** | No engine support. The button ships disabled with a reason. |
| **GUI-only** | Recorded exclusion (view state, display, viewport). Needs owner sign-off in the manifest's unmapped list. |

Priority: **P0** ships in R0 or R1 (the owner's "standard buttons" core). **P1**
is the next wave. **P2** is later or blocked by an engine gap.

Ontology names marked *(proposed)* do not exist. Names without a marker are
existing `ACTIONS` entries or `CHROME_COMMANDS` bindings.

---

## 1. Layout

### 1.1 Where the ribbon sits in `chrome.rs`

`shell(window, inspector_open)` (`chrome.rs:50`) already partitions the window
into six regions, and `regions_partition_the_window_at_the_held_sizes` checks
that they tile 1400x800 and 900x600. The ribbon does not change that partition.
It is a sub-rectangle of `Shell.content`.

| Region (chrome.rs) | Today | With the ribbon |
|---|---|---|
| `menu` (36 px, full width) | Menu labels, palette button | Keeps the menus, generated from `CHROME_COMMANDS`. Hosts the **Quick Access Toolbar** on its right side. |
| `tabs` (30 px, full width) | Document tabs | Unchanged. |
| `rail` (48 px, left) | Four workspace buttons | Unchanged. Choosing a workspace changes which context tabs show. |
| `content` (window minus rail and inspector) | Canvas | Split vertically by a new `ribbon_band(content, expanded) -> (ribbon, canvas)` function. The ribbon is at the top of `content`, the canvas below. |
| `inspector` (280 px, at most 40%) | Outline, History, Proposals, Agent | Unchanged. The ribbon never draws into it. |
| `status` (24 px, full width) | Plain status text | Unchanged. |

New tests for `ribbon_band`:

| Test | Asserts |
|---|---|
| `ribbon_stays_inside_content` | For each held size and both inspector states, `ribbon` and `canvas` lie inside `content`. |
| `ribbon_and_canvas_tile_content` | `ribbon.height + canvas.height == content.height` and they do not overlap. |
| `collapsed_ribbon_is_only_the_tab_row` | At `expanded = false` the ribbon height is `RIBBON_TAB_ROW` (24 px). |
| `existing_partition_test_unchanged` | The existing `regions_partition_the_window_at_the_held_sizes` still passes, because `shell()` is not changed. |

### 1.2 Vertical stack inside `content`

| Band | Height (expanded) | Height (collapsed) | Contents |
|---|---|---|---|
| Ribbon tab row | 24 px | 24 px | Home, Insert, Layout (Documents) / Page Layout (Spreadsheets) / Review / View; context tabs after a separator. |
| Ribbon group band | 72 px | 0 | Groups side by side. Each group: buttons in a row, then the group name in 12 px text. |
| Canvas | remainder | remainder | Page, grid, note page or slide canvas. |

Collapsed mode: clicking a tab opens its group band as a drop-down for one
action. Double-click a tab, or press `Ctrl+F1` (Office standard), to pin it open.

### 1.3 Quick Access Toolbar (QAT)

Lives on the menu bar's right side, before the palette button. Each item is a
16 px icon in a 28 px hit box, with the tooltip rule from 1.5.

| QAT item | Shortcut | Ontology action | Status |
|---|---|---|---|
| Save | Ctrl+S | `save` | Action |
| Undo | Ctrl+Z | `undo` | Action |
| Redo | Ctrl+Y | `redo` | Action (Ctrl+Y is new; today only Ctrl+Shift+Z is declared) |
| Open | Ctrl+O | `open` | Action |
| New | Ctrl+N | `create` | Action (Ctrl+N is new) |

The QAT is user-customisable in Office. Customisation is GUI state, so it is
GUI-only (view). It starts with the five items above.

### 1.4 Workspace tabs

The rail selects the workspace, and the ribbon shows that workspace's tabs.
These are the workspace tabs the owner asked for, and they are always present
for their workspace, as in Excel and PowerPoint.

| Workspace (rail) | Ribbon tabs |
|---|---|
| Documents | Home, Insert, Layout, Review, View |
| Spreadsheets | Home, Insert, Page Layout, Formulas, Data, Review, View |
| Slides | Home, Insert, Design, Transitions, Animations, Slide Show, Review, View |
| Notes | Home, Insert, Review, View (disabled: `Workspace::Notes.session_kind() == None`) |

Object context tabs (Table, Picture, Chart, Shape) are a later addition. Office
shows them only when an object is selected. Selection does not exist yet, so
they are not in the first stages.

### 1.5 Button anatomy and tooltips

| Element | Rule |
|---|---|
| Large button | 48 px wide, 40 px high: 24 px icon, 12 px label beneath. Used for the primary command in each group (Paste, Styles, Table). |
| Small button | 24 px high, 16 px icon, label to the right. Used for the rest. |
| Tooltip text | `Name (Shortcut) - agent: action_name`, for example `Bold (Ctrl+B) - agent: format_text`. |
| No shortcut | `Name - agent: action_name`. |
| GUI-only | `Name - GUI only: <reason>`, same reason string as the manifest's unmapped list. |
| Missing | Greyed out. Tooltip `Name - not available yet: <reason>`, for example `Spelling - not available yet: no spellcheck engine`. |

Disabled-but-visible follows the G0 pattern in commit `24da1c8` ("muted disabled
rail items"). A button that cannot run is never hidden, because the owner asked
for all the standard buttons.

Icons are one monoline set drawn with `Painter` strokes, like
`draw_workspace_icon` (`chrome.rs`). The icon source is open question Q1.

### 1.6 Wiring: one registry, four clients

| Client | Reads | Writes |
|---|---|---|
| Menu bar | `CHROME_COMMANDS` (`ontology.rs:238-278`) | Calls `command_msg(id)` |
| Ribbon | New `RIBBON: &[RibbonButton]` table. Each row names a `CHROME_COMMANDS` id plus tab, group, size and icon. | Same `command_msg(id)` |
| Palette | `CHROME_COMMANDS` plus `ACTIONS` (`palette.rs:63`) | Same |
| Agent | `ACTIONS`, `capabilities` | `Session` methods directly |

Hit-testing follows the existing rule: `App.buttons` (`main.rs:455-506`) gets
each ribbon rectangle from the same layout function that draws it, as
`rail_button` does.

New registry bindings, needed for Missing buttons:

| Binding | Meaning | Palette | Ontology test |
|---|---|---|---|
| `Binding::Action(name)` | Runs an existing action | listed | declared |
| `Binding::GuiOnly(reason)` | Recorded GUI exclusion | listed | recorded exclusion |
| `Binding::Planned { action, reason }` *(new)* | Declared, not implemented: the proposed action name and why it is missing | **skipped** (not offered as runnable) | accepted only if `action` appears in a `PLANNED` list in `apps/reader/src/ontology.rs` |

`Planned` lets the ribbon show every standard button without the palette
offering things that do nothing. When an engine gap closes, the row becomes
`Binding::Action` and the new action goes into `ACTIONS` and `capabilities`.

---

## 2. Command inventory

Each row is one button. Columns: standard shortcut (Office default, unless the
note says otherwise), the engine capability and where it lives, status, the
ontology action, priority.

### 2.1 Shared: File, Edit, Clipboard, Find, View, Print and Export

| Button | Shortcut | Engine capability | Status | Ontology action | Pri |
|---|---|---|---|---|---|
| New | Ctrl+N | `Session::create(kind)` (`session.rs:121`) | Action | `create` | P0 |
| Open | Ctrl+O | `Session::open_file` (`session.rs:1008`) | Action | `open` | P0 |
| Save | Ctrl+S | `Session::save_file` (`:1029`) | Action | `save` | P0 |
| Save As | Ctrl+Shift+S | `save_file(path)`; the path form is in the action | Action | `save` | P0 |
| Close | Ctrl+W | Tab close (`tabs.rs:164`) | Action | `close` | P0 |
| Print | Ctrl+P | No print path. No PDF writer. | Missing | `print` *(proposed)* | P1 |
| Print preview | none | Missing (depends on print) | Missing | `print_preview` *(proposed)* | P2 |
| Export | none | `Session::export(to)` (`:1148`): CSV, Markdown, HTML, text | Action | `export` | P0 |
| Export to DOCX/XLSX/ODS | none | `export_docx`, `export_xlsx`, `export_ods` (`:379-395`) | Action | `export` | P0 |
| Export to PDF | none | No PDF writer | Missing | `export` (format `pdf`) | P2 |
| Export to PPTX | none | `export_pptx`; refuses what PPTX output cannot hold | Action | `export` (format `pptx`) | P2 |
| Info (properties) | none | Crate: `metadata` MCP tool, `document.meta` ontology entry | Crate | `metadata` (needs reader action) | P2 |
| Recent | none | Persistent GUI list | GUI-only (proposed) | none; needs sign-off | P2 |
| Options | Ctrl+, | GUI settings | GUI-only | none | P2 |
| Undo | Ctrl+Z | `undo_or_redo` (`:761`); `Command::Undo` | Action | `undo` | P0 |
| Redo | Ctrl+Y | `undo_or_redo`; `Command::Redo` | Action | `redo` | P0 |
| Cut | Ctrl+X | No clipboard model | Missing | `cut` *(proposed)* | P1 |
| Copy | Ctrl+C | No clipboard model | Missing | `copy` *(proposed)* | P1 |
| Paste | Ctrl+V | No clipboard model. `insert_block` takes a `Block` payload, so paste is partly there. | Missing | `paste` *(proposed)* | P1 |
| Paste special | Ctrl+Alt+V | Missing | Missing | `paste_special` *(proposed)* | P2 |
| Format painter | none | Missing. Needs a copy-style model (sheets: `set_style` payload; prose: run style). | Missing | `format_painter` *(proposed)* | P1 |
| Select all | Ctrl+A | GUI selection only | Missing | `select_all` *(proposed, GUI selection)* | P1 |
| Delete | Delete | `delete_block` (`:704`) | Action | `delete_block` | P0 |
| Find | Ctrl+F | `search` (`:440`). Today `/` is bound, and Ctrl+F is not. | Action | `search` | P0 |
| Replace | Ctrl+H | No batch replace. `replace_block` (`:693`) per hit only. | Partial | `find_replace` *(proposed; loops `replace_block`)* | P0 |
| Go To | Ctrl+G | `goto_page` (`:411`). Pages only, no block or cell target. | Partial | `goto_page` | P1 |
| Zoom in | Ctrl+= / Ctrl+scroll | `zoom_in` (`ontology.rs:260`), viewport only | GUI-only | `zoom_in` | P0 |
| Zoom out | Ctrl+- | `zoom_out` (`:261`) | GUI-only | `zoom_out` | P0 |
| Zoom 100% / Fit width | Ctrl+0 / none | Viewport only. `set_zoom` (`session.rs:427`) exists. | GUI-only | `zoom_reset`, `zoom_fit` (GUI) | P1 |
| Page pane | P | `show_page` (`:257`) | GUI-only | `show_page` | P0 |
| Outline pane | O | `show_outline` (`:258`) | GUI-only | `show_outline` | P0 |
| Search results pane | none | `show_search` (`:259`) | GUI-only | `show_search` | P1 |
| Inspector | none | `toggle_inspector` (`:262`) | GUI-only | `toggle_inspector` | P0 |
| Dark theme | none | `theme_dark` (`:263`) | GUI-only | `theme_dark` | P0 |
| Full screen | F11 | Window state | GUI-only (proposed) | none; needs sign-off | P2 |
| Gridlines / ruler | none | Display preference | GUI-only (proposed) | none; needs sign-off | P1 |
| Next tab | Ctrl+Tab | `switch_tab` (`actions.rs:95`) | Action | `switch_tab` | P0 |
| Command palette | Ctrl+K | Window state | GUI-only | `command_palette` | P0 |
| Help | F1 | Opens docs (no engine) | GUI-only (proposed) | none; needs sign-off | P2 |

### 2.2 Documents (Word-style)

Home tab. Clipboard rows are in 2.1. Font and paragraph rows use
`TextStyle` (`doc.rs:~360`: bold, italic, strikethrough, underline, superscript,
subscript, font, size, colour, background) on `Run` (`doc.rs:342`). The gap is
that a formatting change needs a run-range command. `replace_block` swaps the
whole block, so every row marked Partial works at block granularity only.

| Button | Shortcut | Engine capability | Status | Ontology action | Pri |
|---|---|---|---|---|---|
| Font family | Ctrl+Shift+F | `TextStyle.font` on runs. No run-range command. | Partial | `format_text` *(proposed)* | P1 |
| Font size | Ctrl+Shift+P | `TextStyle.size` (points) | Partial | `format_text` | P1 |
| Grow font | Ctrl+] | `size` + 1 pt | Partial | `format_text` | P2 |
| Shrink font | Ctrl+[ | `size` - 1 pt | Partial | `format_text` | P2 |
| Bold | Ctrl+B | `TextStyle.bold` | Partial | `format_text` | P0 |
| Italic | Ctrl+I | `TextStyle.italic` | Partial | `format_text` | P0 |
| Underline | Ctrl+U | `TextStyle.underline` | Partial | `format_text` | P0 |
| Strikethrough | none | `TextStyle.strikethrough` | Partial | `format_text` | P1 |
| Subscript | Ctrl+= | `TextStyle.subscript` | Partial | `format_text` | P1 |
| Superscript | Ctrl+Shift+= | `TextStyle.superscript` | Partial | `format_text` | P1 |
| Font colour | none | `TextStyle.color` | Partial | `format_text` | P1 |
| Highlight | none | `TextStyle.background` (not a highlight palette) | Partial | `format_text` | P1 |
| Clear formatting | Ctrl+Space | Replace the block with plain runs | Partial | `clear_format` *(proposed)* | P1 |
| Change case | Shift+F3 | Text transform. Missing as a command. | Missing | `change_case` *(proposed)* | P2 |
| Align left | Ctrl+L | `Paragraph.align` (`doc.rs`) | Partial | `format_paragraph` *(proposed)* | P1 |
| Center | Ctrl+E | `Paragraph.align` | Partial | `format_paragraph` | P1 |
| Align right | Ctrl+R | `Paragraph.align` | Partial | `format_paragraph` | P1 |
| Justify | Ctrl+J | `Paragraph.align` | Partial | `format_paragraph` | P1 |
| Bullets | none | `Block::List` (`doc.rs:130`) | Partial | `format_list` *(proposed)* | P1 |
| Numbering | none | `Block::List` ordered | Partial | `format_list` | P1 |
| Multilevel list | none | Nested lists unverified | Missing | `format_list` | P2 |
| Decrease indent | Ctrl+Shift+M | `Paragraph.indent` | Partial | `format_paragraph` | P1 |
| Increase indent | Ctrl+M | `Paragraph.indent` | Partial | `format_paragraph` | P1 |
| Line spacing | Ctrl+1 / Ctrl+5 / Ctrl+2 | No spacing field in the paragraph model | Missing | `set_line_spacing` *(proposed)* | P2 |
| Sort paragraphs | none | Missing | Missing | `sort_blocks` *(proposed)* | P2 |
| Show marks (¶) | Ctrl+Shift+8 | Display only | GUI-only (proposed) | none; needs sign-off | P2 |
| Shading | none | Missing | Missing | `format_paragraph` | P2 |
| Borders | none | Missing | Missing | `format_paragraph` | P2 |
| Styles gallery: Normal | Ctrl+Shift+N | `Block::Paragraph` | Partial | `set_block_style` *(proposed)* | P0 |
| Styles gallery: Heading 1 to 6 | Ctrl+Alt+1 to 6 | `Block::Heading { level }` | Partial | `set_block_style` | P0 |
| Styles gallery: Quote | none | `Block::Quote` | Partial | `set_block_style` | P1 |
| Styles gallery: Code | none | `Block::Code` | Partial | `set_block_style` | P1 |
| Named styles (define, modify) | none | No named prose style table | Missing | `define_style` *(proposed)* | P2 |
| Dictate | none | No speech engine | Missing | none | P2 |

Insert tab (Documents):

| Button | Shortcut | Engine capability | Status | Ontology action | Pri |
|---|---|---|---|---|---|
| Table | none | `Block::Table` (`doc.rs:259`), `insert_block` with a table payload. No table-cell command. | Partial | `insert_table` *(proposed; wraps `insert_block`)* | P1 |
| Add row / column (table) | none | No table-cell command | Missing | `table_edit` *(proposed)* | P2 |
| Picture | none | `Block::Figure` with `ImageRef`. `insert_block` takes a figure payload. | Partial | `insert_picture` *(proposed)* | P1 |
| Shapes | none | No shape model | Missing | `insert_shape` *(proposed)* | P2 |
| Icons / 3D models | none | Missing | Missing | `insert_icon` *(proposed)* | P2 |
| Chart | none | No chart model (see R8) | Missing | `insert_chart` *(proposed)* | P2 |
| SmartArt | none | Missing | Missing | none | P2 |
| Link | Ctrl+K (see Q5) | `Cell.href` exists on cells only. No inline link in `Run`. | Partial | `insert_link` *(proposed)* | P1 |
| Bookmark | none | Bookmark tree is readable (`document.outline`). No write. | Crate | `insert_bookmark` *(proposed)* | P2 |
| Cross-reference | none | Missing | Missing | none | P2 |
| Header | none | `Section` has no header field (`doc.rs:51`) | Missing | `set_header_footer` *(proposed)* | P1 |
| Footer | none | Same | Missing | `set_header_footer` | P1 |
| Page number | none | Missing (no field model) | Missing | `insert_field` *(proposed)* | P1 |
| Text box | none | No positioned text | Missing | `insert_text_box` *(proposed)* | P2 |
| Date and time | none | Inserts as text via `insert_block` | Partial | `insert_block` | P2 |
| Equation | none | Missing | Missing | `insert_equation` *(proposed)* | P2 |
| Symbol | none | Text only. No symbol picker. | Partial | `insert_text` *(proposed)* | P2 |
| Page break | Ctrl+Enter | `Block::PageBreak` (`doc.rs:156`) | Action | `insert_block` | P1 |
| Comment | Ctrl+Alt+M | No comment model | Missing | `add_comment` *(proposed)* | P1 |
| Footnote | Ctrl+Alt+F | `Inline::FootnoteRef`, `Section.notes`. DOCX writer refuses footnotes (`writer_docx.rs:142`). | Crate | `insert_footnote` *(proposed)* | P2 |
| Endnote | Ctrl+Alt+D | Same as footnote, end of document | Crate | `insert_footnote` | P2 |

Layout tab (Documents):

| Button | Shortcut | Engine capability | Status | Ontology action | Pri |
|---|---|---|---|---|---|
| Margins | none | No margin field. `Section.page_size` exists. | Missing | `set_page_setup` *(proposed)* | P1 |
| Orientation | none | `PageSize` (orientation unverified) | Partial | `set_page_setup` | P1 |
| Size | none | `Section.page_size` | Partial | `set_page_setup` | P1 |
| Columns | none | Missing | Missing | `set_page_setup` | P2 |
| Breaks (page, column) | Ctrl+Enter | `PageBreak` (see Insert) | Action | `insert_block` | P1 |
| Line numbers | none | Missing | Missing | `set_page_setup` | P2 |
| Watermark / page colour / page borders | none | Missing | Missing | `set_page_setup` | P2 |
| Indent and spacing (paragraph) | none | Same as 2.2 Paragraph | Partial | `format_paragraph` | P1 |

Review tab (Documents):

| Button | Shortcut | Engine capability | Status | Ontology action | Pri |
|---|---|---|---|---|---|
| Spelling and grammar | F7 | No spellchecker. Searches for "spell" only hit font and format code. | Missing | `spell_check` *(proposed)* | P1 |
| Thesaurus | Shift+F7 | Missing | Missing | `thesaurus` *(proposed)* | P2 |
| Word count | none | Counts can come from `blocks()`. Status bar shows the count. | Partial | `word_count` *(proposed)* | P1 |
| New comment | Ctrl+Alt+M | Missing (see Insert) | Missing | `add_comment` | P1 |
| Delete comment | none | Missing | Missing | `delete_comment` *(proposed)* | P1 |
| Previous / next comment | none | Missing | Missing | `list_comments` *(proposed)* | P2 |
| Track changes | Ctrl+Shift+E | No tracked-change model (0 hits in `src`). The proposal queue is the closest thing. | Missing | `track_changes` *(proposed; maps to the proposal queue, see Q7)* | P2 |
| Accept proposal | none | `accept_proposal` (`session.rs:623`). Human only. | Action | `accept_proposal` | P0 |
| Reject proposal | none | `reject_proposal` (`session.rs:647`). Human only. | Action | `reject_proposal` | P0 |
| Next / previous change | none | `list_proposals` (`session.rs:589`) | Action | `list_proposals` | P1 |
| Show markup | none | Display only | GUI-only (proposed) | none | P2 |
| Compare | none | Missing | Missing | `compare_documents` *(proposed)* | P2 |
| Check accessibility | none | Missing | Missing | `check_accessibility` *(proposed)* | P2 |

View tab (Documents): Page, Outline, Search pane, Inspector, Zoom, Dark theme
are in 2.1. Read mode, Print layout and Web layout are GUI-only (view state).
Ruler and gridlines are GUI-only (proposed, see Q9). Split and New
window are Missing and P2. Tabs replace them.

### 2.3 Spreadsheets (Excel-style)

Font, Alignment, Fill and Border use `Style` (`cell_style.rs:284`: font, fill,
border, align) through `set_style` (`actions.rs:954`, MCP `set_style` at
`mcp.rs:117`). A human GUI write applies `Command::SetStyle` directly, which is
the same path `apply_commands` takes. Agents propose.

**As built (R0).** A person's ribbon write applies directly, as the person:
`execute_transaction` with one `set_style` command, actor user. It is
revision-checked and undoable from the Quick Access Undo. Agent `set_style`
still proposes, and the person accepts or rejects it on the Review tab; a
proposer cannot accept its own proposal. Cells act on A1 only (`ACTIVE_RANGE`)
until a grid selection exists, which R2 adds. Colours are fixed swatches
(red font `#C00000`, yellow fill `#FFEE00`), not pickers; pickers wait for the
R2 value picker.

| Button | Shortcut | Engine capability | Status | Ontology action | Pri |
|---|---|---|---|---|---|
| Font family | none | `Font.name` via `set_style` | Action | `set_style` | P0 |
| Font size | none | `Font.size` (hundredths of a point) via `set_style` | Action | `set_style` | P0 |
| Bold | Ctrl+B | `Font.bold` | Action | `set_style` | P0 |
| Italic | Ctrl+I | `Font.italic` | Action | `set_style` | P0 |
| Underline | Ctrl+U | `Font.underline` (none, single, double) | Action | `set_style` | P0 |
| Strikethrough | none | `Font.strike` | Action | `set_style` | P1 |
| Font colour | none | `Font.color` | Action | `set_style` | P0 |
| Superscript / subscript | none | `Font.script` | Action | `set_style` | P1 |
| Fill colour | none | `Fill` (solid, fg, bg) | Action | `set_style` | P0 |
| Borders: all, outside, thick outside, bottom, top, left, right, none | none | `Border` per side | Action | `set_style` | P0 |
| Border style and colour pickers | none | `Border` style enum (13 styles) | Action | `set_style` | P1 |
| Align left / centre / right | none | `Align.horizontal` | Action | `set_style` | P0 |
| Align top / middle / bottom | none | `Align.vertical` | Action | `set_style` | P1 |
| Wrap text | none | `Align.wrap` | Action | `set_style` | P0 |
| Merge and centre | none | `Command::MergeCells` (`command.rs:92`) via `execute_transaction` | Action | `execute_transaction` | P0 |
| Unmerge | none | `Command::UnmergeCells` (`:101`) | Action | `execute_transaction` | P1 |
| Increase / decrease indent | none | `Align.indent` | Action | `set_style` | P1 |
| Orientation (rotate text) | none | `Align.rotation` | Action | `set_style` | P2 |
| Cell styles gallery (Normal, Heading, Total, Input, Output) | none | `StyleTable` holds indexed looks (`Xf`). Named cell styles are not in the model. | Partial | `set_style` (presets) | P0 |
| Number format: General, Number, Currency, Accounting, Percent, Date, Time, Text | none | `Cell.number_format` (`sheet.rs:437`), set per cell through `SetCell` | Partial | `execute_transaction` | P0 |
| Currency / Percent / Comma | none | Same | Partial | `execute_transaction` | P1 |
| Increase / decrease decimal | none | `number_format` string edit | Partial | `execute_transaction` | P1 |
| Conditional formatting | none | Missing (ODS import refuses it, `odf/workbook.rs:2026`) | Missing | `add_conditional_format` *(proposed)* | P2 |
| Format as table | none | Missing | Missing | `format_as_table` *(proposed)* | P2 |
| Cell styles (define new) | none | Named styles missing | Missing | `define_cell_style` *(proposed)* | P2 |

Home group (Spreadsheets), edit and structure:

| Button | Shortcut | Engine capability | Status | Ontology action | Pri |
|---|---|---|---|---|---|
| Insert cells / rows / columns | Ctrl+Shift+= | `SheetEdit::Insert` / `StructuralEdit` (`command.rs:75`) | Action | `execute_transaction` | P0 |
| Delete cells / rows / columns | Ctrl+- | `StructuralEdit` (delete) | Action | `execute_transaction` | P0 |
| Format: row height | none | `Command::Resize` (ADF 1.17) | Action | `execute_transaction` | P1 |
| Format: column width | none | `Command::Resize` (ADF 1.17) | Action | `execute_transaction` | P1 |
| Move sheet left or right | none | `Command::MoveSheet` (ADF 1.17) | Action | `execute_transaction` | P1 |
| Hide / unhide sheet | none | `Command::SetSheetHidden` (ADF 1.17) | Action | `execute_transaction` | P1 |
| Hide / unhide rows and columns | Ctrl+9 (rows) | Hidden rows and columns in the model (`sheet.rs`, `include_hidden`) | Partial | `set_hidden` *(proposed)* | P1 |
| AutoFit | none | Missing | Missing | `autofit` *(proposed)* | P2 |
| Sort A to Z / Z to A | none | No sort command. (`calc.rs:4283` `sort_order` is for formulas.) | Missing | `sort_range` *(proposed)* | P1 |
| Custom sort | none | Missing | Missing | `sort_range` | P2 |
| Filter | Ctrl+Shift+L | No filter model | Missing | `filter_range` *(proposed)* | P1 |
| AutoSum (Sum) | Alt+= | Formula text via `SetCell` | Partial | `execute_transaction` | P0 |
| Average, Count, Min, Max | none | Formula text via `SetCell` | Partial | `execute_transaction` | P1 |
| Recalculate (F9) | F9 | `Command::Recalculate` and `sheet.recalc` (MCP) | Action | `execute_transaction` | P1 |
| Clear contents / formats | Delete | `ClearCell` (`command.rs:45`); clear format via `set_style` default | Action | `execute_transaction` | P0 |
| Freeze panes | none | Not imported (`sheet.rs:50`, "frozen panes not imported"). No model. | Missing | `freeze_panes` *(proposed)* | P1 |
| Find and replace (cells) | Ctrl+H | Cell search via `search` (partial) | Partial | `find_replace` | P0 |
| Paste / cut / copy ranges | Ctrl+C / V / X | Batch `SetCell` through `execute_transaction` | Partial | `copy_range` *(proposed)* | P1 |
| Paste values | none | Missing | Missing | `paste_special` | P1 |
| Insert function (fx) | Shift+F3 | Formula parser exists (`formula.rs`). No function browser. | Partial | `insert_function` *(proposed)* | P1 |
| Name manager | Ctrl+F3 | `defined_names` read (`sheet.rs:173`) | Crate | `define_name` *(proposed)* | P2 |

Insert tab (Spreadsheets):

| Button | Shortcut | Engine capability | Status | Ontology action | Pri |
|---|---|---|---|---|---|
| Table (sheet table) | Ctrl+T | Missing (see Format as table) | Missing | `format_as_table` | P2 |
| Chart | none | No chart model (see R8) | Missing | `insert_chart` | P1 |
| PivotTable | none | Missing | Missing | none | P2 |
| Hyperlink | Ctrl+K (see Q5) | `Cell.href` | Partial | `insert_link` | P1 |
| Comment / note on cell | Shift+F2 | Missing | Missing | `add_comment` | P2 |
| Symbol | none | Text only | Partial | `insert_text` | P2 |

Page Layout tab (Spreadsheets): margins, orientation, size, print area, print
titles, gridlines print. Same as 2.2 Layout. Print area and titles are Missing
(P2). Printing is Missing (see 2.1).

Data tab (Spreadsheets): sort and filter (above), data validation, what-if,
group and outline. Data validation is Missing (P2). Group and outline is Missing (P2).

Formulas tab (Spreadsheets): AutoSum, Insert Function, Recent, Financial,
Logical, Text, Date, Lookup, Math, More, Name Manager, Define Name, Trace
Precedents, Trace Dependents, Show Formulas. Function categories are read from
the parser, which knows the formula set. Trace Precedents and Trace Dependents
are Missing (P2). Show Formulas is GUI-only (display).

Review tab (Spreadsheets): protect sheet (Missing, P2), notes and comments
(Missing, P2), accept and reject proposals (Action, P0, same as 2.2).

View tab (Spreadsheets): gridlines, headings, freeze (above), zoom (GUI-only),
Normal and Page Break Preview (GUI-only), split (Missing, P2).

### 2.4 Slides (PowerPoint-style)

Slides are `SectionKind::Slide` sections (`doc.rs:65`). A new presentation has
one empty slide section (`session.rs:121`). There is no command to add,
delete or reorder sections. `Section.notes` exists, which covers speaker notes.

| Button | Shortcut | Engine capability | Status | Ontology action | Pri |
|---|---|---|---|---|---|
| New slide | Ctrl+M | No section-add command | Missing | `new_slide` *(proposed)* | P1 |
| Layout gallery (Title, Title and Content, Blank) | none | No placeholder model | Missing | `set_slide_layout` *(proposed)* | P1 |
| Reset slide | none | Missing | Missing | `set_slide_layout` | P2 |
| Section | none | Sections exist in the model; no section command | Missing | `new_section` *(proposed)* | P2 |
| Duplicate slide | Ctrl+D | Missing | Missing | `duplicate_slide` *(proposed)* | P1 |
| Delete slide | Delete (sorter) | No section-delete command | Missing | `delete_slide` *(proposed)* | P1 |
| Move slide up / down | none | No section-move command | Missing | `move_slide` *(proposed)* | P1 |
| Font family, size, bold, italic, underline, colour, highlight, clear | Ctrl+B etc. | Same run gap as 2.2 | Partial | `format_text` | P1 |
| Paragraph: align, bullets, numbering, indent | Ctrl+E etc. | Same as 2.2 | Partial | `format_paragraph` | P1 |
| Shapes gallery | none | No shape model | Missing | `insert_shape` | P1 |
| Arrange (position and size) | none | `slide_arrange` types a frame's geometry; no order, group or align | Partial | `execute_transaction` (`place_frame`) | P2 |
| Shape fill, outline, effects | none | Missing | Missing | `format_shape` *(proposed)* | P2 |
| Text box | none | `slide_text_box` adds a frame | Action | `execute_transaction` (`insert_block`) | P1 |
| Quick styles | none | Missing | Missing | none | P2 |
| Find and replace (slides) | Ctrl+H | Same as 2.2 | Partial | `find_replace` | P1 |
| Picture (slide) | none | `Block::Figure` in a slide section | Partial | `insert_picture` | P1 |
| Table (slide) | none | `Block::Table` | Partial | `insert_table` | P2 |
| Chart (slide) | none | No chart model | Missing | `insert_chart` | P2 |
| Link (slide) | Ctrl+K | Same as 2.2 | Partial | `insert_link` | P2 |
| Themes gallery | none | No theme or master model | Missing | `set_theme` *(proposed)* | P2 |
| Variants | none | Missing | Missing | `set_theme` | P2 |
| Slide size | none | `Section.page_size` (`doc.rs:58`) | Partial | `set_page_setup` | P2 |
| Background style | none | Missing | Missing | `set_background` *(proposed)* | P2 |
| Transitions gallery | none | No transition model (2 hits, both incidental) | Missing | `set_transition` *(proposed)* | P2 |
| Transition duration and sound | none | Missing | Missing | `set_transition` | P2 |
| Apply transition to all | none | Missing | Missing | `set_transition` | P2 |
| Animations gallery | none | No animation model | Missing | `set_animation` *(proposed)* | P2 |
| From beginning (present) | F5 | Display list per page (`display_list`, `session.rs:286`). No present mode. | Partial | `start_presentation` *(proposed)* | P1 |
| From current slide | Shift+F5 | Same | Partial | `start_presentation` | P1 |
| Presenter view | none | Missing | Missing | `start_presentation` | P2 |
| Record slide show, rehearse timings | none | Missing | Missing | `record_timings` *(proposed)* | P2 |
| Speaker notes (toggle panel, edit) | none | `Section.notes` (`doc.rs:57`); no notes command | Crate | `set_speaker_notes` *(proposed)* | P1 |
| Normal, Slide Sorter, Notes Page views | none | View state | GUI-only | none; needs sign-off | P2 |
| Spelling (slides) | F7 | Missing (see 2.2) | Missing | `spell_check` | P1 |
| Comments (slides) | Ctrl+Alt+M | Missing | Missing | `add_comment` | P2 |

### 2.5 Notes (OneNote-style)

The Notes workspace is disabled. There is no notebook, section-of-pages or
ink type in the engine (`GUI_PLAN.md` 1.6). Every button is Missing until the
owner decides the model (Q8). Table rows are kept so the ribbon shows the
standard layout from day one.

| Button | Shortcut | Engine capability | Status | Ontology action | Pri |
|---|---|---|---|---|---|
| New page | Ctrl+N (verify) | No notebook model | Missing | `new_page` *(proposed)* | P1 |
| New section | none | No notebook model | Missing | `new_section` *(proposed)* | P1 |
| New section group | none | Missing | Missing | `new_section_group` *(proposed)* | P2 |
| Page list / section navigator | none | Outline of blocks only (`show_outline`) | Partial | `show_outline` | P1 |
| Tag: to-do checkbox | Ctrl+1 (verify) | No tag type | Missing | `add_tag` *(proposed)* | P1 |
| Tag: important, question, and others | Ctrl+2, Ctrl+3 (verify) | Missing | Missing | `add_tag` | P1 |
| Find tags | none | Missing | Missing | `find_tags` *(proposed)* | P2 |
| Pen (ink) | none | No ink or stroke type | Missing | `add_ink` *(proposed)* | P2 |
| Highlighter (ink) | none | Missing | Missing | `add_ink` | P2 |
| Eraser and lasso | none | Missing | Missing | `erase_ink` *(proposed)* | P2 |
| Ink to text | none | Missing | Missing | `ink_to_text` *(proposed)* | P2 |
| Page templates | none | Missing | Missing | `set_page_template` *(proposed)* | P2 |
| Quick note | none | Missing | Missing | `new_page` | P2 |
| Search all notes | Ctrl+F | Per-document search only | Partial | `search` | P1 |
| Insert picture or file | none | `Block::Figure` | Partial | `insert_picture` | P2 |
| Insert table, link, date | none | As 2.2 | Partial | `insert_table` | P2 |
| Page version history | none | Undo log and `history_conflicts` (partial) | Partial | `history_conflicts` | P2 |
| Export notebook | none | Missing | Missing | `export` | P2 |

### 2.6 Count

Counts are from the tables above (the rows marked as buttons).

| Workspace | Buttons | Action | Crate | Partial | Missing | GUI-only |
|---|---|---|---|---|---|---|
| Shared (2.1) | 39 | 12 | 1 | 2 | 10 | 14 |
| Documents (2.2, all sub-tabs) | 76 | 5 | 3 | 34 | 32 | 2 |
| Spreadsheets (2.3) | 50 | 22 | 1 | 13 | 14 | 0 |
| Slides (2.4) | 35 | 0 | 1 | 9 | 24 | 1 |
| Notes (2.5) | 18 | 0 | 0 | 5 | 13 | 0 |
| **Total** | **218** | **39** | **6** | **63** | **93** | **17** |

"Exists" (Action or Crate) is 45 of 218. Partial is 63. Missing is 93. Recorded
GUI-only is 17. The Missing rows are the owner's real gap, and most of them are
blocked by the engine gaps in section 3, not by the GUI.

---

## 3. Engine gaps, ranked by how many buttons they block

| Rank | Gap | Blocks (approx. rows) | Where it would go |
|---|---|---|---|
| 1 | **Run-range formatting command.** Only whole-block `replace_block` exists. Needs `Command::SetRunStyle { block, range, style }`. | Documents font, paragraph, highlight, clear format (about 20) and slide text (about 8) | `src/command.rs`, `src/doc.rs` |
| 2 | **Clipboard model** (range and block copy and paste) | Cut, copy, paste, paste special, format painter, copy ranges, paste values (about 8) | `src/command.rs` |
| 3 | **Section commands** (add, delete, move, duplicate slide; add a notebook page) | New slide, delete, move, duplicate, layout (about 8) | `src/command.rs`, `src/doc.rs` |
| 4 | **Chart model** | Chart in all three tabs (about 4) | New `src/chart.rs`, ODS and XLSX writers |
| 5 | **Comments and tracked changes** | Comment, delete comment, track changes (about 6) | `src/doc.rs`, `src/proposal.rs` |
| 6 | **Spellcheck engine** (dictionary, licence) | Spelling and grammar, thesaurus (about 3) | New crate or module (Q3) |
| 7 | **Sort, filter, freeze panes, conditional formatting, row height** | About 9 Excel rows | `src/sheet.rs`, `src/sheet_edit.rs` |
| 8 | **Header, footer, page number, margins** (`Section` has page size only) | About 6 | `src/doc.rs` |
| 9 | **Shape and text-box model** (positioned content) | Shapes, text box, arrange, shape format (about 6) | New model, not `Block` |
| 10 | **Transitions and animations** | About 6 | New model; no writer |
| 11 | **Notebook model** (notebook, section, page, tag, ink) | Notes workspace (about 17) | New `SectionKind` (Q8) |
| 12 | **PDF and PPTX writers** | Print, export PDF and PPTX (about 4) | New writers |
| 13 | **Inline hyperlink in prose** | Link, insert link (about 4) | `TextStyle` or a new inline |
| 14 | **Named cell styles** | Cell styles gallery and define (about 2) | `src/cell_style.rs` |

The first gap is the one that matters most. Without a run-range command, every
prose font button is Partial. Engine work for it is small and self-contained,
and it is the R1 entry requirement.

---

## 4. Staged build plan

Each stage ends with a headless test, and each button is one registry row. The
palette and ontology tests stay green because of the rules below.

### 4.1 Rules that keep tests green at every stage

| Rule | Why | Which test it keeps green |
|---|---|---|
| Every ribbon button has a `CHROME_COMMANDS` id. Missing buttons use `Binding::Planned`. | The palette reads `CHROME_COMMANDS`, so a new button adds a palette entry automatically. `Planned` is skipped. | `every_window_command_is_in_the_palette` (`palette.rs:155`) |
| Every new action name goes into `ACTIONS` and `capabilities` at the same time. | Stops an action existing without being described. | `every_documented_operation_is_a_real_action` (`ontology.rs:385`) |
| A new action that needs an argument the palette cannot supply goes in `EXCLUDED` with a reason. | Palette rule. | `every_action_is_in_the_palette_or_excluded_with_a_reason` (`palette.rs:123`) |
| Every `Planned` action is in the `PLANNED` list. | Ontology check for unimplemented buttons. | `every_chrome_command_is_declared_or_a_recorded_exclusion` (`ontology.rs:305`) |
| `shell()` is not changed. Ribbon geometry is a new function. | Partition test. | `regions_partition_the_window_at_the_held_sizes` (`chrome.rs`) |
| A new crate operation goes into `src/ontology.rs` (manifest) and MCP, or into the unmapped list with a reason. | `tests/ontology.rs` checks both directions. | `tests/ontology.rs`, `tests/cross_surface.rs` |
| Each write action has a cross-surface test: CLI, MCP and the reader `Session` give the same revision and digest. | GUI_PLAN 3.4.4. | `tests/cross_surface.rs` |

### 4.2 Stages

| Stage | Scope | Buttons (P0 only unless noted) | Headless test | Blocked by |
|---|---|---|---|---|
| **R0** | Ribbon shell, QAT, and every button the engine already supports. Spreadsheets cell styles. | Shared: New, Open, Save, Save As, Close, Export, Undo, Redo, Delete, Find, Replace (loop), Zoom and panes (GUI-only), Next tab. Spreadsheets: all Font, Alignment, Fill, Border, Wrap, Merge, Number format (per cell), Insert/Delete cells, rows and columns, Clear, AutoSum. Documents: Styles gallery (Heading 1 to 6, Normal). Review: Accept and Reject proposals. | `ribbon_band` geometry tests (1.1); registry test that every `RIBBON` row resolves to a `CHROME_COMMANDS` id; test that each Action button's `ACTIONS` name is correct; test that Spreadsheets Font button through `set_style` gives the same revision as MCP `set_style` with the same look. | Nothing |
| **R1** | Documents text: run formatting, paragraphs, lists, indent, page break, basic table and picture. Clipboard (text only). | Bold, Italic, Underline, Font, Size, Colour, Highlight, Clear format, Align, Bullets, Numbering, Indent, Page break, Table, Picture. | `SetRunStyle` round-trips through ADF, DOCX and ODT export; undo restores the block; cross-surface test for `format_text`. | Gap 1 (run formatting), gap 2 for Paste |
| **R2** | Spreadsheets Excel-only: sort, filter, row height, column width, hide, freeze, number-format presets, sums, Chart insert stub. | Sort, Filter, Row height, Column width, Hide, Freeze, Average/Count/Min/Max, Recalculate, Insert function. | Sort is stable and matches the recalc result; sort is one undo step; freeze survives ODS and XLSX export or is listed as an import note. | Gap 7 |
| **R3** | Review: Find and replace across documents and sheets, comments, word count, spelling (if Q3 is answered). Proposals as track changes. | Replace (across), Comment, Delete comment, Word count, Spelling, Next and previous change. | Comment round-trips ADF; word count equals `blocks()` count on the sample corpus; spellcheck test uses a fixed dictionary. | Gap 5, gap 6 |
| **R4** | Insert richer content: header and footer, page number, link, footnote, image formats. | Header, Footer, Page number, Link, Footnote, Endnote. | Header survives DOCX export (writer change needed); footnote export is refused with a named reason, not silently dropped. | Gap 8, gap 13 |
| **R5** | Page layout: margins, orientation, size, breaks, print. | Margins, Orientation, Size, Print, Print preview. | Print path produces a PDF that `pdf` reader reopens; margin change is one undo step. | Gap 8, gap 12 |
| **R6** | Slides: slide add, delete, move, duplicate, layout, speaker notes, text and picture, present (F5). | New slide, Delete, Move, Duplicate, Layout, Speaker notes, Present, all text buttons on slides. | Slide count and order equal after ADF save and reopen; presentation run shows each slide's display list. | Gap 3, gap 1 |
| **R7** | Slides: shapes, text box, theme, transitions, animations. | Shapes, Text box, Arrange, Theme, Transitions, Animations. | Shape round-trips ADF; PPTX writer refusal is named (gap 12). | Gap 9, gap 10, gap 12 |
| **R8** | Charts (all three tabs), with a chart model. | Chart (Insert in Spreadsheets, Documents and Slides). | Chart values follow a cell change after recalc; chart survives XLSX and ODS export. | Gap 4 |
| **R9** | Notes workspace. | Every Notes row. | Notebook page round-trips ADF; tag state survives undo. | Gap 11 (Q8) |

R0 is the smallest version that is useful. It turns the current toolbar into a
ribbon, adds the Office shortcuts the engine already has, and exposes the
existing spreadsheet cell styles through `set_style`. It adds no engine code.
R0 scope in one place:

- New code: `apps/reader/src/ribbon.rs` (layout, tabs, groups), a `RIBBON`
  table, `ribbon_band` in `chrome.rs`, ribbon hit-testing in `main.rs`.
- Registry: `Binding::Planned`; new bindings for Ctrl+Y, Ctrl+N, Ctrl+F, Ctrl+H, Ctrl+G.
- New actions (proposed): `set_block_style` (a wrapper over `replace_block` for
  Normal and Heading 1 to 6, Partial until R1) and `find_replace` (a loop over
  `search` and `replace_block`). Both go into `ACTIONS` and `capabilities`.
- Buttons live in R0: every Action row in 2.1 and 2.3, the Styles gallery rows,
  and Accept and Reject in Review. Missing rows are visible and disabled.
- Tests: the geometry tests in 1.1, the registry test that every `RIBBON` id
  resolves, and one cross-surface check that a Spreadsheets `set_style` from the
  ribbon and from MCP gives the same revision.

**As built (R0), deviations from the bullets above.**

- `set_block_style` and `find_replace` were not added to `ACTIONS`. Heading 1 to
  3 and Normal write through the existing `replace_block` on the outline-selected
  block. Replace is Planned.
- Ctrl+N and Ctrl+F were bound (Ctrl+F was `/`). Ctrl+F1 pins the ribbon.
  Ctrl+Y, Ctrl+H and Ctrl+G were not added.
- Groups that do not fit scroll with arrow chips. There is no "More" drop-down.
- The "Missing rows are visible and disabled" rule is not met for the rows in
  the reconciliation below. They are not drawn. Adding them as Planned entries
  needs a tab placement for each and a backlog name, which is R1 work.

**R0 reconciliation with section 2.6.** The inventory has 218 rows. The `RIBBON`
table has 200 entries: Action 34, Planned 150, GUI-only 16. The two do not
match one to one, so each inventory row is classified against the table by
label.

| Inventory section | Rows | Exact label on the ribbon | Covered by a variant or partial entry | Omitted, not drawn | Menu or QAT only |
|---|---|---|---|---|---|
| 2.1 Shared | 39 | 14 | 0 | 0 | 25 |
| 2.2 Documents | 76 | 38 | 12 | 26 | 0 |
| 2.3 Spreadsheets | 50 | 14 | 30 | 6 | 0 |
| 2.4 Slides | 35 | 9 | 21 | 5 | 0 |
| 2.5 Notes | 18 | 2 | 6 | 10 | 0 |
| **Total** | **218** | **77** | **69** | **47** | **25** |

The 25 menu or QAT rows are not ribbon-tab buttons. They are not verified
against `CHROME_COMMANDS` in this pass. The 47 omitted rows are:

- Documents (26): Grow font, Shrink font, Subscript, Superscript, Change case,
  Multilevel list, Sort paragraphs, Show marks (GUI-only), Shading, Borders,
  Named styles, Dictate, Add row or column, Shapes, Icons and 3D models, Chart,
  SmartArt, Bookmark, Cross-reference, Equation, Endnote, Line numbers,
  Watermark, page colour and page borders, Show markup (GUI-only), Compare,
  Check accessibility.
- Spreadsheets (6): Unmerge, Conditional formatting, Cell styles (define new),
  AutoFit, Average, Count, Min and Max, Paste values.
- Slides (5): Reset slide, Section, Arrange, Shape fill, outline and effects,
  Quick styles.
- Notes (10): New section group, Page list and section navigator, Tag:
  important and question, Find tags, Eraser and lasso, Ink to text, Page
  templates, Quick note, Page version history, Export notebook.

**R0.1 (done).** The omitted rows are now drawn: 53 buttons (the Documents page colour and page borders are two buttons, and "Average, Count, Min and Max" are four), all `Planned` except two `GUI-only` display toggles (Show marks, Show markup). 22 new backlog names were added to `PLANNED`. `every_inventory_row_r0_omitted_is_now_drawn` pins each label. The 25 menu or QAT rows are still not checked against `CHROME_COMMANDS`.

Final R0 button counts, as built: 200 ribbon entries (Action 34, Planned 150,
GUI-only 16). Plus 47 inventory rows not drawn and 25 menu or QAT rows.

---

## 5. Adaptation at 900x600

| Measure | 1400x800 | 900x600 |
|---|---|---|
| Inspector | 280 px | 280 px (40% cap is 360, so 280 applies) |
| Content width | 1400 - 48 - 280 = 1072 px | 900 - 48 - 280 = 572 px |
| Body height | 800 - 36 - 30 - 24 = 710 px | 600 - 36 - 30 - 24 = 510 px |
| Ribbon default | Expanded, 96 px (24 tab row + 72 group band) | **Collapsed**, 24 px (tab row only). Tab click opens the group as a drop-down. |
| Canvas height | 710 - 96 = 614 px | 510 - 24 = 486 px (collapsed); 414 px (expanded) |
| Groups at 572 px | Full: icon and label | Group labels hidden below 800 px content width. Groups beyond the right edge fold into one "More" drop-down. |
| Ribbon collapse rule | Automatic at body height <= 540 px or content width < 700 px. The user can pin it open. | Same rule applies. |

The collapse rule is a pure function of the rectangle, so a test can check both
held sizes. It does not depend on the window's state.

---

## 6. Owner questions

| # | Question | Options and what each costs |
|---|---|---|
| **Q1** | Icon source and licence. | (a) Lucide (ISC), a monoline set that matches `draw_workspace_icon`. (b) Fluent UI icons (MIT). (c) Material Symbols (Apache 2.0). (d) Hand-drawn strokes. Option (a) or (b) are permissive. Every option needs a licence file in the repo, and the icons are drawn as `Painter` paths, so no bitmaps. |
| **Q2** | Ribbon versus menus only on small windows. | (a) Ribbon on every size, collapsed at 900x600 (proposed in section 5). (b) Menus only below a width threshold, ribbon above it. (c) Ribbon always, with a "More" drop-down. Option (a) keeps one layout. Option (b) is simpler to test but hides the buttons the owner asked for. |
| **Q3** | Spellcheck engine. | (a) Hunspell-compatible dictionaries (needs a dictionary licence check per language). (b) A small built-in English word list (weak). (c) Ship the button disabled until a dictionary is chosen. The button is Missing until one is picked. |
| **Q4** | Charts scope. | (a) Read and display existing charts only (no insert). (b) Insert and edit native charts in ADF, exported to XLSX and ODS. (c) Insert as a picture (static). Option (b) is gap 4 and the largest item. |
| **Q5** | Ctrl+K conflict. | Word and Excel use Ctrl+K for hyperlink. The palette already uses Ctrl+K (`ontology.rs:256`). Options: keep the palette on Ctrl+K and give Link no shortcut, or move the palette to Ctrl+Shift+P and give Link Ctrl+K. |
| **Q6** | Agent `execute_transaction` must become propose-only. | GUI_PLAN 3.4.2 states the gap: MCP and reader `execute_transaction` write directly today. Merge and centre, number format, sums and structural edits all go through it. Options: propose-only for all agents (plan default), or a named, recorded exception for trusted automation (Q11 in `GUI_PLAN.md`). |
| **Q7** | Track changes. | (a) Map track changes onto the proposal queue, so Accept and Reject are the review, and no separate tracked-change model exists. (b) A true tracked-change model in the document (much larger). Option (a) is proposed for R3. |
| **Q8** | Notes model timing. | (a) Build the notebook model now (gap 11, R9). (b) Defer Notes until after R7 and leave the workspace disabled. The workspace is disabled today, so option (b) matches the code. |
| **Q9** | Exclusions for GUI-only buttons. | New GUI-only items in this plan: Read mode, Print layout, Web layout, Ruler, Gridlines, Show marks, Full screen, Help, Recent, Options, Quick Access customisation, slide view modes, Show markup. Each needs a manifest entry with a reason (GUI_PLAN 3.4.1). Approve as a group, or list individually? |
