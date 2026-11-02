<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# Office Runtime — Implementation Plan

Turning the engine into the runtime the NERVOSYS Office architecture describes,
in the order that avoids doing work twice.

**Reads against:** NERVOSYS Office §1–51 · NS-ONTO-001 rev 2026-09-09
**Companion:** the architecture review at `Runtime Before Interface`
**Status:** phases 1–2 not started; two branches in review

## What this plan is

The office architecture assumes a green field. This engine is not one: the
history substrate, the native format, the format adapters and the formula
engine already exist and are tested. Two things do not, and everything else in
the plan depends on them.

The ordering principle throughout: **do the thing that makes the next thing
cheap.** Where an item exists only to unblock a later one, that is stated.

## What this plan is not

- Not a Writer, Sheets or Slides application plan. Office §41–43 come after this
  document, not inside it.
- Not a desktop shell plan. Office §40 is explicit that the runtime is proven
  first, and nothing here needs a window.
- Not a rewrite. Every phase below lands on the existing crate and keeps the
  existing tests green.

---

## Phase 0 — Decisions to confirm

These block or reshape work below. None is mine to make.

- [ ] **ADF stays the native format.** Office §21 proposes replacing it with a
      ZIP of protobuf parts. Recommendation is to keep ADF and use protobuf for
      the §17 IPC/command schemas instead, where generated TypeScript bindings
      are the actual win. A ZIP member must be inflated whole, which forfeits
      seek-don't-scan and the in-file retrieval index.
- [ ] **Freeze the TypeScript engine.** The 24k-line `irondocuments.ts` has no
      place in the target architecture. Decide whether it is frozen, deprecated
      with a date, or removed, and record it in `ROADMAP.md`.
- [ ] **Merge `ns-onto-001-multi-surface` before
      `irondocuments-spreadsheets-and-ontology`.** The second vendors code that
      exists only on the first.
- [ ] **Warn the `sovereign-frontier` team before the Ontology merge.** The new
      converse clause may put them red until they declare or unmap whatever
      they serve undeclared, and the revision bump makes existing projections
      read as stale at the hub. Both are NS-ONTO-001 §7.1/§7.2 working as
      designed; neither should arrive as a surprise.
- [ ] **Switch the vendored vocabulary to a git dependency** once the Ontology
      branch merges and is tagged — or decide the vendored copy stays, which is
      also defensible under §7.1. See `irondocuments-rs/vendor/nervosys-ontology/VENDORED.md`.

---

## Phase 1 — Stable identity in the document model

**Goal.** Every semantic object carries an id that survives an edit, so a
citation, a comment or an agent reference names a thing rather than a position.

**Why first.** The op log already mints these ids — `OpId{counter, actor}` is
the `NodeId(u128)` Office §7 asks for, and `materialize_with_ids` already pairs
blocks with them. The document model consumes none of it. Wiring editing
(Phase 2–3) on top of positional addressing is what would create the citation
bug; this is a prerequisite, not a live defect. It gets dearer with every
feature built on positions.

- [ ] Add `src/id.rs` with `NodeId { counter: u64, actor: u64 }` — 128 bits,
      ordered by counter then actor so concurrent mints still sort
      deterministically on every replica.
- [ ] Make `adf::oplog::OpId` an alias of `NodeId`, so the op log and the
      document model name the same thing rather than two things that convert.
      `doc` must not depend on `adf`; the id type lives below both.
- [ ] Introduce `doc::Node { id: NodeId, block: Block }` and change
      `Section::blocks` and `Section::notes` to `Vec<Node>`. `Block` is an enum
      and cannot carry the field itself.
- [ ] Add `Section::id: NodeId`.
- [ ] Add a `Section::from_blocks` helper that mints ids, and migrate the format
      readers to it. **Cost estimate: ~17 readers construct sections**
      (`src/formats/**`, `src/document.rs`, `src/typeset/`), most of them
      mechanically.
- [ ] Mint ids at import in `agent_ops::write_adf` and `write_adf_workbook`,
      under the importing actor.
- [ ] Extend the ADF `Section` chunk encoding to carry node ids; bump
      `VERSION_MINOR` to 3.
