<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
# Identity survey: where the engine addresses content by position

Read-only survey, no code changed. Paths are relative to `irondocuments-rs/` unless prefixed `apps/`. Line numbers are as of branch `irondocuments-spreadsheets-and-ontology`.

## Status as of 2026-12-05 (read this before the tables)

The tables below are the 2026-11-02 survey and are kept as the record of what was
found. Several rows no longer hold. Checked against the code on this date:

| Row | Then | Now |
|---|---|---|
| `Hit` (reader) | position only | Carries `node: Option<OpId>` beside `section`/`block`; `block` stays as a derived position (`apps/reader/src/session.rs`). |
| Slides | no id | The reader's `SlideSummary` has a stable `id` that edits name; position is `page`. |
| Sheet add/remove/rename/move/hide/resize | positional, untracked | `SheetEdit` (`src/sheet_edit.rs`) rewrites formulas, defined names and sheet-qualified references as part of the edit, and undo restores them. |
| `DefinedName.refers_to` "not rewritten on insert" | breaks | Rewritten (`rewrite_defined_name`). |
| Sections beyond the first | no ids | Every prose section's blocks have node ids; `verify --node` and search hits name them (roadmap 2a, 2026-11-04). |
| Reader block selection | `selected: Option<usize>` | Keyed on `NodeId` since 2026-12-11 (`Tab::selected: Option<OpId>`, desktop reader); the outline row is derived when drawn. The 2026-12-05 note here ("cleared by edits that would move it") was wrong: only the person's own delete, undo and section change cleared it, so an agent's insert above the selection made the next style or insert button act on the agent's block. Now the selection follows its block, and a deleted block selects nothing. The web editor already keyed its target on node ids. |

Still positional, and unchanged: `RetrievalChunk { section, blocks }`
(`src/adf/index.rs`), provenance rows (`src/adf/provenance.rs`, fixed 64-byte
rows with no version byte), `chunk_{n}` ids from `generate_chunks`
(`src/lib.rs`), and sheet commands keyed by sheet index and cell address. The
first two need no wire change for citation: node identity is derived from them
and the log, including after compaction (lineage record). The sheet commands are a
decision, not an oversight (see
the 2026-12-05 entry in `COMPLETION_ROADMAP.md`).

Baseline: `src/id.rs:9` defines `NodeId { counter, actor }` (Lamport-ordered). It is used by `src/command.rs:14-41` (block commands), `src/command.rs:60-62` (transaction ids), `src/history.rs:15-44`, and `src/adf/oplog.rs:50` (`OpId = NodeId`). `OpLog::materialize_with_ids` (`src/adf/oplog.rs:216`) returns `(OpId, Block)` pairs, but most readers discard the id.

## 1. Retrieval chunks and citations

| Item | Location | Key | Breaks if content moves |
|---|---|---|---|
| `RetrievalChunk { section, blocks: [first,last] }` | `src/adf/index.rs:34-41` | position (section index, block range) | Yes: an insert before block N shifts every chunk after it, and stored embeddings/term postings go stale. |
| Chunk build (prose / workbook) | `src/adf/write.rs:184`, `:210`, `:248` | position | Same. |
| `Hit { section, block, page }` | `apps/reader/src/session.rs:55-62`; built at `:436-447` from `materialized()` | position (index into `section.blocks`) | Yes: a hit returned before an edit names a different block after it. |
| MCP/agent `search` | `src/agent_ops.rs:28-36` (emits `section`, `block: chunk.blocks[0]`); `src/mcp.rs:133` schema | position; `block` is only the first block of the range | Yes. |
| Citation record pass | `src/agent_ops.rs:301-343` (`record(section, block, text)`), body/title/notes/footnote numbering at `:96-145` | position (title and notes are given synthetic indices after body blocks) | Yes: the numbering scheme in the comment at `:57-66` exists only to avoid collisions, not to survive edits. |
| `verify(section, block, text)` | `src/agent_ops.rs:151-172`; `src/mcp.rs:140` | position, plus content hash | Partly: the hash detects drift (`Verification::Drifted`), but the lookup finds the wrong row after an insert and reports drift rather than "moved". |
| `chunk` / `extract_all` (MCP) | `src/mcp.rs:455-462` -> `document.generate_chunks` (`src/document.rs:276`) | ids are `format!("chunk_{}", n)` (`src/lib.rs:392`, `:453`); `page_numbers` | Yes: ordinal ids; not in ADF. |
| Reader `search` (scan fallback) | `apps/reader/src/session.rs:431-452` | position | Yes. |

Unknown: whether `generate_chunks` (geometric, PDF-derived) can be mapped to a block id at all.

## 2. Provenance rows in ADF

