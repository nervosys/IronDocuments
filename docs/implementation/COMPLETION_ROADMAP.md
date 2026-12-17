<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# IronDocuments — Path to Completion

Updated: 2026-12-10

This is the **execution order** for finishing the product. It does not replace
the two detailed plans; it sequences them and adds the missing first step.

- [IMPLEMENTATION_COMPLETION_PLAN.md](IMPLEMENTATION_COMPLETION_PLAN.md) — the
  scope contract (§0–§9) and per-slice progress log. Referred to below as **ICP §n**.
- [OFFICE_RUNTIME_IMPLEMENTATION.md](OFFICE_RUNTIME_IMPLEMENTATION.md) — runtime
  phases 0–7. Referred to below as **ORI phase n**. Its "ADF is the only writer"
  exclusion is superseded by ICP; its branch names and test counts must be
  rechecked before use.
- [TRANSACTION_PROTOCOL.md](TRANSACTION_PROTOCOL.md) — the schema-2 contract for
  preview/commit.

Standing criteria for every item: low memory, low latency, high throughput,
agentic-first, human-viewable. An item is done only when its **evidence** line
is true; a test count is not evidence.

---

## Stage 0 — Land what exists (do this before anything new)

### Working-tree validation (2026-12-03)

Validated the G10 working tree on Windows, based on `daf8f4d`, with Rust 1.100.0,
Node 22.23.2, and headless Edge. The Rust commands used the lockfile and offline
Cargo cache. The browser suites ran from `apps/reader` against its developer
WASM build in `web/pkg`.