- [ ] On reading a v1.2 file, **derive** ids deterministically from
      `(section, block)` rather than leaving them nil, and record in the module
      docs that they are derived rather than authored — a derived id is stable
      for a file nobody has edited, which is exactly what a v1.2 file is.
- [ ] Add `node: NodeId` to `adf::provenance::Provenance`, keeping
      `section`/`block` for compatibility.
- [ ] Add node ids to `adf::index::RetrievalChunk`, keeping `section`/`blocks`.
- [ ] `Provenance::verify` resolves by `node` first and falls back to
      `(section, block)`, so a v1.2 file still verifies.
- [ ] Extend the spreadsheet side: a `NodeId` per row, or a documented decision
      that `(sheet, row)` is the stable address for a workbook because rows are
      addressed by position in every spreadsheet that has ever existed. **Pick
      one and write down why** — the current asymmetry is unexplained.
- [ ] CLI: add `irondoc verify <file> "<text>" --node <id>`, keeping
      `--section`/`--block`.
- [ ] MCP: same argument on the `verify` tool.
- [ ] Update `src/ontology.rs` — the `verify` capability's inputs, and the
      `RetrievalChunk` concept's properties.
- [ ] Update the `describe` output schemas in `src/lib.rs` for the changed
      JSON shape of `structure`, `chunk` and `all`.

**Done when**

- [ ] A v1.2 ADF file opens, and every existing citation still verifies.
- [ ] A new import records provenance against node ids, and `verify --node`
      matches.
- [ ] `tests/provenance_recall.rs` and `tests/chunk_coverage.rs` pass unchanged.
- [ ] A new test: two documents whose blocks are identical but whose sections
      are ordered differently produce different node ids and do not cross-verify.

---

## Phase 2 — Command → Transaction → ChangeSet

**Goal.** Every mutation goes through one typed path, whoever asks. Office
Rules 3–5.

- [ ] Add `src/command.rs` with `Command`, `Transaction { id, actor, timestamp,
      cause, operations }` and `ChangeSet { changed_nodes, invalidated_pages,
      invalidated_cells, formula_recalc }`.
- [ ] `TransactionCause` distinguishes human, agent, plugin, import and merge —
      Office §27 needs this to review agent work, and the op log's `Actor`
      already carries `is_agent` to build on.
- [ ] Commands lower to `adf::oplog::Change`. The op log is already the
      transaction store; do not build a second one.
- [ ] First command set, chosen to exercise the shape rather than to be
      complete: `InsertBlock`, `DeleteBlock`, `ReplaceBlock`, `SetCellValue`,
      `SetCellFormula`.
- [ ] Validation and permission gate keyed to the capability manifest, so
      `authority` and `agent_safe` in `src/ontology.rs` are enforced rather than
      merely declared.
- [ ] Refusals carry `because`, matching NS-ONTO-001 §3.2, so an agent can plan
      around a refusal instead of spending a call to discover it.
- [ ] Expose one `execute` entry point on the agent API and the CLI.
- [ ] Declare the new capabilities in `src/ontology.rs` — `tests/ontology.rs`
      fails until every surface serves them.

**Done when**

- [ ] The same `Command` value produced from the CLI and from MCP yields
      byte-identical transactions.
- [ ] A command refused for authority reports `because`, and the reason appears
      in the manifest.
- [ ] `ChangeSet` names the nodes a transaction touched, and nothing else.

---

## Phase 3 — Apply the op log

**Goal.** Make the collaboration substrate real end-to-end. It is currently
**written but never applied**: `to_semantic()` reads section chunks and never
consults the log, and `materialize_with_ids` has no callers outside its own
module.

- [ ] `AdfDoc::to_semantic` replays the op log over the stored sections.
- [ ] Saving appends operations rather than rewriting the document, which is
      what the format was built for.
- [ ] Round-trip test: import → edit through Phase 2 → save → reopen → **the
      citation recorded at import still verifies**. This is the test that proves
      Phase 1 was worth doing.
- [ ] Merge test: two divergent logs over one document converge, and both
      citations survive.
- [ ] Reconcile the retrieval index with an edited document — either rebuild on
      save or invalidate per node. Decide and record which.

**Done when**

