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
- A single scattered `Sheet::set` is O(cells) (~3 ms at 1M). Fine for one agent edit; the 1M edit run above is still
  dominated by per-transaction workbook/log cloning, the sorted-Vec memmove, and (in the harness) `Editor::state()`
  serializing the whole workbook as JSON.
- Reopening a 1M-cell file takes ~8 s. No budget exists yet to judge it.
- Not measured: 10M cells, memory high-water during edits, incremental recalculation, WASM.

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