| Check | Result |
| --- | --- |
| `cargo test --workspace` | 1,912 passed, 48 ignored, 0 failed. LibreOffice ran the fixture checks for ODS styles, number formats and locales, and defined names. Third-party corpus tests that require explicit paths remain among the ignored tests. |
| `cargo clippy --workspace --all-targets -- -D warnings` and the same with `--features ocr` | Both passed. |
| `cargo check --target wasm32-unknown-unknown --features wasm --no-default-features` | Passed after restoring the `cli` feature guards on the argument declarations and transaction helper. The subsequent targeted run passed 26 tests for `irondoc`, `idoc`, and the agent, cross-surface, and ontology integration suites. |
| `web/test-*.mjs` with `IRON_BROWSER_CHANNEL=msedge` | All 13 suites passed. Prose, workbook, proposal acceptance, and citation verification matched the cross-surface fixtures. |
| `npm run typecheck`, `npm run lint`, `npm test -- --runInBand` | Type check and lint passed. All 950 tests passed with normal Windows account access. The sandboxed run blocked `tsx` during Windows account lookup. |
| `cargo fmt --all -- --check` | Passed after formatting the 102 flagged files. The baseline formatting is in the separate local commit `ef34ccb`. Default and OCR Clippy and the no-default-features WASM check also passed after formatting. |
| `cargo audit --no-fetch` with the CI advisory exclusions | Passed with 13 non-failing warnings. Commit `46dbdf9` updates `url` to 2.5.9 and its required `form_urlencoded` dependency to 1.2.3. [RustSec advisory](https://rustsec.org/advisories/RUSTSEC-2026-0592.html) |
| `cargo test -p irondoc-reader` after the dependency update | 352 passed, 20 ignored, 0 failed. |
| `git diff --check` | Passed with the checkout's `core.autocrlf=true`. |

- [x] Run the workspace tests, both Clippy configurations, the no-default-features
      WASM check, and the browser suites. Record current results and the Rust test count.
- [x] Resolve the workspace formatting differences before the CI gate.
- [x] Split the remaining feature diff into runtime and reader commits.
      `7b3cd1a` contains the ADF and transaction changes with their CLI, MCP,
      ontology, tests, and desktop review support. `67809e3` contains the reader
      workflows, platform shells, Dewey pin, and GUI and protocol documentation.
- [x] Keep Git's existing LF normalization for Rust source. The standalone
      formatting patch uses the same normalization as the checkout, and
      `git diff --check` passes.
- [x] Check `apps/reader/document.adf`. The tracked fixture has no working-tree diff.
- [x] Check browser build output. `apps/reader/web/pkg/` is ignored, and
      `apps/reader/web/export` is absent from the working tree and index.
- [x] Record the [first-release storage and API policy](../../ROADMAP.md#compatibility).
- [x] File the pre-merge compatibility notice in the SovereignFrontier issue
      tracker. It covers route declarations and the ontology projection refresh.
- [x] Complete upstream release coordination.
      [Ontology PR #1](https://github.com/nervosys/Ontology/pull/1) merged on
      2026-12-07 as `6c797e4`, then
      [PR #27](https://github.com/nervosys/IronDocuments/pull/27) as `c6a6f92`.
      The dependency stays vendored, for the reasons in
      [VENDORED.md](../../irondocuments-rs/vendor/nervosys-ontology/VENDORED.md);
      all 16 vendored source files matched upstream `master`.
      Ontology merged without GitHub checks: an account billing or spending-limit
      restriction stopped its jobs from starting. Local validation of its head
      `830eada` on 2026-12-04 passed 175 Rust tests, Clippy, generated-file
      checks, 17 dashboard tests, the dashboard build, and PostgreSQL 18 policy
      and end-to-end checks.
- [x] Reconcile ICP "First implementation slice" against the lifecycle and
      cross-surface tests. Record the remaining workbook citation limit.
- [x] Push the branch and open [draft PR #27](https://github.com/nervosys/IronDocuments/pull/27).
- [x] Verify CI on the draft PR. All 12 checks passed on `f8fd408`,
      including the [Rust CLI workflow](https://github.com/nervosys/IronDocuments/actions/runs/47277222391).
- [x] Protect `master` with a required pull request and four GitHub Actions
      checks (`test (18.x)`, `test (20.x)`, `test (22.x)`, and `build`).
      Admin bypass is available and the minimum approval count is zero.
      The Rust CLI workflow runs on matching paths.

**Exit gate:** clean working tree, green CI on the branch, an honest support
matrix started (Stage 1), and every Phase 0 decision recorded.

---

## Stage 1 — Contract and inventory (ICP §0)

Cheap, unblocks scope decisions, prevents building the wrong thing.

- [x] Support matrix per format: detect / read / render / search / edit / create /
      write / round-trip / known losses. Separate *implemented* from *externally verified*.
      The [support matrix](SUPPORT_MATRIX.md) records the current implementation
      and available evidence. Release acceptance remains open for unverified paths.
- [x] Record the [first-release subset and deferred features](SUPPORT_MATRIX.md#first-release-scope)
      for prose, cells, slides, and fixed-layout PDF.
- [x] Use `.adf` for both document and spreadsheet profiles. Defer the proposed
      `.adoc` and separate spreadsheet extensions.
- [x] Declare legacy DOC, XLS, PPT, and EPUB as read/convert formats for v1.
- [x] Record the [TypeScript and aPDF migration policy](../../ROADMAP.md#compatibility).
- [~] Measurable budgets (PROPOSED in BUDGETS.md; devices unnamed, owner sign-off needed): peak memory, open latency,
      edit latency, render, search, save, recalc.
- [~] Supported environments (proposed in BUDGETS.md): desktop OS list, browsers, Android API level, iOS
      version; licensing and distribution requirements.

**Exit gate:** a published matrix and budget table that later stages are tested against.

---

## Stage 2 — M1: Reliable editable runtime (ICP §1–3, ORI phases 1–4)

Highest-risk work. Everything after depends on stable identity and one mutation path.

### 2a. Stable identity (ORI phase 1)
- [ ] `src/id.rs` with `NodeId`; consume `materialize_with_ids` in the model.
- [ ] IDs on sections, nested blocks, tables, assets, slides, shapes, sheets, rows, columns.
      *Design (2026-12-11):* [NESTED_IDENTITY.md](NESTED_IDENTITY.md): the
      nested-block gap demonstrated, child nodes with lazy promotion chosen.
      *Partial (2026-12-11, phase 0 of the nested-identity design: replica actors):*
      the CLI and MCP edit as a per-device replica actor (`src/replica.rs`,
      `(replica << 2) | role`, replica 0 = the old ids 1 and 2), so operation ids no
      longer collide between copies edited on different devices; `merge_adf` and
      frontier sync keep both copies' edits (`tests/replica_actors.rs`). The reader
      apps follow: desktop from the same state folder, web from `localStorage`,
      Android from `noBackupFilesDir`, iOS from a folder excluded from backup;
      authority checks go by role on any replica
      (`authority_follows_the_role_on_any_replica`).
      *Partial (2026-12-11, phase 1: list items):* a list's items become nodes
      on the first edit to them (lazy promotion, ADF minor 22, tag 25), so edits
      to different items on two devices merge without conflict, concurrent item
      inserts both survive, and undo is per item; two devices' promotions of
      one list name the same items (`tests/list_item_nodes.rs`).
      *Partial (2026-12-11, phase 2: table rows and cells):* the same for tables
      (ADF minor 23, tags 26 and 27): rows and cells become nodes on the first
      edit to them, so edits to different cells merge, even in one row, and
      concurrent row inserts both survive; `set_table_attributes` sets the
      caption, header rows and column widths (`tests/table_cell_nodes.rs`).
      Promoted blocks are never demoted.
      *Partial (2026-12-11, child citations):* editor state lists promoted
      children's ids; `verify --node`, `evidence` and comment anchors take an
      item, row or cell id (`tests/child_citations.rs`).
      *Partial (2026-12-16, reader child selection):* both readers address
      promoted list items and table cells by stable child node id: `get_blocks`
      exposes top-level `children` and per-block `children` for promoted blocks
      while leaving unpromoted blocks unchanged, `preview_block_edit` and
      `replace_block` edit a promoted item or cell directly (preserving list
      checkboxes and cell spans, refusing table rows), the desktop outline
      expands promoted lists and tables into selectable child rows with
      per-child attribution and survives concurrent inserts/deletes
      (`apps/reader/src/main.rs`), and the web editor lists selectable child
      buttons and targets for preview, replace, delete, and comment anchors
      (`apps/reader/web/test-child-selection.mjs`). Remaining: quotes and frames.
- [ ] Reordering and row/column insertion keep references to existing objects.
- [x] Scope ids to document lineage so copies cannot verify each other's citations.
      *Met (2026-12-09):* `AdfDoc::doc_id_hex()`, `Editor::doc_id()`, and `Session::doc_id()`
      expose the 16-byte ADF lineage ID (32-char lowercase hex). `agent_ops::verify_node_for_doc`,
      `NodeVerifier::verify_for_doc`, `Editor::verify_node`, `Session::verify_node_for_doc`,
      CLI `verify --doc-id <HEX>`, MCP `verify {doc_id}`, and Reader `verify {doc_id}` all refuse
      cross-document citations with `"citation lineage mismatch"` when the lineage ID disagrees.
      Tests: `tests/stage2_runtime.rs` (`doc_lineage_scoping_and_original_import_node_evidence`),
      `apps/reader/src/session.rs` (`reader_first_save_of_non_adf_preserves_original_snapshot_and_provenance`).
      Remaining: callers that omit `doc_id` keep legacy unscoped verification for compatibility.
- [x] Version the ADF encoding; deterministic migration for older files, tested
      against saved fixtures.
      *Met (2026-12-11, extended 2026-12-16):* `tests/adf_compat/` holds 23
      fixtures, each written by the CLI *as built at a commit of its minor's
      era* (never by today's code), for every minor that was ever written: 1, 2
      and 4–23 (including promoted list items at minor 22 and table rows, cells
      and cell-anchored comments at minor 23). Beside each is what that old CLI
      read back (`*.golden.json`). `tests/adf_compat.rs` checks that today's
      code (1) reads every value the old code reported, (2) saves an untouched
      file deterministically, keeping its minor unless the save adds an op log
      (a log-less prose file gains its seeded log at minor 8, the writer's floor,
      never a feature minor), and (3) takes an edit and reopens with it.
      `generate.py` rebuilds the fixtures from git history; regenerated bytes
      differ (the host stamps actor and timestamp), so goldens compare what a
      reader reports, not bytes. Limits, stated: no commit ever wrote minor 3
      (758871d brought 3 and 4 together and stamped every logged file 4); minors
      1 and 2 predate `state`, so their goldens are that era's `markdown` and
      `sheet` output; minor 16's slide list is recorded from that era's library,
      since no command printed it. Two reviewed differences are listed with
      reasons in `known_differences.json` (an old `state` misdecoded "±"); a
      listed difference that stops occurring fails the test.
- [ ] Migrate chunks, provenance and reader selections off positions.
      *Partial (2026-11-02):* provenance can be verified by node id for the first
      prose section (`verify --node`); chunks, search hits, reader selections,
      other sections and sheets are still positional. See IDENTITY_SURVEY.md.
      *Partial (2026-11-04):* every prose section's blocks now have node ids
      (section `n` is seeded under parent `{counter 0, actor n}`; section 0
      under the root, so one-section files are byte-identical). `verify --node`
      and search hits name a node in any section. Still positional: chunks and
      their stored index positions, reader selections, sheets, slides' titles and
      notes. The search `block` field stays as an index for compatibility; `node`
      is the citation identity (see 2026-11-06 below).
      *Partial (2026-11-06):* a section empty at import takes its first block
      (see 2b). Search hits from the reader now carry `node` as the library, CLI
      and MCP already did, and CLI `verify --node` accepts the hit's node object
      as JSON. *Partial (2026-11-06, reader verify):* the reader has a `verify`
      action (`{text, node}`, the node a search hit returns) that answers as
      `verify --node` and MCP do, over the document as it stands including unsaved
      edits. It refuses a non-ADF document with the same text. Equality is held by
      `tests/cross_surface.rs` (`verify_by_node_agrees_across_library_cli_and_mcp`,
      library, CLI and MCP), `apps/reader/tests/cross_surface.rs`
      (`reader_verify_reproduces_the_golden_verdicts`) and
      `apps/reader/web/test-cross-surface.mjs` (browser), all against
      `tests/cross_surface/verify_golden.json` and `verify.adf`. Not done: positional
      verify (section and block) in the reader, and verify of a non-ADF document's
      node, which the reader can name but no surface verifies.
      *Partial (2026-11-04, reader):* the reader's `get_blocks` lists every
      section (`sections`: `section`, `editable`, `reason`, `blocks`); the web
      edit panel lists them in order, with "Beginning of section N" insert
      targets; undo, save and reopen cover later sections
      (`apps/reader/web/test-sections.mjs`). Read-only sections carry the core
      refusal text (`UNLOGGED_SECTION_REFUSAL`) as their reason.

*Decision (2026-12-05):* the sheet side of this item is scoped down. Positional
      sheet edits already rewrite formulas, defined names and sheet-qualified
      references and undo restores them (`src/sheet_edit.rs`), so stable sheet, row
      and column ids would be a wire-format change (ADF minor bump, migration, every
      surface, iOS unverifiable here) without a demonstrated failure to fix. Not
      started. Chunks and provenance rows stay positional on disk: node identity is
      derived from them and the log, and compaction keeps it with a lineage record
      checked by `verify --node` (`tests/compaction.rs`), so no format change is planned.
      [Identity survey status](IDENTITY_SURVEY.md#status-as-of-2026-12-05-read-this-before-the-tables)
      *Partial (2026-12-11, reader selections):* the desktop reader's outline
      selection is a node id, not a row (`apps/reader/src/tabs.rs`). Before, an
      agent's insert above the selected block made the person's next Heading or
      Insert button act on the agent's block (reproduced by
      `the_selection_follows_its_block_when_an_agent_inserts_above_it`, which failed
      before the change); a deleted selection now selects nothing
      (`a_selection_whose_block_an_agent_deletes_selects_nothing`). Automation
      `state` reports `selected` (the row) and `selected_node`. The web editor
      already named its target by node id.
      *Extended (2026-12-16, promoted child selection):* desktop and web readers
      now select, edit, delete, attribute, and anchor comments on promoted list
      items and table cells by child node id (`selected_within` reported in
      desktop automation state; desktop tests
      `a_selected_table_cell_follows_its_cell_when_an_agent_inserts_a_row_above_it`,
      `a_selected_table_cell_whose_row_an_agent_deletes_selects_nothing`,
      `a_selected_list_item_follows_inserts_and_can_be_edited_and_deleted`;
      browser test `apps/reader/web/test-child-selection.mjs`). Still positional
      by decision: chunks, provenance rows, sheet addresses (2026-12-05 above).

### 2b. One mutation path (ORI phase 2, ICP §2)
- [ ] Extend the existing executor past the first section: nested blocks, runs,
      styles, tables, comments, assets, metadata.
      *Partial (2026-11-04):* top-level blocks of every prose section go through
      `insert_block` (optional `section`), `replace_block`, `delete_block` and
      `restore_block`, with undo/redo, preview (diffs carry `section`), retry,
      save and reopen (`tests/multi_section_edit.rs`). ADF minor 9 is written only
      when the log holds later-section blocks; minor 10 only when it holds a
      schema-3 keyed-retry record. Remaining: nested blocks inside
      tables and lists (a table is replaced whole), runs, styles, comments,
      assets, metadata; a pre-section-parent log keeps later sections read-only
      until re-import. The reader's agent actions and web UI reach every section
      (2026-11-04).
      *Met (2026-11-06), empty sections:* a section the imported snapshot holds
      empty takes its first insert by number, on the library, CLI, MCP and reader
      alike. Nothing is written for it at import: the loader that holds the snapshot
      records it in memory (`OpLog::mark_empty_at_import`, not serialised), so the
      file bytes, the revision token and the ADF minor are unchanged; the first
      insert stamps minor 9 as any later-section block does. Non-empty sections the
      log does not address stay refused, with `UNLOGGED_SECTION_REFUSAL`. Tests:
      `tests/empty_section_surfaces.rs` (receipts, revisions and states agree across
      library, CLI and MCP; a section that does not exist is refused alike),
      `tests/multi_section_edit.rs`, the reader unit test
      `a_section_empty_at_import_takes_its_first_block_by_number`, and
      `apps/reader/web/test-sections.mjs`. Side effect: `state` and the preview list
      an empty-at-import section (with no blocks) in `sections`, as the reader
      already did; files with no such section are unchanged.
      *Met (2026-11-06), section index:* `sections_with_ids` indexes the log once per
      call (one pass for the inserts, the latest replaces and the tombstones) instead
      of materializing each section with its own pass. `materialize_with_ids` and
      `order` share the same RGA routine. The equivalence is checked against a
      per-section reference over random multi-section logs, and across an encode and
      parse (`src/adf/oplog.rs`, `section_index_tests`). No timing is recorded.
      *Partial (2026-12-09), nested prose & inline style commands:* targeted undoable commands
      `edit_table_cell`, `insert_table_row`, `delete_table_row`, `edit_list_item`, `insert_list_item`,
      `delete_list_item`, `edit_nested_block` (`Quote`/`Frame`), `edit_inline_run`, and `set_block_style`
      apply as `Change::Replace` with no ADF wire bump, preserving spans, sibling children, frame
      geometry, undo/redo, conflict detection, and proposals (`tests/stage2_runtime.rs`).
      Remaining: comments, binary asset commands, and prose/workbook metadata commands.
- [x] Idempotency keys, cancellation, transaction cause/rationale.
      *Met (2026-12-09):* durable actor-scoped idempotency keys (`TRANSACTION_PROTOCOL.md`);
      cooperative `CancelToken` across `execute_cancellable`, `execute_with_workbook_cancellable`,
      `preview_cancellable`, `Editor::execute_cancellable`, `Editor::preview_cancellable`, and
      `calc::recalculate_cancellable` with atomic zero-mutation abort (`CANCELLED_REFUSAL`);
      optional `rationale` (`"cause"` alias in request JSON, up to 4096 UTF-8 bytes) persisted on
      `history::Entry`, fingerprinted in keyed retries when present, echoed in `ChangeSet` and
      `history::Item`, and accepted across Library, CLI (`transaction --rationale` / `style --rationale`),
      MCP, and Reader (`tests/stage2_runtime.rs`).
- [x] Changed ids, invalidated layout/index regions and recalc effects in receipts.
      *Met (2026-12-09):* `ChangeSet` reports `changed_nodes`, `changed_cells`, `invalidated`
      (`Invalidation { sections, sheets, slides, pages, layout, index, workbook_structure }`, omitted on
      no-op/replayed retries), and structured `recalc` (`RecalcEffects { evaluated, changed_cells,
      cycles, unparsed, unsupported }` when `Command::Recalculate` ran). Style-only edits (`set_block_style`,
      style-only `edit_inline_run`, `place_frame`) set `layout: true, index: false`; PDF overlay edits
      name only `pages` (`tests/stage2_runtime.rs`).
- [x] Prove CLI, MCP, reader and web produce equivalent semantic results for the
      same actor, base revision and commands (cross-surface test).
      *Done (2026-11-04):* receipts, the complete revision token after every
      step, operation logs, materialized content and refusal text agree across the
      library, CLI, MCP, the reader (native) and the browser build, for the scenario
      in `tests/cross_surface/` (`tests/cross_surface.rs`,
      `apps/reader/tests/cross_surface.rs`, `apps/reader/web/test-cross-surface.mjs`).
      The revision token is clock-free (schema 3), which closed D1
      (`docs/implementation/CROSS_SURFACE.md`). Schema-2 tokens are accepted for the
      history they name, for one release (`TRANSACTION_PROTOCOL.md`).
- [~] Revision-token cost. The log caches the schema-3 digest across repeat reads.
      After appends it reuses up to 16 MiB of encoded revision data. Edits within
      that prefix require re-encoding. Each digest recomputation hashes the full
      schema-3 byte sequence. [100,000-operation benchmark](TRANSACTION_PROTOCOL.md#reusing-the-revision-prefix)

### 2c. Persistence and history (ORI phases 3–4, ICP §3)
- [x] Snapshot/log ownership rule: reopening never drops or double-applies an edit.
      Snapshot = import-time original, log = current truth; pinned by
      `tests/identity.rs`. History compaction must preserve it.
- [x] Interrupted-write safety, with fault-injection tests (`tests/persistence_faults.rs`).
      Every native Rust write (CLI, MCP, reader save, ADF convert, transaction output) stages a
      hidden temporary in the destination directory, syncs it, and renames it over the target
      (create-only writes hard-link instead). Native ADF writes are read back and verified
      before the rename. A failure at each of the file's byte offsets leaves the committed file
      byte-identical with no temporary left behind; a silent short write is caught by read-back.
      The ADF footer (header flag bit 0) checksums the chunk table and op log, so a flipped byte
      in any checked region is refused. Unchecked: the header profile word and inter-payload
      padding, both inert. `irondoc recover` and MCP `recover` salvage a file cut inside its op
      log into a new file, keep every operation that decodes whole, and report the loss
      (`exact` for complete logs, a lower bound once bytes are cut, since the format stores no
      operation total). Snapshot damage and in-place damage are refused, not salvaged.
      Gaps: unix parent-directory fsync only (Windows rename durability rests on the journal);
      power loss, the browser File System Access path, and the iOS `.atomic` write are not
      fault-injected from Rust.
- [x] Autosave, browser and desktop. The engine's answer is decided (`TRANSACTION_PROTOCOL.md`,
      "Autosave"): an atomic, verified full rewrite. Incremental append is not offered, because
      appending in place cannot be made crash-safe without per-segment checksums (a format
      change). Done: browser (`apps/reader/web/autosave.js`, wired in `web/index.html`) and
      desktop (`apps/reader/src/autosave.rs`, driven from `main.rs` on Dewey ticks). Both use a
      2 s idle / 30 s cap debounce, at most one save in flight, and 5/15/60 s backoff after a
      failed save. Browser autosave pauses on lost write permission until the user restores it.
      Autosave never runs over an open draft, and writes only to an ADF target the user chose;
      an import's first save is an explicit Save As. Tested by `web/test-autosave-unit.mjs`
      (fake clock), `web/test-autosave.mjs` (mocked handle with injected failures), and the
      reader's Rust unit tests. Costs are measured in `BENCHMARKS.md`.
      Not done: the mobile shells (Android, iOS) have no autosave timer and no persistent
      target. The desktop shell has no on/off setting yet, so it autosaves whenever its target
      is ready. Browser write verification is by the stream's close, not a read-back.
- [x] Damaged-file recovery in the reader. An ADF that fails to open shows the reason and
      offers **Recover…** (browser) or `r` (desktop), through the `recover_file` action. The
      recovered file is written beside the damaged one, create-only, or downloaded in the
      browser. Tested by the reader unit tests and `web/test-autosave.mjs`.
- [x] Rebuild or incrementally patch retrieval index, provenance, cached geometry after edits.
      *Met (2026-12-09):* `AdfDoc::index_matches_content` now detects `SheetStructure`,
      `SlideStructure`, and `NotebookStructure`, and `AdfDoc::to_semantic()` replays slide edits so
      `AdfDoc::search` stays current across sheet/slide mutations (`tests/stage2_runtime.rs`).
      Reader `Session` maintains a cached per-section `LiveSearchIndex` patched incrementally from
      `ChangeSet::invalidated` (skipping re-index on style/layout-only edits and re-indexing only
      invalidated prose sections), performs selective PDF page-texture invalidation and skips layout
      rebuilds when `!invalidated.layout`, verifies nodes in memory via `NodeVerifier::open_with_live_log`
      without re-serializing the archive, and preserves original import snapshots + provenance on
      first save of non-ADF imports (`apps/reader/src/session.rs`). Limits: non-PDF layout edits still
      re-typeset the document via `Document::replace_semantic`, and persisted ADF index chunks stay
      snapshot-time until `compaction::compact`.
- [x] Original-import evidence kept; edited nodes keep identity but are distinguishable.
      *Met (2026-12-09):* import snapshots and `ProvenanceTable` remain untouched across saves on both
      `Editor::save` and Reader `Session::save`. `agent_ops::node_evidence`, `NodeVerifier::evidence`,
      `Editor::node_evidence`, and `Session::node_evidence` return `doc_id`, live/deleted status,
      `edited_since_import`, `original_import` (`import_block`, `source_page`, `authored_here`,
      `import_hash`, `import_text` — retained even for deleted imported nodes), `current_text`,
      last-editor `attribution`, and `edit_ops` (`tests/stage2_runtime.rs`, `apps/reader/src/session.rs`).
- [x] Undo coalescing (typing units), selective rollback with conflict detection. A transaction
      with `coalesce: {group}` joins the previous edit by the same actor on the same block or cell
      when it is within 1500 ms of the caller's timestamps and nothing else touched that target in
      between. Undo or redo of the unit's latest transaction reverts or reapplies every member in
      one transaction. Grouped entries are stored under op tag 15 (ADF minor 12); files without
      them keep their bytes (`tests/undo_units.rs`). Selective undo of an older edit works when
      nothing later touched the same objects. A refusal names the conflicting later transactions,
      and `history_conflicts` reports them read-only on the library, CLI (`irondoc history
      conflicts`), MCP and reader. Browser: `apps/reader/web/test-undo-units.mjs`. Gaps: the
      browser clock is 0, so its window never expires; undoing one member of a unit is refused by
      design; only single-target replace, set_cell and clear_cell coalesce.
- [x] Persisted staged agent changes: preview → accept/reject queue (today a
      discarded preview response is the only rejection).
      *Met (2026-11-04).* A proposal is recorded in the ADF log (ADF 1.11, tags 13 and 14).
      An actor without `can_edit` proposes; the batch is previewed against the current
      revision and listed with its state. A human reviewer accepts it as one transaction
      that records the reviewer and names the proposer, or rejects it with a reason; the
      proposer withdraws its own. A stale proposal is refused and never rebased. Proposals
      change no revision; the queue has its own `queue_revision`. Surfaces: `transaction
      --propose` and `proposals list|show|accept|reject|withdraw` (CLI), `propose_transaction`,
      `list_proposals`, `resolve_proposal` (MCP), the reader actions and the web "Proposed by
      agents" panel. Tests: `tests/proposals.rs`, `apps/reader/web/test-proposals.mjs`.
      Limits: two replicas that accept the same proposal both apply it (listed as a
      conflict; undo one); expiry is not implemented; the desktop shell has no queue panel.
- [x] History compaction with documented retention and a recovery check.
      *Met for the library, CLI and MCP (2026-11-05); reader and browser not built.* `irondoc
      compact FILE [--keep-last 50] [--output | --in-place [--discard-backup]] [--dry-run]`
      writes a new ADF file, create-only by default. The snapshot becomes the current prose
      content (workbooks: the state at the cut, because their edits are positional). Every
      live node keeps its id through its original insert operation and anchor. The review queue
      and the idempotency records of dropped keyed transactions are kept. The compacted log
      holds a compaction record (tag 16, ADF minor 13) that refuses the pre-compaction token
      by name and carries the import lineage that provenance positions resolve through.
      Before anything is written, `compaction::check` reopens the result and proves equality
      with the source (live blocks and ids, workbook with layout, search, `verify --node`
      for every live block, editor state, surviving history, undo then redo of the newest
      kept edit). Tests: `tests/compaction.rs` (200 prose transactions with replace, insert,
      delete, undo, redo, a pending proposal and a keyed retry; a workbook with merges, layout
      and frozen panes; fault injection at sampled byte offsets; CLI dry-run and create-only
      behavior; idempotence), and an MCP unit test. Benchmark: `tests/compaction_bench.rs`
      (ignored). Both Windows release runs met the 60 s workbook and 30 s prose
      targets. [Compaction benchmark results](BENCHMARKS.md#reusing-reopened-editor-state-during-compaction)
      The [transaction protocol](TRANSACTION_PROTOCOL.md#history-compaction) describes retention.
      *Done since:* the reader `compact` action, its web control and `web/test-compact.mjs`
      (`aae854a`), and the desktop File menu entry (2026-12-05,
      `desktop_compacts_into_a_sibling_and_says_when_there_is_nothing_to_do`).
      `verify --node` now answers `deleted` for nodes deleted before the cut
      (`a_block_deleted_before_the_cut_still_reports_deleted`).
      Embedding rows are carried for chunks whose text is unchanged
      (`embeddings_follow_the_chunks_whose_text_is_unchanged`).

**Exit gate (M1):** headless create → edit prose and a cell → save → reopen →
search → verify citation → undo, through CLI and MCP, with measured results
recorded. Record the limits.

*Met (2026-11-04), CLI and MCP.* `tests/m1_exit_gate.rs` runs the full flow through
both surfaces with the same assertions: prose from markdown→docx and from three
HTML sections→ADF (the edit lands in a later section), and workbooks of 21 rows
and of 100,000 cells. Timings and the limits found are in
`docs/implementation/M1_EXIT_GATE.md`. The limits that matter for M1: cells have
no citation identity (verify is prose-only), the CLI cannot create a workbook, and
markdown or docx prose opens as one section.

---

## Stage 3 — Spreadsheet depth (ICP §4 sheets, ORI phase 6)

Can run in parallel with Stage 4 once Stage 2a/2b are stable.

- [x] ODS reads and writes formulas (`odf_formula.rs`, `of:=` syntax; root must
      declare `xmlns:of` or LibreOffice reports Err:510). Validated against real
      LibreOffice: `IRON_LO_OUT=<dir> cargo test --test structural_edit -- --ignored`,
      then `soffice --headless --convert-to csv`. Workbook-scoped defined names now round-trip (opens clean in LibreOffice).
      Column widths now round-trip on ODS (fixed 0.1905 cm per char unit; unstated width reads back as 0). Row heights round-trip too (`Sheet::row_heights`, points; ODS stores only heights other than LibreOffice's 0.178 in default; xlsx `ht`), and LibreOffice's plain row, column and cell styles, boolean styles and inherited number formats are read. Frozen panes round-trip through `settings.xml` (fixed splits, written and read as LibreOffice writes them; checked against LibreOffice's own re-saved file), and LibreOffice's default calculation settings and empty form containers are accepted. Number formats round-trip for digit, grouping, percent, literal, currency and date/time codes, and LibreOffice's date, time, percentage and currency cells are read with the format their kind requires (see TRANSACTION_PROTOCOL.md, "ODS number formats"). KNOWN LOSS (ODS import): cell presentation formatting is read and ignored, exactly as the xlsx reader ignores fonts, fills and borders: font, text colour, fill, borders, alignment, padding, wrapping, vertical alignment, rotation, protection, shrink-to-fit, text outline and the optimal-width flag on columns. Nothing is reported, because no loss-report channel exists yet; that channel is still future work. Still refused, because each changes data or is not modelled: conditional cell styles (`style:map`) other than the number-format conditions now read, unrecognised cell style properties (refused by name), number formats the reader cannot express, error cells (LibreOffice `Err:510`), cell comments, LibreOffice iterative calculation (`table:iteration`), calculation settings other than LibreOffice's defaults. Sheet-scoped names are read and written (see the Stage 3 bullet on dangling references below).
- [x] Typed XLS import (BIFF8 `.xls` read as a typed workbook: `formats/legacy/xls_cells.rs`, formula decoding in `biff_formula.rs`). Read: typed numbers, text (shared strings), booleans, errors, formulas with their cached values, number formats, merges, column widths, row heights, hidden rows and columns, hyperlinks, sheet names and visibility, defined names and built-in names (as `_xlnm.` names), and the 1904 date system. A 1904 workbook keeps its date serials as written, as the xlsx reader does, and an import note states the date system. Formulas: the common tokens and the functions in `FUNCTIONS`; a shared formula resolves against its own cell. Validated against LibreOffice 26.8 (`tests/xls_import.rs`, fixtures under `tests/fixtures/lo/xls/`): formulas, number formats, merges, hidden rows and columns, links and defined names agree; widths agree to 0.02, because LibreOffice rounds to two decimals; recalculated values agree with LibreOffice's cached values. Refused, with the reason: encrypted files, BIFF versions other than BIFF8, and array (matrix) formulas. A formula that cannot be decoded keeps its cached value and gets an import note. A defined name that cannot be decoded is noted and skipped; a formula that uses it keeps its cached value. Function placeholders (`_xlfn.NAME`) are not carried as names; the calls they stand for are decoded. KNOWN LOSSES: frozen panes are not read (the LibreOffice files tested write no pane record for them); `Workbook::import_notes` is not persisted in ADF, so an `.xls` imported into ADF loses its notes (decided, not changed); cell presentation formatting (fonts, fills, borders) is ignored, as for xlsx. Column widths keep the widths the file states; LibreOffice omits columns at the default width, which read as the default 8.68 characters.
- [x] Number format sections, conditions and colours (`formats/odf/numbers.rs`, `calc.rs`): up to four sections, conditions (`[>100]`, `[<0]`) and colour names, read from xlsx, xls and ODS; written to ODS in LibreOffice's shape; shown by `TEXT()` as LibreOffice shows them (238-case display table, two documented exclusions). ECMA built-ins 1-4, 9, 10, 37-40 and 49 read as their codes on xls and xlsx. LibreOffice's trailing column runs are kept as ranges, not expanded per column. Checked against LibreOffice 26.8 (`tests/number_sections_ods.rs`). Refused by name: a single conditional section and any shape the reader cannot state. Open: date built-ins (14-22, 27-36, 45-47) are kept as `builtin:N`, which the ODS writer refuses; other built-ins read as General. Open decision: spreadsheet chunks join adjacent number cells that fill their column (`tests/chunk_coverage.rs`), a typesetter change that touches the pixel-matched render. SOLVSAMP.xls exports to ODS and reopens; six of seven sheets match LibreOffice's display, and the seventh differs only in the boolean display of formula results (see `REAL_WORKBOOKS.md`).
- [x] Structural edits: insert/delete rows and columns across library, CLI, MCP, and Reader.
      Engine API in `sheet_edit.rs`, `Command::StructuralEdit` durable in the op log as ADF 1.5,
      undoable, replayed on open, rewriting formula references, merges, defined names, frozen panes,
      widths, heights, hidden flags, and style runs.
      *Met (2026-12-09):* dedicated CLI `irondoc structural_edit` (`--sheet`, `--axis row|column`,
      `--insert|--delete`, `--at`, `--count`, `--preview`, `--propose`, `--rationale`, `--output`)
      and agent-safe MCP proposal tool `structural_edit`, both declared in `src/ontology.rs` and
      `src/lib.rs` (`tests/stage3_spreadsheets.rs`, `tests/structural_edit.rs`, `tests/ontology.rs`,
      `tests/agent_surface.rs`). Sheet add/remove/rename is split out below and is done.
- [x] Worksheet add, remove and rename as commands (`add_sheet`, `remove_sheet`,
      `rename_sheet`). Durable in the op log as ADF 1.14 (tag 17, `Change::SheetStructure`,
      deflated JSON; a file without a sheet edit keeps its minor). Undoable and redoable
      with exact restore, receipts and revision tokens as for every command. Renaming
      rewrites every formula and defined name that qualifies a reference with the old
      name; removing turns those references into `#REF!` and drops names scoped to the
      sheet. Excel's name rules apply (1 to 31 characters, none of `[]:*?/\`, no
      apostrophe, not `History`, unique without regard to case); the last sheet cannot
      be removed. Saved xlsx and ods carry the names and rewritten formulas, checked by
      opening them in LibreOffice 26.8 (`tests/sheet_structure.rs`,
      `writes_sheet_edits_for_libreoffice`). Also in the cross-surface scenario (library,
      CLI and MCP agree; golden regenerated). Not done: sheet-scoped names are not edited
      by any command; concurrent replicas address sheets by position (see
      TRANSACTION_PROTOCOL.md, "Worksheet add, remove and rename").
- [x] Dangling references and sheet-scoped names. A reference qualified with a sheet name
      that did not exist stays `#REF!` when a sheet of that name is later added or renamed
      to: add and rename rewrite it (`Workbook::dangling_to_ref`), and undo restores the
      text. Sheet-scoped defined names are read and written in xlsx (`localSheetId`) and
      ods (table-level `named-expressions`, as LibreOffice 26.8.1.1 writes them), and a
      formula prefers the name scoped to its own sheet over the workbook name of the same
      spelling. A name LibreOffice writes for a deleted target (`#ref!`) imports as
      `#REF!`. No command edits scoped names yet. Open decision: a scoped name used from
      another sheet still resolves here, while LibreOffice and Excel give `#NAME?`
      (TRANSACTION_PROTOCOL.md, "Sheet-scoped defined names"). Checked by
      `tests/sheet_structure.rs`, `tests/scoped_names.rs` and `tests/lo_deleted_names.rs`.
- [x] Merge creation and editing: `merge_cells` and `unmerge_cells` are undoable
      executor commands (ADF 1.8, tags 11 and 12). A merge keeps its top-left
      cell and refuses covered cells that hold a value, formula or link unless
      `"discard": true`; cells that hold only a style are removed, and the undo
      gives them back. Overlapping, degenerate, out-of-bounds and oversized
      (over 250,000 cells per sheet) ranges are refused. An undo of a delete
      restores the merges the delete touched (`StructureLayout::merges`). ODS and
      xlsx keep merges, styled covered cells import, and an empty top-left cell is
      written as a spanning cell. LibreOffice 26.8 reads the spans as written and
      re-saves them unchanged (`tests/merge_cells.rs`, ignored test
      `writes_merged_workbooks_for_libreoffice`). Still open: repeated merged
      anchors. Matrix (array) formulas stay refused by name.
- [x] General number text follows LibreOffice (`formats::format_number`): 15
      significant digits, trailing zeros dropped, exponent form outside decimal
      exponents -14 to 14 (`1E+21`, `1.5E-15`), and integers below 2^53 written in
      full. Checked against LibreOffice 26.8 with `=x&""` for the values in
      `general_text_matches_libreoffice`. Exact
      paths (ODS and xlsx values, BIFF text, ADF, the index and its provenance hash)
      use `format_number_exact`, the shortest round-trip text, which is unchanged.
      Excel's threshold for large integers is 1E+15 in text and it is not checked
      here; the exponent has at least two digits, as Excel's does.
- [x] Replace the sorted `Vec<Cell>` in `src/sheet.rs` after measuring; chunked
      or columnar store.
      *Met (2026-12-09):* replaced `Sheet::cells: Vec<Cell>` with a row-aligned chunked B-tree leaf
      store (`sheet::CellStore`, 512-cell target chunks splitting on row boundaries, cached per-chunk
      formula count and non-style-only extent headers, O(log chunks) `row_slice` and double-ended
      `range_rows`, sparse `apply_batch`). 10k scattered upserts on 1M cells dropped from `57.01 s`
      to `62.4 ms` (~914× speedup), sequential build from `384.1 ms` to `123.8 ms`, 100k lookups
      from `228.2 ms` to `161.8 ms`, and single-cell transaction worst-case tail latency from
      `89.47 ms` to `0.504 ms`, with zero ADF or JSON wire changes (`tests/stage3_spreadsheets.rs`,
      `tests/sheet_bench.rs`, [benchmarks](BENCHMARKS.md#chunked-cellstore-and-incremental-calcgraph-measured-2026-12-09)).
- [x] Persistent dependency graph and incremental recalculation.
      *Met (2026-12-09):* added `calc::CalcGraph` (cached parsed formula ASTs, reverse direct cell
      edges, 64-row-bucketed range dependency index, defined-name dependency expansion, cached
      workbook-wide cycle/unparsed/unsupported diagnostics, cooperative cancellation atomicity)
      and zero-clone delta recording in `Command::Recalculate`, wired into `command`, `Editor`, and
      Reader `Session`. 100 single-cell edits + incremental recalc on 1M cells (10k formulas) runs
      in `1.5 ms` total (`0.015 ms`/edit vs `175.7 ms` full recalc) while remaining bit-for-bit
      equivalent to full `calc::recalculate` (`tests/stage3_spreadsheets.rs`, `tests/sheet_bench.rs`).
- [x] Define and test cross-sheet refs, cycles, error values, date system,
      unsupported functions (`#NAME?`, sheet still computes).
      *Met (2026-12-09):* added `ERROR.TYPE` (all 7 error codes + `#N/A` for non-errors),
      `LEGACY.NORMSDIST`, `NORMSDIST`, and `NORM.S.DIST` (plus BIFF8 function table IDs 261/294);
      modeled `Workbook::date_1904` across XLSX (`<workbookPr date1904="1"/>`), XLS (`DATEMODE`),
      ODS (`<table:null-date table:date-value="1904-01-01"/>`), ADF (zero-cost trailing workbook
      flag), `calc` (`DATE`, `YEAR`, `MONTH`, `DAY`, `WEEKDAY`, `EDATE`, `EOMONTH`, `TEXT`), and
      `display_text_in`; and pinned systematic matrix tests for self/multi-hop/cross-sheet cycles,
      untaken `IF` cycle branches, error codes, 1900 vs 1904 dates, and unsupported functions
      (`tests/stage3_spreadsheets.rs`).
      Note: preserve-on-unsupported is done. A formula that calls an unimplemented
      function keeps its cached value (dependents read it), is not counted as a
      disagreement, and is reported (`RecalcReport::unsupported`, a Recalculate
      warning, and the `unsupported` field of `recalc` output). A formula with no
      cached value shows `#NAME?` and is reported too. Batch 1 is done: COUNTIF,
      COUNTIFS, SUMIF, SUMIFS, AVERAGEIF, AVERAGEIFS, MAXIFS, MINIFS and COUNTBLANK,
      with LibreOffice's criteria rules, checked on a 151-formula case (`calc.rs`,
      `criteria_case_file_results`). 139 agree. The 12 that differ are all the
      error-cell rule: LibreOffice lets `<>`, wildcards and error text match an
      error cell, and this build does not, by design. Batch 2 is done: MATCH,
      INDEX, VLOOKUP, HLOOKUP, LOOKUP, XLOOKUP, ROWS, COLUMNS, ROW, COLUMN, CHOOSE,
      IFNA and SUMPRODUCT, with Excel's rules, checked on a 190-formula lookup case
      (`criteria_case_file_results`): 160 agree. The 30 that differ are deliberate.
      LibreOffice matches the text "2" to the number 2, and TRUE to 1, where Excel
      does not. It gives a different answer for approximate search on unsorted data
      (no answer is defined there), answers `Err:502`/`Err:504` where Excel gives
      `#VALUE!`, `#REF!` or `#N/A`, gives `#REF!` for INDEX of one value where Excel
      returns the value, and counts TRUE as 1 in SUMPRODUCT. Array results (a whole
      row, several ROW values, a two-dimensional XLOOKUP return) are `#VALUE!`.
      Excel was not available here, so its side of each deliberate choice follows
      its documented rules. Still open: OFFSET and INDIRECT (volatile; they stay
      unimplemented and reported). Benchmark, 100,000 rows and
      1,000 formulas: exact VLOOKUP 0.96 s (a linear scan, no index), approximate
      VLOOKUP 0.015 s.
      Empty arguments (`XLOOKUP(x,a,b,,0)`, `IF(A1,,2)`, `VLOOKUP(x,r,2,)`) parse as
      missing arguments, not syntax errors. A number or count takes zero (`SUM(1,,2)`
      is 3, `AVERAGE(1,,3)` is 4/3), text joining takes the empty string, IF, IFS and
      CHOOSE return zero for an empty branch, and an empty if_not_found or result
      vector is `#N/A`, all as LibreOffice does. A trailing empty range_lookup is
      FALSE, so VLOOKUP is exact. An empty search_mode is `#VALUE!` (LibreOffice
      Err:504). The forms survive the ODS round trip (`of:=IF([.A1];;2)`) and the
      reference rewriter, with tests in `odf_formula.rs` and `sheet_edit.rs`.
      Batch 3 is done: text, math, logical and date functions, with TEXT for the
      number and date formats the format reader expresses. Added: LEFT RIGHT MID LEN
      UPPER LOWER PROPER TRIM CONCAT CONCATENATE TEXTJOIN SUBSTITUTE REPLACE FIND
      SEARCH (wildcards) EXACT REPT VALUE T TEXT; ROUND ROUNDUP ROUNDDOWN INT TRUNC
      MOD ABS SIGN POWER SQRT EXP LN LOG LOG10 CEILING FLOOR PRODUCT MEDIAN MODE STDEV
      VAR LARGE SMALL RANK PI; AND OR NOT XOR IFS SWITCH TRUE FALSE ISBLANK ISNUMBER
      ISTEXT ISERROR ISNA ISLOGICAL; DATE YEAR MONTH DAY WEEKDAY EDATE EOMONTH DAYS.
      Volatile TODAY, NOW and RAND are not added, nor DATEDIF. Checked on a 327-formula
      case (`criteria_case_file_results`, formulas in column Z): 288 agree. Of the 39
      that differ, 1 is the arity rule (CEILING with one argument, which Excel refuses
      to enter; this build evaluates it, LibreOffice says Err:511). The rest follow
      Excel where Excel and LibreOffice disagree, each stated in
      `where_libreoffice_differs_this_build_follows_excel`: FIND and SEARCH of an empty
      text give 1; VALUE(TRUE) is `#VALUE!`; TEXT(TRUE,"0") is "TRUE", and so is a
      logical in CONCAT and TEXTJOIN; TEXT(-0.001,"0.00") keeps its minus sign;
      SQRT, LN, LOG and POWER of a value outside their domain are `#NUM!`; the sign
      rules of CEILING and FLOOR follow Excel's documentation (CEILING(-2.5,-2) is -2);
      FLOOR with a zero step is `#DIV/0!`; MEDIAN, MODE and LARGE pass over logical
      values in a range, and MODE with no repeat is `#N/A`; IFS with an unpaired final
      argument is `#VALUE!`; the 1900 date system counts 1900-01-01 as 1, not 2, so
      serials below 61 match Excel and not LibreOffice; DATE(20,1,1) is 1920 and
      DATE(10000,1,1) is `#NUM!`; DAY(60) is 29 and DAY(0) is 0. Limits: TEXT reads
      only the format subset of `formats::odf::numbers` (digit placeholders, `#,##0`,
      decimals written as zeros, a bare `#`, `%`, scientific notation, the `@` text
      placeholder, literal text, date and time fields; `;` sections are `#VALUE!`);
      text dates are not read by the date functions; argument
      counts are not checked, so ABS(-3,) is evaluated where LibreOffice refuses it;
      an empty IF branch joins as 0 (Excel's documented value for an omitted
      value_if_true), where LibreOffice joins it as empty; SEARCH is quadratic in the
      length of the text.
      Excel was not available here: its side of each choice is its documented
      behaviour, not a run.
- [x] Benchmark 100k, 1M, and 10M populated numeric cells on the Windows
      reference desktop. [Spreadsheet scaling results](BENCHMARKS.md#spreadsheet-scaling-through-ten-million-cells)
      include native ADF lifecycle, sheet-model operations, XLSX export, and
      peak process working set. The v1 spreadsheet size decision remains open.
- [x] Formatted presentation: full number formats, rich cell style, source widths/heights.
      *Met for workbook model, office formats, and Reader grid (2026-12-09):* `StyleTable` /
      `CellStyle` (fonts, fills, borders, alignments, row/column runs) round-trip across XLSX,
      XLS, ODS, and ADF 1.15 (`tests/xlsx_cell_styles.rs`, `tests/xls_cell_styles.rs`,
      `tests/ods_cell_styles.rs`, `tests/cell_style_export.rs`, `tests/set_style_surfaces.rs`).
      `calc::display_text_in` now resolves `builtin:N` date/number codes and honors `date_1904`;
      Reader `desktop_sheet.rs` renders source widths/heights, font size scaling, indent, vertical
      alignment, ECMA-376 indexed colors, solid fills, borders, wrap, and an import-notes fidelity
      badge (`tests/stage3_spreadsheets.rs`). Remaining limits: pinned Dewey egui painter does not
      draw bold/italic glyphs, and typesetter `Sheet::to_section` still flattens to unstyled table
      cells.
- [x] Number formats `@` (text) and scientific (`0.00E+00`, `0.0E+0`, `##0.0E+0`) on
      ODS import, ODS export and `TEXT`, with a bare `#` (`TEXT(0.5,"#")` is "1"). Checked
      against LibreOffice on 51 number-format cases: 48 agree, and the 3 that differ follow Excel
      (`TEXT(TRUE,"@")` is "TRUE", not 1; `TEXT("3.0","@")` keeps the text "3.0"; the
      `Err:502` of an invalid format is `#VALUE!`).
- [x] Number format padding, sections, fractions, `?`/`*`, built-ins 1–22 & 37–49, and trailing
      ODS column runs: `_c` width padding (`tests/number_blanks_ods.rs`), up to 4 `;` sections with
      conditions and colours (`tests/number_sections_ods.rs`), fractions / `?` / `*` repeat-fill
      (`tests/fraction_fill_ods.rs`), built-in format codes 1–22 & 37–49 (`tests/builtin_formats_ods.rs`),
      and trailing repeated ODS columns (`tests/ods_column_runs.rs`) are implemented and verified
      against LibreOffice 26.8. Still refused by name: CJK locale-specific built-ins 27–36 & 50–58,
      single conditional sections, and non-`[h]` bracketed time durations.
- [x] Trigonometric and hyperbolic functions (SIN to CSCH, ATAN2, ACOT, ACOTH, DEGREES,
      RADIANS), the complex-number family (COMPLEX, IM* including IMSQRT and IMPOWER), and
      FORMULA, with Excel's domain errors. Checked against LibreOffice on 125 cases: 102
      agree. The 23 that differ are Excel's choices where LibreOffice differs: `#DIV/0!`
      for COT(0), CSC(0), COTH(0), CSCH(0), ATAN2(0,0) and IMARGUMENT(0); `#NUM!`, not
      LibreOffice's `Err:502`, for the inverse functions out of domain and for complex text
      that does not parse; IMPOWER(1+i,2) is exactly 2i, where LibreOffice's polar form
      gives 1.2E-16+2i; IMREAL(TRUE) is `#VALUE!`; a blank complex argument is `#NUM!`.
- [x] Real-workbook fidelity gate: `tests/real_workbooks.rs` (ignored; set `IRON_REAL_DIR`)
      runs import, recalculation against the producer's cached values, xlsx and ods
      export with a cell-by-cell comparison, and a structural edit saved and reloaded,
      and prints one row per file. 22 workbooks from LibreOffice, Excel and other
      producers: 15 import, 5 recalculation disagreements (all in one LibreOffice
      development build, which reports `1/0` as `#NUM!`), 0 round-trip differences
      where the export succeeds. Triage, fixes and open items are in
      `docs/implementation/REAL_WORKBOOKS.md`.
- [ ] Real-workbook gaps (deferred past v1 spreadsheet core): multi-cell array formula evaluation,
      pivot tables, conditional formats, and drawing frames inside cells. *(Resolved: BIFF `.xls`
      typed import, `ERROR.TYPE`, `LEGACY.NORMSDIST`/`NORMSDIST`/`NORM.S.DIST`, and the
      `Workbook::import_notes` loss-report channel across XLSX, XLS, ODS, CLI, MCP, and Reader.)*

**Exit gate:** benchmark table meets Stage 1 budgets; a real Excel/LibreOffice
workbook round-trips with fidelity losses reported. *Partially met (2026-12-09):* chunked
`CellStore` and incremental `CalcGraph` meet proposed single-cell edit and recalc latency budgets
through 1M cells (`0.046 ms` median single-cell transaction, `0.015 ms`/edit incremental recalc,
`62.4 ms` for 10k scattered upserts), and real workbooks round-trip with structured `import_notes`
losses reported across CLI, MCP, and Reader; multi-cell array evaluation, pivot tables, conditional
formats, and ODS in-cell drawings remain deferred.

---

## Stage 4 — Content types and writers (ICP §4–5)

### 4a. Prose
- [ ] Runs, lists, links, images, tables, page/section settings, footnotes,
      comments, tracked changes (release subset).
- [ ] Edits spanning nested structures without flattening.
- [x] Hidden content preserved, excluded from ordinary queries, inspectable explicitly.
      *Met (2026-12-10):* hidden inline runs (`style.hidden` from HTML `display:none`/`visibility:hidden`, DOCX `w:vanish`, RTF, EPUB), PDF off-page/tiny fragments, and hidden workbook sheets/rows/columns are preserved in the model, excluded from `QueryPolicy::Visible` queries (`search_with_options`, `chunk_with_options`, `extract_with_policy`), and explicitly inspectable under `QueryPolicy::Hidden` or `QueryPolicy::Forensic` with untrusted-content framing (`tests/stage5_agent_surface_complete.rs`, `apps/reader/tests/stage5_reader_surface.rs`).
- [x] Templates and new-document creation.
      *Met (2026-12-10):* `src/templates.rs` provides 7 curated built-in agentic templates across all four document families (`exec_brief`, `tech_spec`, `meeting_notes`, `budget_model`, `kpi_tracker`, `pitch_deck`, `research_notebook`) with typed parameter validation (`text`/`number`/`date`/`enum`), pre-recalculated live spreadsheet formulas, speaker notes, notebook hierarchy validation, and live `doc_id`, schema-3 `revision`, and addressable `TemplateSlot` handles. Exposed across CLI (`irondoc templates`, `irondoc new --template --output --param`, create-only), MCP (`list_templates`, `create_from_template`), NS-ONTO-001 (`engine.templates`, `document.create_from_template`), Reader (`list_templates`, `create_from_template`), and the Web Reader Agentic Template Gallery (`tests/stage4_templates_export.rs`).

### 4b. Presentations (ORI phase 5)
- [ ] `Profile::Presentation`, or a recorded decision to reuse `SectionKind::Slide`.
- [ ] Slide/shape identity, geometry, notes, ordering; create, duplicate, reorder.
- [ ] PPTX import into it; unsupported animation/media/transition reported.

### 4c. Fixed-layout PDF
- [ ] Separate contracts: preserve, annotate, fill forms, convert to semantic.
- [ ] Annotations, form fill and safe page operations through the command path.
- [ ] Unsupported PDF edits refused *before* applying.

### 4d. Writers
- [x] Common writer interface: shared assets, progress, cancellation, structured loss report.
      *Met (2026-12-10):* `writer::export_with_options` (`ExportOptions`, `ExportProgress`,
      `ExportResult` in `src/writer.rs`) unifies all 13 exchange writers (`pdf`, `docx`, `odt`,
      `xlsx`, `ods`, `csv`, `pptx`, `odp`, `html`, `markdown`, `text`, `typst`, `latex`) behind
      one contract carrying shared embedded assets, progress callbacks, cooperative `CancelToken`
      cancellation (`CANCELLED_REFUSAL`), and structured pre-flight `ExportPreview` loss reports
      (`tests/stage4d_odf_common_writer.rs`).
- [x] Finish and validate: DOCX (started), XLSX, ODS, PPTX, ODT, ODP, HTML, Markdown, CSV, text.
      *Met (2026-12-17):* all exchange writers (`docx`, `xlsx`, `ods`, `pptx`, `odt`, `odp`, `pdf`,
      `html`, `markdown`, `csv`, `text`, `typst`, `latex`) are implemented in pure Rust behind the
      common `writer::export_with_options` contract:
      - DOCX (`src/writer_docx.rs`) now exports headings, rich/hidden runs, links, lists, block
        quotes, tables with visible `Caption` + `<w:tblCaption>`, deduplicated embedded
        PNG/JPEG/GIF/BMP/TIFF figures with captions + alt text, and inline images, while explicitly
        refusing dividers, footnotes, task checkboxes, vertical merges, and authored page geometry.
      - PPTX (`src/writer_pptx.rs`) now exports slide titles, rich text, lists, native
        `<p:graphicFrame>` DrawingML tables (`gridSpan`/`rowSpan` + `hMerge`/`vMerge`) with
        captions, embedded pictures with captions + alt text, z-ordered positioned frames, and
        speaker notes (`tests/pptx_export.rs`).
      - ODT/ODP (`src/writer_odf_doc.rs`) emit ODF 1.3 packages with `Illustration`/`Table` caption
        styles, deduplicated `Pictures/`, footnotes, positioned frames, and speaker notes
        (`tests/stage4d_odf_common_writer.rs`).
      - Independently validated via LibreOffice 26.8 headless (`.docx`, `.odt`, `.pptx`, `.odp`,
        `.xlsx`, `.ods`, including Calc formula evaluation of uncached `=B1-B2`) and `python-pptx`
        (`tests/stage4d_independent_validation.rs`; full matrix in
        `docs/implementation/STAGE4D_FIDELITY.md`).
- [x] PDF output from the shared display list: embedded fonts, images, links,
      searchable text. Tagged-PDF/accessibility stated as unsupported unless built.
      *Met (2026-12-10):* pure-Rust PDF 1.7 writer (`src/writer_pdf.rs`, zero new dependencies)
      emits pages directly from the shared `typeset::Typeset` display list with searchable
      Standard-14 WinAnsi text (`Helvetica`/`Times`/`Courier` regular/bold/italic/bold-italic),
      vector fills/strokes/clips, embedded JPEG (`/DCTDecode`) and 8-bit PNG (`/FlateDecode` +
      alpha `/SMask`) image XObjects, clickable URI `/Subtype /Link` annotations, `/Info` metadata,
      Flate-compressed streams, and exact xref tables. Wired across `writer::pdf`, `writer::preview_export`
      (which honestly discloses untagged PDF/PDF-UA accessibility loss via `pdf_untagged_accessibility`
      and workbook flattening via `workbook_flattened_to_text`), CLI `irondoc convert --to pdf --output`,
      MCP `convert`, NS-ONTO-001 (`document.convert`), Reader (`Session::export_pdf`, Web & Desktop),
      and Expo Go Mobile (`apps/mobile/app/export/[id].tsx`). Verified by `tests/writer_pdf_roundtrip.rs`
      (rich PDF round-trip back through `Document::open`, all 7 built-in templates -> PDF, CLI/MCP
      parity & stdout guard) and `apps/mobile/scripts/verify-mobile.mjs`. Remaining limits: Standard-14
      WinAnsi fonts only (non-WinAnsi glyphs map to `?`; no embedded TrueType subsets yet) and
      untagged PDF (no `/StructTreeRoot` / PDF-UA), both disclosed explicitly.
- [x] Loss preview before export; never overwrite an original with a lossy result;
      "save back" distinct from "convert".
      *Met (2026-12-10):* `writer::preview_export` (`ExportSeverity::{Info, Warning, Blocking}`, `ExportLoss`, `ExportPreview`) inspects the live document/workbook before exporting across CSV, XLSX, ODS, DOCX, ODT, PPTX, ODP, PDF, Markdown, HTML, Text, Typst, and LaTeX (surfacing workbook `import_notes`, flattened formulas, omitted hidden sheets/rows/columns, untagged PDF/UA disclosure, PDF overlay drop warnings, and blocking DOCX/ODS/PPTX constructs). Wired into Reader `preview_export` / `export` actions, Web Reader Export Dialog, and Expo Go Export screen (`tests/stage4_templates_export.rs`, `tests/writer_pdf_roundtrip.rs`, `tests/stage4d_odf_common_writer.rs`).
- [x] Per-format round-trip read → edit → write → reopen, **plus** validation in
      an independent producer (Office COM, LibreOffice, openpyxl, PDF.js).
      *Met (2026-12-17):* `tests/stage4d_roundtrip_fidelity.rs` exercises full
      read → `Editor::execute` edit (with `Command::Recalculate` for workbooks) →
      `writer::preview_export` → write → reopen across DOCX, ODT, XLSX, ODS,
      PPTX, ODP, HTML, Markdown, CSV, Text, PDF, and ADF; `tests/stage4d_independent_validation.rs`
      verifies OOXML/ODF/PDF package conformance on every CI run and opens all 6 binary office
      formats (`.docx`, `.odt`, `.pptx`, `.odp`, `.xlsx`, `.ods`) in LibreOffice 26.8 headless
      plus `python-pptx` on desktop hosts.
- [x] Publish per-format fidelity results and CI fixtures.
      *Met (2026-12-17):* published per-format fidelity results matrix in
      `docs/implementation/STAGE4D_FIDELITY.md` backed by CI-runnable round-trip and structural
      conformance suites (`tests/stage4d_roundtrip_fidelity.rs`,
      `tests/stage4d_independent_validation.rs`, `tests/stage4d_odf_common_writer.rs`).

**Exit gate (M2/M3):** each advertised-writable format opens in an independent
reader and keeps its promised semantics; losses are visible before save.

---

## Stage 5 — Agent surface (ICP §6, ORI phase 7)

- [x] Every query and mutation declared under NS-ONTO-001 (inputs, outputs,
      effects, authority, reversibility, refusals).
      *Met (2026-12-10):* `src/ontology.rs` (`irondocuments::ontology::manifest()`) and
      `apps/reader/src/ontology.rs` (`ns_onto_manifest()`) declare every CLI, MCP, and Reader
      query and mutation under NS-ONTO-001 with explicit effects, authority, reversibility,
      agent safety, and refusals (`tests/ontology.rs`, `apps/reader/src/ontology.rs`).
- [x] Reconcile `apps/reader/src/ontology.rs` with the engine manifest or mark it unmapped.
      *Met (2026-12-10):* `apps/reader/src/ontology.rs` exports `ns_onto_manifest()`,
      `served_routes()`, and `ENGINE_CAPABILITY_MAP`, reconciling every Reader action and native
      recovery handler bi-directionally against `irondocuments::ontology::manifest()` and
      certifying 10/10 NS-ONTO-001 clauses (`reader_and_engine_ontologies_reconcile_cleanly`,
      `reader_ns_onto_manifest_conforms_and_catches_drift_bidirectionally`).
- [x] Reachability tests in both directions for CLI, MCP and runtime entry points.
      *Met (2026-12-10):* `tests/ontology.rs`, `tests/agent_surface.rs`, and
      `apps/reader/src/ontology.rs` verify bi-directional reachability across CLI `--help`,
      MCP `tool_defs()`, WASM runtime exports (`src/wasm.rs` vs `ontology::WASM_EXPORTS`), and
      Reader `actions::ACTIONS` + `CHROME_COMMANDS`, with §2.1 paired negative drift tests.
- [x] Lifecycle ops: create, open, inspect, edit, preview, commit, export, close, recover.
      *Met (2026-12-10):* full lifecycle declared and verified across engine & Reader
      (`create`/`create_from_template`, `open`/`open_bytes`, `state`/`structure`/`sheet`/`macros`/`links`/`scan`,
      `preview_transaction`/`execute_transaction`/`propose_transaction`, `preview_export`/`export`/`convert`,
      `close`, `recover`/`recover_file`).
- [x] Stable-id queries, bounded pagination, ranges, revision-aware results, structured diffs.
      *Met (2026-12-10):* stable `NodeId` queries, bounded pagination (`offset`/`limit` capped at
      500 via `Editor::state_paginated`, `search_with_options`, `chunk_with_options`, and
      Reader `get_cell_region` 500-cell windows), schema-3 revision-aware outputs, and object-level
      `preview.diff` across Library, CLI, MCP, and Reader (`tests/stage5_agent_surface_complete.rs`).
- [x] Stale search/chunk/citation results explained rather than silently wrong.
      *Met (2026-12-10):* `search_with_options`, `chunk_with_options`, `verify_with_options`, and
      Reader `Session::search_with_options`/`verify_with_options` detect stale persisted ADF
      indexes (`index_status: "rebuilt_from_live_log"`) and mismatched `expected_revision` tokens,
      returning `stale`/`revision_stale` plus explicit `stale_explanation` naming transaction
      drift, last-editor attribution, and block movement (`tests/stage5_agent_surface_complete.rs`,
      `apps/reader/tests/stage5_reader_surface.rs`).
- [x] Visible / hidden / forensic query policies; injected document text treated as content.
      *Met (2026-12-10):* `QueryPolicy::{Visible, Hidden, Forensic}` across search, chunking,
      text/Markdown extraction, CLI (`--policy`), MCP (`policy`), Reader (`search.policy`), and
      `WorkspacePolicy` (`allow_hidden_queries`), tagging returned strings with
      `content_trust: "untrusted_document_data"`, `tainted`, and `prompt_injection_warning`
      (`tests/stage5_agent_surface_complete.rs`, `apps/reader/tests/stage5_reader_surface.rs`).
- [x] Macros and external links as explicit capabilities; imported VBA never executes.
      *Met (2026-12-10):* static `inspect_macros` (CLI `macros`, MCP & Reader `inspect_macros`)
      and `inspect_links` (CLI `links`, MCP & Reader `inspect_links`) inspect OOXML/ODF ZIP,
      OLE2 CFB, workbook formulas, PDF actions/URIs, and OOXML `TargetMode="External"` parts with
      `executable: false` / `execution_policy: "never_execute"` and `fetched: false` /
      `fetch_policy: "never_auto_fetch"`; `WorkspacePolicy` gates `allow_macro_inspection` and
      `allow_external_links` and unconditionally refuses `execute_macro`/`run_vba` for all roles
      (`tests/stage5_agent_surface_complete.rs`).
- [~] After the Ontology branch merges: tag the standard revision on `master`, emit
      the RDF projection, register in the hub, wire the §7.2 currency check.
      *Partial (2026-12-10):* deterministic RDF N-Quads & JSON-LD projection (`ontology::emit_nquads`,
      `emit_jsonld`, `graph_fingerprint`, CLI `irondoc describe --format nquads|ns-onto-jsonld|descriptor`),
      SHACL shape conformance, and offline §7.2 currency verification (`ontology::check_currency`
      with paired negative test) are implemented and tested (`tests/ontology.rs`,
      `tests/stage5_agent_surface_complete.rs`). Remaining: tagging `master` and registering the
      projected graph with the external company Ontology hub outside this repository.
- [x] Demonstration: an agent, using only public tools, edits across formats and
      exports, and verifies the result from receipts.
      *Met (2026-12-10):* `tests/stage5_agent_demo.rs` drives an end-to-end autonomous agent
      solely through public MCP stdio (`tools/list`, `evaluate_policy`, `create_from_template`,
      `edit_state`, `execute_transaction`, `propose_transaction`, `add_comment`, `verify`,
      `convert`, `extract_text`, `sheet`) and CLI (`irondoc proposals accept`) with zero internal
      mutation helpers or UI-only paths — creating and editing prose, spreadsheet (with live
      recalculation receipt), and presentation documents, verifying `doc_id`-scoped citations,
      exporting across DOCX, PDF, XLSX, ODS, and PPTX, and re-reading every exported artifact.

**Exit gate:** that demonstration passes with no UI-only path (`tests/stage5_agent_demo.rs`).

---

## Stage 6 — One application (ICP §7)

Reader already has: desktop, web grid, recovery, save delivery, block review.

- [x] Single workspace: tabs, recents, open/create/save/export, navigation, search, history, command palette.
      *Met (2026-12-10):* Desktop (`tabs.rs`, `palette.rs`, `desktop_panels.rs`, `main.rs`) and Web Reader (`apps/reader/web/workspace.js`, `command-palette.js`, `index.html`) now both provide multi-document tabs (`list_tabs`, `switch_tab`, `close` with shared `DIRTY_CLOSE_REFUSAL` confirmation), persistent Recent Documents (`RecentsStore`, bounded localStorage with 1-click reopen), full open/create/save/export, page navigation & search, Edit History Timeline drawer (actor attribution, selective-undo `history_conflicts` check, Undo/Redo), and unified `Ctrl/Cmd+K` Command Palette (`CommandPalette` + Desktop `palette::filter`). Verified by `tests/stage6_cross_shell_parity.rs`, `apps/reader/web/test-workspace.mjs`, and `apps/reader/test/gui-suite.mjs`.
- [x] Adaptive views for document, grid, slide, PDF sharing one session.
      *Met (2026-12-10):* Desktop adaptive workspace rail + ribbon and Web Reader `#adaptiveViewBar` share one `Session` across visual Page view, Reflowable Readable Text view (`Alt+R`), Outline/Review/Comments, Workbook Cells Grid, Presentation Slides & Speaker Notes (`SlideDeckPanel`), and PDF Overlay Annotations & Static Macro/Link Inspector (`PdfInspectorPanel`) (`apps/reader/web/test-workspace.mjs`, `tests/stage6_cross_shell_parity.rs`).
- [~] Selection, keyboard editing, clipboard, drag/drop, IME, multi-cell selection, page movement.
      *Partial (2026-12-10):* Desktop and Web support keyboard editing, multi-cell/range paste & clear (`range-draft.js`, `grid.js`), drag-and-drop multi-file opening into dedicated workspace tabs (`index.html` `#dropOverlay` + Desktop `DropFiles`), touch swipe & page movement, and full keyboard accessibility. Remaining: CJK IME hardware composition acceptance and rich cross-app clipboard formatting.
- [x] Dirty, autosave, export-loss, unsupported-feature, pending-agent-change indicators.
      *Met (2026-12-10):* Web Reader, Desktop Reader, and Expo Go Mobile all display live dirty indicators (toolbar + tab strip + non-color `(unsaved)` SR text), autosave status/retry/permission-restore banners, structured pre-flight export loss lists (`preview_export` + `ExportLossList.tsx`), unsupported-feature tooltips/refusals, workbook `import_notes` fidelity badges, and pending-proposal badge counters.
- [x] Shared review surface: rationale, semantic diff, comments, accept/reject.
      *Met (2026-12-10):* Desktop (`desktop_panels.rs`), Web Reader (`proposals.js`, `comments.js`, `editor.js`), and Expo Go Mobile (`ProposalDiffCard.tsx`, `ThreadCard.tsx`) share the same engine proposal queue and anchored comment threads with rationale, semantic before/after diff, selective hunk checkboxes, stale re-preview/rebase, anchored `@mention` comments, and Accept/Reject controls.
- [x] Print and print preview.
      *Met (2026-12-10):* Web Reader `PrintPreview` (`apps/reader/web/print-preview.js`, `Ctrl/Cmd+P` + Command Palette) renders selected page ranges from the shared Rust/WASM `render_page` recording at print DPI, supports Portrait/Landscape, scaling (75%–150%), Large-Print Reflowable Text mode for low-vision users, clean `@media print` `#printSheet` pagination, and 1-click Pure-Rust print-ready PDF export (`apps/reader/web/test-workspace.mjs`).
- [x] Desktop, web, Android, iOS call one versioned runtime interface; diff the
      exports/declarations across shells every time (Android JNI drift precedent).
      *Met (2026-12-10):* `apps/reader/src/ontology.rs` exports `RUNTIME_API_VERSION = "1.0"` and `RUNTIME_API_SCHEMA = 1` in `capabilities()`. `apps/reader/tests/stage6_cross_shell_parity.rs` automatically diffs Desktop (`actions::ACTIONS`), Web WASM (`src/web.rs`), Android JNI (`src/android.rs` <-> `Reader.kt`), iOS C ABI (`src/apple.rs` <-> `irondoc.h` <-> `Reader.swift`), and Expo Go (`apps/mobile/src/engine/bridgeHtml.ts`) bidirectionally on every `cargo test` run.
- [x] Replace legacy browser processing with Rust/WASM incrementally; document deprecation.
      *Met (2026-12-10):* All browser document rendering, editing, search, formula evaluation, proposal review, and export run through Rust/WASM `WebReader`; legacy browser paths and `save()` compatibility shims are formally documented in [LEGACY_BROWSER_DEPRECATION.md](LEGACY_BROWSER_DEPRECATION.md).
- [ ] **Build and run iOS on macOS** — until then it is unverified support.
- [x] Android: page images resolve; check large-image decode is off the UI thread.
      *Met (2026-12-10):* `apps/reader/src/android.rs` resolves page textures through `session.textures(budget)` and `apps/reader/android/.../PageView.kt` now offloads `Reader.renderPage(...)` and Base64/ARGB `Bitmap` decoding strictly off the UI thread onto a dedicated single-thread `decodeExecutor` with generation deduplication; the executor is created on demand and shut down on detach, so a reattached view gets a fresh one. Page images resolving was verified on the x86_64 emulator on 2026-08-31. **Verified on the emulator 2026-12-11** with a 17 MB, 48-page photo-heavy PDF (the original 16.7 MB catalogue could not be identified): no ANR, and a page of twelve photographs renders with zero skipped frames. Opening was the last main-thread stall (~1.2–1.7 s, 72–102 skipped frames, from `onActivityResult` reading the file and calling `Reader.open` on the UI thread); it now runs on a background executor, and while it holds the native session lock every UI-thread `Reader` entry point (buttons, swipes, `onResume`, `onStop`, Back) steps aside rather than waiting on it. Re-run on the emulator: zero skipped frames from the app process, with the screen drawn and showing "Opening…" mid-open. The same run found and fixed page turning: `turn()` asked `goto_page` for page 1 to learn the current page, which moved there, so every turn landed on page 1 or 2.
- [~] Screen-reader, IME and device acceptance on each platform.
      *Partial (2026-12-10), vision-impaired & WCAG AAA UI suite:* Desktop Reader adds built-in WCAG AAA (>= 7:1 on every text/surface pair) `High Contrast Light (AAA)` and `High Contrast Dark (AAA)` themes (`apps/reader/src/theme.rs`), live reading-order document text published as AccessKit `Role::Document` on the rendered page canvas, and polite AccessKit live announcements on status, theme, page-turn, and zoom changes (`apps/reader/src/desktop_accessibility.rs`). Web Reader adds semantic landmarks, focusable Skip link, always-live screen-reader page mirror (covering both reflowable and fixed-layout PDF documents), one-key Reflowable Readable Text View (`Alt+R`, semantic headings/lists/tables with 0px overflow at 320px/175% scale), Web Speech API Read Aloud (`Alt+S`), WCAG AAA High Contrast Light/Dark modes + OS `prefers-contrast: more` + Windows `forced-colors: active` + `prefers-reduced-motion: reduce`, 100%–175% text scaling, WCAG 1.4.12 text spacing, non-color status cues, and automated Playwright verification (`apps/reader/web/test-accessibility.mjs`, `apps/reader/web/test-workspace.mjs`). Expo Go Mobile adds matching WCAG AAA High Contrast palettes + AAA badge foregrounds, OS `AccessibilityInfo` listeners, 100%–150% text scaling, WCAG 1.4.12 spacing, reflowable untruncated `PageViewport`, `>= 48dp` targets, and VoiceOver/TalkBack semantics (`apps/mobile/scripts/verify-mobile.mjs`). Remaining: live NVDA/JAWS/VoiceOver/TalkBack manual assistive-tech sessions, CJK IME composition acceptance, and physical iOS/Android device acceptance.

**Exit gate:** a user moves between prose, workbook, deck and PDF in one app and
completes edits. *Met (2026-12-10)* across core `TabStrip` (`apps/reader/tests/stage6_cross_shell_parity.rs`) and live browser Web Reader (`apps/reader/web/test-workspace.mjs`) alongside Desktop GUI (`apps/reader/test/gui-suite.mjs`).

---

## Stage 7 — M4: Collaboration, hardening, release (ICP §8–9)

- [x] Offline divergent-edit convergence tests for every released content type,
      including nested structures and spreadsheet references.
      *Met (2026-12-10):* `tests/stage7_convergence_hardening.rs` (`offline_convergence_across_nested_prose_spreadsheets_slides_and_notebooks`)
      plus `tests/phase0_sync_comments.rs` verify commutative `merge_adf(A, B) == merge_adf(B, A)`
      convergence across nested prose (`EditTableCell`, `EditListItem`, `SetBlockStyle`), spreadsheets
      (`StructuralEdit` row insert with formula reference rewriting + concurrent `SetCell`), presentations
      (`SetSlideTitle` + `SetSlideNotes`), and notebooks (`EditInlineRun` + `SetNoteTask`).
- [x] Conflict rules for delete, style, formula, asset, shape move; attribution kept.
      *Met (2026-12-10):* `src/sync.rs` classifies concurrent multi-replica collisions into
      `ConflictKind::{DeleteVsEdit, Style, Formula, Asset, ShapeMove}` alongside `Block`/`Cell`,
      covering tombstoned-vs-edited blocks (recoverable via `RestoreBlock`), prose style-only edits,
      overlapping workbook `StyleScope` ranges (cells/rows/columns), concurrent formula edits,
      embedded figure/image asset collisions, and concurrent `Block::Frame` moves / `SlideStructure`
      edits. Every `MergeConflict` preserves full deterministic actor/agent attribution
      (`winner_actor`, `winner_name`, `winner_is_agent`, `overridden_actor`, `overridden_name`,
      `overridden_is_agent`, and `rule`) with zero ADF wire changes and commutative conflict ordering
      (`tests/stage7_conflict_rules.rs`).
- [x] Versioned sync transport: resume, duplicate delivery, peer compatibility;
      tested separately from merge semantics. Presence kept out of durable history.
      *Met (2026-12-10):* `src/relay.rs` (`RelayServer` + `SyncHub` over `adf-sync/v1` WebSocket/HTTP),
      `tests/stage7_convergence_hardening.rs` (`sync_transport_handles_duplicate_delivery_disconnect_resume_and_doc_id_mismatch`),
      and `tests/phase2_3_sync_relay_policy.rs` prove duplicate delta delivery idempotency,
      disconnect/reconnect frontier catch-up, `doc_id` lineage mismatch refusal (`409 Conflict`),
      token-gated pairing, and TTL-bounded ephemeral `PresenceFrame` isolation from durable `.adf` bytes.
- [x] Versioned plugin/automation API confined to declared capabilities and the executor.
      *Met (2026-12-10):* `src/automation.rs` (`AUTOMATION_API_VERSION = "1.0"`, `PluginManifest`,
      `AutomationAction`, `AutomationRequest`, `AutomationResponse`, `AutomationHost`) validates
      every plugin's `declared_capabilities` against `irondocuments::ontology::manifest()`, clamps
      plugin budgets to host `ResourceLimits`, enforces `WorkspacePolicy` and cooperative
      `CancelToken`, routes every mutation strictly through `Editor::execute_with_limits` /
      `propose_with_limits`, unconditionally refuses `ExecuteMacro` for all roles, and records
      every call in a bounded audit ring buffer. Declared under NS-ONTO-001 (`automation.run`) and
      wired across Library, CLI (`irondoc automate`), and MCP (`run_automation`)
      (`tests/stage7_hardening_automation.rs`, `tests/ontology.rs`).
- [ ] Corpus tests report missing fixtures as skipped coverage; re-check the
      compare_corpus index for rot after any document move.
- [ ] Render agreement vs PDF.js plus glyph correctness, images, clips, masks, annotations.
- [x] Malformed-input budgets, cancellation, disk exhaustion, interrupted saves;
      per-operation configurable limits.
      *Met (2026-12-10):* `src/limits.rs` (`ResourceLimits`, `ResourceLimits::strict()`,
      `clamp_to`) provides per-operation configurable ceilings (`max_input_bytes`, `max_zip_entries`,
      `max_zip_entry_bytes`, `max_zip_uncompressed_bytes`, `max_ole_stream_bytes`, `max_pages`,
      `max_commands_per_tx`, `max_query_results`, `max_export_bytes`, `max_audit_entries`) wired
      into `ZipArchive::open_with_limits`, `Ole2::read_with_limits`, `Document::open_with_limits`,
      `writer::export_with_options`, and `Editor::open_with_limits` / `execute_with_limits` /
      `propose_with_limits` alongside cooperative `CancelToken`. Simulated `StorageFull` (`ENOSPC`)
      and `WriteZero` disk-exhaustion fault injection proves committed ADF archives remain
      byte-identical with zero staging temp leftovers (`tests/stage7_hardening_automation.rs`,
      `tests/persistence_faults.rs`).
- [~] Measure against Stage 1 budgets on named devices; bound caches.
      *Partial (2026-12-10):* runtime caches are explicitly bounded (`OpLog` 16 MiB revision
      prefix cap, Reader `Session::textures` 64 MiB + 64-entry cap with `Session::cache_stats()`,
      `AutomationHost` bounded audit ring buffer) and Windows desktop reference benchmarks are
      recorded in `docs/implementation/BENCHMARKS.md`; remaining open: multi-device measurements on
      named macOS/Linux/iOS/Android target hardware.
- [ ] Reproducible release artifacts per platform (binaries, WASM, npm, APK, iOS).
- [ ] Offline behavior, telemetry opt-out, dependency and license notices (anydoc MIT notice), migration guide, docs.
- [ ] Security: rotate the exposed OTEL token; consider signing the ADF chunk
      table and npm provenance; re-verify audit findings against source.
- [ ] Publish final support matrix, validation results, known limitations, acceptance evidence.

**Exit gate (M4):** all declared first-release scenarios pass on all supported
platforms with reproducible artifacts and stated limits.

---

## Ordering and parallelism

```
Stage 0 ─► Stage 1 ─► Stage 2 (M1) ─┬─► Stage 3 sheets ─┐
                                    ├─► Stage 4 types/writers ─┼─► Stage 6 app ─► Stage 7 (M4)
                                    └─► Stage 5 agent surface ─┘
```

- Stage 1 can overlap the tail of Stage 0.
- Stages 3, 4, 5 run in parallel once 2a and 2b stabilize; 5 must keep pace,
  because the ontology gate fails any capability added undeclared.
- Stage 6 shell work proceeds continuously, but its exit gate needs 3–5.

## Risks to watch

- **Positional addressing creeping in** before Stage 2a lands.
- **Fidelity claims without independent validation**: synthetic fixtures have
  repeatedly missed real-producer bugs.
- **Scope drift on "advertised writable"**: a writer that drops charts, macros
  or pivots must say so before saving.
- **Whole-document work on small queries** (layout rebuild, full-log digest,
  eager typeset at ~1 MB/s): fix before claiming performance.
- **Replayer drift** between desktop, web, Android, iOS.
- **Process**: coordinate the upstream ontology merge with downstream maintainers
  to avoid breaking their builds.

---

## Mobile & Agentic Collaboration Blueprint (2026-12-10)

The cross-platform mobile architecture using **Expo Go** (Tier 1 zero-eject local WASM `EngineBridge` + Tier 2 seamless EAS Rust TurboModule upgrade path) and the **agentic-first collaboration** design (ADF 1.21 anchored comment threads, selective-hunk proposal inbox, ephemeral presence + live `CancelToken` agent controls, `adf-sync/v1` frontier delta sync, and NS-ONTO-001 multi-agent scoped governance) are specified in [EXPO_MOBILE_AND_AGENTIC_COLLAB_PLAN.md](EXPO_MOBILE_AND_AGENTIC_COLLAB_PLAN.md).

**Phase 0 + Phase 1 + Mobile M0/M1 shipped (2026-12-10):**
- [x] Deterministic multi-replica ADF merge (`src/sync.rs`, `adf-sync/v1` frontier/delta wire types, `merge_adf`, conflict surfacing, `doc_id` lineage enforcement, CLI `irondoc merge`, MCP `merge_documents`, NS-ONTO-001).
- [x] Anchored agentic comment threads (ADF 1.21 tag 24, `src/comments.rs`, block/cell-range/PDF/document anchors, `@mention` extraction, citations, taint flags, orphan detection on block delete, compaction & merge survival, CLI `irondoc comments`, MCP `list_comments`/`add_comment`/`reply_comment`/`resolve_comment`, Reader/Desktop/Web UI).
- [x] Selective hunk proposal acceptance (`proposal::accept_subset`, Reader `accept_proposal.selected_commands`, Web Reader & Mobile hunk checkboxes, atomic undo).
- [x] Expo Go cross-platform mobile application (`apps/mobile/`, Expo SDK 52, Expo Router v4, Tier 1 `WasmWebViewTransport`, Tier 1B `CompanionBridgeTransport`, Tier 2 `RustNativeTurboTransport`, schema-1 `MobileRecoveryStore`, Office Light/Dark WCAG AA palette parity with `theme.rs`, Home/Gallery/Review/Threads/Settings/Studio/Template/Export screens, automated Playwright WASM bridge verification).

**Phase 2 + Phase 3 + Phase 4 Governance shipped (2026-12-10):**
- [x] Explicit human-assisted stale proposal re-preview & rebase (`proposal::repreview_stale`, `proposal::accept_repreviewed`, Reader `repreview_stale_proposal` & `accept_proposal.rebased_revision`, MCP `repreview_stale_proposal`, Web Reader & Expo Go stale re-preview UI — never silently rebasing).
- [x] Multi-agent scoped governance (`src/policy.rs`, `WorkspacePolicy`, roles `viewer`/`reviewer`/`research_agent`/`drafting_agent`/`formatting_agent`, section/sheet/command scoping enforced in `Editor::execute_with_policy` / `propose_with_policy`, CLI `irondoc policy`, MCP & Reader `evaluate_policy`, NS-ONTO-001).
- [x] Live `adf-sync/v1` RFC 6455 WebSocket + HTTP LAN relay (`src/relay.rs`, `SyncHub`, `RelayServer`, CLI `irondoc serve`, token-gated LAN pairing, ephemeral TTL `PresenceFrame` broadcast isolated from durable `.adf`, and remote `CancelToken` agent kill-switch + Web Reader `collab-sync.js` & Mobile `PresencePill.tsx`).

## Competitive pointer (2026-11-06)

The Craft apps comparison and the "beat them" gates (P0 to P11, each tied to a stage above) are in
[ARTCRAFT_COMPARISON.md](ARTCRAFT_COMPARISON.md), sections 6 and 7. The plan adds no stage and
ticks nothing here. Owner decisions it needs are listed in section 7 of that document.
