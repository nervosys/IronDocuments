<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# Reader transactions — schema 2

The Rust executor owns validation, staging, formula calculation, and commit. The reader's `preview_transaction` and `execute_transaction` actions use that same executor. The host supplies actor identity and editing authority; these cannot be granted by request JSON.

**Replica actors (2026-12-11).** An actor id is `(replica << 2) | role`, role 1 for the person and 2 for the agent (`src/replica.rs`). Replica 0 is the old shared ids 1 and 2, so older files, the library's `USER_ACTOR`/`AGENT_ACTOR`, and the deterministic import seed (actor 1, timestamp 0) are unchanged. The CLI and the MCP server edit as this device's replica: a random 48-bit id minted once and kept in `IronDocuments/replica` under the local, non-roaming state folder (`LOCALAPPDATA` on Windows, `~/Library/Application Support` on macOS, `XDG_STATE_HOME` or `~/.local/state` elsewhere). `IRONDOC_STATE_DIR` moves the folder and `IRONDOC_REPLICA` pins the id; cargo pins it to 0 for tests and `cargo run` (`.cargo/config.toml`). It is stable across runs because keyed retries are matched by author and only the proposer withdraws a proposal; it must not roam, or two machines would share it. Read-only commands never create the file, and a host that cannot find a state folder refuses to edit rather than falling back to replica 0. Distinct replicas make copies edited on two devices merge with both edits, through `merge_adf` and frontier sync alike (`tests/replica_actors.rs`). The reader apps edit as their device's replica too. The desktop app takes it from the same state folder at startup and refuses to start without one. The web page mints it with `crypto.getRandomValues` and keeps it in `localStorage` (`WebReader.set_replica`). Android keeps it in `noBackupFilesDir` (`Reader.configureReplica`), and iOS in an Application Support folder marked excluded from backup (`irondoc_configure_replica`), so a restore onto a new device never carries the id across. Who may edit, accept and withdraw is decided by the actor's role and id (`replica::is_person`), so it holds on any replica. One device has one replica: two processes on the same device editing separate copies of one document can still mint colliding ids, so merging such copies is not supported.

