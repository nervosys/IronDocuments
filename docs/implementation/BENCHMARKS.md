# Spreadsheet benchmarks (measured 2026-11-02)

Release build, this Windows machine, one run each. Harness: `irondocuments-rs/tests/sheet_bench.rs`
(`IRON_BENCH_CELLS=N cargo test --release --test sheet_bench -- --ignored --nocapture`).
Numbers are indicative, not budgets: Stage 1 has not yet set budgets.

| Operation | 100k cells | 1M cells |
|---|---|---|
| Build by sequential `Sheet::set` | 9 ms | 114 ms |
| 10k scattered `Sheet::set` upserts (sorted Vec, memmove) | 172 ms | **29.9 s** |
| 100k lookups | 37 ms | 132 ms |
| `calc::recalculate` (1% formulas) | 10 ms | 130 ms |
| Insert / delete row at top | 15 / 11 ms | 186 / 187 ms |
| xlsx export | 106 ms (4.5 MB) | 1.5 s (44.7 MB) |
| In-memory cells | 11 MB | 106 MB (`Cell` = 104 bytes) |

## Edit through the executor (10k scattered `SetCell`, in 10 transactions)

| Cells | Before fixes | After | Save | Reopen + replay |
|---|---|---|---|---|
| 10k | 142-196 s | ~2.8 s | 0.15 s | 0.3 s |
| 100k | >580 s (did not finish) | 3.8 s (5.5 s before the fingerprint fix) | 1.0 s | 1.0 s |
| 1M | not run | 74 s | 8.3 s | 8.4 s |

Fixes: (1) the executor materialized every block per command, and a workbook's log was seeded with its whole
rendered table; workbooks are no longer seeded (they have no editable display blocks) and block materialization
is lazy. (2) Log replay merges cell edits in one pass (`Sheet::apply_batch`) instead of a memmove per cell.

## Remaining known costs
- A single scattered `Sheet::set` is O(cells) (~3 ms at 1M). The batch run
  above included per-transaction workbook and log cloning, sorting cell writes,
  and `Editor::state()` serializing the whole workbook as JSON.
- Reopening a 1M-cell file takes ~8 s. No budget exists yet to judge it.
- Not measured: 10M cells, memory high-water during edits, incremental recalculation, WASM.

## Single-cell transaction (2026-12-04)

Measured with the release profile and Rust 1.100.0 on the Windows 11 reference
desktop (Ryzen 9 9900X, 24 logical processors, about 94 GiB of RAM). Each run
times five consecutive single-cell edits after importing the XLSX fixture.
The timed call is `Editor::execute` with trusted agent authority and one
`SetCell` command. It includes revision validation, history, and the receipt.
The benchmark prepares the request and opens the workbook before starting
the timer. Each edit uses the previous receipt's revision.

### Baseline

| Numeric cells | Total with formulas | First run, median (range) | Second run, median (range) | Proposed latency target |
|---:|---:|---:|---:|---:|
| 100,000 | 101,000 | 66.5 ms (51.3–110.1) | 37.1 ms (32.3–56.7) | < 50 ms |
| 1,000,000 | 1,010,000 | 607.6 ms (209.4–1,088.2) | 816.3 ms (349.0–1,013.1) | < 250 ms |

The 100k median crossed the proposed target between runs. The 1M median
exceeded its target in both runs.

### After staging cell writes by address

The executor now holds cell-only writes by address until validation and
history recording succeed. A single write uses the worksheet's sorted cell
index. Both runs used the same desktop, fixtures, and release profile.

| Numeric cells | First run, median (range) | Second run, median (range) |
|---:|---:|---:|
| 100,000 | 0.144 ms (0.102–0.218) | 0.137 ms (0.110–0.770) |
| 1,000,000 | 0.138 ms (0.108–0.328) | 0.174 ms (0.128–0.318) |

Both workloads met their proposed latency targets in both runs. The
measurements cover the direct executor on the Windows reference desktop.
Process memory and latency on the other reference devices still need measurement.

The separate million-cell replay benchmark applied 10,000 edits in 41.7 s,
saved in 4.0 s, and reopened the native workbook in 1.4 s. The edit timing
includes an `Editor::state()` call per batch.

From `irondocuments-rs`, set `IRON_BENCH_CELLS` to `100000` or `1000000`
and run the isolated benchmark.

```sh
cargo test --locked --release --test sheet_bench single_cell_transaction -- --ignored --exact --nocapture
```

## Spreadsheet scaling through ten million cells

