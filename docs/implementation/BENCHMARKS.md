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

# History compaction (measured 2026-11-05, incomplete)

Release build, `cargo test --release --test compaction_bench -- --ignored --nocapture`, one run, this Windows machine.
Harness: `irondocuments-rs/tests/compaction_bench.rs`. Both benchmarks are `#[ignore]`.

| Workload | Before | Compaction (keep last N) | Result |
|---|---|---|---|
| 1M-cell workbook, 70 transactions (140 operations), keep 10 | 7.80 MB ADF, open 13.7 s | **413.5 s** (build plus recovery check) | 7.80 MB -> 7.78 MB, 60 transactions dropped |
| 2000-paragraph prose, 1000 transactions x 100 replacements, keep 50 | not measured | **not completed** | run killed by the 50-minute timeout before it printed |

What this means: the workbook compaction is correct but not usable at this size. The likely cause is `check()`
calls `verify_node` once per live block, which is O(n^2) on the block count, and the 1M-cell run took 413 s. This is not profiled yet. The prose benchmark did not finish; it may have the same cause. No budget exists yet. The next step is to
batch the per-block verification in `check()` before these numbers are quoted as a result. The 7.80 MB -> 7.78 MB size
reduction was not analysed; the workbook is positional and its snapshot at the cut keeps most of the cell payload.

Not measured: memory high-water during compaction, the prose compaction time, and reopen time after compaction.
