# Nested block identity: design note

Status: **phases 0 to 2 built** (2026-12-11; #49 to #53). It answers the open
2a items "IDs on … nested blocks, tables" and 2b's "nested blocks inside tables
and lists", which the 2026-12-05 decision held back until a failure was
demonstrated. This note demonstrated one and proposed the fix, which was
approved with the answers under "Decisions" below. The protocol as built is in
[TRANSACTION_PROTOCOL.md](TRANSACTION_PROTOCOL.md) ("List items", "Table rows
and cells"); this note keeps the reasoning.

## The gap, as it was

A block's children have no node ids: table rows and cells, list items, the
blocks inside a quote, and the blocks inside a slide frame. The op log only
addresses top-level blocks (`Change::Insert` under a section parent), so any
edit to a child is a `Replace` of the whole parent, decided last-writer-wins.

Consequences, before phases 1 and 2 (`tests/nested_identity_gap.rs` now checks
that the product path keeps both edits):

1. **Concurrent edits to different cells of one table keep only one.** Two
   replicas each change a different cell; after merge the table carries one
   change. The result converges (the same on every replica), so it is not a
   sync bug; it is the model.
2. **The same for list items**, and by the same mechanism for quotes and frames.
3. **Through the product path** (`sync::merge_adf` on two saved copies edited
   by different actors) the merge reports a `ConflictKind::Block` conflict and
   keeps one edit. The loss is not silent, but the conflict is false: the two
   edits did not overlap, and a reviewer must re-apply the losing one by hand.

Also positional or coarse today, for the same reason: a citation (`verify
--node`) can name a table but not a cell; a comment anchors to the whole table;
and the reader's selection is a whole block.

## Prerequisite: a distinct actor id per replica

Found while writing this note and fixed separately (#47): every surface edits as actor 1 (person) or 2 (agent), so two copies
edited apart mint the same operation ids for different edits, and the
id-union merge dropped one side's edits silently. Merges now refuse in that
case, and frontier sync (`diff_delta`) still cannot see it.

Nested identity makes concurrent editing of one table the point, so it depends
on replicas being able to merge at all. **Phase 0 is therefore a per-replica
actor id**: a random 63-bit actor minted per device and editing surface,
persisted with the surface's settings, registered in the log's actor table with
its name and `is_agent`. Who is a person versus an agent stays in
`Actor::is_agent`; the code that compares ids with `USER_ACTOR`/`AGENT_ACTOR`
for authority (`apps/reader/src/actions.rs`, `editing.rs`) must move to the
actor record first. That audit is the main cost of phase 0.

## Options

### A. Children as nodes in the log (recommended, with C)

The log is already a tree: `Change::Insert { parent, left, block }` accepts any
parent, `order(parent)` gives an RGA sequence per parent, and `Delete`
documents that "its children go with it". Use it:

- A container block keeps its own attributes in its content (a table's caption,
  header rows and column widths; a list's `ordered` and `start`) and an empty
  child list.
- Its children are inserted under the container's node id. A table has two
  levels: row nodes under the table, cell nodes under a row, ordinary blocks
  under a cell. A list has item nodes, with blocks under each item.
- Materializing assembles containers recursively from their children.
- Edits address a child: `replace_block` on a paragraph inside a cell, and new
  commands for structure (`insert_row`, `delete_row`, `insert_list_item`, …)
  that insert or tombstone row, cell or item nodes.

Wins: disjoint child edits merge with no conflict; concurrent row or item
inserts interleave by RGA; citations, comments, selections and proposal hunks
can name a cell or an item; undo is per child.

Costs: a new ADF minor (an older reader would materialize empty containers, so
it must refuse: child inserts get their own op tag); row, cell and item payloads
in the codec; more operations per document if every child is seeded at import.

### B. Three-way merge of whole-parent replaces

Keep `Replace` of the parent, record the base each replace was made from, and
when two concurrent replaces share a base, merge them cell by cell (or item by
item) if they touch disjoint positions.

Wins: smaller change, no per-child nodes, no import cost.
Costs: still positional, so no cell citations or anchors; a structural edit (a
row insert) against a cell edit still conflicts; and the replace payload grows
a base reference, which is a format change anyway.

### C. Lazy promotion (an addition to A)

Seeding a node per row and cell at import would multiply the log of a large
table (a 1,000-row, 10-column table becomes about 21,000 operations, a row, a
cell and a paragraph each, instead of 1),
against the low-memory and low-latency goals. Instead, keep a table as one node
until something addresses a child. The first child edit promotes it: in one
transaction, the table's content becomes the attributes-only container and its
rows and cells are inserted as children, then the edit applies to the child.
Untouched tables cost nothing; edited tables pay once.

## Recommendation

A with C, in phases, each its own PR with fixtures in `tests/adf_compat/`:

0. Per-replica actor ids (prerequisite above). No format change; actor ids are
   already `u64` on the wire.
1. List items as child nodes, with lazy promotion. Lists are one level and
   common, so they prove the mechanism. ADF minor 22.
2. Table rows and cells as child nodes, with lazy promotion, plus row and cell
   structure commands. Same minor if it lands in the same release window.
3. Quotes and frames, if a use appears; frames already move as a unit by
   `place_frame`.

Every phase reaches the library, CLI, MCP and reader together (agentic-first,
no GUI-only operations). iOS cannot be built here, so phases that touch the
iOS shell ship with that stated.

## Decisions (2026-12-11)

1. Phase 0 started on its own: replica actors `(replica << 2) | role`, with
   replica 0 the old ids 1 and 2, persisted per device (#49 for the CLI and
   MCP, #50 for the reader apps). Roles, not ids, decide authority.
2. Lists first (#51, ADF minor 22), then tables (#52, minor 23).
3. A promoted list or table is never demoted, compaction included.
4. Rows and cells both carry ids, so edits to different cells in one row merge.

As built, beyond the proposal:

- The existing positional commands (`edit_list_item`, `edit_table_cell`,
  `insert_table_row`, …) and a whole-block `replace_block` are lowered to child
  edits by a longest-common-subsequence diff, so no client had to change.
- Two replicas promoting one block independently name the same children:
  promotion inserts carry their original position, and duplicates fold to the
  lowest id (items and cells by position and content, rows by position).
- A table's caption, header rows and column widths stay on the table, set by
  `set_table_attributes`.
- A whole-block replacement written by an older build over a promoted block
  is reported as a conflict rather than ignored silently (#53).

- Citations (`verify --node`, `evidence`) and comment anchors take an item,
  row or cell id, which the editor state lists under `children`.
- Backward-compatibility fixtures for minors 22 (`m22_list_items.adf`) and 23
  (`m23_table_cells.adf`) are recorded in `tests/adf_compat/`.
- The desktop and web readers select, edit, delete and anchor comments to
  promoted list items and table cells by child node id (`Tab::selected`,
  `selected_within`, `get_blocks` `children`, `apps/reader/web/editor.js`).

Remaining: quotes and frames (phase 3) wait for a use.