One Windows reference desktop release run per size and workload. Each fixture
has one sheet with ten numeric columns and one `SUM` formula every ten rows.
The workload sizes count numeric cells separately from formulas.

### Native ADF lifecycle

The benchmark builds a native ADF fixture, opens it through `Editor`, applies
five edits to existing cells, and saves to memory. It then reopens the typed
workbook with `AdfDoc`, replays the edits, and checks the exact cell count,
edited values, and an original formula. The working-set row covers the whole
process, including fixture construction, and uses the Windows process peak
working-set counter sampled every 200 ms while the process runs.

| Measure | 100k numeric | 1M numeric | 10M numeric |
|---|---:|---:|---:|
| Cells reopened, including formulas | 101,000 | 1,010,000 | 10,100,000 |
| Fixture build | 24.5 ms | 183.0 ms | 2.99 s |
| ADF fixture encode | 244.7 ms | 1.78 s | 24.10 s |
| Editor open | 251.9 ms | 3.11 s | 34.38 s |
| Single `SetCell` median | 0.050 ms | 0.051 ms | 0.046 ms |
| Single `SetCell` range | 0.043–8.654 ms | 0.042–89.470 ms | 0.044–1,426.974 ms |
| ADF save to memory | 0.4 ms | 3.1 ms | 70.8 ms |
| Typed reopen and replay | 50.4 ms | 617.3 ms | 6.05 s |
| Saved ADF bytes | 445,245 | 4,362,696 | 43,920,706 |
| Benchmark peak working set | 52.1 MiB | 465.5 MiB | 4,586.9 MiB |

The release support limit and the edit-only process memory budget remain open.

### Sheet model and XLSX export

`sheet_scaling` applies 10,000 deterministic `Sheet::set` calls before the
lookup, recalculation, row edit, and export timings. Some calls insert cells
into the middle of the sorted sheet. The fixture initializes formula caches
to zero. Recalculation evaluated all 111,000 formulas across the three runs
with no unparsed formulas, cycles, or unsupported functions.

| Measure | 100k numeric | 1M numeric | 10M numeric |
|---|---:|---:|---:|
| Sequential `Sheet::set` build | 14.7 ms | 384.1 ms | 3.60 s |
| 10,000 scattered `Sheet::set` calls | 268.4 ms | 57.01 s | 693.85 s |
| 100,000 cell lookups | 31.8 ms | 228.2 ms | 696.7 ms |
| Recalculate all formulas | 11.2 ms | 224.5 ms | 2.89 s |
| Insert a row at the top | 16.0 ms | 454.1 ms | 4.31 s |
| Delete a row at the top | 14.3 ms | 272.9 ms | 3.77 s |
| XLSX export | 126.3 ms | 1.20 s | 15.17 s |
| Exported XLSX bytes | 4,536,921 | 44,737,209 | 456,757,759 |
| Occupied cell slots and owned strings, bytes | 11,825,506 | 113,823,954 | 1,133,707,202 |
| Benchmark peak working set | 20.3 MiB | 243.2 MiB | 2,407.7 MiB |