The [approved G10 write policy](GUI_PLAN.md#8-owner-questions) permits the existing direct transaction path for trusted automation editing prose, spreadsheets, and slides. The host grants authority and records the actor. Agent edits to notebooks, Typst, and PDF annotations require proposals, and the agent-facing `set_style` and `structural_edit` tools file proposals.

## Revision tokens

Read `revision` from `get_blocks` or `get_workbook` and pass the complete value unchanged as `base_revision`. A nonempty history returns `{ "head": { "counter": ..., "actor": ... }, "fingerprint": [...], "schema": 3 }`. Empty history returns `null`.

Schema 1 used only an operation ID. Those tokens are now refused: a highest operation ID cannot detect a merge of older unseen operations. Existing clients must query fresh state and pass a current token. Native ADF wire bytes are unchanged by schema 3, except that a file holding a schema-3 retry record is stamped minor 10 (see "File format" below).

The token detects history changes. It is not document lineage identity or cross-document citation verification. Snapshot-only model identity remains separate work.

### Schema 3 (issued)

`fingerprint` is SHA-256 over a domain-separated encoding of the complete operation history: the actor records, and for every operation its id, author, causal structure (insert parents and left anchors, delete, restore and replace targets, sheet and cell changes, structure and merge records), and every transaction entry (its operations, undo and redo commands, action, modeled before/after digests, and its retry record's key, receipt and base schema).

Two parts are left out, and nothing else:

- **Wall-clock timestamps** on operations. Each surface stamps its own clock, so timestamps are not content and must not change identity. They are still stored in the log.
- **The request fingerprint** inside a keyed transaction's retry record. It binds the base token as sent, so for a schema-2 base it inherits the clock. The digest zeroes it.

The result is that the same commands from the same start state produce the same token on the library, CLI, MCP, the reader (native) and the reader (WASM, whose clock is zero), at any clock reading. The modeled before/after digests and a schema-3 request fingerprint are clock-free by construction.

### Schema 2 (accepted for the transition, then deprecated)

A token with no `schema` field, or with `"schema": 2`, is SHA-256 of the complete timestamped encoding. This is the digest every token had before schema 3. It is accepted as `base_revision` only when it names the current history exactly: the server computes the schema-2 digest of the live log on demand and compares it. Any later edit, undo or redo makes it stale, and it is refused with the usual message, "the document revision changed; refresh before retrying". No response issues a schema-2 token.

Compatibility rule. A token is computed live from the log, and no stored data changes its meaning. So a schema-2 token keeps working for exactly the history it was issued for, with no migration of any file. Files written before schema 3 open, replay, undo, redo and accept new edits unchanged. `tests/revision_token.rs` checks this with `tests/cross_surface/legacy_v2.adf`, written by the schema-2 code at commit b5c6b5b. Its record, `legacy_v2.json`, holds the tokens that code issued.

Deprecation. Schema-2 base acceptance exists for clients that still hold schema-2 tokens. It is scheduled for removal in the release after the one that introduced schema 3, and that removal will be announced in the changelog. Until then `matches_current` (`src/command.rs`) is the only place that compares a schema-2 digest, and the acceptance can be removed there in one step.

Unknown schemas are refused before anything is staged, with "base_revision uses a revision schema this build does not recognize".

Keyed retries across the upgrade. A retry record stores the request fingerprint and a `base_schema` marker. A record written with a schema-2 base has no marker (`base_schema` is absent). A record written with a schema-3 base has `base_schema: 3`. A retry is recognized only when its base schema equals the record's and the fingerprint matches. So a schema-2 keyed commit replays when retried with the same schema-2 token, even after later edits, and a schema-3 commit replays with the same schema-3 token. A retry that mixes the two is refused as "already used for a different request": a schema-2 base cannot be recomputed from a later state. A client should therefore retry with the exact base token it first committed with.

File format. A file whose log holds a schema-3 retry record is stamped ADF minor 10. Other files keep minor 8 or 9, unless they hold staged-change queue operations (minor 11; see "Staged changes") or an undo unit (minor 12; see "Undo units (coalesced typing)"). A minor 9 reader does not know `base_schema`, so it would compare the fingerprint under schema 2 and refuse the retry; minor 10 makes that visible instead.

The operation log caches its schema-3 digest in memory. Changes to actors or
revision-visible operations invalidate the cache. Review-queue operations
and style-base markers preserve a cached digest when they leave its inputs
the same. The first read after invalidation hashes the current history and
can reuse previously encoded operations.

### Revision-token benchmark

`tests/revision_cost.rs` measures a 100,000-operation prose log on the Windows
reference desktop in the release profile. Each run takes five samples. Each
sample reads a fresh copy of the log, repeats the read, appends one content
operation, and reads the resulting revision.

| Read | Before caching, medians (ms) | With caching, medians (ms) |
|---|---:|---:|
| First read | 240.4, 236.3 | 167.1, 202.7 |
| Repeat read | 225.2, 224.7 | 0.0104, 0.0080 |
| After one edit | 223.4, 223.6 | 166.7, 194.2 |

In these runs, first reads and reads after edits encoded and hashed the full
history.
Earlier alternating runs comparing schema 2 and schema 3 gave medians of
151.6, 165.4, and 194.8 ms for schema 2 and 225.4, 158.2, and 178.6 ms for
schema 3. Single samples ranged from 137 to 281 ms.

Run the benchmark from `irondocuments-rs`.

```sh
cargo test --locked --release --test revision_cost -- --ignored --nocapture
```

#### Operation-log encoding

The log encoder reuses temporary storage for standalone blocks. Each record
carries its own string heap. The encoder discards oversized scratch
storage before processing the next block.

The benchmark times physical log encoding and SHA-256 separately. The
physical encoding includes timestamps. Both builds produced 14,488,878
bytes for the same fixture.

In four alternating baseline and optimized pairs, the optimized build had
lower wall-clock medians for encoding and for the first revision read after
an edit. Hashing the same physical bytes ranged from 55.9 to 370.4 ms across
the run medians. A separate set of paired runs measured the user CPU
time of the whole benchmark process on the same desktop.

| Build | User CPU time, two runs |
|---|---:|
| Baseline | 4.203 s, 4.328 s |
| Reusable block encoder | 3.141 s, 3.281 s |

User CPU time fell by about 25% for the full benchmark, including fixture
construction, encoding, and hashing.

#### Native SHA-256

Native builds hash with RustCrypto SHA-256. The WASM build uses the portable
implementation. The digest tests compare both backends across block and
padding boundaries.

Paired release runs on the Windows reference desktop used the same
100,000-operation fixture and 14,488,878-byte physical log. Wall-clock rows
report the median of five samples per run. User CPU covers the full benchmark.

| Measure | Portable SHA-256, two runs | Native SHA-256, two runs |
|---|---:|---:|
| Physical log hash | 122.5 ms, 80.6 ms | 63.2 ms, 20.1 ms |
| Revision read after one edit | 249.7 ms, 226.9 ms | 161.7 ms, 168.5 ms |
| Benchmark user CPU time | 3.328 s, 3.266 s | 2.984 s, 2.969 s |

#### Reusing the revision prefix

After an append, the log reuses previously encoded operations and encodes
only the added operations. It regenerates the header with the current actor
metadata and operation count and hashes the full byte sequence. A change to
an operation within the cached prefix discards that prefix. The next read
then encodes the full revision history.

Each log retains at most 16 MiB of encoded revision data. Cloned logs share
the retained bytes until they compute a different prefix. Larger histories
still produce a revision digest and re-encode on the next cache miss.

The Windows release benchmark ran baseline, prefix reuse, prefix reuse, then
baseline. Both builds used native SHA-256 and produced the same 14,488,878-byte
physical log. Wall-clock rows give medians of five samples per run. User CPU
time covers the full benchmark, including fixture construction and controls.

| Measure | Baseline, two runs | Prefix reuse, two runs |
|---|---:|---:|
| First revision read | 247.7 ms, 304.1 ms | 223.6 ms, 221.7 ms |
| Repeat revision read | 0.0058 ms, 0.0059 ms | 0.0060 ms, 0.0057 ms |
| Revision read after one edit | 212.1 ms, 235.2 ms | 37.6 ms, 30.7 ms |
| Benchmark user CPU time | 3.750 s, 3.594 s | 2.734 s, 2.828 s |

## Preview, inspect, commit

1. Read the current blocks or workbook and retain the full revision.
2. Submit `preview_transaction` with that `base_revision` and a typed `commands` array.
3. Inspect `preview.diff`, `preview.blocks`, `preview.sections`, `preview.workbook`, and `preview.receipt`. `preview.blocks` is the first prose section; `preview.sections` holds every prose section's blocks in section order, and each block diff names its `section`. Receipts include changed IDs/cells, warnings, proposed operations, and a proposed revision.
4. Apply the reviewed commands using `execute_transaction` and the **original base revision**, not the proposed receipt revision.
5. If any history changed, refresh and preview again. A stale request is refused without applying any part of the batch.

Preview does not modify the live history, actor registry, cells, dirty flag, layout, or saved markers. Discarding the response discards the preview. A preview that should be reviewed later is recorded as a proposal; see "Staged changes".

Both actions accept prose insert/replace/delete/restore, cell set/clear, explicit recalculation, and undo/redo. Typed workbooks accept cell commands and their undo/redo. Undo/redo must be standalone commands in a batch. Preview requires the same editing authority as commit. Invalid batches and authority failures return a refusal with `because`.

The reader host supplies a new advisory timestamp on each call. Revision tokens are clock-free (schema 3), so the preview's proposed revision equals the revision of a commit with the same actor, base and commands, whatever timestamp either call supplies. The timestamp is still stored on the operations.

Staging uses one disposable log/workbook copy for either path. Previews return the entire proposed block sequences and typed workbook as well as focused diffs; response pagination, resource budgets, and incremental execution remain performance work. Cooperative cancellation (`CancelToken`), transaction `rationale`, structured `invalidated` / `recalc` receipt fields, typing coalescence (`coalesce`), and staged proposals (`Change::Proposal`) are implemented below.

### Transaction rationale, cancellation, and enriched receipts

- **Rationale (`rationale` / `cause`):** Transactions accept an optional `rationale` string (or `"cause"` alias in request JSON; up to 4096 UTF-8 bytes, no control characters other than `\n`, `\r`, `\t`). It is persisted on `history::Entry`, included in keyed-retry request fingerprints when present, echoed in `ChangeSet.rationale` and `state.history[].rationale`, and accepted via CLI `transaction --rationale` / `style --rationale`, MCP, and Reader actions. Transactions without a rationale keep byte-identical wire bytes and revision digests.
- **Cooperative cancellation (`CancelToken`):** `execute_cancellable`, `execute_with_workbook_cancellable`, `preview_cancellable`, `Editor::execute_cancellable`, `Editor::preview_cancellable`, and `calc::recalculate_cancellable` check an optional `CancelToken` before staging, before each command, during formula recalculation, and before commit. Cancellation aborts atomically with `"transaction cancelled"` (`CANCELLED_REFUSAL`) and leaves live state unchanged.
- **Invalidation and recalculation effects:** Committed `ChangeSet` receipts carry `invalidated` (`sections`, `sheets`, `slides`, `pages`, `layout`, `index`, `workbook_structure`, omitted on no-op or replayed retries) and `recalc` (`evaluated`, `changed_cells`, `cycles`, `unparsed`, `unsupported` whenever `Command::Recalculate` runs). Style-only prose edits (`set_block_style`, style-only `edit_inline_run`, `place_frame`) mark `layout: true, index: false`; PDF annotation edits invalidate only `pages`.

### Nested prose and inline style commands

Targeted prose commands (`edit_nested_block` on `Quote`/`Frame`, `edit_inline_run`, and `set_block_style`) mutate live top-level blocks in place as `Change::Replace` operations without an ADF minor version bump. They preserve table cell spans, sibling quote/frame children, frame coordinates, undo/redo, conflict checks, and proposals. `set_block_style` also takes a list's `ordered` and `start`. List and table commands (`edit_list_item`, `insert_list_item`, `delete_list_item`, `edit_table_cell`, `insert_table_row`, `delete_table_row`) edit items, rows and cells as nodes; see below.

### List items (ADF minor 22)

A list's items are nodes once they have been edited (phase 1 of [nested identity](NESTED_IDENTITY.md)). Until then a list is one node, and an edit that leaves its items alone (another block, or its numbering) keeps it so: untouched lists cost nothing, and a file whose lists were never edited keeps its minor.

The first change to a list's items **promotes** it: the same transaction inserts each item as a node under the list (`Change::InsertItem`, tag 25), naming the item's position in the list's content (`base`), and then makes the change to the items. From then on the list's items are its live item nodes in order, and the items its own content holds are ignored. Promotion changes no content, so its inserts take no part in undo. Every change to a list's items goes this way, whatever command makes it: `edit_list_item`, `insert_list_item`, `delete_list_item`, `set_note_task`, and `replace_block` of the whole list, which is diffed against the list by a longest common subsequence of items, so a client that sends the whole list (the web editor) still changes only the items it changed. An item is replaced, deleted and restored as a node, by `replace_block` (with a one-item list as the block), `delete_block` and `restore_block` on its id; undo and redo use those. A change to the numbering is a change to the list node, undone by `set_block_style`.

Two replicas can promote the same list without seeing each other. Promotion inserts with the same list, `base` and item content name one item, the one with the lowest id, and operations on the others apply to it, so after a merge the list has its items once. Edits to different items merge with no conflict; concurrent inserts both survive where they were made; edits to the same item are a `Block` conflict naming the `list item`. A proposal's list commands still address items by position, so any later item edit counts as touching the list when a proposal is checked for staleness.

An item is the unit: the blocks inside one item (a second paragraph, a nested list) are replaced together. Compaction keeps every item insert and every operation on an item, whatever its age. A reader before minor 22 meets tag 25 and refuses the file rather than show the list's stale items. Tests: `tests/list_item_nodes.rs`.

### Table rows and cells (ADF minor 23)

Tables work the same way, one level deeper (phase 2). The first change to a table's rows or cells promotes it: each row is inserted under the table (`Change::InsertRow`, tag 26) and each of its cells under the row (`Change::InsertCell`, tag 27), each naming its position. From then on a table's rows are its live row nodes and each row's cells its live cell nodes. A row has no content of its own. Its caption, header row count and column widths stay the table's, changed by `set_table_attributes` (absolute: the caption, `header_rows` and `column_widths` the table is to have), which also undoes a change to them without touching cells. `edit_table_cell`, `insert_table_row`, `delete_table_row` and a whole-table `replace_block` are made as row and cell edits: rows are matched by a longest common subsequence, and a changed row is the same diff over its cells. A cell is replaced by `replace_block` with a table of one row of one cell; rows and cells are deleted and restored by id, a row with its cells.

Edits to different cells merge with no conflict, in one row or in different rows; concurrent row inserts both survive where they were made; deleting a row and editing a cell in another both apply; edits to one cell are a `Block` conflict naming the `table cell`. Promotion inserts with the same table and row position name one row, and a cell's duplicates are matched under that row, so two replicas promoting one table name the same rows and cells. A promoted table is never folded back into one node, compaction included. A file whose only promoted blocks are lists stays at minor 22. Tests: `tests/table_cell_nodes.rs`.

A build from before list and table nodes edits a list or table by replacing the whole block. Merged into a copy where that block is promoted, such a replacement's items or rows are ignored, since a promoted block's children are its child nodes. The merge (`merge_adf` and `apply_delta` alike) reports each one as a `Block` conflict on the `list` or `table`, overridden by the promotion, whenever its children differ from those the block was promoted from (`OpLog::promotion_base`). Later builds never write such a replacement: they change children as child edits, and a numbering or caption change carries the children unchanged, so neither is reported. Tests: `tests/promoted_merge_gap.rs`.

### Citing and commenting on items, rows and cells

Once a document holds a promoted list or table, the editor state lists its children's ids under `children`, in document order: `{"block", "items": [...]}` for a list, `{"block", "rows": [{"row", "cells": [...]}]}` for a table (the paginated view lists those on its page). A document with none reports the state it always did. A list or table never promoted has no child ids; its items and cells are addressed by position, and a citation names the block.

`verify --node` and `evidence` (CLI, MCP, library) take a child id as they take a block's. The answer adds `within`: the block, the kind (`list_item`, `table_row`, `table_cell`) and the child's position now (`item`, or `row` and `column`), so a row inserted above a cited cell moves it without breaking the citation (`moved` says so). Import provenance is per top-level block; for a child the answer gives `promoted_text` and `edited_since_promotion` instead. A child that is deleted, or under a deleted row or block, answers `deleted`, and a restore brings it back. An id from another replica's duplicate promotion answers for the merged child and names it. A comment anchored (`anchor_kind: block`) to a child is orphaned when the child, or a row or block holding it, is deleted. Tests: `tests/child_citations.rs`.

### Agentic templates and pre-flight export loss preview

- **Parameterized template creation (`list_templates` / `create_from_template`, CLI `irondoc templates` / `irondoc new`):** Built-in templates (`exec_brief`, `tech_spec`, `meeting_notes`, `budget_model`, `kpi_tracker`, `pitch_deck`, `research_notebook`) validate typed parameters (`text`, `number`, `date`, `enum`; max 4096 bytes, no control characters), write native ADF create-only on file surfaces, and return `doc_id`, schema-3 `revision`, and live addressable `slots` (block `NodeId`s, cell ranges, slide IDs, or notebook page IDs) so agents can immediately issue follow-up transactions or proposals without guessing coordinates.
- **Structured export loss preview (`writer::preview_export`, Reader `preview_export`):** Inspects the live document/workbook before generating exchange bytes and returns `{ format, deliverable, losses: [{ code, severity: "info"|"warning"|"blocking", message, location?, count? }], warnings, revision }`. `export` also attaches `losses` alongside `warnings` without mutating native state or revision.

### Prose sections

Every prose section's blocks are edited through the same log. Section 0 is seeded under the log root, as it always was. Section `n` (n ≥ 1) is seeded under the parent node `{ counter: 0, actor: n }`, which no operation can take, so a log that edits only section 0 is byte-for-byte what earlier versions wrote. Node ids are assigned in document order when the log is created and do not change when other blocks are inserted, deleted or restored.

`insert_block` takes an optional `section` (default 0). With an `after` anchor the anchor's section decides, and a disagreeing `section` is refused. `replace_block`, `delete_block` and `restore_block` address a node, so the section comes from the node. A later section takes edits when the log holds blocks under it, or when the imported snapshot holds it empty (2026-11-06). The second case has nothing in the log yet, so the loader that opens a document records each empty later section in memory (`OpLog::mark_empty_at_import`, `src/editing.rs` `load_log`). That record is not serialised and does not enter the revision token, so an untouched file's bytes and token are unchanged, and the first insert into the section is the first thing written for it. A section that is non-empty in the snapshot but has no blocks in the log (a file whose log predates section parents) keeps the snapshot and refuses edits by number, with `UNLOGGED_SECTION_REFUSAL`, until the document is re-imported. A section number the document does not have is refused the same way.

`state` returns `blocks` (section 0, unchanged) and `sections`: `[{ "section": n, "blocks": [[id, block], ...] }]`. A section empty at import is listed with no blocks. Files whose log holds blocks under a later section are stamped ADF minor 9, including one whose insert into such a section was later undone, because the log still holds that block. All others stay minor 8.

The reader's `get_blocks` returns `blocks` (section 0, unchanged) and `sections`: `[{ "section", "editable", "reason", "blocks" }]` in document order. A section that cannot take edits lists its blocks without ids and gives the core refusal as `reason`. The reader's `insert_block` takes the same optional `section`. The web edit panel lists every section, and an empty-at-import section offers "Beginning of section N" like any other.

### Search hits and citations

A hit from `search` carries `section`, `block` and `node`. `block` is the block's position now, an index, so it moves when blocks are inserted above it. `node` is the block's stable identity, `{ "counter", "actor" }`, and is what a citation should be checked by. On the library, CLI and MCP an ADF hit names its node whenever the live block at that position is one the log addresses. In the reader a prose hit names its node too, except one answered from the saved file's own index, which has no log behind it. A hit from another format, or from a workbook, has no node and carries `null`.

`verify` checks a citation by node. MCP takes the `node` object as returned by search. The CLI takes `--node counter:actor`, or the same object as JSON, so `--node '{"counter":4,"actor":1}'` works unchanged. Every surface (`verify --doc-id <HEX>` on CLI, `doc_id` on MCP and Reader `verify`, and `agent_ops::verify_node_for_doc` / `Editor::verify_node`) also accepts an optional 32-character hex document lineage ID (`AdfDoc::doc_id_hex()`) and refuses cross-document citations with `"citation lineage mismatch"`. `agent_ops::node_evidence`, `Editor::node_evidence`, and `Session::node_evidence` expose original import evidence (`import_block`, `source_page`, `import_hash`, `import_text`, retained even when deleted) alongside live text, `edited_since_import`, last-editor `attribution`, and `edit_ops`. The reader's `verify` action takes `{"text", "node"}` (and optional `"doc_id"`) and answers directly in memory via `NodeVerifier::open_with_live_log` over the retained import snapshot and live op log without re-serializing the archive. A non-ADF document is refused on every surface with `only ADF documents carry provenance`, even where the reader names a node for one of its prose hits, because no other format carries provenance. A missing or malformed node is a refusal, never a guess. The reader's `verify` takes no positional `section`/`block` arguments.

Equality across surfaces is held by fixtures under `tests/cross_surface/`: `verify.adf` (a converted sectioned fixture with an insertion above, a replacement and a deletion) and `verify_golden.json` (the cases and the library's verdicts). The library, CLI and MCP are checked in `tests/cross_surface.rs` (`verify_by_node_agrees_across_library_cli_and_mcp`), the reader in `apps/reader/tests/cross_surface.rs`, and the browser in `apps/reader/web/test-cross-surface.mjs`. Each case is either the same verdict or a refusal containing the same phrase. Refusal wording may differ around that phrase between surfaces.

Not yet: nested blocks inside tables and lists are not addressable (a table is replaced whole), and runs and styles are not editable.

### Durable request retries

Optionally include `idempotency_key` in the transaction object. It must be a string of 1–256 UTF-8 bytes without control characters. Keys are scoped to the host-assigned actor and the current document history. A successful nonempty commit persists its key, request fingerprint, and receipt details in its ADF 1.4 transaction marker. A keyed request that produces no content operations is refused without reserving the key. Preview alone does not reserve keys.

To retry, retain the **same original base revision and commands** and use the same key. Host timestamps are excluded from request fingerprints. Matching persisted requests are recognized before stale-revision refusal, after authority validation. Different commands or a different base revision under an already committed key are refused. Failed validation leaves the key available for a corrected request.

An initial receipt has `replayed: false`. A recognized retry has `replayed: true`, the original transaction/operation IDs, changed addresses, and warnings, but its `revision` is the **current history revision**, not the original commit revision. No new content, actors, or history records are written by the executor. This also holds after later edits or undo: retry does not restore undone work. Retry previews contain current proposed state and an empty net diff, alongside the recognized receipt.

CLI/MCP must retry against the saved native ADF containing the committed history, rather than an unchanged original import. Output paths still undergo normal host authorization and atomic writing; replaying to the same native file retains its bytes. Reader convenience `undo`/`redo` also accept keys, but require an explicit original edit transaction ID for keyed calls.

Conflicting committed records for the same actor/key in merged history are refused. Idempotency alone does not coordinate simultaneous independent filesystem writers, reserve a key across disconnected branches, or establish document lineage. CLI/MCP output coordination is described below. Older ADF 1.4 implementations that do not understand retry metadata cannot guarantee retry recognition; they must not be used to rewrite keyed history. History compaction keeps the retry records of dropped keyed transactions in its compaction record, so a retry is still recognized after compaction (see "History compaction").

### Guarded transaction file writes

Native CLI `transaction --output` and MCP `execute_transaction` acquire a nonblocking cooperative output lock **before loading the source**. Contending writers are refused immediately and must retry from current state. MCP authorizes both source and destination before touching the output lock. Previews and edit-state queries create no locks or output files.

The lock is held on a persistent hidden sibling named `.<output filename>.irondocuments.lock`. It contains no document data; its presence does not mean a writer is active. The operating system releases the lock when its file handle closes. Do not delete or replace sidecars while writers may be active: a new lock file would allow separate locks for the same destination. The project ignores these generated sidecars in Git.

The guard records the destination's existence and chunked SHA-256 content fingerprints at acquisition. After staging and flushing the output, immediately before rename, it checks the destination again. Intervening content edits, creation, or deletion cause refusal, preserve external work, and remove the staged temporary file. Fingerprinting uses a 64 KiB buffer and one digest per chunk rather than another full-document copy. Guarded destinations and lock paths must be regular files; symlinks are refused.

This protects writers using the same guard and detects changes by other programs up to the last check. It is not an operating-system compare-and-swap: a program ignoring the lock can still change the target between verification and rename. Hard-link aliases, network-filesystem lock behavior, and power-loss durability of the rename on Windows are not covered; see "Interrupted writes, verification and recovery". The lower-level `write_atomic` API and desktop export adapters remain atomic-only; embedders must explicitly adopt `WriteGuard` for coordinated transactions. Native reader saves additionally retain a save-since-open baseline as described below. No native file format or browser protocol change is required.

### Interrupted writes, verification and recovery

Every native filesystem write goes through `file_io`. It stages a hidden `.<name>.<pid>.<n>.tmp` sibling in the destination directory, copying an existing target's permissions onto it. It writes the bytes and calls `sync_all`. For verified writes it reads the temporary back and runs the verifier over those bytes. Then it renames over the target, or hard-links for create-only writes, which refuse an existing target. On unix the parent directory is fsynced after the rename. Windows offers no directory sync through `std`, so there the new name's durability rests on the filesystem's journaling.

- **Failure before the rename** removes the temporary and leaves the target byte-identical. `tests/persistence_faults.rs` injects a failure at every byte boundary of a replacement, and a silent short write at every offset, and asserts both.
- **A crash before the rename** leaves its temporary. No reader opens it, and nothing deletes it automatically. `irondoc recover` and the MCP `recover` tool report such leftovers in `staging_leftovers`. Neither ever prefers a leftover over the committed file.
- **Verification.** Native ADF writes are read back and verified before the rename: CLI `transaction` and ADF `convert`, MCP `execute_transaction` and ADF `convert`, and desktop Save. The verifier, `adf::verify`, runs every check that opening runs and a full decode of the op log. Text and exchange exports are atomic but not read back, so a very large export can skip the cost.
- **Outside this path.** Browser File System Access writes and the iOS `.atomic` write are not Rust writes, and no read-back is made for them. The Android save writes through `AtomicFile`, syncs, and compares the file with the prepared bytes before acknowledging. Power loss and storage-provider failures in these paths cannot be fault-injected from Rust, so they are not covered by the tests above.

**Container integrity.** The header's flag bit 0 (`FLAG_FOOTER`) means the file ends with an 8-byte footer: a 64-bit SHA-256 over the chunk table, the padding, and the op log. Opening checks the footer and the content hash of every chunk, so a flipped byte in any of those regions is refused with the failing part named. The header checksum covers the other header fields. Two places are not covered: the header's profile word, which sits after the header checksum, and padding between payloads. A flip in either cannot change decoded content, and a test asserts exactly that. A file written before the flag existed opens with the table and log unchecked. `AdfDoc::is_checksummed()` reports which kind a file is.

The flag is not a minor bump. A reader that predates it locates every region through the header, ignores flag bits it does not know, and never reads past the op log, so it still opens new files. An older build that appends to a new file leaves the footer inside the extended log, which the footer check then refuses; it does not read the file silently wrong.

**Recovery.** `irondoc recover <file> [--output path]` and MCP `recover` (`path`, `output`) salvage a truncated file into a new file. The output must not exist; the default is `<name>.recovered.adf` beside the input. The input is only read. The report is JSON:

- `outcome`: `intact` (nothing lost, or only the footer was cut and is regenerated) or `log_truncated`.
- `exact`: whether the counts are the whole log.
- `operations.declared_at_least`, `operations.recovered`, `operations.lost_at_least`.
- `bytes.discarded` (present but undecodable) and `bytes.missing` (should be present, is not). Both are exact.
- `footer_restored`, `output_bytes`, `path`, and `staging_leftovers`.

Recovery keeps every operation that decodes whole, in file order. A truncated log's surviving bytes are a prefix of what was written, so each kept operation is one that was written. Recovery refuses rather than guesses in three cases. A file cut inside its chunk table has no snapshot. A chunk that fails its hash cannot be dropped without silently changing the document. A file that is complete but whose table, log, or footer disagree was altered in place, and the damaged operations cannot be located. Each refusal names the failed part.

The format stores no total operation count, so a truncated log cannot say how many operations the cut removed. Its loss is therefore a lower bound with `exact: false`. Byte counts are exact. Recovery is tested at every truncation offset of a small file and at every chunk boundary and sampled offset of a large one. The check is that the output opens, that it holds a prefix of the written operations, and that no count overstates the loss.

**Recovery in the reader.** The reader action `recover_file` runs the same recovery without an open document, so a file that failed to open can still be salvaged. A browser host passes `bytes` and receives the recovered bytes and the report. A native host passes `path` and receives `<stem>.recovered.adf` beside it, created exclusively (or the explicit `output`, which must not exist). Both paths verify the result as ADF. The browser shows the refusal reason when an ADF file fails to open and offers **Recover…**, which reports what was kept and lost and downloads the recovered file. The desktop shell shows the same reason and recovers with `r`.

**Autosave.** A shell's autosave is an atomic full rewrite of the native document, verified as described above. It is not an incremental append, and the engine has no `save_incremental`. Appending a segment in place cannot be made crash-safe with this layout. The footer must move to the new end of the log, and the header must record the new length, so a crash between those steps leaves a file whose footer no longer matches its header. Making in-place appends safe would need per-segment checksums, which is a format change with a minor bump and would not be readable by builds before it. A shell should therefore keep at most one save in flight, debounce autosaves, and treat a save that cannot finish as a failed save, leaving the previous file in place. Measured costs are in `docs/implementation/BENCHMARKS.md`.

**Autosave as implemented.** The policy is the same in both shells. Browser: `apps/reader/web/autosave.js`, wired in `web/index.html`. Desktop: `apps/reader/src/autosave.rs`, driven by the shell's tick in `main.rs`. A save runs once the document has been idle for 2 s, or 30 s after the first unsaved edit. At most one save is in flight, and edits made during it become one follow-up save. A failed save keeps the document dirty and the previous file in place; the next attempt waits 5 s, then 15 s, then 60 s, and stays at 60 s. Acknowledgement follows the write: dirty state clears only after the write closes and the host accepts the acknowledgement. An acknowledgement refused because newer edits arrived is reported as saved with work pending, not as a failure. Autosave never runs while a block draft is open. Browser autosave pauses when write access to the file is removed and resumes only when the user restores it; it never retries in a loop. Autosave writes only to a file the user chose: a native ADF file opened from a path or through the File System Access picker with write access, or the target of a successful Save. An import has no such target, so its first save is an explicit Save As to an `.adf` name, and the browser refuses other names. The browser setting is `localStorage` key `irondocuments.autosave`, on by default once a target exists. The desktop shell has no settings control yet and autosaves whenever its target is ready. The mobile shells do not autosave. The timing tests use a fake clock (`web/test-autosave-unit.mjs`, `apps/reader/src/autosave.rs`), and the browser suite (`web/test-autosave.mjs`) injects write failures and lost permission into a mocked handle. Browser writes are not read back and verified as native writes are; the stream's close is the commit point, and a failed write aborts the stream. The 5 s retry is automatic and hides the Retry button when it starts saving, so a browser test that clicked Retry more than 5 s after the failure found the button gone for good once that retry succeeded. That caused an intermittent "Retry save button never visible" timeout. It is a test timing race, not a controller race: the controller behaves as designed. The suite now holds the injected failure until Retry has been pressed.

### Native reader save targets and conflicts

`Session::open_file` records the content bytes actually loaded and their native save target. Native ADF saves return to that opened path. Imports default to a sibling `.adf` path and expect it to be absent; an existing sibling is refused rather than silently replaced. Byte-opened and newly created sessions default to `document.adf`, also expecting absence on their first native save.

`Session::save_file` holds a cooperative output lock, compares the destination against the retained open/last-save baseline, serializes and validates native bytes, replaces the file, and only then acknowledges the save. A refusal leaves source bytes, operation history, saved markers, format, dirty state, and the tracked save target unchanged. Successful saves refresh the baseline and permit repeated saves. Both desktop Save and native reader agent `save` use this path.

The native agent `save` action accepts an optional `path` for save-as. A different target must be absent; successful save-as updates the current destination. After a disk conflict, saving to a new path preserves local edits without replacing external work. The desktop shell currently has no save-as file picker; the path is available through the public native action/session API. Opening or creating another document is refused while edits remain unsaved.

The low-level byte-oriented `Session::save` still eagerly acknowledges its returned native bytes and is reserved for trusted hosts that own persistence. Browser save paths now use the explicit delivery protocol below; native filesystem targets are not carried into the browser. Export writes are atomic but not read back. Universal filesystem compare-and-swap and alias handling remain separate work. Interrupted-write recovery is described under "Interrupted writes, verification and recovery" above.

### Browser and portable save delivery

`prepare_save` returns `token`, `revision`, `sha256` (32 digest bytes), `bytes`, `byte_count`, and `acknowledgement_required: true`. The payload is validated native ADF frozen at that revision. Preparing does not change source bytes, saved markers, format, or dirty state. A session retains at most one prepared snapshot; a successful new preparation supersedes the earlier token.

After delivery, a trusted host calls `acknowledge_save` with `{ "token": "..." }`. Matching acknowledgement accepts the frozen bytes as the saved baseline and clears dirty state. If operation history changed after preparation, acknowledgement is refused and newer work stays unsaved. Unknown, cancelled, superseded, and other-session tokens are refused. Repeating the most recently accepted acknowledgement is harmless and cannot clear edits made afterward. Tokens are process-local delivery identifiers, not persistent draft IDs, document lineage, or proof that an external filesystem write occurred.

`cancel_save` with the matching token releases the pending snapshot without discarding edits or acknowledging storage. Acknowledgement and cancellation responses include current `dirty` state. Native `save_file` or the trusted eager byte save invalidate pending delivery tokens when they successfully acknowledge another save.

The browser `save` action now prepares this same token-bearing response. `WebReader.save()` remains a legacy byte-only preparation helper and no longer clears dirty state; its token is available through `save_token()`. Hosts should use the action protocol for errors, checksums, and revision context. Native reader `save` continues to write through its guarded filesystem lifecycle.

The browser UI uses a file picker/write API when available and acknowledges after the write stream closes successfully. When it starts a normal download instead, it keeps edits unsaved and shows **Confirm download saved** and **Cancel save** controls. A download click or event alone is not an acknowledgement. Picker cancellation, failed writes, and stale delivery callbacks preserve pending edits. The host reports when a snapshot was written but subsequent edits remain unsaved.

Browser open refuses to replace a dirty session. Reload protection uses that dirty state. Loss of file-picker write permission pauses autosave, as described under "Autosave as implemented". Power-loss durability, persistent review drafts, mobile autosave, and recovery after abrupt browser termination remain separate acceptance work; committed browser checkpoints are covered below.

### Browser recovery checkpoints

`recovery_snapshot` returns schema `1`, native ADF `bytes`, complete `revision`, `sha256`, title, byte count, and dirty state. It does not prepare/acknowledge a save or invalidate pending delivery tokens. `restore_recovery` requires the same schema, bytes, checksum, and revision; it validates native history, refuses replacing dirty work, and opens the checkpoint as **unsaved** content. Runtime snapshots are limited to 64 MiB. Checksums detect corruption; they are not proof of trustworthy document authorship.

The browser host checkpoints dirty work into IndexedDB, coalescing action notifications over 500 ms and attempting a flush when the page becomes hidden. It uses `get_revision` to skip unchanged revisions without serializing document content, and serializes local storage operations. Each page instance receives its own recovery ID, so separate tabs do not overwrite one another. Reloads list existing checkpoints and offer explicit **Restore recovery** and **Discard recovery** controls; recovery is never applied silently.

The store maintains native payloads and metadata in one transaction. Listing reads metadata only. Default limits are 64 MiB per checkpoint, 128 MiB of payloads overall, and 64 records; exceeding a bound or browser quota refuses the new write while retaining prior records and edits in memory. Records are not evicted automatically to make room. Storage failures are visible separately from save status. The host adapter permits configured storage budgets, while runtime recovery still enforces its 64 MiB maximum.

Successful save acknowledgement removes only this page's checkpoint and the specific record it restored, leaving other tabs' recoveries intact. Cancellation/stale delivery never clears them. Explicit discard removes the selected stored record without changing the open document; a later dirty action may checkpoint it again. Restored history retains block IDs, actor attribution, undo/redo groups, and revision-aware commands. Native file paths and pending delivery tokens are not restored.

Committed IndexedDB checkpoints survive the tested page reload; edits before a successful checkpoint can still be lost during termination. Browser eviction, private-session storage loss, clearing site data, abrupt process/power loss, large-document latency/memory budgets, and native/mobile autosave remain unverified or unfinished. The browser does not claim guaranteed durable storage from an asynchronous hidden-page flush. Host/agent integrations can explicitly await `window.apdf.flushRecovery()` and inspect its `ok`/checkpoint result, or refresh the recovery list with `window.apdf.refreshRecovery()`.

### Semantic preview diffs

`preview.diff` is an additive schema-2 field: an array of net modeled changes. Each entry has `kind: "block"` or `kind: "cell"`, plus `before` and `after`. Null means absent: insertion has a null `before`, deletion has a null `after`. Block entries carry `target`, `section`, `before_index`, and `after_index`; the indexes are positions in the flattened sequence of all prose sections, in section order (identical to the root sequence for a one-section document). Cell entries carry zero-based `sheet`, `row`, and `column` addresses and full typed cells, including formulas, formats, hyperlinks, and cached values.

Entries are ordered by block ID followed by cell address. Repeated edits to one object produce one final diff entry; edits that restore the initial modeled content produce none, although their operation receipts and history remain. Peers whose indexes shift because of another block's insertion or deletion are not separate edits. Undo/redo previews use this same diff path.

Diffs include full modeled content, including hidden runs. They are an explicit editing inspection surface, not a visible-text search result. These are object-level before/after reports, not inline text redlines, original-package comparisons, durable review drafts, or paginated history diffs.

## Staged changes

A **proposal** is a transaction that is validated and previewed, then recorded in the log without being applied. An actor without editing authority can make one, and a reviewer decides whether it takes effect.

### Lifecycle

- **Propose** (`propose`, `transaction --propose`, MCP `propose_transaction`, reader `propose_transaction`). The batch is checked by the commit executor against the current revision, using the proposer's identity with editing authority internally, so the batch that would apply is the one that is checked. The proposer does not need `can_edit`. Recorded as `Change::Proposal` (tag 13): the base revision (schema 3), the proposer's name and kind, the commands as given, a rationale of at most 4096 bytes, and a digest of the modeled changes. Refused: idempotency keys (proposals are not retried), a stale base, and an actor other than the one the authority names.
- **List and inspect** (`proposals list`, `proposals show`, MCP `list_proposals`, reader `list_proposals`, `preview_proposal`). Each proposal has a state: `pending`; `stale`, when its base is no longer the current revision; `accepted`, with the transaction it created; `rejected`, with its reason; or `withdrawn`. `show` and `preview_proposal` preview the stored commands against the **current** revision and change nothing.
- **Accept** (`proposals accept`, reader `accept_proposal`). The reviewer needs `can_edit` and must not be the proposer. The acceptance re-checks the proposal: its commands must still produce the modeled changes recorded at proposal time, or it is refused. The commands are then applied as one ordinary transaction authored by the reviewer, and `Change::ProposalResolution` (tag 14) records the outcome with the transaction id. The proposer stays recorded on the proposal, so both actors are attributable. Undo and redo treat the acceptance like any other transaction.
- **Stale.** Accept is refused with the reason, and nothing is rebased. The proposer may preview the commands against the current revision (`preview_proposal`), then propose again; the stale proposal is withdrawn.
- **Reject** (`proposals reject`, reader `reject_proposal`). The reviewer needs `can_edit` and is not the proposer. A non-blank reason of at most 4096 bytes is required. The proposal stays in the log with its reason.
- **Withdraw** (`proposals withdraw`, MCP `resolve_proposal`, reader `withdraw_proposal`). Only the proposer may withdraw.

A resolved proposal cannot be resolved again. Accepting a stale proposal is refused rather than rebased, and an accepted proposal does not change when the document later moves on.

### Concurrent replicas

Each replica records its own proposals and resolutions. Merging is a set union, so every proposal is present after a merge. If two replicas resolve the same proposal, both resolutions are kept. Listing reports the proposal once, with `conflict: true`. An accepted outcome takes precedence over a rejection or withdrawal, and among several acceptances the one with the lowest operation id is reported. Two acceptances both apply their content, because the operations are immutable; undo one to revert it. The operation ids of queue records use the same actor-and-counter scheme as content, so replicas must have distinct actor ids. Until 2026-12-11 they did not: every surface used actors 1 and 2. The CLI, MCP and reader apps now edit as a per-device replica (see "Replica actors" above).

### Revision and queue tokens

Review-queue operations are excluded from the revision token. The head is the last content operation, and both the schema-3 digest and the schema-2 digest (used only for old tokens) leave them out. So proposing, rejecting and withdrawing change no `revision`, and a token held before a proposal is still valid after it. Accepting a proposal does change the revision, because it is an ordinary transaction.

The queue has its own digest, `queue_revision`, which covers the queue operations and their timestamps. It is reported by `state`, `list_proposals` and `get_revision` (reader), so a client that keys its checkpoints on the revision alone can detect a queue change. These keys appear only once the log holds a queue operation, so a document without proposals reports exactly what it did before.

A queue operation advances the operation counter, so a new block's node id in a later preview can differ from the one a proposal's preview showed. The acceptance digest therefore covers the changes (content, position, cell values), not node ids.

### File format

A log that holds queue operations is stamped ADF minor 11 (`MINOR_WITH_PROPOSALS`). Every other file keeps the minor it had. `tests/proposals.rs` checks that a document without proposals saves with minor 8, and the same bytes as the build before the queue existed, for a plain and an edited document. A minor 10 reader refuses a minor 11 file by its unknown operation tag, as earlier minors refuse tags they predate. `irondoc recover` decodes queue operations like any other, and a cut inside one loses only that operation.

### Authority by surface

- **CLI.** `transaction --propose` acts as the agent with `can_edit` false. `proposals accept` and `proposals reject` act as the human reviewer (`USER_ACTOR`, `can_edit` true). `proposals withdraw` acts as the agent, which must be the proposer.
- **Styles.** `style` (CLI) applies a `set_style` as the agent, like `transaction`, and `style --propose` proposes it. MCP `set_style` and the reader `set_style` only propose. See CELL_STYLES_DESIGN.md section 6.6.
- **Structural edits.** `structural_edit` (CLI) applies a `structural_edit` (row or column insert/delete) directly like `transaction`, supports `--preview`, and proposes with `--propose`. MCP `structural_edit` proposes for human review.
- **MCP.** `propose_transaction` and `resolve_proposal` act as the agent with `can_edit` false. `resolve_proposal` withdraws only. Accept and reject are refused with a message that names the reader and the CLI, because this server acts as the agent and an agent that could accept its own proposal would bypass review.
- **Reader.** `propose_transaction`, `preview_proposal`, `list_proposals` and `withdraw_proposal` are agent actions. `accept_proposal` and `reject_proposal` run through `execute_user`, which grants editing authority to the human actor only. The web reader lists proposals in the "Proposed by agents" panel, under the block editor.

### Not yet

Expiry; a desktop queue panel; accepting part of a proposal; rebasing a stale proposal; a queue-specific undo (undo acts on the accepted transaction, as for any edit).

## Durable undo and redo

Each nonempty commit returns `receipt.transaction`, the ID of its durable history group. `receipt.operations` contains the content operation IDs; the group's marker is separate. `history` is available in reader block/workbook queries and CLI/MCP edit-state queries. It lists original edits and compensating undo/redo groups, their authors, operation IDs, and whether an original edit is active.

To undo an original edit, submit the usual schema-2 transaction:

```json
{
  "base_revision": "replace this with the complete current revision object",
  "commands": [
    { "command": "undo", "transaction": { "counter": 12, "actor": 2 } }
  ]
}
```

Use `redo` with the same **original edit transaction ID** to reapply it. IDs in this example are illustrative. Preview is supported for both operations; commits need the original preview base revision as usual. CLI and MCP use their existing transaction commands/tools. Reader convenience actions `undo` and `redo` require `base_revision` and optionally a `transaction` ID; without an ID they select the latest eligible history item. Desktop buttons call the same executor.

Undo appends inverse content operations; it does not erase original history. Deleted blocks are restored with their original IDs and ordering anchors. New cells are removed completely when undone; overwritten values, formulas, formatting, and cached results are restored. Redo restores recorded results rather than rerunning formulas. Recalculate explicitly if dependencies changed in the meantime.

Conflict checks compare the complete modeled state of touched blocks/cells to the group's recorded before/after fingerprints. Hidden runs and formula metadata participate. Divergent subsequent work on those objects causes an atomic refusal; unrelated edits do not block selective undo. Consecutive undo/redo is permitted when preceding compensation restored the required state. Authority and full-history revision checks still apply.

ADF 1.4 adds restoration, cell-clearing, and compressed transaction-history records. New readers open older ADF files, but older readers cannot replay these new operation tags. History metadata is DEFLATE-compressed with a 64 MiB decoded-record limit. Only edits committed through this executor have inverse groups; legacy ungrouped/import operations cannot be automatically undone. Groups survive native save/reopen. Cross-process conflict coordination, nested-object undo, and large-history performance acceptance remain outstanding. History compaction is described under "History compaction".

### Undo units (coalesced typing)

A transaction may carry `"coalesce": {"group": "...", "window_ms": 1500}`. `window_ms` is optional and defaults to 1500 ms, with a maximum of 60000. The field is refused unless every command edits one target: `replace_block`, `set_cell` or `clear_cell` on a single block or cell. Undo, redo, inserts and mixed batches cannot coalesce.

A transaction joins the unit of the previous edit when all of these hold:

- the previous edit is by the same actor, has the same group, and is still in effect;
- it touched the same block or cell, and no transaction by anyone else has touched that target since;
- its timestamp is within `window_ms` of this transaction's timestamp.

Otherwise the transaction starts a unit. The engine reads no clock. It compares only the timestamps the caller supplies. The browser editor's clock is 0, so its window never expires. Coalescing is opt-in: an agent, CLI or MCP caller coalesces only when it passes the field.

Undo or redo names the unit's **latest** transaction. The engine reverts (or reapplies) every member in one new transaction, in reverse (or forward) order. Naming an earlier member is refused, with a message that names the latest one. The conflict check runs once on the unit's target. Undo requires that state to equal the state the unit left; redo requires it to equal the state before the unit's first member. A later edit by anyone else on that target refuses the whole unit.

A grouped entry records `coalesce: {group, unit}` in its history JSON. `unit` is the first content operation of the unit's first transaction, which is unique. Such an entry is stored under op tag 15 (`TAG_GROUPED_TRANSACTION`), and a file holding one is stamped ADF minor 12. A minor 11 reader refuses tag 15, so it cannot undo one member of a unit. Ungrouped entries keep tag 7 and omit the field, so ungrouped files keep their bytes, and `tests/undo_units.rs` pins them to the pre-coalescing digest. A grouped document's revision digest covers the grouping, because the entry is hashed as stored.

The `state` history items carry `unit` only for grouped entries.

### Selective rollback and conflicts

Undoing an older edit has always worked when nothing later touched the same objects. `Command::Undo` takes any active edit, not only the latest. A refusal now names the conflicting later edits: "later edits changed the same block or cell (transaction 7:2); undo/redo would overwrite subsequent work".

`history_conflicts` is read-only. It is `Editor::history_conflicts` in the library, `irondoc history conflicts FILE --transaction COUNTER:ACTOR` on the CLI, the `history_conflicts` MCP tool, and the reader `history_conflicts` action. Its result is:

```json
{ "transaction": {"counter": 5, "actor": 2}, "undoable": false,
  "reason": "later edits changed the same block or cell (transaction 7:2); ...",
  "conflicts": [{ "transaction": {"counter": 7, "actor": 2}, "targets": [{"Block": {"counter": 3, "actor": 1}}] }] }
```

`conflicts` lists the later **edits still in effect** whose touches overlap this edit's. Undone edits and undo or redo compensations are not listed, since they no longer change anything. A structural edit overlaps every cell and every other structural edit, because its fingerprint covers the whole workbook. `undoable` is the result of the same check an undo would run, and `reason` is set only when it is false. An edit that is already undone is reported as not undoable, with its conflicts relative to a redo. An undo or redo entry, or an unknown id, is refused.

Not yet: undo of one member of a unit, coalescing of inserts or multi-target batches, and window expiry in the browser.

## History compaction

A long-lived document can shed its old history with `irondoc compact FILE [--keep-last N] [--output PATH | --in-place [--discard-backup]] [--dry-run]`, the MCP tool `compact` (create-only, confined to the served roots, no in-place), or the library call `compaction::compact(bytes, Policy { keep_last })`. The default `keep_last` is 50. It counts transactions, undo and redo entries included.

Compaction never changes a file it has not checked. It writes a **new** native ADF file, which by default is `<stem>.compacted.adf` beside the input and is created only if absent. `--in-place` first creates `<stem>.pre-compact.adf` (create-only, read back as ADF), then replaces the input under the output lock, refusing if the input changed since it was read. `--discard-backup` removes the backup after the replacement is verified. `--dry-run` reports everything, including the verification, and writes nothing. A file whose history already fits the policy comes back byte-identical, so compacting twice with one policy changes nothing.

### What is kept

- **Transactions**: the newest `keep_last`. A typing unit is never split, so if a kept transaction belongs to a unit, the unit is kept whole. The **cut** is the oldest operation a kept transaction owns. Every operation at or after it is kept.
- **Prose node ids.** Every live block keeps its id, and so does every node a kept operation names, with each anchor those nodes depend on. A surviving insert keeps its original operation id, author, timestamp and anchor, and carries the node's current content. Replay of the content therefore picks the same winner, and the ordering is the same, because a tree of anchors restricted to an ancestor-closed set keeps its relative order. A node's last delete or restore is kept whatever its age, because it decides whether the node is live.
- **Review queue.** Every proposal and every resolution is kept, pending and resolved alike.
- **Earlier compaction records.** They are kept as they are.

Nothing else is kept. In particular, an operation that a dropped transaction made and that no kept transaction names is dropped, and so is a superseded replacement.

### Snapshot

- **Prose**: the snapshot is the current content of every section. The provenance table is copied, with its source strings re-interned. The document identity (`doc_id`) is unchanged.
- **Workbook**: the snapshot is the workbook **as it stood at the cut**, with every operation before the cut folded into it, layout, merges, frozen panes and defined names included. Workbook edits are positional, so a workbook cannot be folded to its current state while kept edits still name the cells they moved. Opening replays the kept operations onto the snapshot, as the original file did from its import base.

The snapshot is written by the same writer as an import, so the retrieval index is rebuilt. An embedding matrix is carried row by row, only for chunks whose text is exactly the text of a chunk the source matrix embedded, because the chunks are rebuilt from the current content and a position-by-position copy would give a vector to other text. Other chunks get a zero row and are found by term search only. The report says how many rows were carried, or that none were.

### Compaction record

A compacted log holds one `Change::Compaction` (tag 16, deflated JSON, ADF minor 13). It records:

- `previous`, the schema-3 token of the state compacted away, and `previous_legacy`, the schema-2 digest of that same state;
- `cut`, `dropped_transactions` and `dropped_operations`;
- `source_sha256`, the SHA-256 of the file bytes compacted;
- `lineage`, the import nodes of each section, in import order (below);
- `retries`, the idempotency records of the dropped keyed transactions (below);
- `folded_deleted`, the nodes that were deleted when the compaction ran and whose operations it dropped. `verify --node` answers `deleted` for them, with the detail that they cannot be restored, instead of `unknown_node`. A record written by an older build lacks the field and reads as empty; an older reader ignores it, so the ADF minor is unchanged.

It is a content operation, so the head of the revision moves to it.

### Revision tokens and lineage

The token changes, because the record is a content operation. A client holding the token of the state compacted away is refused with "the document was compacted: ...", not with the generic stale message. Only that exact token gets the named refusal. Older tokens, and a token from a state that was not the one just compacted, get the generic refusal.

A proposal made at the state a compaction folded stays **pending** while no content has been committed since, however many compactions came after it. Any commit makes it stale, as it would have been without the compaction. Accepting a pending proposal after compaction re-checks its commands against the content, as usual, so the digest recorded at proposal time still has to match.

Provenance rows name blocks by their import position. The import position of a node is the first `count` inserts of its section in id order, which is how `verify --node` found the import before compaction. The compacted log folds those inserts, so the lineage record keeps the list. `verify --node` reads the list when the log holds a compaction record. The compaction derives the list from the source with the same rule, and the recovery check then confirms that `verify --node` answers the same for every live block before and after.

### Undo, redo and retries

Undo or redo of a dropped transaction is refused with "transaction C:A was compacted: its history was folded into the snapshot and dropped, so it can no longer be undone or redone". Kept transactions undo and redo as before, because their operations are kept with their ids.

A dropped keyed transaction keeps its idempotency record in the compaction record. A retry with the same key, actor, base revision and commands is recognized and returns `replayed: true` with the dropped transaction's id, so it is not applied twice. The retention is therefore not an expiry: keys are kept for every compaction, and the record grows only with the number of dropped keyed transactions.

### Recovery check

Before any bytes leave `compact`, `compaction::check` reopens the compacted file and compares it with the source. It checks that the file verifies; every live block of every section, by id and content; the workbook JSON, layout included; search results for eight words drawn from the document; `verify --node` for every live prose block; the editor state other than revision and history; the surviving history, which must be exactly the source history at or after the cut; and an undo then a redo of the newest kept edit in effect, which must restore the content. A mismatch is an error that names the first difference, and nothing is written. The tests inject a mismatched result to prove this.

### What is lost

- Undo and redo of transactions older than the cut.
- Revision tokens older than the state compacted away, which get the generic stale refusal.
- Intermediate states: superseded content, and the order in which the dropped edits happened.
- Node ids of blocks deleted before the cut and not named by a kept transaction. `verify --node` for such an id now answers `unknown_node` where it answered `deleted`. Live blocks are unaffected, and so are blocks deleted after the cut.
- Embeddings, as above.

### Format

A file holding a compaction record is stamped ADF minor 13. A minor 12 reader refuses tag 16, so it refuses the file rather than replay history it cannot see. Files never compacted keep the minor and bytes they had. `irondoc recover` salvages a compacted file like any other. A recovery that cuts inside the compaction record loses the record: the salvaged file keeps its snapshot and kept operations, but loses the named refusal, the lineage and the retries. The recovery report counts the record as one of the operations it lost.

### Not yet

The reader action and the web "Compact history…" control, the browser test, and the desktop shell are not built. Compaction is available through the library, the CLI and the MCP server.

## Worksheet add, remove and rename

Three commands change the set of worksheets: `add_sheet` (`name`, optional `index`,
the end by default), `remove_sheet` (`sheet`) and `rename_sheet` (`sheet`, `name`).
They go through the commit executor like every other command, so they have receipts,
revision tokens, idempotency keys, previews and undo. Surfaces: the library, the CLI
and MCP `transaction` (JSON commands), and the reader's `execute_transaction`.

Rules, as implemented:

- **Names** follow Excel: 1 to 31 UTF-16 units; none of `[ ] : * ? / \` or a control
  character; no apostrophe anywhere (a formula would quote it by doubling, and the
  formula reader does not take that form yet, so the name is refused rather than left
  unevaluable); not `History`; unique without regard to case. A rename to the sheet's
  own name is refused as already named.
- **Positions**: `add_sheet` inserts at `index` (0 to the sheet count); later sheets move
  up one, and defined names scoped to them move with their sheets.
- **Rename** rewrites every formula, on every sheet, and every defined name, whose
  qualifier is the old name (`Data!A1`, `'Data'!A1`, a range `Data!A1:B2`) to the new
  one, quoted when the new name needs it. Unqualified references and string literals are
  not touched. A formula that already names a sheet which does not exist is left as
  written, and it must not start to resolve when a sheet of that name appears. So add
  and rename first rewrite every reference, in a formula or a defined name on any sheet,
  that qualifies a reference with the new name (case-insensitively) to `#REF!`
  (`Workbook::dangling_to_ref`). The incoming sheet of an add is not scanned, because
  its own references to its name were valid when it was last in the workbook. A rename
  that changes only the case of a name rewrites nothing dangling. Undo restores the
  text, as for a removal. Cost: one pass over the formula text of the workbook per add
  or rename, plus a byte scan per formula that stops at the first match; a rewrite
  happens only where a formula names the new sheet. Measured in release on the
  1,000,000-cell workbook of `timing_on_a_million_cells` (values, plus one formula):
  the scan alone takes 10 ms for an add and 22 ms for a rename. Each sheet edit takes
  about 1.3 s end to end, most of it the workbook copy that undo staging makes.
- **Remove** turns every reference qualified with the removed name, including a whole
  range, into `#REF!`. Excel keeps the cell part (`#REF!A1`); both evaluate to `#REF!`,
  and this build writes the shorter form because the formula reader takes it. Defined
  names scoped to the sheet are removed; a name whose target was the sheet refers to
  `#REF!`. The last sheet of a workbook cannot be removed.
- **Undo** of a removal puts the whole sheet back: cells, merges, column widths, row
  heights, hidden rows and columns, frozen pane, and the formulas and names the removal
  rewrote. Each undo restores exactly what the round trip did not return, found by
  applying the edit and its inverse to a copy (`sheet_edit::sheet_inverse`). Undo and
  redo of a rename restore the original formula text, including dangling references.
  Conflicts: a later edit to any sheet or cell blocks an earlier sheet edit's undo, because a sheet edit touches the whole workbook.
- **Position in the redo of an append**: an `add_sheet` with no `index` now records the
  position it took in its redo command. Before, the redo said "no index", the history
  check read it as sheet 0, and the undo of an appended add was refused as "inverse
  history changes content outside the original transaction". Files written before this
  keep their stored form; their appended adds stay refused on undo, and nothing else
  changes. The cross-surface golden (`tests/cross_surface/golden.json`) was regenerated
  for this: the revision fingerprints of the workbook steps from the add onward changed,
  and no other field did.
- **Log**: one `Change::SheetStructure` per command (ADF tag 17, deflated JSON of the
  edit and its restore). A file holding one is stamped ADF minor 14; a minor 13 reader
  refuses tag 17. Every other file keeps its minor and its bytes.
- **Replay**: a log holding sheet edits is replayed in runs between them, each run by
  the ordinary replay on the workbook the earlier runs produced (`read::replay_workbook`).
  A sheet edit that names a sheet which is not there, or a name that is taken, is skipped
  on every replica, as an overlapping merge is. A log without sheet edits takes the
  old path unchanged.
- **Size**: the undo of a removal carries the sheet, so removing a sheet whose undo record
  would exceed the 64 MiB history limit is refused by that limit.

Not yet:

- **Concurrent replicas address sheets by position.** Cell edits, structural edits and
  merges name a sheet by its index as authored, and a sheet edit moves those indices.
  Two replicas that add or remove a sheet while the other writes to a sheet can apply
  the write to a different sheet than its author meant. Fixing it needs stable sheet
  identities, which would change the wire form of every sheet reference; it is an owner
  decision, not made here.
- Editing sheet-scoped defined names (no command yet; they are read and written, see
  "Sheet-scoped defined names").
- The CLI and MCP have no dedicated flags for these; they take the JSON commands.
- Excel's `#REF!A1` form. A name or reference written as `#REF!A1` is still refused on
  import.

## Cell styles persistence (ADF minor 15)

- **Log**: one `Change::StyleBase { digest }` (ADF tag 18, the 32-byte SHA-256 of the
  styles chunks, raw) at the reserved id `STYLE_BASE_ID` (counter 0, actor `u64::MAX`).
  It changes no cell and no revision content, and replays as nothing. The writer sets it
  when it writes a workbook with a style, and removes it otherwise.
- **Chunks**: `Styles` (kind 14). The table is id 0; sheet `n` is id `n + 1`, present only
  for a sheet with a style. Layout and digest are in `CELL_STYLES_DESIGN.md`, section 6.2.
- **Stamping**: a log holding the marker is stamped ADF minor 15 (`MINOR_WITH_STYLES`).
  Every other file keeps the minor and the bytes it had.
- **Refusal**: a minor 14 reader refuses tag 18 by name at replay ("unknown operation
  tag"), so it refuses a styled file rather than open it unformatted. Its release note is
  needed for that reason.
- **Checks**: `adf::verify` and the recovery check verify the digest against the chunks,
  and refuse a mismatch by name. Compaction keeps the marker, rewrites it from the folded
  styles, and compares style digests in its recovery check.
- **Looks in edits (S4, part 1).** A cell edit now carries its look by value, not as a table
  index. `SetCell` (tag 4) appends the look inside the cell's frame when the cell has one. A
  restore list (tags 8 to 12) appends each restored cell's look the same way, and
  `StructuralEdit`'s layout may carry the style runs of its axis under **tag 20**
  (`TAG_STRUCTURE_LAYOUT_STYLES`, minor 15): the tag 9 fields, then frozen, merges (each an
  option), then `(first, last, look)` runs. A file with no look writes exactly the bytes it
  wrote before. A look-bearing log is stamped minor 15 even without the marker, and a minor
  14 reader refuses tag 20 by name.
- **Value edits keep the look.** `SetCell` replaces a cell's content and keeps the look the
  cell had (a new cell has the default look). `ClearCell` removes the content; a cell with a
  look stays as a style-only cell.
- **Style changes (S4, part 2, tag 19).** `Command::SetStyle { sheet, scope, look, restore }`
  gives a scope the look `look` by value (`None` is the default look). The scope is
  `Cells { range }` (at most 250,000 cells, else refused by name), `Rows { first, last }` or
  `Columns { first, last }` (runs, no area limit). The log form is `Change::SetStyle`, tag 19,
  minor 15: the sheet, the scope (a kind byte and its coordinates), the look (a presence byte
  and the look), and the restore list (a presence byte, then a count and `(first, last, look)`
  entries). The look is absolute and never relative: a "toggle bold" is resolved by the caller.
  - **Undo is exact and by value.** The undo of a change is `SetStyle` with `look` `None` and
    `restore` set to the looks the scope had before it (the existing cells with a look, or the
    clipped runs). Replay applies `look` to every position of the scope, then sets each restore
    entry; a position not listed has no look, so a cell the change created is removed again.
    Redo of an undo is the same rule applied to the state before it.
  - **Refusal.** A default look (`look` `None`, ordinary request only) that would reach an empty
    cell a styled row or column covers is refused by name, since it would need an explicit
    cell this build does not store. An undo is replayed exactly and is not checked.
  - **Conflicts and touches.** A style change touches its whole sheet (`Touch::Sheet`), so a later
    cell edit anywhere on that sheet is a conflict for its undo, and `history_conflicts` names it.
    This is conservative by design.
  - **Stamping and refusal.** Every `SetStyle` makes the log minor 15. A minor 14 reader refuses
    tag 19 at replay with "unknown operation tag", as it refuses 18 and 20.
  - **Proposals.** `SetStyle` goes through the review queue like any command. Its preview lists
    the change as a `style` diff entry (scope, look and restore, by value), and the proposal
    digest covers that entry, so two proposals that differ only in look have different digests.
    A tampered digest is refused at accept.
  - **Revision.** The style base marker is left out of the schema-3 token, as the review queue
    is. The writer sets it at save time, so counting it made a saved and reopened styled
    workbook's token differ from the live one. The schema-2 legacy digest still counts it.
  - **Undo guard.** The sheet fingerprint digests looks by value (cell looks and row and column
    runs, with runs normalized). Undo and redo refuse, and name the transaction, when a later
    overlapping edit stands, even if the touched state still matches. A redo of an older edit is
    blocked only by a later edit in edit order, not by a later redo.
  - **Replicas and random sequences.** Concurrent `SetStyle` on two replicas merges to the same
    bytes in either order, and each cell or line shows the look of the later operation by
    `NodeId`. Seeded random sequences of edits, looks and undo/redo reopen to the same state.
  - **Not yet**: the CLI, MCP and reader surfaces with the read-back `style` field; a per-cell touch
    for `SetStyle` (a sheet-wide touch can stop undo-all short); and a digest version for
    sheet-structure proposals, whose preview diff is still empty. The record is in
    `CELL_STYLES_DESIGN.md`, section 6.5.

## Sheet-scoped defined names

A `DefinedName` with `sheet: Some(index)` is scoped to that worksheet.

- **xlsx**: the `localSheetId` attribute of `definedName`, read and written as before.
- **ods**: a `table:named-expressions` element inside the `table:table` of the scoping
  sheet, after its rows. This is where LibreOffice 26.8 writes a sheet-local name
  (it uses `table:named-range` with `table:cell-range-address`; both forms are read).
  Before this pass the reader refused such a table ("unsupported worksheet structure")
  and the writer refused a scoped name. Workbook names stay in the spreadsheet-level
  element. On import, the workbook names come first, then each sheet's names in sheet
  order, so an ods round trip can change the order of the list but not its contents.
- **Resolution**: a formula on sheet S sees, in order, the name scoped to S, the workbook
  name of that spelling, and then a name scoped to another sheet. The last step is
  the old behaviour, kept so that no workbook which evaluated before stops evaluating.
  The expression is evaluated on the sheet of the formula, as before.
- **Checked**: `tests/scoped_names.rs` (precedence, xlsx and ods round trips, and
  fixtures `tests/fixtures/lo/scoped_names.xlsx` and `.ods` written by LibreOffice
  26.8.1.1). LibreOffice 26.8.1.1 opened our ods and showed `Summary!A1` = 30 (its own
  scoped name) and 1, 2, 3 on `Data`.

**Decision needed**: LibreOffice recalculates our ods on load and gives `#NAME?` for
`Summary!A2` (`Local*10`, where `Local` is scoped to `Data`). Excel and LibreOffice do
not see a sheet-scoped name from another sheet; this build does, through the last step
above. Changing it to match them would change the value of any formula in an existing
workbook that uses a sheet-scoped name from another sheet. None of the repository's
fixtures does, and the real-workbook corpus is not in this checkout, so it could not be
checked. Options: keep the fallback (current); or remove it and accept the change.

## Name whose target was deleted

LibreOffice writes a name whose target no longer exists as the error itself, with no
formula prefix: `table:expression="#ref!"`. The import of that expression now gives
`#REF!`, which is what the name evaluates to in LibreOffice (`tests/lo_deleted_names.rs`,
fixture `tests/fixtures/lo/deleted_names.ods`). The same form with a cell part,
`#ref!a1`, is still refused.

Checked: `tests/sheet_structure.rs` (names and refusals, reference rewriting, `#REF!`,
scoped names, undo and redo of each edit, a saved file's reopen, compaction, replay of
interleaved cell and sheet edits, a replica skipping an edit that no longer applies,
exports to xlsx and ods); `tests/cross_surface` (the same commands through the library,
CLI and MCP). LibreOffice 26.8 opened the xlsx and ods exports of a rename and of a
removal (`IRON_LO_OUT=<dir> cargo test --test sheet_structure writes_sheet_edits_for_libreoffice -- --ignored`,
then `soffice --headless --convert-to 'csv:Text - txt - csv (StarCalc):44,34,76,1,,0,false,true,false,false,false,-1'`):
every sheet appeared under its name, and the removed sheet's formulas showed `#REF!`.

## Workbook merge replay

A typed workbook is rebuilt from the file's base sheets and its operation log by `replay_workbook` in `irondocuments::adf::read`. Opening a saved file, `AdfDoc::workbook`, and merging another replica's log into an open reader session all call that one function. A merged workbook is therefore the workbook a reopen of the merged file gives, and this is tested in both directions and from a third replica that merges the same logs in the opposite order.

Replay visits operations in id order (Lamport counter, then actor id), so the result is a function of the set of operations, not of the order a replica received them in. No operational transform is applied. Position-addressed edits take effect where they were authored, in that order:

- A cell edit is not moved by a structural edit that sorts before it. An insert at row 1 followed by a cell edit authored at row 2 writes row 2, over the content the insert moved there.
- A merge that overlaps a merge already present, and an unmerge of a merge no longer present, are skipped on every replica. Both depend only on the target sheet, which every replica computes identically.
- A layout (row heights, column widths, hidden rows and columns, frozen pane) that no longer fits its sheet is skipped. The structural edit itself is still applied, including its formula rewrites.
- Cells that an insert pushes past the worksheet limit are dropped.

A conflict is never a refusal. A merged log that cannot be replayed at all is refused whole and the session is left unchanged. Such a log is malformed (out of bounds, a structural edit that fails validation, or a sheet that does not exist), because no replica produces one.

Saving an imported workbook writes its base sheets and then the log. The base is the workbook as the source holds it, so the first save and every later save replay to the same workbook.

## CLI and MCP file workflows

The headless `editing::Editor` uses the same import history initialization, request decoder, and command executor as the reader. Original import snapshots and provenance are kept; changes are appended to native ADF history. A changed source quotation therefore reports drift after save/reopen instead of being silently recorded as original evidence.

For the CLI:

```powershell
irondoc state report.md
# Put the returned revision and desired typed commands into request.json.
irondoc transaction report.md --request request.json --preview
irondoc transaction report.md --request request.json --output revised.adf
irondoc state revised.adf
```

`state` returns JSON with `transaction_schema`, `revision`, root `blocks` as `[id, block]` pairs, and a typed `workbook` when available. `transaction` prints a preview or saved receipt as JSON. `--preview` conflicts with `--output`; commits require an explicit destination. Output is always native ADF, regardless of its filename. Export to exchange formats separately with `convert`.

MCP offers `edit_state` with `path`, `preview_transaction` with `path` and `transaction`, and `execute_transaction` with `path`, `transaction`, and `output`. The nested transaction object contains `base_revision` and `commands`. Reads and output paths must be within the served roots. Commits atomically replace the output; previews write nothing. Stale or invalid batches and out-of-root outputs leave files unchanged.

CLI/MCP assign the agent actor in the host, ignoring an actor identity supplied in request JSON. Existing actor attribution is retained. Timestamps are advisory and assigned per call. Revision tokens do not depend on them, so a preview and a commit from separate invocations report the same token.

These operations read a file once and commit to the chosen destination. They do not hold a filesystem lock across independent processes; concurrent writers to the same path require external serialization or separate output paths. Collaboration transport and cross-process conflict coordination remain separate work.


## Native desktop recovery

The desktop shell checkpoints changed dirty revisions after user and agent actions. Files live under `LOCALAPPDATA/IronDocuments/recovery` on Windows, or `XDG_STATE_HOME/IronDocuments/recovery` (fallback `HOME/.local/state/IronDocuments/recovery`). Tests use isolated temporary directories. Each window has a separate generated ID. Records use a bounded JSON header and binary native ADF payload, atomic guarded replacement, and a shared nonblocking store lock. Limits are 64 records, 64 MiB payload, 16 KiB header, and 128 MiB total with conservative header accounting. No automatic eviction occurs; storage failures preserve pending edits and prior records and appear in desktop status.

Native `--capabilities` advertises `list_recoveries`, `restore_latest_recovery`, `restore_checkpoint` with `id`, and `discard_checkpoint` with `id`. The Recover toolbar button restores the latest checkpoint. Restore refuses a dirty session and validates schema, lengths, checksum and complete history revision before replacement. Restored work stays dirty and has no original save target. Confirmed saves remove only the current window checkpoint; source recovery records and other windows remain until explicit discard. Discard does not change open document contents; another desktop action can checkpoint still-dirty content again.

Checkpointing is synchronous and skips unchanged revisions. It does not acknowledge prepared delivery or document persistence. Abrupt termination before checkpoint completion, power loss, directory durability, filesystem aliases/network shares, large-document performance and mobile recovery are not accepted by these tests. Unreadable headers appear in recovery listings with their IDs and errors, allowing explicit discard. Checkpointing refuses untrusted size accounting until those records are discarded; targeted restore still validates its selected record.


## Mobile delivery adapters

Android JNI and iOS C entry points share the tested `mobile` adapter. Direct open holds the session lock and refuses dirty-session replacement. Malformed JSON is refused, action parameters must be objects, and mobile `save` rejects filesystem-path arguments. The mobile `save` action is an alias for `prepare_save`; mobile capabilities describe its token, revision, checksum and frozen bytes. The host must acknowledge only after completing its write. Cancellation or stale acknowledgement leaves edits dirty.

Android writes `filesDir/document.adf` using AtomicFile, explicitly syncs the stream and checks read-back equality before acknowledgement. Write exceptions cancel the pending delivery and appear in status. iOS atomically writes a uniquely named native ADF into app Documents, acknowledges that local copy, then offers a share sheet. A share sheet is not proof of external delivery and does not change the persistence acknowledgement. Both hosts guard the Open control and the Rust open entry point.

Compatibility JNI byte-save prepares only; it never clears dirty state. The iOS two-call compatibility API prepares on a null-output size query, then fills from the same pending bytes; insufficient output capacity leaves the supplied buffer untouched. A newer preparation supersedes the old one, so token-bearing actions are required for concurrent callers and acknowledgement. New Swift/Kotlin wrappers use token-bearing preparation. Legacy callers that do not acknowledge now correctly retain dirty state.

Host tests exercise the iOS C ABI on Windows, not an iOS device ABI. Android Rust library checking and Swift parsing/wrapper type-checking do not establish mobile application/device acceptance. Actual storage-provider failures, device cancellation, UIKit/Android UI integration, abrupt process/power loss, mobile autosave and JSON byte-array bridge peak memory remain unverified.


## Mobile persistent drafts

The native `MobileHost` owns the session and an optional recovery scope. Android configures `filesDir/recovery`; iOS configures `Application Support/IronDocuments/recovery`. Configuration uses dedicated JNI/C entry points rather than an agent action. An absolute root is required and an existing scope cannot be replaced. Hosts reuse the desktop store's native ADF payload, schema-1 bounded header, checksum/revision validation, cooperative lock, atomic replacement and record/byte limits.

Changed dirty revisions are checkpointed synchronously after mobile actions and direct opens. Unchanged revisions skip serialization/writes. Android onStop and iOS applicationDidEnterBackground also request a best-effort flush. Checkpoints do not change the saved baseline or prepared delivery. A committed action receipt stays successful even when recovery fails; its additional `recovery.error` and the `recovery_status` action report persistence failure separately. `checkpoint_recovery` lets a host retry explicitly. Background flush is not a termination guarantee.

`list_recoveries` returns metadata without loading payloads. `restore_checkpoint` and `discard_checkpoint` take `id`; restore refuses dirty replacement and loads checksum-verified history as unsaved work. UI recovery controls list records and offer explicit restore/discard choices. Damaged headers remain identifiable and discardable, while checkpoint writes refuse their untrusted size accounting. Damaged native payloads are refused at restore and remain on disk. No automatic eviction or implicit restore occurs.

Each host session uses a separate generated checkpoint ID. Restore starts a new session-owned record and retains the selected source checkpoint. Successful delivery acknowledgement removes only the current record; other sessions/source records remain available. Discard changes no open content and does not immediately recreate the same record; subsequent dirty actions may checkpoint that work again. Lock or storage refusal retains memory edits, delivery tickets, and earlier committed records.

Host tests cover separate runtime instances with one temporary store, retry after lock refusal, persisted undo/redo, corruption refusal and explicit damaged-header discard. Device-level restart/crash behavior, actual mobile UI/storage integration, background scheduling limits, power loss, directory sync, aliases/network filesystems and latency/memory budgets remain outside this verification.


## Browser human block drafts

`preview_block_edit` accepts insert/replace/delete, required `base_revision`, Markdown for insert/replace, target ID for replacement/deletion, optional insertion anchor, and optional idempotency key. The shared Markdown parser builds typed commands; preview uses the same authority/revision/validation path as commit. Replacement requires exactly one parsed top-level block; insertion accepts at most 256 blocks and 1 MiB of UTF-8 Markdown. Invalid anchors and stale revisions refuse without mutation. A successful result contains `request` and `preview`; commit submits that exact request through `execute_transaction`. Predicted insertion anchors derive from the requested base, so regenerated keyed Markdown previews keep the same canonical request after commit.

The browser `execute_user` binding selects the host's user actor, while existing `execute` selects the agent actor. Both use one dispatcher and executor; request JSON cannot choose attribution. Human controls use the user binding, including revision-checked undo/redo. Attribution describes the host route, not an authentication guarantee about who clicked the UI. Both bindings refuse malformed JSON and non-object parameters.

The block editor captures a revision when opened/refreshed, retains user drafts during concurrent external edits, and disables Apply when fields change or commit is refused. Refresh explicitly captures current content/revision while preserving draft text; preview must be requested again. Whole-block replacement shows before/after content and warns that formatting/embedded content is replaced. Review summaries show supported style labels, colors, nested content and explicit hidden text using text nodes, never executable document HTML. They are not a complete layout/fidelity comparison.

Preview does not dirty the document or acknowledge persistence. Apply commits the frozen generated request with a retry key, then enters ordinary recovery/save handling. Discard changes no document state. The browser lifecycle refuses create/open/restore while a block draft is pending; graceful unload protection covers both committed dirty work and uncommitted form drafts. An uncommitted form draft is not yet persisted by recovery. Save creates native document bytes; original imports are not overwritten by this browser workflow.

This UI covers the shared root prose block sequence, not nested text ranges, spreadsheet grids or slide/shape editing. IDs outside JavaScript's safe integer range, or too close to it for the bounded batch, are refused by human controls to avoid rounded target references. Large histories, draft persistence, accessibility/IME/device acceptance and exhaustive visual review remain separate work.

## Browser workbook drafts and bounded inspection

`get_cell_region` accepts optional sheet, row, column, rows, columns and include_hidden. Coordinates are zero-based and constrained to spreadsheet bounds. The default window is 20 rows × 8 columns, capped at 50 rows, 25 columns and 500 positions. Hidden sheets/rows/columns require explicit inspection; visible row and column index arrays describe the returned grid. Sparse cells, intersecting merges, revision and bounded sheet summaries are returned. Truncation flags allow clients to refuse edits when metadata is incomplete.

The browser retains a revision-bound draft and previews SetCell/ClearCell with optional Recalculate through `preview_transaction`. Value edits clone existing cell metadata; ClearCell removes the entire cell. Formula source excludes the leading equals sign; text beginning with equals remains literal. Apply submits the exact reviewed keyed request through the trusted human actor surface. Stale refusal retains fields; explicit refresh updates the base and original metadata. Merged cells are read-only in this UI. Drafts are memory-only; recovery stores committed snapshots. Bounds on cell queries do not bound full transaction preview or revision-hash cost.

### Rectangular paste and clear

Browser range drafts expand a bounded A1 rectangle into SetCell or ClearCell commands and append optional Recalculate in the same transaction. Before building the request, a bounded region query must match the draft revision exactly; metadata is never silently rebased. Partial/truncated inspection and merged ranges are refused. Hidden ranges require explicit inspection. Applying submits the exact keyed preview request; undo restores the entire batch, including original metadata and recalculated dependent values.

Tab-separated paste is limited to 1 MiB, 50 rows, 25 columns and 500 cells. One terminal newline is treated as a record terminator. Ragged rows are refused; quoted multiline clipboard syntax is unsupported. Literal mode preserves every field as text. Typed mode recognizes finite decimal numbers, booleans and empty fields while leaving formula-like text literal. Only explicit formula mode interprets a leading equals sign. Paste preserves existing number formats and links; clear removes whole cells. Empty input is refused; explicit range clear is available instead. Uncommitted range drafts remain memory-only.

## Exchange export snapshots

The shared `export` action returns snapshot `revision` alongside existing `content` or `bytes`. CSV accepts an optional nonnegative integer `sheet` index, default 0, and refuses nonexistent or hidden worksheets. CSV returns fidelity warnings and uses cached formula values; it does not recalculate implicitly. XLSX and DOCX retain their existing modeled-content writers and limitations.

The unified browser export panel prepares frozen bytes, displays format limitations and byte count, then delivers exactly that snapshot through a download or file picker. Later edits require preparing again to include them. Unapplied drafts are excluded and retained. Cancellation or failed writes retain the prepared snapshot for retry. Export never creates or acknowledges native save-delivery tokens, changes the document revision, clears dirty state or removes native edit history/recovery. Native save confirmation remains a separate flow. Lifecycle replacement clears the prepared browser export. Picker completion reports a written exchange copy; a browser download is reported only as started.

### ODS literal exchange subset

`export {to:"ods"}` returns bytes and the snapshot revision using the shared literal-cell ODS writer. Shared CLI/MCP conversion uses the same writer and requires a binary output path. Supported fields are worksheet names, literal numbers/text/booleans/empty cells, hyperlinks and sheet/row/column visibility. Formulas, column widths, row heights, frozen panes, merges and number formats now round-trip; other number formats (conditions, colours, fractions, scientific notation, elapsed time, text formats), built-in xlsx format ids and error cells are refused (see COMPLETION_ROADMAP.md for current ODS support). ODS export does not acknowledge native saves or mutate history. Supported literal ODS reopening now provides typed workbook editing; unsupported ODS features retain legacy document reading only.

The writer follows [OpenDocument 1.3 package rules](https://docs.oasis-open.org/office/OpenDocument/v1.3/os/part2-packages/OpenDocument-v1.3-os-part2-packages.pdf) for the first uncompressed mimetype member, and uses the [OpenDocument schema](https://docs.oasis-open.org/office/OpenDocument/v1.3/os/part3-schema/OpenDocument-v1.3-os-part3-schema.html) vocabulary for typed values, whitespace, links and visibility. Writer bounds are 128 sheets, 4,096 rows/1,024 columns/250,000 grid positions per sheet, one million total positions, 4 MiB source string content and 64 MiB generated XML. These are implementation limits rather than ODF format limits. XML invalid characters and nonfinite numeric values are refused. Native history and unmodeled source package objects are not preserved; full schema/application acceptance remains pending.

### Typed literal ODS import

Shared workbook loading accepts a strict literal ODS subset and retains cell value types, exact text/whitespace, whole-cell links, sparse positions, repeats and sheet/row/column visibility. Table visibility styles resolve parent chains with child overrides and cycle refusal. Supported document views derive from the same typed workbook and preserve package metadata. The browser, CLI, MCP and native runtime use this shared importer; native ADF save preserves subsequent transaction history.

Unsupported formulas, cell/row/column styling (number formats excepted, see below), error types, matrix (array) formulas, partial/multiple links, validation, structural attributes and spreadsheet-level settings cause typed-import refusal. Existing document reading remains available for such files; no typed fidelity is implied by successful document opening. Empty repeated padding advances coordinates without allocating cells. Populated repeats are bounded before cloning. Limits are 128 sheets, 4,096 table styles, 250,000 materialized cells, 16 MiB expanded workbook strings, 4 MiB cell text, 100,000 hidden-row indices per sheet, 64 MiB content/style XML and one million derived view positions. Coordinates are bounded to standard spreadsheet limits. General ODS formula/style import and producer/device acceptance remain pending.

### ODS number formats

ODS exchange preserves Excel-style format codes made of digit placeholders (`0`, `00`, `#,##0`, with up to six decimal places and up to 16 integer digits), a percent sign (`%`), literal text (quoted, or a bracketed currency symbol such as `[$€-407]`, which is written as quoted text), and date or time fields (`d`, `dd`, `ddd`, `dddd`, `m` to `mmmm`, `yy`, `yyyy`, `h`, `hh`, `s`, `ss`, `AM/PM`, with `m` and `mm` read as minutes beside an hour or a second). The writer emits number, percentage, date or time data styles for these codes, with self-closing table-cell style references. Typed import reads the same forms from LibreOffice's number, percentage, currency, date and time styles, and reads percentage, currency, date and time cell values with the format their kind requires; a date value is stored as its serial number, counted from 1899-12-30, and dates before 1900-03-01 are refused. Typed import resolves styles from styles.xml and content.xml, including styles on otherwise empty cells, and inherits a data style through its parent cell style. A data style that cannot be expressed exactly (conditions, colours, fractions, scientific notation, elapsed time, text formats, non-Gregorian calendars, fractional seconds, or fields this module does not map) is refused with its reason where a cell uses it. A cell style's presentation formatting (font, text colour, fill, borders, alignment, padding, wrapping, protection and shrink-to-fit) is ignored on import, as the xlsx reader ignores it; this is a known loss recorded in COMPLETION_ROADMAP.md, and includes the Calibri default style in LibreOffice's xlsx-to-ODS output. A conditional cell style (`style:map`), or a cell style property the reader does not list, is refused with its name. Catalogs are bounded to 4,096 numeric and cell styles; overflow prevents style resolution. Other format codes, including built-in xlsx format ids, remain explicit export refusals. Cell value editing keeps number_format metadata, while grid presentation remains raw typed values. Broader number-format rendering and independent producer acceptance remain pending.

### ODS merge preservation

ODS exchange now preserves validated rectangular merge ranges. Writer anchors carry row/column spans; other coordinates emit empty covered-table-cell markers. Typed import accepts repeated empty covered markers and checks exact correspondence with declared ranges. Shared validation requires nondegenerate, nonoverlapping in-bounds ranges. The top-left cell may hold nothing (a structural edit can move a merge onto an empty cell); it is written as an empty spanning cell. A covered cell may carry a style, which is not data and is not written; a covered cell holding a value, formula or link causes refusal rather than being silently discarded. Limits are 4,096 ranges and 250,000 merged positions per sheet, subject to existing grid/output budgets.

Repeated merge anchors or rows, covered markers that hold content, matrix (array) spans and malformed or orphan markers are unsupported; each is refused by name. Browser merged coordinates and intersecting range drafts stay read-only. Adjacent edits and native history/save retain merge metadata. `merge_cells` and `unmerge_cells` (ADF 1.8, tags 11 and 12) create and remove merges as undoable commands, and structural edits move them with the cells. Grid/document rendering does not yet present faithful merged geometry for merges made in a session.

### Browser merged-grid presentation

The bounded cell window now presents supported merge intersections as DOM row/column spans. Geometry clips to actual visible indices; hidden gaps are removed without inventing their content. A clipped or hidden anchor is labeled unavailable rather than replaced by a covered cell's value. Merged cells remain read-only. Invalid, overlapping or truncated merge metadata falls back to a labeled plain table and disables single-cell editing for that view.

Covered cells with returned model data are listed in a separate literal-text inspection section. The query's ordinary hidden filtering still applies; the view does not fetch concealed anchors implicitly. Headers and captions describe spreadsheet coordinates and window size. The grid uses default schematic dimensions and raw typed values rather than source formatting/number rendering. Structural merge commands and full source-layout reproduction remain pending.

### Browser keyboard selection

The cell table exposes one roving Tab stop. Arrow keys traverse visible row/column indices, skip merged interiors and retain logical coordinates when a movement enters and leaves a merged region. Home/End target the first/last visible column on the logical row; Ctrl+Home/End target visible window corners. Edges stop locally and do not query new windows or mutate the document. Tab remains native and leaves the cell table. Shift/Alt/Meta-modified keys, Ctrl+arrows and composing events are not intercepted.

Keyboard selection uses the same callback as pointer selection. Pending drafts refuse movement before focus/selection changes and retain their fields; selections otherwise refresh the typed edit form. Range selection, window extension and editor shortcuts are not implemented. Native table/header/button semantics and visible focus are used; this does not constitute completed screen-reader or device acceptance.

## Legacy .xls import losses

An `.xls` (BIFF8) workbook is read as a typed workbook (`formats/legacy/xls_cells.rs`). What the import could not carry across is recorded in `Workbook::import_notes`, one line each: a formula kept as its cached value, a name left out, a chart sheet left out, the 1904 date system.

KNOWN LOSS: ADF does not persist `import_notes`. The workbook directory and the base workbook written into an ADF file have no field for them, and the reader returns an empty list. An `.xls` opened as ADF therefore shows no notes. This is decided and not changed; the notes exist only on the import itself (the CLI `sheet` command prints them).

The 1904 date system is recorded only in the note. Date serials are kept as written, the same as the xlsx reader, so a date from a 1904 workbook reads as its 1904-counted serial.

## Anchored comments (ADF minor 21) and selective proposal acceptance

- **Anchored comments (`Change::Comment`, wire tag `24`, ADF minor `21`):** Comment thread operations (`CreateThread`, `Reply`, `Resolve`, `Reopen`) live in the append-only `OpLog` outside the schema-3 content revision (`is_outside_revision() == true`), tracked by a separate `comments_revision` digest returned by `get_revision` once a comment exists. Files without comments keep their prior minor version (<= 20). Comments survive both history compaction and multi-replica ADF merges (`src/sync.rs`). Deleting a block transitions any thread anchored to that `NodeId` to `orphaned` without losing messages.
- **Selective hunk proposal acceptance:** `accept_proposal` accepts an optional `selected_commands: [usize]` array naming zero-based indices into the pending proposal's command list. Selected commands execute in one atomic reviewer-attributed transaction with `Acceptance.accepted_commands` recorded and full undo support; stale proposals, empty selections, and out-of-bounds indices are refused without mutation.
- **Multi-replica merge (`adf-sync/v1`, `src/sync.rs`):** `frontier`, `diff_delta`, `apply_delta`, and `merge_adf` reconcile diverged replicas of the same `doc_id` and profile deterministically, reporting concurrent same-block and same-cell Lamport conflicts without silently dropping operations. *Correction (2026-12-11):* that held only while operation ids are unique across replicas, which nothing guarantees: every surface edits as actor 1 (person) or 2 (agent), so two copies edited apart reuse ids for different edits, and the union kept one and dropped the other as a "duplicate" with no conflict. `merge_adf` and `apply_delta` now refuse when one id names different operations (`Op::same_as`, `tests/merge_reused_op_ids.rs`). `diff_delta` still cannot see it, since it sends only counters above the peer's frontier; a distinct actor id per replica is the fix.
- **Explicit stale proposal re-preview (`repreview_stale_proposal`):** Read-only check computing whether intervening edits since `base_revision` touched disjoint targets and returning a live Before/After diff against `current_revision`. Accepting a stale proposal still fails by default; passing `rebased_revision` matching `current_revision` explicitly commits a reviewer-attributed transaction with full undo support.
- **Workspace governance (`src/policy.rs`) and live sync relay (`src/relay.rs`):** `WorkspacePolicy` enforces role, command, prose section, and worksheet scopes inside the executor; `RelayServer` serves token-gated `adf-sync/v1` WebSocket/HTTP sync alongside ephemeral in-memory presence frames and remote `CancelToken` cancellation without mutating `.adf` bytes.
- **Pure-Rust display-list PDF 1.7 export (`src/writer_pdf.rs`):** `writer::pdf` and `writer::pdf_from_typeset` emit PDF 1.7 files directly from the shared `typeset::Typeset` display list (searchable Standard-14 WinAnsi text, vector fills/strokes/clips, JPEG `/DCTDecode` and 8-bit PNG `/FlateDecode` + `/SMask` images, clickable `/Subtype /Link` URI annotations, `/Info` metadata, Flate-compressed streams, and exact xref tables) without mutating native ADF state or revision. `writer::preview_export(..., "pdf", ...)` explicitly reports untagged PDF / missing PDF-UA structure (`pdf_untagged_accessibility`) and spreadsheet flattening (`workbook_flattened_to_text`) before writing.
- **Common writer interface (`writer::export_with_options`) & OpenDocument 1.3 ODT/ODP writers (`src/writer_odf_doc.rs`):** `writer::export_with_options` unifies all 13 exchange formats (`pdf`, `docx`, `odt`, `xlsx`, `ods`, `csv`, `pptx`, `odp`, `html`, `markdown`, `text`, `typst`, `latex`) under one interface supporting shared embedded assets, progress callbacks (`ExportProgress`), cooperative `CancelToken` abort (`CANCELLED_REFUSAL`), and structured pre-flight `ExportPreview` loss reports. Pure-Rust `writer::odt` and `writer::odp` write OpenDocument 1.3 packages with uncompressed `mimetype` first, `META-INF/manifest.xml`, `meta.xml`, `styles.xml`, `content.xml`, deduplicated `Pictures/` assets, rich prose/tables/links/lists/footnotes, and slides/frames/speaker notes across Library, CLI, MCP, Reader, Web, and Expo Go Mobile.
- **Multi-replica conflict classification & attribution (`src/sync.rs`):** `sync::merge_adf` and `sync::apply_delta` classify concurrent collisions into `ConflictKind::{DeleteVsEdit, Style, Formula, Asset, ShapeMove}` (in addition to `Block` and `Cell`), covering prose/workbook overlapping `StyleScope` edits, formula collisions, figure/image assets, and frame moves / slide structure edits. Every `MergeConflict` preserves full human/agent attribution (`winner_actor`, `winner_name`, `winner_is_agent`, `overridden_actor`, `overridden_name`, `overridden_is_agent`, `rule`) with commutative ordering and zero ADF wire changes.
- **Stage 5 agent query policies, stale explanations, macro/link capabilities & NS-ONTO-001 reconciliation (`src/agent_ops.rs`, `src/policy.rs`, `src/ontology.rs`, `apps/reader/src/ontology.rs`):** `QueryPolicy::{Visible, Hidden, Forensic}` separates visible reading-order text from concealed runs/off-page PDF fragments/hidden workbook rows & sheets and frames returned strings with `content_trust: "untrusted_document_data"` and `prompt_injection_warning`. `search_with_options`, `chunk_with_options`, `verify_with_options`, and `Editor::state_paginated` add bounded pagination (cap 500) and explicit `stale_explanation` reporting for stale persisted indexes and drifted `expected_revision` tokens. Static `inspect_macros` (`executable: false`, `never_execute`; `WorkspacePolicy` unconditionally refuses `execute_macro`/`run_vba` for all roles) and `inspect_links` (`fetched: false`, `never_auto_fetch`) are declared under NS-ONTO-001 across CLI, MCP, and Reader; `apps/reader/src/ontology.rs` reconciles all Reader actions bi-directionally with the core engine manifest and emits SHACL-conformant RDF N-Quads with §7.2 currency verification.
- **Stage 7 per-operation `ResourceLimits` & versioned capability-confined Automation API (`src/limits.rs`, `src/automation.rs`):** `ResourceLimits` enforces configurable per-operation ceilings (`max_input_bytes`, `max_zip_entries`, `max_zip_entry_bytes`, `max_zip_uncompressed_bytes`, `max_ole_stream_bytes`, `max_pages`, `max_commands_per_tx`, `max_query_results`, `max_export_bytes`, `max_audit_entries`) across `Document::open_with_limits`, `ZipArchive::open_with_limits`, `Ole2::read_with_limits`, `writer::export_with_options`, and `Editor::execute_with_limits`/`propose_with_limits` with cooperative `CancelToken` abort and disk-exhaustion (`StorageFull`/`WriteZero`) safe atomic writes. `AutomationHost` (`AUTOMATION_API_VERSION = "1.0"`, declared as NS-ONTO-001 `automation.run`, CLI `irondoc automate`, MCP `run_automation`) confines plugins to declared NS-ONTO-001 capabilities, `WorkspacePolicy` roles/scopes, clamped host budgets, the shared command executor, unconditional macro non-execution, and a bounded audit ring buffer.