- [ ] `tests/adf_corpus.rs` passes with editing enabled.
- [ ] A document edited by two actors offline merges without a citation
      breaking.

---

## Phase 4 — Undo, and agent transactions

- [ ] Invert a transaction to produce its undo transaction.
- [ ] Group low-level operations into human-level undo units (Office §20:
      `H`/`He`/`Hel` collapses to one `Insert "Hello"`).
- [ ] `AgentTransaction` carrying a rationale, per Office §27.
- [ ] Inspect, approve, reject, roll back — over the same API a human uses.
- [ ] Semantic diff between two points in the log.

**Done when**

- [ ] An agent edit can be reviewed and rolled back without touching anything a
      human edit did afterwards.

---

## Phase 5 — Presentation profile

Smallest of the remaining profiles, and it proves the one-container claim
across all three document types.

- [ ] `Profile::Presentation` in `src/adf/mod.rs`.
- [ ] A slide scene graph, or a documented decision to reuse `SectionKind::Slide`
      until constraints and animation actually need one.
- [ ] `.pptx` imports into it — the reader already parses the package.
- [ ] Declare the capabilities; `tests/ontology.rs` enforces the surfaces.

---

## Phase 6 — Spreadsheet performance

- [ ] Replace the sorted `Vec<Cell>` in `src/sheet.rs`. `Sheet::set` is
      binary-search plus `Vec::insert` — O(n) memmove per random write, fine for
      import (which appends) and **not** fine for the Office §35 budget.
- [ ] Chunked or columnar store; benchmark at 100k, 1M and 10M populated cells.
- [ ] Incremental recalculation: `src/calc.rs` currently memoises per run and
      rebuilds the graph each time. A persistent dependency graph with
      invalidation is what `ChangeSet::formula_recalc` needs.
- [ ] `.ods` and `.xls` into the cell model, so `sheet` stops refusing them.

---

## Phase 7 — Ontology follow-through

- [ ] Tag NS-ONTO-001 rev 2026-09-09 on `master` **after** the Ontology branch
      merges, not on the branch.
- [ ] Emit an RDF projection from IronDocuments and register it in the hub's
      `projects.toml`, carrying `ns:conformsTo` and `ns:standardRevision`.
- [ ] Raise a company term for "reachable on" so surfaces can be projected —
      NS-ONTO-001 §9 records this as open, and until it closes a hub query can
      find every capability a product has and not which doors open it.
- [ ] Wire the §7.2 currency check: compare the vendored revision against the
      published descriptor.
- [ ] Reconcile `apps/reader/src/ontology.rs` with the manifest, or declare it
      unmapped. It is a fourth description of a surface and nothing currently
      holds it to anything.

---

## Standing gates

Not phases. These stay true, and CI enforces them.

- [ ] `cargo test --workspace` green — currently **948** tests.
- [ ] `cargo clippy --all-targets -- -D warnings`, default and `ocr` features.
- [ ] `cargo fmt --check`.
- [ ] `cargo check --target wasm32-unknown-unknown --features wasm --no-default-features`.
- [ ] `tests/ontology.rs` green: every declared invocation reachable, every
      served entry point declared or unmapped.
- [ ] **Every new capability is declared in `src/ontology.rs` in the same commit
      that adds it.** The conformance test enforces reachability; only review
      enforces that the effect, authority and agent-safety are *true*.
- [ ] Hidden content stays in the file and out of every text view.
- [ ] No format quirk reaches the semantic model.

---

## Deliberately not in this plan

Each of these is a decision already taken, recorded so it is not silently
revisited.

- **The 25-crate split (Office §31).** Split along seams as they stabilise. A
  large refactor before the command bus exists is churn against an unproven
  design.
- **Writing `.xlsx`, `.docx` or `.pptx`.** ADF is the only format this engine
  writes. Exchange formats are import adapters (Office §22).
- **Executing VBA.** Macros are parsed and reported; none is executed.
- **Renaming the `apdf` format identity.** `%aPDF-1.0`, the `.apdf` extension
  and the `apdf-*` MCP tool names are on-disk and wire contracts. Renaming them
  invalidates every existing file and every client.
- **A formula function library that chases Excel.** Anything outside the
  implemented set answers `#NAME?` and the sheet still computes.
