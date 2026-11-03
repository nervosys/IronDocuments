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