| Item | Location | Key | Breaks if content moves |
|---|---|---|---|
| `Provenance { section, block, source, page, bbox, hash }` | `src/adf/provenance.rs:33-42` (`block` doc: "index of the block within that section's top-level block list") | position + SHA-256 of text | Yes. Fixed 64-byte rows (`:28`, `ROW_LEN`), addressed by `index*64`. |
| `ProvenanceTable::find(section, block)` | `src/adf/provenance.rs:139-141` | linear scan on position pair | Yes. |
| `ProvenanceTable::verify` | `src/adf/provenance.rs:149-156` | position pair, then hash | Reports `Drifted` for a moved block with unchanged text. |
| Workbook rows: `block: row` | `src/agent_ops.rs:364-372` | row index as "block" | Yes: a row insert or sort invalidates every row citation. |
| `page` | `src/adf/provenance.rs:41-42`; `0` for sheets (`src/agent_ops.rs:373`) | source page | Source-relative, not document-relative; stable only as provenance, not as address. |

Nothing in `src/adf/provenance.rs` references a `NodeId`. Unknown: whether `Editor::execute` or `command::execute` rewrites provenance rows after an edit (not traced).

## 3. Reader selections and search hits

| Item | Location | Key | Breaks if content moves |
|---|---|---|---|
| Block selection | `apps/reader/src/main.rs:59-60` (`selected: Option<usize>`), `:267` (`Msg::SelectBlock(usize)`), `:268-269` (`DeleteSelected`) | outline position | Yes: selecting block 5 then inserting above it makes the selection point at a different block. |
| `Hit` | `apps/reader/src/session.rs:55-62` | section + block position | Yes (see §1). |
| `hits_to_json` | `apps/reader/src/actions.rs:597-605` | emits position | Yes. |
| Search cache key | `apps/reader/src/session.rs:258` | unknown (not traced in full) | Unknown. |
| Block actions | `apps/reader/src/actions.rs` (`block_preview` tests at `:688`) | `anchor` refers to position (per test name "invalid anchor"); exact field not traced | Unknown. |

The reader does not carry a `NodeId` for any selection or hit. Its edit path does go through `NodeId` via `command.rs`, so a selection would need to be converted from `NodeId` to position on every redraw.

## 4. Sheets: rows, columns, merges, names, formulas

| Item | Location | Key | Breaks if content moves |
|---|---|---|---|
| `Workbook.sheets` / `sheet_by_name` | `src/sheet.rs:34-45` | sheet index (`u32` in commands) + name | Sheet index breaks on reorder; name lookup survives reorder but not rename. |
| `Sheet.cells` sorted by `(row, column)` | `src/sheet.rs:56-60`, `Cell` at `:187-193` | `(row, column)` address | Yes: row insert/sort rewrites every address and every formula ref. |
| `Sheet.merges: Vec<Range>` | `src/sheet.rs:65`; `Range` at `:359-363` | `(first_row, first_column, last_row, last_column)` | Yes. |
| ODS merge map | `src/ods_merges.rs:4` -> `HashMap<(row,col), usize>` | position; merge index | Yes. |
| `column_widths`, `hidden_rows`, `hidden_columns`, freeze | `src/sheet.rs:68`, `:81-86` | index | Yes. |
| `DefinedName { refers_to, sheet: Option<u32> }` | `src/sheet.rs:397-404` | `refers_to` is verbatim text; `sheet` is index | Yes: `refers_to` is a textual A1 reference and is not rewritten on insert. |
| Formula refs `Expr::Ref { sheet: Option<String>, row, column }` | `src/calc.rs:75-79`; parsed at `:470` | sheet by name, cell by position | Yes for row/column; name-based sheet ref breaks on rename. |
| Range refs | `src/calc.rs:80` (doc: "rectangular region") | positions | Yes. |
| Commands `SetCell { sheet, cell }`, `ClearCell { sheet, row, column }` | `src/command.rs:23-30`, `src/editing.rs`; ops at `src/adf/oplog.rs:85-96` | sheet index + position | Yes. These are not `NodeId` based, unlike block commands. |
| `Formula` (PDF-extracted) | `src/formula.rs:17-24` | `page_number` + bbox | Source-positional; not an edit target. |

The spreadsheet path has no `NodeId` at all. Only `Command::Undo/Redo` and block commands use ids (`src/command.rs:14-41`).

## 5. Tables, assets, slides and shapes in `src/doc.rs`

| Type | Location | Carries an id? |
|---|---|---|
| `SemanticDoc` | `src/doc.rs:32-45` | No. `assets` is a `Vec`. |
| `Section` (also slide, worksheet) | `src/doc.rs:51-62` | **No.** `title` only. |
| `Block` enum (Heading, Paragraph, List, Table, Quote, Code, Figure, Divider, PageBreak) | `src/doc.rs:116-` | **No.** Blocks are positional `Vec<Block>`. |
| `Table` / `Row` / `Cell` | `src/doc.rs:259`, `:274`, `:281` | **No.** `col_span`/`row_span` only. |
| `Inline::FootnoteRef { index }` | `src/doc.rs:327-340` | **No.** Index into `footnotes`. |
| `ImageRef { asset_id: String }` | `src/doc.rs:412-418` | Yes, but a string. |
| `Asset { id: String }` | `src/doc.rs:425-427` | String; generated as `format!("asset{}", len+1)` at `src/doc.rs:519`. Order-dependent, so not stable across deletion. |
| `Figure { image, caption }` | `src/doc.rs:148-152` | Via `ImageRef` only. |
| `List` / `ListItem` | `src/doc.rs:236-255` | No. |
| Slides | `SectionKind::Slide` at `src/doc.rs:65-70`; title in `Section.title` | No slide id. |
| Shapes | No shape type exists in `doc.rs` (grep for `Shape` not run exhaustively). | Unknown. |