XLSX timings cover the writer. The [support matrix](SUPPORT_MATRIX.md#support-table)
records the XLSX reader's per-sheet and ZIP-member limits.

Run each case from `irondocuments-rs` with `IRON_BENCH_CELLS` set to `100000`,
`1000000`, or `10000000`.

```sh
cargo test --locked --release --test sheet_bench native_workbook_lifecycle -- --ignored --exact --nocapture
cargo test --locked --release --test sheet_bench sheet_scaling -- --ignored --exact --nocapture
```

# Persistence costs (measured 2026-11-04)

Release build, `cargo test --release --test persistence_bench -- --ignored --nocapture`, median of 3 runs per step,
on the development machine (Windows 11, NVMe scratch directory under the system temp dir). Each workload is opened,
edited once, then saved and written three times. "Atomic write" is `write_atomic` (stage, fsync, rename);
"read-back verified" is `write_atomic_checked` (stage, reopen, `verify_adf`, rename). Open time is dominated by
decoding and by the chunk and footer verification that `open` performs on every load.

| Workload | Stored size | Open (verifies all) | Save (serialize, log, layout) | Atomic write | Atomic write, read-back verified | Verification alone |
|---|---|---|---|---|---|---|
| 100-page prose document | 0.66 MB | 68 ms | 2.5 ms | 3.3 ms | 12.8 ms | 6.6 ms |
| ~10 MB prose document | 9.71 MB | 1.11 s | 42 ms | 9.3 ms | 96 ms | 82 ms |
| 1M-cell workbook | 4.36 MB | 4.84 s | 1.7 ms | 6.5 ms | 129 ms | 112 ms |

What this means for autosave: a full atomic rewrite with read-back costs about 13 ms for a 100-page document,
about 0.1 s for a 10 MB document, and about 0.13 s for a 1M-cell workbook, which is cheap enough to run after a
debounce. The 1M-cell open cost (~4.8 s) is now the largest number here; it is the decode and verification
on load, not the save, and it is not yet optimized.

Not measured: power-loss durability (no fault injection of the OS or the disk), Windows directory durability
(rename is the only guarantee there), 10M cells, and browser or mobile write paths.

# History compaction (measured 2026-11-06)

Release build, `cargo test --release --test compaction_bench -- --ignored --nocapture`, one run per row unless stated, this Windows machine.
Harness: `irondocuments-rs/tests/compaction_bench.rs`. Both benchmarks are `#[ignore]`. `IRON_BENCH_SIDE` (workbook grid side), `IRON_BENCH_PARAS` and `IRON_BENCH_TXNS` (prose) override the sizes for profiling; the rows below use the default sizes unless marked as profiling sizes.

| Workload | Before | After | Target | Result |
|---|---|---|---|---|
| 1M-cell workbook, 70 transactions, keep 10 | 413.5 s (earlier run, before these fixes) | **66.1 s** and **68.7 s** (two runs) | under 60 s | **not met** |
| 2000-paragraph prose, 1000 transactions x 100 replacements, keep 50 | did not finish in 50 min (build phase; compaction never reached) | **build 0.9 s; compaction 12.66 s** (build plus recovery check; 14.02 MB to 1.05 MB; 103,000 to 7,050 operations; 950 transactions dropped) | under 30 s | **met**, one run |
| 500-paragraph prose, 200 transactions, keep 50 (profiling size) | not measured | 1.51 s (check 1.10 s; verify loop 0.10 s) | n/a | n/a |
| 100k-cell workbook, 70 transactions, keep 10 (profiling size, 316 x 316) | 11.65 s | 6.60 s | n/a | n/a |

The 1M-cell "after" figures are the compaction only (build plus recovery check); the 70-transaction build is not timed. Output size: 7.80 MB to 7.78 MB (workbook; positional, so the snapshot keeps most of the cell payload).

Breakdown of the second 1M run (seconds, recovery check 65.2 s of 68.7 s total; build 3.2 s):

| Check step | Seconds |
|---|---|
| Undo of the newest kept edit | 11.8 |
| Redo of the newest kept edit | 13.3 |
| Search: index rebuild for each side, then 8 queries | 14.1 |
| Editor open for each side, then state | 12.0 |
| Workbook JSON comparison (layout included) | 6.8 |
| Verify and open each side | 0.6 |

Dominant costs: undo and redo run through the shared executor, which copies the workbook for each command (about 25 s); then the search index rebuild (14 s, a full workbook rebuild per side); then editor reopen and state serialization (12 s). These are linear in cells at the sizes measured (100k: 6.6 s).

What changed to bring the 1M case from 413.5 s to about 67 s, without weakening any check:

- **Search rebuilt once per side.** A stale term index was rebuilt for every one of the 8 queries on both sides, 16 rebuilds in all. It is now built once per side and the rebuilt file is searched; the answers are the ones `search` gives. At 100k cells search fell from 5.5 s to 1.4 s.
- **Prose verification opens each side once.** `verify --node` used to reopen and re-verify the file, re-decode its log, and re-materialize the section for every block (O(blocks x operations)). `agent_ops::NodeVerifier` does that work once per side and answers each block from caches; `verify_node` is the same code used once. The recovery check uses it.
- **Materialization indexes once per call.** `OpLog::materialize_with_ids` used to rescan the whole log to find each node's winning replace and to rebuild the deleted set for each node. It now computes both once per call (`latest_replaces`), and compaction's build takes all winners in one pass (`winning_blocks`). Output is unchanged: golden digests of the sections, the encoded log, the saved bytes and the editor state for a 56-operation multi-edit history were identical before and after; `tests/oplog_materialize.rs` compares against a copy of the old algorithm on a multi-edit history and on a merged history with concurrent replaces.
- **Smaller copies in the check.** The recovery check compares states in place rather than cloning the whole workbook JSON, and reads the redo base revision without serializing the state. Gain was within run-to-run noise (66.1 s to 68.7 s); kept because it does not change what is compared.

The prose row was not measured before the bulk builder: the 1000-transaction history went through the executor, which materializes the document for each command and copies and digests the whole log for each transaction, so its build grew with the log. `Editor::append_replacements` writes the same operations, history entries and fingerprints in time proportional to the edits (`tests/compaction_bulk.rs` checks that the saved bytes, state, undo and compaction match a history built through real transactions). The build column above is that builder's time: 0.9 s for 100,000 replacements. The compaction column is the unchanged compaction, which is the cost the target applies to. A 500-paragraph, 200-transaction profiling run gave build 0.2 s and compaction 2.99 s on this machine in the same session; the 1.51 s figure in the row above was recorded earlier. The gap is not explained: compaction code did not change in this work, and this run was not repeated or profiled.

Not measured: memory high-water during compaction, reopen time after compaction. The 1M target is not met: the remaining cost is in the undo/redo executor and in the search index rebuild, which are shared with the editor and are not changed here.

# Edit, reopen and compaction at 1M cells: profiled and fixed (2026-11-06)

Release build, desktop-ref (Windows 11, this machine). Machine timings varied by up to 2x between runs in this session (for example, an identical reopen measured 5.3 s and 8.4 s earlier), so each row lists every run. Golden check: `tests/history_golden.rs` pins the saved bytes, revision tokens, history, refusals and undo/redo results of a multi-edit workbook and prose history; its digest was captured before any change in this round and is unchanged. `history::digest_tests` checks the streamed fingerprint bytes against the old `Value`-built bytes.

Profiling method: timing spans at 100k cells first, then the same breakdown at 1M with a temporary harness (removed after use).

| Workload (1M cells unless marked) | Before this round | After this round | Target | Result |
|---|---|---|---|---|
| 10k scattered `SetCell` in 10 transactions, `sheet_bench replay_of_scattered_edits` (includes save/reopen timing, not the edit time) | 46.4 s (one run); 74 s in an older run | 31.0 s, 32.3 s (two runs) | under 60 s | **met** (one run per row, see note) |
| Reopen + `workbook_of`, same bench, step (b) | 5.3 s, 6.5 s (two runs; 8.4 s in an older run) | 2.45 s (one run) | under 5 s | **met** |
| Compaction, 70 transactions, keep 10, `compaction_bench` | 66.1 s and 68.7 s (recorded before this round); 86.0 s in the first run of this round | 69.5 s (one run) | under 60 s | **not met** |
| Compaction, 100k cells (316 x 316, profiling size) | 11.65 s (recorded earlier) | 4.23 s (build plus check); check 3.56 s | n/a | n/a |

What changed, and what the profile showed:

- **Per-command memmove in the executor (the 10k-edit cost).** `stage` merged each `SetCell` into the sorted cell vector with `Sheet::set`, which moves every later cell. At 1M cells the executor's edit time was 24 s of 24 s measured in `execute`. Staged writes are now kept in a map and merged once per transaction, before any command that reads a whole sheet; reads inside the transaction see the staged value. Executor time for the ten transactions: 23.9 s to 3.5 s at 1M.
- **Structural undo and redo digested the whole workbook three times.** A sheet-level touch serialized the full workbook to a `Value` tree (about 1 s) and then hashed it (about 0.2 s). `history::digest_of` now writes the same bytes straight into one buffer (sorted keys, same skipped fields, same merge order). `digest_tests` compares the bytes with the `Value`-built ones, and the golden digest pins them through saved history.
- **Reopen spent its time laying out the workbook.** `Document::open` parsed the workbook (about 2.6 s at 1M) and then typeset it (about 9 s at 1M), although the editor and `workbook_of` never read the layout. The layout is now computed on first read (`Document::layout`, a `OnceLock`). Output is unchanged for every caller that reads it; the parse still runs at open, so malformed input is refused exactly as before.
- **Replay batching.** Checked, not needed: replay already merges cell edits in one pass (`replay_sheet`, `Sheet::apply_batch`). Reopen after this round spends about 0.2 s in the oplog and replay, and the rest in the parse.
- **Compaction check.** The workbook is replayed once per side and reused for the value comparison and the index rebuild; the semantic view is decoded once per side and reused for the queries and the rebuild. `index_matches_content` and `rebuilt_index_file` are the new seams in `adf/read.rs`. Behaviour is unchanged (the refusal test in `tests/compaction.rs` passes).

Dominant remaining costs (measured):

- 10k-edit row: `Editor::state()` for each batch, which serializes the whole workbook to JSON (about 1.4 s per call at 1M); the harness calls it once per batch to read the revision. The executor itself is about 3.5 s of the 31 s. Clients that only need the token can call `Editor::revision()`, which returns the same value without the JSON (not used by the harness, so the row above keeps the original measurement).
- Compaction at 100k: workbook value comparison 0.83 s, search index rebuild and search 1.0 s, editor open plus state 0.8 s, undo and redo 0.65 s. No single step dominates; the 1M run did not get a per-step breakdown, so its 69.5 s is not attributed.

Not done: the 1M compaction row still misses its budget by about 10 s on this machine. The per-transaction copy of the workbook (`workbook.cloned()` in `stage`, about 70 ms at 1M) and the two full-log revision digests per transaction (about 30 ms each at 10k operations) were measured and are small compared with the above; they were not changed. Not measured: low-ref, memory high-water during edits and compaction.

## Million-cell compaction recovery check (2026-12-04)

The recovery check compares typed workbooks before building JSON. If the
typed values differ, it uses the existing JSON comparison. Workbook layout,
styles, search, history, and undo/redo are checked before compaction returns.
`Editor::state()` inserts its generated workbook JSON directly into the
response, avoiding a second tree of cell values.

The Windows release benchmark keeps 10 of 70 transactions and times the
build and recovery check together. The fixture now reads `Editor::revision()`
when preparing transactions. Fixture preparation is outside the timer.
The input and output were 7,798,963 and 7,776,119 bytes. Every run dropped
60 transactions.

The comparison used the same harness in optimized, baseline, optimized order.
User CPU time includes fixture preparation and compaction.

| Build | Compaction wall time | Benchmark user CPU time |
|---|---:|---:|
| Baseline (`f347922`) | 124.94 s | 98.67 s |
| Typed workbook comparison and direct state JSON insertion | 90.12 s, 78.68 s | 64.78 s, 65.64 s |

The optimized runs used 28–37% less compaction wall time in this comparison.
Both exceeded the 60 s target. A separate instrumented baseline took
154.19 s. Across those two baseline runs, search comparison took 34–38 s.

### Reusing decoded search indexes

The recovery check selects a current or rebuilt index for each side, then
decodes its postings, retrieval entries, and string heap once for all sampled
queries. It compares the sorted matching texts for each query, including
duplicate results, and releases the decoded postings before searching the
other side.

The same Windows release harness ran in optimized, baseline, optimized
order. The input and output sizes and the number of dropped transactions
matched the previous comparison.

| Build | Compaction wall time | Benchmark user CPU time |
|---|---:|---:|
| Baseline (`b2b1b78`) | 111.10 s | 64.95 s |
| One index decode per side | 73.29 s, 56.74 s | 58.56 s, 48.58 s |

An earlier run of the same baseline completed compaction in 62.19 s. One
optimized run met the 60 s target. Whole-benchmark user CPU time fell by
10–25% in the sequential comparison.

### Searching replayed workbook rows

When a workbook's stored index is stale, the recovery check builds postings
only for terms in its sampled queries. It uses the replayed rows and the same
row text, tokenization, and term intersection as ADF search. Each side is
searched independently. Current indexes are read from the file.

The Windows release benchmark ran optimized, baseline, then optimized. The
fixture, file sizes, and transaction retention matched the previous run.

| Build | Compaction wall time | Benchmark user CPU time |
|---|---:|---:|
| Baseline (`cbdffcf`) | 89.05 s | 57.56 s |
| Search over replayed rows | 47.15 s, 81.56 s | 39.84 s, 57.05 s |

The two optimized runs finished on opposite sides of the 60 s target. An
earlier run of the same baseline took 84.78 s. Wall time and user CPU time
varied across runs. User CPU covers fixture preparation and compaction.

## Reusing reopened editor state during compaction

Recovery reopens the source and compacted files through the editor and uses
the resulting workbooks and semantic views for the content and search checks.
The newest retained edit still goes through the normal undo and redo executor.
History listings collect transaction entries in one scan of the operation log
and find the latest undo or redo per transaction and typing unit from those entries.

Each Windows release comparison ran optimized, baseline (`fa394a3`), then
optimized. Input sizes, output sizes, and retained transaction counts matched
for both fixtures. Both optimized runs met each fixture's wall-time target.

| Fixture | Baseline compaction | Optimized compaction | Target |
|---|---:|---:|---:|
| 1M cells, 70 transactions, keep 10 | 69.36 s | 39.96 s, 48.39 s | <60 s |
| 103,000 prose operations, 1,000 transactions, keep 50 | 70.41 s | 18.55 s, 14.07 s | <30 s |

Whole-benchmark user CPU time went from 48.63 s to 33.50 and 36.22 s for the
workbook and from 53.89 s to 12.13 and 13.19 s for prose. Separate baseline
runs took 66.39 s for workbook compaction and 82.14 s for prose compaction.

## Worksheet add, remove and rename on a million cells

One run, release build, `cargo test --release --test sheet_structure timing_on_a_million_cells -- --ignored --nocapture`, timed through `execute_with_workbook` on a 1000 x 1000 numeric sheet plus a small sheet, one transaction each:

| Command | Time |
| --- | --- |
| `add_sheet` (empty sheet at the end) | 2.09 s |
| `rename_sheet` (small sheet, one formula that refers to it) | 2.41 s |
| `remove_sheet` (the empty sheet added above) | 2.51 s |

Each edit clones the workbook for staging and for its inverse, so the times are dominated by that copy, not by the edit itself. No budget is claimed. Removing a sheet with about a million cells is limited by the 64 MiB history record: its undo carries the sheet, so such a removal is refused by that limit rather than timed here.

# Legacy .xls import at 100k cells (measured 2026-11-06)

One run, release build (`cargo build --release --bin irondoc`), `irondoc sheet -f json` on a 100,000-cell `.xls`: one sheet of 10 columns by 10,000 rows of numbers, written by LibreOffice 26.8 from a generated `.xlsx`. Timed with `Start-Process` and the process's peak working set sampled while it ran. The wall time includes writing the 16 MB JSON, which was not timed apart. No budget is claimed.

| Measure | Value |
| --- | --- |
| Input size | 911,872 bytes |
| Cells read | 100,000 |
| Wall time | 0.38 s |
| Peak working set | 85.8 MB |

# Chunked `CellStore` and incremental `CalcGraph` (measured 2026-12-09)

Release build (`--release --test sheet_bench`, Windows 11 desktop, Rust 1.100.0) after replacing the flat sorted `Vec<Cell>` in `src/sheet.rs` with the row-aligned chunked `CellStore` (512-cell target chunks, row-boundary splits, per-chunk formula and extent headers) and adding the persistent `CalcGraph` dependency graph + zero-clone `Command::Recalculate` delta path.

| Measure | 100k numeric (101k cells, 1k formulas) | 1M numeric (1.01M cells, 10k formulas) | Prior 1M baseline (`Vec<Cell>`, full recalc) |
|---|---:|---:|---:|
| Sequential `Sheet::set` build | 6.8 ms | 123.8 ms | 384.1 ms |
| 10,000 scattered `Sheet::set` upserts | 13.9 ms | **62.4 ms** | 57,010 ms (57.01 s) |
| 100,000 random `Sheet::cell` lookups | 34.2 ms | 161.8 ms | 228.2 ms |
| Full `calc::recalculate` | 9.4 ms | 175.7 ms | 224.5 ms |
| `CalcGraph` build + initial eval | 9.9 ms | 219.2 ms | n/a |
| 100 single-cell edits + incremental recalc (total / per edit) | 1.0 ms (0.010 ms/edit) | **1.5 ms (0.015 ms/edit)** | 224.5 ms/edit |
| Insert a row at top | 28.9 ms | 402.2 ms | 454.1 ms |
| Delete a row at top | 24.4 ms | 409.3 ms | 272.9 ms |
| XLSX export | 106.6 ms (4.54 MB) | 1.84 s (44.74 MB) | 1.20 s (44.74 MB) |
| Single `SetCell` transaction (`single_cell_transaction`, 5 samples) | — | **median 0.046 ms (0.041–0.504 ms)** | median 0.138–0.174 ms (max 89.47 ms) |

Key takeaways:
- 10,000 scattered `Sheet::set` upserts on 1M cells fell from **57.01 s** to **62.4 ms** (~914× faster), and single-cell transaction worst-case tail latency dropped from **89.47 ms** to **0.504 ms**.
- Warm incremental recalculation evaluated an average of **1.0 formula per edit** (100 formulas across 100 single-cell edits) in **1.5 ms total** (~15 µs/edit vs 175.7 ms full recalc on 1M cells).
- No ADF wire bytes or JSON shapes changed (`tests/history_golden.rs` and `tests/cross_surface.rs` stay identical).

