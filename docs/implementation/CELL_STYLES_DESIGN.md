# Cell styles: design

Status: design only, no code. Scope: the spreadsheet profile of `irondocuments-rs`
(the `Cell` model, ADF persistence, xlsx/xls/ODS readers and writers, the
typesetter path behind the reader's views, conditional formats).

Problem: `Cell` (`src/sheet.rs:379`) carries `value`, `formula`, `number_format`
and `href`. Font, fill, border and alignment are dropped on import and never
written (see "Silent-loss audit" in `REAL_WORKBOOKS.md`). Requirement: formatting
survives import, edit and export; it is human-viewable; memory stays inside
`BUDGETS.md` (120 B/cell, 1M cells).

## 0. Facts this design rests on

- `Sheet::cells` is a sorted `Vec<Cell>`; lookup is a binary search.
- `Cell` is 104 B. A reproduction of the layout in a throwaway `rustc` probe
  (`Value` 24 B, three `Option<String>` 72 B, two `u32` 8 B) gives 104 B, which
  matches the budget's measured value. No crate bench was run.
- `Value::Empty` is documented as "a cell that carries a format or a merge, no
  content", so a formatting-only cell already has a model slot.
- `Sheet::to_section` (`sheet.rs:675`) builds a `doc::Table` with default run
  styles. `doc::Cell` (`doc.rs:281`) has `blocks`, `col_span`, `row_span` only:
  no fill, no border.
- The typesetter emits `RenderOp::Fill`, `Stroke`, `Text` (`engine.rs:1758`).
  Table rules come through `h_lines`/`v_lines` in `emit_table`
  (`typeset/mod.rs:1378`).
- `TextStyle` (`doc.rs:373`) has `font`, `size`, `color`, `background`.
  Nothing in `src/typeset` reads `background`, so it is carried, not painted.
- `typeset/fonts.rs:96` maps any font name to a standard-14 family (Helvetica,
  Times, Courier). A cell in Calibri is stored as Calibri but drawn as Helvetica.
- The reader grid (`apps/reader/web/grid.js`, `renderGrid`) prints
  `cell.value.value` and says "values are unformatted". Number formats are not
  human-visible in the reader today, independent of styles.
- `Command::SetCell` (`command.rs:37`) replaces the whole cell; its undo
  inverse is the old whole cell (`command.rs` ~1089-1104). A new field on `Cell`
  is therefore undone for free.
- ADF readers do not gate on minor. Unknown op tags are refused
  (`oplog.rs:1351`, "unknown operation tag"). Unknown chunk kinds and unknown
  header flag bits are skipped. `decode_sheet` (`codec.rs:948`) treats whatever
  follows the cells as the row-height list, so a style tail appended to the
  sheet record would be misread by an older reader as row heights.

## 1. Model

### 1.1 Interned style table (workbook level)

```text
Xf {                      // index 0 is the default style, always present
  font:   u32,            // -> Font {name?, size (x100 pt), bold, italic,
                          //          underline (none|single|double), strike,
                          //          color, vert_align}
  fill:   u32,            // -> Fill {pattern: u8, fg: Color, bg: Color}; 0 = none
  border: u32,            // -> Border {left, right, top, bottom: Side{style, color}}
  align:  Align,          // {h, v, wrap, indent, rotation}
  numfmt: u32,            // -> number-format table
}
Color = Auto | Rgb([u8;3]) | Theme{index: u8, tint: i16} | Indexed(u8)
```

- Interned by canonical encoding at materialisation (`HashMap<Vec<u8>, u32>`);
  the map is not kept on the cell.
- Cell index is `u32`. Excel's ceiling is 64,000 `cellXfs`; `u16` would fit,
  but `Cell` pads to 8 B alignment either way.
- Cap at 65,535 distinct looks. Beyond it, a cell keeps its number format and
  the import notes "formats beyond 65,535 kept as default" by name.

### 1.2 Per-cell index plus run-length defaults

- **A (stage 1):** add `style: u32` to `Cell`; unformatted cells hold 0.
- **B (stage 2, optional):** move `number_format` into the table (`numfmt`) and
  drop its 24 B `Option<String>`.

| Layout | B/cell | 1M cells (MiB) | vs today |
|---|---|---|---|
| today (probe) | 104 | 99.2 | baseline |
| A: + `style: u32` | 112 | 106.8 | +7.6 MiB (+8%) |
| B: A minus `number_format` | 88 | 83.9 | -15.3 MiB (-15%) |

Both are inside the 120 B/cell budget. B touches every `number_format` reader,
so it is a separate change.

Whole-row and whole-column formatting creates no cells. Per sheet:

```text
row_styles:    Vec<(first: u32, last: u32, xf: u32)>   // sorted, disjoint
column_styles: Vec<(first: u32, last: u32, xf: u32)>   // sorted, disjoint
```

Resolution (ECMA-376 semantics, which ODS must match):
1. Cell present: its `style`. 0 means default even inside a styled row, because
   an explicit cell element means "this xf".
2. Cell absent: the covering row run, else the column run, else 0.

A column formatted to row 1,048,576 is one run. Only existing cells cost 112 B.

### 1.3 File form

In memory the per-cell `u32` keeps lookup at O(log n) and edits cheap. In the
file, the style column is run-length encoded in cell order as
`(first cell index, run length, xf)` varints; default runs are omitted. A column
of a million identical cells is three varints.

### 1.4 Number formats

Stage 1 keeps `Cell.number_format` (already encoded). The effective format is
the cell's, else the xf's `numfmt`, else General. Stage 2 (B) collapses them.

### 1.5 Agent view

`get_workbook` returns the style table once, and each cell only
`"style": <index>` when non-zero. The windowed `workbook_view::query` returns the
indices plus the table entries it references. Token cost follows the number of
distinct looks, not the number of cells.

## 2. ADF persistence

### 2.1 Where the data lives

All three pieces are written only when the workbook has a style.

1. **Styles chunk** (new `ChunkKind` 14, `Styles`): one workbook chunk with the
   table, and one per sheet (`id` = sheet index) with its row and column runs and
   its run-length cell style list. Sheet chunks are unchanged, so unstyled
   sheets keep their bytes.
2. **Marker op** (new tag 18, `Change::StyleBase { digest }`): says the `Styles`
   chunks are authoritative for the base state and carries their SHA-256. Written
   once at import.
3. **Edit ops** (section 2.3) for changes after import.

Why a marker rather than a chunk or a sheet tail alone: an older reader skips
unknown chunks and misreads a sheet tail as row heights. Without a marker it
would open the workbook unformatted and say nothing. An op tag makes it refuse
at replay instead, which is the refusal-grade behaviour minors 5 to 14 already
have.

### 2.2 Minor stamping

- `VERSION_MINOR` 14 -> 15, `MINOR_WITH_STYLES = 15`, stamped only when the log
  holds tags 18 to 20 (`has_styles()`), wired into `minor_for`
  (`adf/write.rs:29`). Unstyled files keep the minor they have today.
- Conditional formats (tags 21, 22) take minor 16.
- Readers do not gate on the minor. The refusal comes from the tag. The minor
  tells a human or a log which feature a file needs.

### 2.3 Op tags (next free after 17; `oplog.rs:236-270`)

| Tag | Change | Minor | Encoding |
|---|---|---|---|
| 18 | `StyleBase { digest }` | 15 | binary |
| 19 | `SetStyle { sheet, scope, xf: Option<Xf>, restore }`; scope = `Cells(Range)`, `Rows(a,b)`, `Columns(a,b)`; `None` resets | 15 | binary |
| 20 | structure layout carrying row/column runs and cell styles (`TAG_STRUCTURE_LAYOUT_STYLES`), extending the 9/10/11 family | 15 | binary |
| 21 | `AddConditionalRule { sheet, rule }` | 16 | JSON, as tag 17 |
| 22 | `RemoveConditionalRule { sheet, id }` | 16 | JSON |

Rules for every style op:

- **Absolute, never relative.** `SetStyle` carries the full `Xf` the cell must
  have. "Toggle bold" is resolved by the caller before the op is built. Replay
  and keyed-retry fingerprints (`TRANSACTION_PROTOCOL.md`, "Durable request
  retries") then give the same state.
- **Self-contained.** The `Xf` is inline. Table indices are derived at
  materialisation, numbered by first appearance in the sorted replay, so two
  replicas with the same operations build the same table.
- **Last writer wins per cell** by Lamport clock, as for `SetCell`.
- **Area limit.** A `Cells` scope above `MERGE_AREA_LIMIT` (250,000,
  `sheet_edit.rs:38`) is refused by name. Row and column scopes are runs, so
  they have no area limit.
- **Style-only cells** are created only for a `Cells` scope over empty cells.
  `holds_content` (`sheet_edit.rs:215`) treats them as empty, so merge checks do
  not change. `extent()` ignores them (the used range stays content-based;
  owner question 5).

### 2.4 Undo, redo, idempotency, proposals, coalescing

- **Undo** of `SetStyle` is a `SetStyle` (or restore batch) holding each touched
  cell's or run's prior state, capped at the area limit as `MergeCells` is.
  **Redo** repeats the absolute op, so it is exact.
- **Idempotency:** a repeat of an absolute op is a no-op; keyed retries work as
  today. New ops are content operations, so schema-3 revision tokens cover them.
- **Proposals (tag 13):** `Command::SetStyle` is an ordinary command and can be
  proposed. The preview digest (`Change::Proposal.preview_digest`) must cover the
  style diff, or an accepted proposal can differ from its preview. This is a test.
- **Coalescing:** not used for styles in stage 4. Format commands are discrete,
  and the one-target rule (`TRANSACTION_PROTOCOL.md`, "Undo units") would reject a
  multi-cell scope anyway.
- **History touch:** `Touch` (`history.rs:177`) gains a cell-range variant.

### 2.5 Structural edits

- **Insert/delete rows:** row runs move with rows, as `shift_heights` moves row
  heights; a straddling run is split at the edit. Cells move through
  `edit_sheet` (`sheet_edit.rs:526`) with their `style`, so no extra code.
- **Insert/delete columns:** column runs move as `shift_list` moves hidden
  columns; a straddling run is split. Inserted columns take the format of the
  column to their left (Excel's behaviour).
- **Undo of a delete:** `StructureLayout` (`sheet_edit.rs:98`) gains the removed
  row and column runs; removed cells already carry their styles in `restore`.
  Tag 20 stores the runs.
- **Sheet add/remove/rename:** the table is workbook-level, so indices do not
  move. Removal puts runs and cells into `SheetRestore` (`sheet_edit.rs:1154`,
  JSON, additive). Rename changes no style.
- **Merges:** the top-left cell's style is kept; covered cells keep theirs
  (`MergeCells.restore` already holds them).

### 2.6 Compaction

Styles chunks are state, so `compaction.rs` rewrites them from the folded table.
`CompactionRecord` (tag 16) is unchanged.

### 2.7 What an older reader does

| Reader meets | Result |
|---|---|
| minor <= 14 build, file with tag 18 | Refuses at replay ("unknown operation tag"). Nothing shown unformatted, nothing appended. |
| minor <= 14 build, styles chunk but no marker | Opens. Chunk skipped, sheet tail misread as row heights or rejected. Silent or wrong. Not acceptable; the marker prevents it. |
| minor 15 build, file with tag 21/22 | Refuses at replay. |
| any build, unstyled file | Opens; bytes unchanged. |

Refusal-grade here means the older build fails to open the file with an error,
and neither shows it unformatted nor appends to it. The cost is that older builds
cannot open styled workbooks until upgraded: a release note is required.

## 3. Readers and writers

### 3.1 Mapping

| Model | xlsx read | xlsx write | xls read | ODS read | ODS write |
|---|---|---|---|---|---|
| font name, size, bold, italic, underline, strike | `fonts` via `cellXfs/@fontId`; `CellStyles::read` (`ooxml/xlsx.rs:417`) reads only `numFmt` today | `fonts` list (writer hard-codes one Calibri 11, `writer.rs:333`) | `FONT` 0x0031 via `XF` ifnt (`legacy/xls.rs:44`, `xls_cells.rs:60`) | `style:text-properties` on the cell style | `automatic-styles` `style:text-properties` |
| font and fill colour | `rgb`/`theme`/`indexed`/`auto` | same | palette index 8-63, `PALETTE` 0x0092 | `fo:color`, `fo:background-color` | same |
| solid fill | `patternFill` `fgColor` | `fills` | `XF` fill fields | `fo:background-color` | same |
| other pattern fills | pattern kept; named note if drawn approximately | same | `XF` pattern; named note if not solid | not in ODS | not written |
| borders | `borders` | `borders` | `XF` border fields | `fo:border-*` on table-cell props | same |
| diagonal borders | named note | not written | named note | not read | not written |
| alignment: h, v, wrap, indent, rotation | `alignment` | same | `XF` alignment byte, indent, rotation | `fo:text-align`, `fo:margin-left` (paragraph props); `style:vertical-align`, `fo:wrap-option` (cell props) | same |
| number format | `numFmtId` (already) | already | `XF` ifmt (already) | `style:data-style-name` (already) | already |
| protection | named note | not written | named note | not read | not written |

The xls format has no writer in this crate, so it is import-only. Writers stay
`writer.rs:77` (xlsx) and `writer_ods.rs:141` (ODS).

### 3.2 Resolution rules

- **Theme colours:** store `Color::Theme{index, tint}` and the resolved RGB from
  `xl/theme/theme1.xml`. Display uses RGB; export writes the theme reference
  back (owner question 1).
- **Indexed colours:** map to RGB through the default 64-entry palette, or the
  file's own `PALETTE` / `indexedColors`. Export writes RGB.
- **Theme fonts** (`+mn-lt`, `+mj-lt`): resolve to the face name; keep the
  reference for xlsx export.
- **ODS inheritance:** `style:parent-style-name` chains and table-column/row
  default cell styles must resolve before a cell is read. LibreOffice writes a
  default-cell-style chain on every cell, and a shallow reader loses formatting
  the file does state.
- **Import notes:** every refused or approximated case goes through `ImportNotes`
  with a `sheet::loss` constant. Rich-text run formatting stays `RICH_TEXT`.

Lossy cases to name: gradient fill (kept as its first stop, definition not
stored); non-solid pattern (kept as the pattern enum, drawn approximately);
diagonal borders, protection, font shadow/outline/emboss (noted by name).

Writers: xlsx `styles.xml` writes `fonts`, `fills`, `borders`, `cellXfs` and
`dxfs` from the table; the fixed header (`writer.rs:333`) becomes the default
entries, so unstyled output is identical. ODS writes one `automatic-styles`
entry per distinct `Xf`, beside the `C{index}` entries (`writer_ods.rs:310`).

## 4. Rendering

### 4.1 Lowest-risk path

Only the spreadsheet section changes:

1. `Sheet::to_section` sets a new optional `doc::Cell.style` (serde default,
   skipped when `None`), and the run's `TextStyle` (font, size, colour, bold,
   italic, underline) from the xf. Only spreadsheet sections set it, so DOCX and
   PDF tables are unaffected.
2. `emit_table` (`typeset/mod.rs:1378`) draws the fill as a `RenderOp::Fill`
   behind the text, borders as `Stroke` (or the existing rulings), and alignment
   through the paragraph's existing `align`.
3. `Font::resolve` keeps its family mapping. The xf keeps the real name for
   export. Calibri and Arial render as Helvetica: a stated limit.

For an unstyled sheet nothing emitted changes, so the PDF pixel-match path
(`pdfjs-reference-render.md`, `webgl-renderer-pixel-match.md`) is not touched.
The fill, stroke and text kinds are already in the shared display list; the
renderer change, if any, is confirmed in S5 rather than assumed.

### 4.2 Reader grid

- `grid.js` `renderGrid`: apply the cell's style as CSS on its `<button>`
  (background, colour, weight, alignment, borders). `aria-label` stays text, so
  accessibility and existing tests are unchanged.
- Show the number format in the grid (through the existing format-code path)
  instead of the raw value. This fixes "values are unformatted" independently
  of styles.
- Tests: extend `test-grid.mjs`, `test-workbook.mjs`, `test-export.mjs` (ODS
  round trip); new assertions for style attributes and an unchanged aria-label.

### 4.3 Run background

`TextStyle.background` is not painted anywhere. Painting it would change the
PDF/DOCX path, which is pixel-matched. Out of scope: cell fills use
`doc::Cell.style`.

## 5. Conditional formats

- **Model:** a rule per sheet, `{id, ranges, priority, stop_if_true, kind}`,
  with `kind` = `cellIs`, `expression`, `colorScale`, `dataBar` or `iconSet`. A
  match yields a **dxf**: a partial style with a flag per attribute. Dxfs live in
  the same interned table with a `partial` flag.
- **Storage:** sheet state in the `Styles` chunks. Ops are tags 21 and 22.
- **Evaluation API:** `Workbook::effective_style(sheet, row, col) -> Xf`
  applies the base xf, then matching rules by priority, honouring
  `stop_if_true`. Expression rules use `formula.rs`. Colour scales, data bars
  and icon sets need their range's min/max, computed once per range per revision
  and cached.
- **Not materialised:** matches are computed for the viewport on read, so saves
  stay flat and an edit re-evaluates only the visible window.
- **Import/export:** xlsx `conditionalFormatting`, `cfRule` and `x14` rules, and
  xls `CONDFMT`/`CF`, replace today's note (`sheet::loss::CONDITIONAL_FORMAT`)
  for supported kinds. Unsupported kinds stay noted. ODS
  `calcext:conditional-formats` is refused today; ODS CF is a later stage.

## 6. Staged plan

Every stage must keep an unstyled file byte-identical (golden digests in
`tests/history_golden.rs`, `tests/undo_units.rs`, `tests/adf_corpus.rs`) and keep
the PDF/WebGL pixel-match unchanged.

| Stage | Content | Gate | Size |
|---|---|---|---|
| S0 model | `src/style.rs`: `Xf`, `Font`, `Fill`, `Border`, `Color`, `Align`, interning; `Cell.style: u32`; `row_styles`/`column_styles` on `Sheet` (serde default, skipped when empty) | `size_of::<Cell>() == 112`; existing tests pass unchanged; unstyled JSON and ADF bytes identical | S |
| S1 persistence | `Styles` chunk, tag 18, minor 15, run-length form, decode | round trip of a hand-built styled workbook; unstyled byte identity; a minor-14 tag table refuses tag 18; tampered chunk refused by digest | M |
| S2 import | xlsx `cellXfs`/`fonts`/`fills`/`borders`/`alignment`, theme and indexed colours; xls `XF`/`FONT`/`PALETTE`; ODS table-cell and paragraph styles with parent chains | LibreOffice and Excel fixtures; `tests/silent_losses.rs` rows move from "c, silent" to "a" or "c, noted"; a note for each case in 3.3 | L (three readers) |
| S3 export | xlsx `styles.xml` lists; ODS `automatic-styles` | unstyled output identical; LibreOffice and Excel open the output (manual, recorded in `REAL_WORKBOOKS.md`); own output re-imports losslessly for mapped fields | M |
| S4 edits | ops 19 and 20; `Command::SetStyle`; undo/redo; proposals; structural shifts; `holds_content`/`extent` | random edit sequences: undo-all equals start, replay equals state; delete then undo restores runs; preview digest covers style; area-limit refusal | L |
| S5 render, viewer | `doc::Cell.style`; `to_section`; `emit_table` fill, borders, alignment; grid CSS; number format in grid | PDF/WebGL pixel-match unchanged; `emit_table` output identical when `style` is `None`; grid attribute test; ODS round trip | M |
| S6 conditional | rules, partial dxf, evaluation API, tags 21/22, minor 16, xlsx import/export | evaluation golden tests on fixtures; priority and stop-if-true tests; viewport evaluation timed on 1M cells | XL |

Measure at S0 and S5: `Cell` size; RSS of a 1M-cell sheet with and without
styles (release, `-j 2`); reopen time (2.45 s today, `BUDGETS.md`); ADF size of
unstyled and styled 1M-cell files.

### 6.1 S0 as built

Status: S0 is implemented in `irondocuments-rs` (`src/cell_style.rs`, plus the
edits in `sheet.rs`, `sheet_edit.rs`, `adf/codec.rs`, `adf/oplog.rs`). Nothing
is serialized, read, written or rendered yet.

Where the code deviates from sections 1 to 2, or the plan above is wrong:

- **Module name.** `src/cell_style.rs`, not `src/style.rs` as the S0 row says.
- **Xf has no `numfmt`.** Option A: `number_format` stays on `Cell`, so `Xf` is
  `{font, fill, border: u32, align}`. Stage B (section 1.2) adds it later.
- **Interning key.** The design says `HashMap<Vec<u8>, u32>` over a canonical
  encoding. As built, the component and look maps key on the values themselves
  (derived `Hash`/`Eq`). There are no floats in the model, so value equality is
  the canonical encoding. S1 can serialize from the same values.
- **Theme colour.** `Color::Theme { index, tint, rgb }` keeps the reference and
  the resolved RGB (owner answer 1). `Indexed` keeps only the palette index;
  its RGB is resolved in S2.
- **Cap.** `MAX_CELL_STYLES = 65_535` counts looks including the default at
  index 0, so the largest index is 65,534. Component lists (fonts, fills,
  borders) are not capped separately; each new look adds at most one of each.
  A refused intern changes nothing, and the test asserts that.
- **Serde.** Section 6 said the run lists are "serde default, skipped when
  empty". As built, `Cell::style`, `Sheet::row_styles`, `Sheet::column_styles`,
  `Workbook::styles`, and `StructureLayout::runs` are all `#[serde(skip)]`. The
  owner rule was that no serialized form carries style data in S0, and skipping
  is the only way to guarantee that for the empty case too.
- **Zero on a missing cell.** Section 1.2 does not say what setting style 0 on a
  cell inside a styled row means. As built it is refused by name
  (`StyleError::DefaultNeedsCell`), because the only way to say "default here"
  is an explicit cell with style 0, which is indistinguishable from an ordinary
  empty cell in the file. Setting 0 on an uncovered missing cell is a no-op.
  S4 must decide this before proposals carry styles.
- **Style-only cells** are created by `Sheet::set_cell_style` directly, not only
  by S4 ops. They are not persisted, not counted by `extent()`, not yielded by
  `rows()` when a row holds only them, and `encode_sheet` and the restore
  lists skip them. `holds_content` already treats them as empty, so merge checks
  did not change.
- **Inserted columns** inherit the run of the column to their left (section 2.5).
  At the left edge there is no neighbour, so the new column is uncovered; the
  design does not say. Inserted rows take no run, as in section 2.5.
- **Undo of a delete** restores the sheet's whole run list on the edit's axis,
  taken before the delete, carried in `StructureLayout::runs` (memory only). The
  undo of an insert is a delete, which needs no layout: runs are kept canonical
  (sorted, disjoint, no zero, adjacent equal runs merged), so insert followed by
  delete returns the same list.
- **Writers.** The xlsx and ODS writers iterate `sheet.cells` and would emit a
  style-only cell as an empty cell. The S0 contract says no writer changes, so
  this stays; S3 must skip them or write their style.
- **Serialized forms that do see a style-only cell.** Its JSON is an empty cell,
  since it is a real entry in `cells`. This affects the proposal preview and
  digest only for a workbook that has a style-only cell, which no S0 code path
  creates. Section 2.4's requirement that the preview digest cover styles is
  not met yet; it belongs to S4.
- **SetCell replaces the whole cell.** `Command::SetCell` carries a `Cell`, so
  an edit that sets a value replaces the style too (style 0 unless the caller
  sets it). No reader or agent sets styles in S0, so nothing changes today. S4
  must make value edits keep style, or a styled cell loses its format on the
  first typed value.
- **Cell count.** `Workbook::cell_count` still counts style-only cells, because
  it reads `cells.len()`. Left alone, as the count is an O(1) budget input.
- **Measured.** `size_of::<Cell>() == 112` is asserted at compile time and in a
  test. The 1M-cell memory figure is an estimate only: 1,000,000 x 112 B =
  106.8 MiB, against 99.2 MiB at 104 B. No RSS run was made in S0. The S5 measure
  in section 6 still stands.
- **Persistence check.** `encode_sheet` output for a sheet with and without
  styles is byte-identical (test `the_adf_sheet_record_is_byte_identical...`), and
  so are the JSON forms for content and runs. The existing goldens
  (`history_golden`, `undo_units`, `adf_corpus`) are unchanged and pass.

### 6.2 S1 as built

Status: S1 is implemented in `irondocuments-rs`: `src/adf/styles.rs` (new), and the
edits in `adf/mod.rs` (chunk kind 14, minor 15), `adf/oplog.rs` (tag 18),
`adf/codec.rs`, `adf/write.rs`, `adf/read.rs`, `adf/recover.rs`, `compaction.rs`,
`editing.rs`, `history.rs`. Still not built: `SetStyle` (S4), any xlsx, xls or ODS
reader or writer (S2, S3), and rendering (S5).

Where the code deviates from section 2, or the plan above is wrong:

- **Chunk ids.** The table is `Styles` id 0 and sheet `n` is `Styles` id `n + 1`. Section
  2.1 gave the sheets their index, but the table and sheet 0 would then share a
  (kind, id) pair. The sheet's own `Sheet` chunk is unchanged in layout.
- **Marker id and digest.** The marker is `Change::StyleBase { digest }` (tag 18, the
  32-byte digest raw) at the reserved id `STYLE_BASE_ID` = `{counter 0, actor u64::MAX}`,
  not at a counter the log allocates. Section 2.1 did not say where it sits. The writer
  sets it, so a rewrite replaces it and an import does not move the id sequence. The
  digest is SHA-256 over a domain string, the table payload (length-prefixed), and each
  present sheet payload with its sheet index and length.
- **Self-contained payloads.** Font names are stored inline, not as string-heap ids, so
  a payload and its digest depend on the styles alone and not on the heap's order.
- **Table payload.** Counted lists of fonts, fills, borders and looks. A colour is a tag
  (auto, rgb, theme with its rgb, indexed). A look is three `u32` indices and an
  alignment. Each list is canonical: the default is entry 0 and no entry repeats.
- **Sheet payload.** Row runs, then column runs, each a count and `(first, last, look)`
  varints. Then the cell runs: a count and `(first cell index, length, look)` varints,
  in cell order, default cells omitted. A column of a million identical cells is three
  varints. This is the run-length form of section 1.3, with the runs carried by the
  cell list's own order.
- **Style-only cells are now written.** Section 6.1 said S0 skipped them. `encode_sheet`
  writes every cell. A style-only cell is an empty record with no look in it; its look is
  in the payload. An unstyled sheet encodes byte-identically (the test
  `the_adf_sheet_record_is_byte_identical_with_or_without_styles`, and the goldens).
- **Used range and count.** A style-only cell does not extend the used range
  (`extent`), which stays content-based (owner question 5 still open). `Workbook::cell_count`
  counts it, because it is a cell record in the sorted list.
- **Minor.** `minor_for` tests `has_styles()` first, so a styled file is stamped 15 even
  when its log also holds a higher feature. An unstyled file keeps the minor it had. The
  writer adds the marker only when the workbook has a style (`encode_workbook` returns
  `None` otherwise), and it removes a stale marker from a log it was handed.
- **Reading.** `base_workbook` and `sheet(n)` load the styles, and `replay_sheets` keeps
  `Workbook.styles`, which it had dropped. Each check is by name: a styles chunk without a
  marker; a marker without a table; more than one marker; a styles chunk that names no
  sheet; a digest that does not match the chunks; a table whose default is not entry 0, that
  repeats an entry, that names an absent font, fill or border, or that holds more
  components than looks; a look count over the cap; a run that is zero, out of order,
  overlapping, outside the sheet or beyond the table; a cell run naming a cell the sheet does
  not hold; trailing bytes.
- **Verify and recovery.** `adf::verify` and the recovery check (`recover::verified_count`)
  call `styles::check`, which runs the digest. The compaction check compares workbook
  styles by digest, because the JSON form leaves them out.
- **Compaction.** `kept_operations` keeps the marker whatever its age. `build` writes the
  folded workbook through `write_workbook`, which sets the marker from the folded styles.
- **Editor.** `load_log` treats a log holding only the marker as a fresh workbook
  (`OpLog::holds_only_style_base`), so the user actor is still registered as before.
- **Known gaps, for S4.** Log operations carry cells in a binary form with no look, so two
  things lose their look on reopen. A `SetCell` replayed over a styled cell leaves it with
  look 0, as S0 already does in memory. An undo of a delete restores its cells with look 0
  after a reopen, because the `restore` list is encoded without looks. S4 must add the look
  to those forms before either is exact.
- **Older builds.** A minor 14 reader refuses tag 18 by name ("unknown operation tag")
  at replay, so it refuses the whole styled file. That is the refusal-grade behaviour of
  section 2.7, and it needs the release note. The simulation is `OpLog::parse_upto(bytes,
  17)`, which is `parse` with a minor-14 tag ceiling. A whole-file minor-14 reader is not
  run; the test covers the tag, which is the only thing that refuses.

Tests (in `irondocuments-rs`):

- `adf/styles.rs`: every enum variant is listed; every look round-trips through the table
  payload and the payload is canonical; a table at the cap round-trips, and one look more is
  refused by the cap; a styled sheet's runs and looks round-trip and apply; a sheet with no
  style has no payload; a column of 1,000 identical cells is a handful of bytes; every
  strict prefix of a table or a sheet payload is refused; a look beyond the table is refused
  by name; a run naming a missing cell is refused by name; a table whose default is not the
  default is refused; 4,000 random mutations of each payload decode or refuse without a panic.
- `adf/tests.rs`: a styled workbook round-trips to an equal workbook, with its styles and
  its sheet opened alone; theme colours keep their reference and their RGB; a style-only cell
  round-trips and leaves the extent unchanged; an unstyled workbook has no style chunk and no
  marker and keeps minor 8; a styled one is stamped 15 with two styles chunks; a minor-14
  simulation refuses tag 18 by name; a tampered digest, with the footer re-sealed so only the
  digest can refuse it, is refused; a sweep of byte mutations on a styled file never panics;
  an edit appended to a styled file keeps its styles and its one marker.
- `cell_style.rs`: the two S0 tests that pinned "style-only cells are not written" now pin
  the S1 rule (an empty record, look not in the record).
- `tests/compaction.rs`: a styled workbook, edited through the editor and compacted, keeps
  its styles and its one marker, and verifies.

Byte identity: the goldens that pin unstyled bytes pass unchanged (`history_golden`,
`undo_units`, `adf_corpus`, `persistence_faults`, `revision_token`, `compaction`).

### 6.3 S2 as built, xlsx only

Status: the xlsx reader and the xlsx writer's styles are implemented in `irondocuments-rs`
(`src/formats/ooxml/xlsx.rs`, `src/writer.rs`), with `tests/xlsx_cell_styles.rs`. xls
(S2) and ODS (`formats/odf/cell_look.rs`) are separate rounds. Export of ODS is not touched.

Where the code deviates from section 3, or the plan above is wrong:

- **Looks are resolved lazily.** `<cellXfs>` is parsed once, into looks by value. An entry
  is interned into the table the first time a cell or a row or column uses it, so an entry
  nothing uses costs nothing, and the cap refuses only looks in use. Over the cap, the look
  is the default and one grouped note (`loss::STYLE_CAP`, workbook level) counts them.
- **Default font.** A font equal to font 0 is `Font::default()`, so the application font is
  the workbook's default look and a plain file has no styles. The face of font 0 is not kept:
  when it is not Calibri 11 and the workbook has looks of its own, one note says so
  (`loss::DEFAULT_FONT`). The writer writes Calibri 11 as its default font.
- **Theme colours.** `Color::Theme { index, tint, rgb }` as the design says. The tint is
  quantised to thousandths before the RGB is worked out, so the stored tint and the RGB agree
  and a round trip cannot move a channel by one. Tint uses ECMA-376's HLS rule. Theme faces
  (`+mn-lt`, `+mj-lt`, or a scheme) resolve to the theme's face name. With no theme part, the
  Office 2007 theme is used.
- **Export writes theme colours as RGB.** The writer emits no `theme1.xml`, so a reference
  would resolve against a different theme on re-import. The round trip is therefore exact
  for every field but the theme reference: the RGB it resolved to comes back as `Color::Rgb`.
  Writing a theme part or theme references is S3 work.
- **Indexed colours are RGB on import.** The palette is the file's own `<indexedColors>` or
  the default 64 entries, and `Color::Indexed` is not produced by the reader. Indexes 64 and 65
  (system foreground and background) are automatic.
- **Lossy cases, named.** A gradient is kept as its first stop, as a solid fill
  (`GRADIENT_FILL`); a pattern other than solid or none is kept by pattern (`PATTERN_FILL`); a
  diagonal border is dropped (`DIAGONAL_BORDER`); cell protection (`CELL_PROTECTION`); shrink to
  fit, reading order, justified last line, quote prefix (`CELL_OPTIONS`); shadow, outline,
  condensed, extended fonts (`FONT_EFFECTS`); named styles are kept as their looks, and their
  names and links are not (`NAMED_STYLES`). Each note is grouped per sheet and kind and names
  the first cell that uses the look.
- **Row and column formats.** `<col style>` fills a per-column array of at most 16,384
  entries, and `<row s customFormat>` fills a map of rows; each becomes a run list, normalised
  once at the end. A cell with no value or formula is a style-only cell only when its look
  differs from the look its row or column already gives it. A cell that does not differ is not
  created, which is the memory rule: a formatted million-row column reads to no cells.
  An empty `<c>` with look 0 inside a formatted row or column cannot be expressed by a style-only
  cell (S0 refuses it), so it is dropped and noted (`RESET_CELLS`).
- **A cell's own style decides.** A cell that exists takes its own `s` (0 when absent), as
  section 1.2 says. A content cell in a formatted row keeps its own look.
- **Number formats on empty cells.** A style-only cell carries no number format, as before
  this stage: an empty cell's format was never kept, and S2 does not change that.
- **Writer.** A workbook with more than the default look, or with any row or column run, gets
  a `styles.xml` built from the table: fonts (default font as Calibri 11), fills (`none`,
  `gray125`, then the table's own), borders, and one `cellXfs` entry per distinct (look, number
  format) pair in use, with `alignment`. Row runs are one `<row s customFormat>` per row, since
  the format has no other form; column runs are `<col style>`, clipped past the last stated
  column. A workbook with no looks writes the header it always had, byte for byte.
- **Not written.** `dxfs`, `cellStyleXfs` beyond the one default entry, named styles, protection,
  diagonal borders (their absence is what they become), and theme parts. S3 owns these.
- **Measured.** `tests/xlsx_cell_styles.rs`: a formatted column of 1,000,000 rows read to 0 cells
  and 1 column run, with peak working set 129.9 MiB against 112.7 MiB for the same million
  rows without the format (debug build; the difference is the larger input). Materialising
  the same million cells would cost 1,000,000 x 112 B, about 107 MiB.
- **LibreOffice.** `tests/fixtures/lo/styles/styled.xlsx` is LibreOffice's writing of the
  crate's own styled output, and reads back with its bold, italic, colour, fill, border,
  alignment and indent intact. Converted to HTML, the five styled cells of that file and of
  the crate's re-export have identical markup.

### 6.4 S4 as built, part 1: look-carrying edits and the S1 gaps

Status: S4 is started. The two S1 gaps are closed (2a, 2b below). `Command::SetStyle`
(op tag 19), its undo, its proposals and its surfaces are not built. Nothing here
changes an unstyled file: its log, its JSON forms and its digests are the same bytes
as before (`history_golden`, `undo_units`, `adf_corpus` and the rest pass unchanged).

Where the code deviates from section 2, or the plan above is wrong:

- **Looks travel by value.** A table index means nothing outside its workbook, and the
  table is rebuilt on replay, so no operation names an index. Every operation that
  carries a cell or a run carries the look itself (`cell_style::Style`), and replay
  interns it into the workbook's table in log order. In memory, `Cell::style` is still
  the index; the look is the persisted form.
- **Serde.** The style model types derive `Serialize`/`Deserialize`. The new JSON fields
  are all skipped when empty or `None`, so an unstyled command or history entry has the
  JSON it had.
- **2a, SetCell keeps the look (exact rule).** `Command::SetCell` replaces the content
  of the cell (value, formula, number format, link). The cell's look is the look it had:
  an existing cell (including a style-only cell) keeps its look, and a new cell has the
  default look. The `style` field the caller sends is not read. To change a look, use
  `SetStyle` (not built). Replay sets `Cell::style` from `Change::SetCell.look`.
- **2a, ClearCell keeps the look.** `Command::ClearCell` removes the content. A cell with
  no look is removed, as before (`Change::ClearCell`, tag 6, unchanged bytes). A cell
  with a look stays as a style-only cell: the log records it as `Change::SetCell` with
  its look, so tag 6 never carries a look. Undo of a clear is `SetCell` with the old
  cell, which restores the look because a value edit keeps it.
- **2b, restore lists carry looks.** `Change::Structure` and `Change::MergeCells` carry
  `restore_looks`, aligned with `restore`. Each restored cell's record gets the look
  appended inside its own length frame only when it has one (`codec::encode_cell_look`),
  so an unstyled list has the bytes it had. `Command::StructuralEdit` and
  `Command::UnmergeCells` carry the same list (`restore_looks`, skipped when empty), so
  the undo entry in the history carries the looks too.
- **2b, style-only cells are restored.** The S0 filter that dropped style-only cells from
  restore lists is gone. They have a record (empty) and a look, so they survive.
- **2b, runs.** `StructureLayout` gains `style_runs: Option<Vec<(first, last, Style)>>`,
  by value, skipped when `None`. `runs` (indices) stays in memory and is rebuilt by
  `StructureLayout::resolved`. An undo of a delete of a styled sheet's rows or columns
  carries the whole run list on that axis. A delete from an unstyled sheet has no
  `style_runs`, and the replay leaves runs alone, which is the same result: with no
  runs before the delete, none can come back.
- **Tag 20 (`TAG_STRUCTURE_LAYOUT_STYLES`).** A structural layout that carries
  `style_runs`. Body: the tag 9 fields, then frozen (option), merges (option, so
  `None` stays `None`), then a count and `(first, last, look)` entries. Written only when
  `style_runs` is `Some`, so tags 9 to 11 keep their bytes.
- **Minor.** `has_styles()` is also true for a log that carries a look
  (`OpLog::carries_looks`), so such a log is stamped minor 15 even without the marker.
  A minor 14 reader refuses tag 20 by name.
- **Sheet reads.** `AdfDoc::sheet(index)` goes through the workbook replay when the log
  carries a look, because the interned table is returned only by the workbook replay.
  Logs without looks take the single-sheet path as before.
- **Recalculation.** A formula result change carries the look of the cell it replaces.
- **Not built.** `Command::SetStyle` and tag 19; its preview digest; `history_conflicts`
  coverage of looks beyond the cell that a `SetCell` touches; compaction tests with
  looks; the random edit-sequence tests of section 6.4 of the plan; the CLI, MCP and
  reader surfaces; the read-back `style` field.
- **Tests.** `tests/cell_style_edits.rs`: a value edit keeps the look across reopen; an
  unstyled new value gets no column look; clear keeps the look and undo/redo are exact
  across reopen; undo of a row delete and of a column delete after reopen restores the
  cell looks and the run list, and redo after reopen matches the first delete.

### 6.5 S4 as built, part 2: SetStyle (core, not the surfaces)

Status: `Command::SetStyle` and op tag 19 are built, with undo and redo, the
structural and compaction checks, and the minor stamping. Part 2b adds the proposal
queue, the preview digest over looks, replica merge and seeded random sequences, and
fixes four bugs in the revision, digest and undo guards (see "Part 2b" below). The CLI,
MCP and reader surfaces and the read-back `style` field are built in section 6.6. Unstyled files
are unchanged: `history_golden`, `undo_units` and `adf_corpus` are part of the gate below.

Where the code deviates from section 2.3 and 2.4, or the plan is incomplete:

- **Scope.** `StyleScope` is `Cells { range }`, `Rows { first, last }` or
  `Columns { first, last }` (`src/cell_style.rs`). A cell scope is limited to
  `MERGE_AREA_LIMIT` (250,000) cells, refused by `StyleError::AreaTooLarge`.
- **Look by value.** `Change::SetStyle { sheet, scope, look, restore }` carries the
  look as `Option<Style>` (`None` is the default). No table index is in the log.
- **Restore is `Option`.** A request is an ordinary change when `restore` is `None`.
  An undo sets `restore` to `Some(list)`, which may be empty. The distinction is kept in
  the log (a presence byte) and in the command, because the refusal below must not
  apply to an undo. An empty list is a real undo: no cell of the scope had a look.
- **Undo rule (exact).** The inverse of any applied `SetStyle` is
  `SetStyle { look: None, restore: Some(looks_in(scope)) }`, where `looks_in` is the
  state before the change: each existing cell with a look, or the scope's runs clipped
  to the scope. Replay applies the change in two steps: `look` (or the default) to every
  position of the scope, then each restore entry. A position with no look after step one
  is absent, so a style-only cell the change created is removed. Redo is the inverse of
  the undo, which is the state before it, so it is exact by the same rule.
- **Refusal of the default.** A request with `look` `None` is refused by name when a
  cell of its scope has no content and a styled row or column covers it: the default
  would need an explicit cell, which this build does not store
  (`Sheet::default_unreachable`). Replay does not check this, because it replays only
  what the command accepted.
- **Existing cells keep their look under a run.** A row or column run applies to cells
  that do not exist, as `set_row_style` documents. An existing cell with style 0 shows
  the default even inside a styled row. The tests pin this (`set_style.rs`).
- **Touches.** `Touch::Sheet` for the whole change. A later cell edit on the same sheet
  is a conflict for the undo, and `history_conflicts` names it. This is coarser than a
  per-cell touch and is the conservative choice; a per-cell touch set is future work.
- **Minor and refusal.** Every `SetStyle` is a style operation, so the log is stamped
  minor 15 (`carries_look`). A minor 14 reader refuses tag 19 at replay with the generic
  "unknown operation tag", as it refuses 18 and 20; this is the refusal the design calls
  "by name" in section 2.7.
- **Compaction.** A `SetStyle` above the cut is kept as a content operation, and one
  below it is folded into the snapshot. `compaction_keeps_a_style_change_and_its_look`
  checks that a folded look survives.
- **Tests.** `tests/set_style.rs` (10 tests): range look after reopen; exact undo and
  redo of a range that holds existing looks; a default look that removes style-only
  cells and undoes them; row and column runs with exact run restore; the default refused
  by name in a styled row; the area limit refused by name; a conflict with a later cell
  edit; a structural insert after a style change, with undo and redo after reopen; and
  compaction. `oplog.rs` has a round trip and the minor-14 refusal for tag 19.
- **Part 2b: proposals, digest, replicas, random sequences.** `tests/set_style_proposals.rs`
  (14 tests).
  - *Queue.* `SetStyle` is proposed, previewed, accepted, rejected and withdrawn like any
    command. The preview lists the change as `SemanticChange::Style` (scope, look and
    restore, by value), since it has no per-cell entries. Accepting applies exactly the
    previewed change, and its undo is exact. Only the proposer withdraws, and a withdrawn
    or stale look cannot be accepted.
  - *Digest.* The proposal digest is taken over the preview diff, so it covers the look.
    Two proposals that differ only in look, scope, or restore get different stored digests;
    the same change gets the same digest. A tampered digest is refused at accept.
  - *Idempotency.* A keyed `SetStyle` replayed on the same base is recognized and not
    applied again, before and after save and reopen; the same key with another look is
    refused.
  - *Revision and recovery.* A `SetStyle` file has a schema-3 token that is the same after
    reopen. Every truncation between the saves recovers to a file that opens and holds
    either the state before the change or the state with it.
  - *Replicas.* Two replicas style overlapping cells, and overlapping row and column runs.
    Both merge orders write the same bytes, and each cell, or each row, shows the look of
    the later operation by `NodeId` (counter, then actor).
  - *Random sequences.* Seeded runs of cell edits, clears, `SetStyle` and undo/redo reopen
    to the same looks and revision. Refused edits change nothing. Without redo, undoing
    everything returns the start.
  - **Bugs found and fixed in this part:**
    - *The preview and proposal digest ignored looks.* A `SetStyle` has no changed cells, so
      its preview diff was empty and any two looks gave the same digest. The diff now lists
      each applied `SetStyle` (`SemanticChange::Style`).
    - *A saved and reopened styled workbook had a different revision.* The style base marker
      is written at save time and was counted in the schema-3 head and digest, so the token
      a client held before a save went stale on reopen (and every proposal made on a styled
      workbook went stale too). The marker is now left out, like the review queue
      (`Change::is_outside_revision`). The schema-2 digest still counts it, see below.
    - *An undo could overwrite a later look.* The sheet fingerprint that undo and redo check
      did not write looks, so an undo of an older look change under a newer one succeeded
      and restored the base look over it. Looks are now digested by value (cell looks and
      row and column runs), with runs sorted, merged and default runs dropped, so a split
      run that is restored does not read as a change.
    - *An undo could pass a later edit that still stood.* Conflicts were consulted only when
      the touched state had changed. An undo whose state still matched, under a later
      overlapping edit that changed nothing (a second clear of a style-only cell), went
      through, and the later edit could then not be undone, with no transaction named. The
      overlap check now always runs, so the undo is refused and names the later edit.
  - **Gaps, not fixed:**
    - *Sheet-wide touches block undo of older edits.* A `SetStyle`, a structural edit or a
      sheet-structure edit touches its whole sheet. With redo in the sequence, an undo can
      refuse with a named later edit that cannot be undone until something else is, so
      undo-all can stop short of the start. A per-cell (or per-line) touch for `SetStyle` is
      the fix; it is future work.
    - *Recovery keeps an operation whose transaction record was cut.* Recovery keeps every
      operation that decodes, in file order (`TRANSACTION_PROTOCOL.md`). So a cut between a
      `SetStyle` and its transaction record keeps the look with no history entry. This is the
      contract for every operation, not a style rule.
    - *Sheet-structure, merge and structural proposals still have an empty preview diff.*
      Their digests cover only the touched blocks and cells, so two add-sheet proposals with
      different names share a digest. Fixing it changes the digest of proposals already
      stored, so it needs a digest version.
    - *Schema-2 tokens of a styled file still count the marker.* The legacy digest
      (`encode_without_queue`) is left as it was for compaction's lineage. A schema-2 token
      for a styled file can still go stale on reopen.
    - *Digest changes for styled files.* The sheet fingerprint now includes looks, and the
      schema-3 token omits the marker. Undo and redo records of a styled workbook made before
      this change, with a sheet-wide touch, will refuse. Unstyled files digest as before.
  - **Surfaces.** Built in part 3, see 6.6.

### 6.6 S4 as built, part 3: the surfaces

Status: `irondoc style`, MCP `set_style`, the reader action `set_style`, and the
read-back `style` field are built. Tests: `tests/set_style_surfaces.rs` (5, CLI and
MCP, with the review queue), the reader's `actions::tests` (2), and
`cell_style::wire_tests` (5). Unstyled output is unchanged.

Where the code deviates from section 6.5, or the surfaces need a decision:

- **Wire form of a colour.** `Color` serializes as `"auto"`, `"#RRGGBB"` (hex, either case
  on input, upper case on output), `{"theme": n, "tint": t, "rgb": "#RRGGBB"}` or
  `{"indexed": n}` (`ColorWire`). Enums use snake_case names (`"thin"`, `"center"`,
  `"single"`). A look may omit any part; what it omits is the default. This changes the
  JSON of a `SetStyle` and so of its preview digest. Nothing is released with the old
  form, so no stored digest is affected.
- **Read-back.** `cell_style::workbook_json` is the serde form plus, only for a styled
  workbook: a `style` object on each cell whose look is not the default, and each
  sheet's `row_styles` and `column_styles` runs (`{first, last, style}`, zero-based). A
  cell that is not listed takes the run covering it, row before column, as
  `Sheet::resolved_style` resolves it. A style-only cell is a listed cell with no value.
  Every surface that prints a workbook uses it: `irondoc sheet --format json`, the MCP
  `sheet` tool, `state` (`workbook`), and the reader's `get_workbook` and
  `get_cell_region` (which also carry `row_styles`/`column_styles` for the window). An
  unstyled workbook prints exactly as before: `has_looks` keeps the CLI's field order.
- **CLI `style`.** `irondoc style <file> (--range A1:B2 | --rows 1:10 | --columns A:C)`
  with look flags (`--bold`, `--italic`, `--underline`, `--strike`, `--font`, `--size`
  in points, `--color`, `--fill`, `--border` with `--border-color`, `--halign`,
  `--valign`, `--wrap`, `--indent`) or `--clear`, and `--sheet` (name or index, default
  0). It runs through the same path as `transaction`: `--output` applies as the agent
  actor, `--preview` checks, and `--propose [--rationale]` records a proposal instead.
  Rows are 1-based on the command line, as row numbers show; the JSON scope stays
  zero-based. Flags describe the whole look: a flag not given is the default, so
  `--bold` alone clears the other properties of the scope. To change one property,
  read the look (`sheet --format json`) and state it all again.
- **MCP `set_style`.** A proposal only, as `propose_transaction` is: arguments `path`,
  `sheet`, `scope`, `look` (omitted to clear), `rationale`, `output`. The base revision is
  read from the file at call time.
- **Reader `set_style`.** A proposal only, through `Session::propose_transaction` (no
  second method was added: the request is built in `actions::style_request` and checked
  by the same code). A reviewer accepts with `accept_proposal`.
- **Decision (section 8, question 4).** Agents write styles through the proposal queue
  (MCP and the reader). The CLI `style` applies directly, as `transaction` does, because
  the CLI is the operator's door; `--propose` gives the queue there too.
- **Process stack.** The CLI runs its work on a 16 MiB thread. A debug build's clap parser
  and dispatch overflowed the 1 MiB Windows main thread once the style subcommand was
  added, and `irondoc --help` itself crashed. Release builds fit either way.

Gaps, not fixed:

- The text view of `sheet` does not show looks; only the JSON does.
- Theme and indexed colours are read back, not written: the flags and the JSON take RGB
  or `auto`. An indexed colour's RGB is not resolved (S2 gap).
- A look is replaced whole. There is no "set only the bold bit" operation, and no per-cell
  touch, so a style change still conflicts with any later edit on its sheet for undo.
- The reader has no style control in its interface; only the agent action exists.

### 6.7 S3 export, as built

Status: the ODS and xlsx writers export looks. xls is not written: there is no BIFF
writer in the crate, so the xls path is skipped and nothing is claimed for it. Tests:
`tests/cell_style_export.rs` (8). The LibreOffice test uses `soffice` when `IRON_SOFFICE`
or the default install path has it, and skips otherwise.

- **ODS.** Each distinct look becomes an automatic `table-cell` style `X{xf}` (`X{xf}F{fmt}`
  when a number format is also set). Row and column runs become default cell styles:
  `table:default-cell-style-name` on `table:table-column`, and on `table:table-row` too,
  though LibreOffice ignores the row form, so styled rows also get explicit cells. Fonts
  are declared in `office:font-face-decls` with `svg:font-family`, since LibreOffice drops a
  font name that has no face declaration. Superscript and subscript are `TSuper`/`TSub`
  text spans. Indent is 7.5 pt per level.
- **Extent.** `Sheet::extent()` is content-based, so a styled cell past the last value was
  silently dropped. The ODS writer now grows the grid by styled cells only.
- **xlsx.** `Color::Theme` writes `theme` and `tint` with the cached `rgb`. `Color::Indexed`
  writes `indexed`. The theme part is not written.
- **Unstyled output.** ODS and xlsx output for every unstyled fixture is byte-identical to
  the pre-change output (checked on all 88 fixture outputs; the 15 styled fixtures changed).

Asymmetries, import and export:

- The xlsx reader resolves an indexed colour to its RGB on import, so `Indexed` round-trips
  as `Rgb`. Its palette comes from `xlsx::INDEXED_COLOURS`, which the ODS writer also uses.
- Theme references resolve against the reader's or Excel's theme. Without a theme part in
  the file, a custom theme's colours are not reproduced.
- Non-solid pattern fills are written as their foreground colour, solid.
- ODS borders: `DashDot`, `SlantDashDot`, `DashDotDot`, `MediumDashDot` and
  `MediumDashDotDot` are approximated (dashed or dotted).
- Vertical `Justify` and `Distributed` are not written. Horizontal `Fill`,
  `CenterContinuous` and `Distributed` are approximated.
- Stacked text (rotation 255) and diagonal borders are not written or modelled.
- Looks of cells covered by a merge are not written.
- The Calibri 11 default font in xlsx reads back with name and size unstated (the S2
  default-font rule). The look is equivalent, and the test normalises it.
- LibreOffice 26.8 drops superscript and subscript on import, cell or span. The LibreOffice
  test normalises `script` to baseline; the model and our ODS reader keep it.
- LibreOffice's xlsx export drops row and column defaults, so the LibreOffice oracle is its
  ODS export, read back by our reader.
- LibreOffice writes an automatic colour as `#000000`. It is equivalent.
- A styled cell beyond 1024 columns or 4096 rows is refused by the existing bounds check.
  The refusal is loud.

Bugs found and fixed during the work: the extent drop above; LibreOffice ignoring row
default cell styles (fixed with explicit cells); font names dropped without
`svg:font-family`; and tail rows that stored no cells, which LibreOffice gave no column
defaults (fixed by explicit cells out to the last column run).

Gate: `cargo test --workspace --no-fail-fast`: 70 result blocks, 1660 passed, 0 failed,
45 ignored. Clippy with `-D warnings`: clean. `cargo check --lib --target wasm32-unknown-unknown`:
clean.

## 7. Risks

- **Older builds refuse styled files:** intended, but visible; needs a release
  note.
- **Font fidelity:** Calibri and Arial widths differ from the substitution, so
  wrapping differs in the view. The file keeps the real name.
- **Silent ODS inheritance gaps:** test against LibreOffice output, not only our
  own writer.
- **xlsx header regression:** the first S3 test pins the unstyled `styles.xml`.
- **Proposal digest:** must cover styles (S4 test).

## 8. Questions for the owner

1. **Theme colours:** keep the theme reference for export and store resolved RGB
   for display (recommended), or resolve to RGB on import?
2. **Older builds:** accept that a styled workbook is refused by older builds
   (recommended, via the marker), or let them open it unformatted? The second
   breaks the refusal-grade rule used since minor 5.
3. **Style cap:** 65,535 looks (recommended), Excel's 64,000, or unbounded?
4. **Agent style edits:** may agents (MCP/CLI) write styles as `SetStyle`, through
   the proposal queue (suggested default), or read them only? Answered in 6.6: MCP and
   the reader propose; the CLI applies unless `--propose`.
5. **Used range:** should style-only cells extend the used range and the agent's
   extent (Excel's behaviour), or stay content-based (current)?
6. **Number format placement:** approve stage 2 (move into the style table,
   -15% memory)?
7. **Font rendering:** accept the standard-14 substitution in the view, or bundle
   metric-compatible fonts for Calibri and Arial?
8. **Protection and gradients:** note on import (recommended), or store and
   write them?
9. **Conditional formats:** xlsx first (stage 6) with ODS later, or both together?