`Block` values inside `OpLog` do have ids (`src/adf/oplog.rs:70-74`, `Insert { parent, left, block }`), but `SemanticDoc` discards them when materialised.

## 6. ADF version and encoding fields

- Magic: `src/adf/mod.rs:77` (`MAGIC = 0x89 'A' 'D' 'F'`).
- `VERSION_MAJOR = 1` at `src/adf/mod.rs:80`; `VERSION_MINOR = 4` at `:87`, with comments for minors 2-4 at `:81-86`.
- Header: `version_major`/`version_minor` at `src/adf/mod.rs:281-283`, written at `:299-301`, read at `:331-332`; `HEADER_LEN = 64` at `:90`.
- Major mismatch is a hard error: `src/adf/mod.rs:353-356`, `AdfError::UnsupportedVersion` at `:371-386`.
- Minor is written as `max(file, VERSION_MINOR)`: `src/adf/write.rs:417`.
- Chunk table: `ChunkKind` `u16` tags (`src/adf/mod.rs:102-110`), `ChunkEntry` 32 bytes with `flags`, `id` ordinal (`:182-194`), `hash`.
- Profile word: `Profile { Document=0, Spreadsheet=1, Other(u32) }` at `src/adf/mod.rs:239-262`.
- Codec: forward-compat by length-prefixed records (`src/adf/codec.rs:13`); a new ID field would fit here.
- Provenance row size is fixed at 64 bytes (`src/adf/provenance.rs:28`) and has no version byte.
- Migration code: none found. Grep for `migrat|upgrade` in `src/adf/` returned nothing. Minor-version reads are tolerated by design (`src/adf/mod.rs:81-84`), but no field-level upgrade path exists. Unknown whether a 1.x reader can decode a 1.4 provenance row layout change; none has occurred.

## Suggested order of work

1. Add a `NodeId` to `Section`, `Block`, `Row`, and `Cell` at the materialisation boundary (`OpLog::materialize_with_ids`) and carry it into `SemanticDoc`; keep positions as derived views.
2. Key `RetrievalChunk` and `Provenance` on the first/last `NodeId` of the block range (bump ADF minor, using the `src/adf/mod.rs:81-87` pattern), and keep the position pair only as a cache.
3. Make `Hit` and reader selection (`apps/reader/src/session.rs:55-62`, `apps/reader/src/main.rs:59-60`) carry `NodeId`; resolve to position only at render time.
4. Give sheet rows and columns stable ids (or key cells by a row-id and column-id mapping) before `DefinedName.refers_to` and `Expr::Ref` are rewritten on insert/delete; add a reference-rewrite step to the edit path.
5. Replace ordinal asset ids (`src/doc.rs:519`) and `chunk_{n}` ids (`src/lib.rs:392`) with content-derived or `NodeId`-derived ids.
6. Write a migration path for ADF 1.x provenance and chunk tables before changing row layouts; none exists today.

## Findings after measurement (2026-11-02)

**Snapshot/log ownership, measured.** Edit, save, reopen, save again: the
section snapshot and the provenance rows stay exactly as imported
(`tests/identity.rs::the_snapshot_stays_as_imported_across_repeated_saves`).
Edits live only in the log. So: *snapshot = import-time original, log = current
truth.* This is the rule Stage 2c asked to be defined; it is now pinned by a test.

**Consequence.** Provenance positions mean "as imported", but search over an
edited document and the reader report *current* positions. A position cited
after an insertion above it names the wrong block. The log already assigns every
block an id, and `from_blocks` seeds the originals as the first root inserts, so
the original block `i` is the `i`th root insert in id order.

**What shipped (no ADF wire change).** `agent_ops::verify_node` and
`irondoc verify --node counter:actor` / MCP `verify {node}` cite by identity and
report matched / drifted / deleted / unknown_node, plus `moved`,
`current_block` and `edited_since_import`. Positional `verify` now also names
the node. Two guards: the original count is the snapshot length (so title and
note rows, recorded past it, never receive a body block's identity), and every
seeded insert must hash to its provenance row or no identity is claimed.

**Not done, and why it matters.**
- Section 0 only. The log covers the first prose section; other sections,
  sheets, slides and shapes still have no ids.
- Chunks and search hits remain positional. `search` does not yet return node
  ids, so an agent must take them from `get_blocks`/`state`.
- The mapping is derived from the log, not stored. It is sound under the
  ownership rule above and refuses when the log disagrees, but history
  compaction (not built) would have to preserve the seed inserts or write the
  mapping out. That is the point to revisit an explicit ADF id chunk (v1.5).
- Concurrent replicas that each seed the same non-ADF file mint identical ids
  (same actor, same counters). That is intended, and untested for divergence.
