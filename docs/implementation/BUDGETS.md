# Performance budgets and supported environments (PROPOSED, Stage 1)

Status: **proposed**. Budgets below are set from measurements in `BENCHMARKS.md`
and need owner sign-off before they become gates. "Measured" means one run on the
reference device; empty cells mean not yet measured. Later stages are tested
against this table; a regression past a budget fails the stage gate.

## Reference devices

| Name | Spec | Role |
|---|---|---|
| desktop-ref | AMD Ryzen 9 9900X, 12c/24t, 94 GB RAM, Windows 11 | primary; the only one measured so far |
| low-ref | **to be named** (e.g. 4-core, 8 GB laptop) | the budget that matters for "low memory" |
| mobile-ref | **to be named** (Android emulator in repo is not a device) | mobile gate |
| wasm-ref | **to be named** (Edge/Chrome current, 4 GB tab) | browser gate |

Budgets are asserted on desktop-ref now and must be re-measured on low-ref
before release; desktop-ref numbers alone prove nothing about low memory.

## Spreadsheet budgets (release build)

| Operation | 100k cells | 1M cells | Measured (1M) | Status |
|---|---|---|---|---|
| Build / import into memory | < 1 s | < 5 s | 0.11 s (sequential set) | met |
| Single cell lookup | < 10 us | < 10 us | ~1.3 us | met |
| Recalculate (1% formulas) | < 100 ms | < 1 s | 0.13 s | met |
| Insert/delete row (structural edit) | < 100 ms | < 1 s | 0.19 s | met |
| One agent edit (SetCell transaction) | < 50 ms | < 250 ms | 0.138 and 0.174 ms (run medians) | Both runs met the targets at 100k and 1M. [Single-cell benchmark](BENCHMARKS.md#single-cell-transaction-2026-12-04) |
| 10k scattered edits, 10 transactions | < 10 s | < 60 s | 41.7 s (one run, 32 s in an earlier run) | 1M met. The timing includes `Editor::state()` per batch. [Replay benchmark](BENCHMARKS.md#after-staging-cell-writes-by-address) |
| Save (ADF) | < 2 s | < 10 s | 8.3 s | met, tight |
| Reopen + replay | < 2 s | < 5 s | 2.45 s (was 5.3 to 8.4 s; the workbook layout on open is now deferred) | 1M met, one run |
| xlsx export | < 1 s | < 5 s | 1.5 s | met |
| In-memory size | <= 120 B/cell | <= 120 B/cell | 112 B per inline `Cell` slot on Windows x64 | Inline slot measured. The estimate for populated slots and owned strings is in the scaling results. |

The native ADF benchmark covers 100k, 1M, and 10M populated numeric cells.
The 1M run peaked at 465.5 MiB of working set across fixture creation, open,
edit, save, and reopen. The proposed edit-only process memory target remains
three times the in-memory workbook size and needs its own measurement. The
supported spreadsheet size remains an open release decision.
[Spreadsheet scaling results](BENCHMARKS.md#spreadsheet-scaling-through-ten-million-cells)

## Document budgets (prose, slides, PDF)

| Operation | Budget | Measured |
|---|---|---|
| Open + detect (10 MB file) | < 500 ms | |
| First page render (PDF, 1 page) | < 200 ms | |
| Full-text search (100 pages) | < 50 ms | |
| Single block edit transaction | < 20 ms | |
| Save (ADF, 100 pages) | < 1 s | |
| Peak memory, 100-page PDF open | < 200 MB | |

These need a harness (Stage 2/4); do not claim them until measured.

## Supported environments (proposed)

- Desktop: Windows 10+ x64, macOS 13+ (arm64/x64), Linux x64 glibc 2.31+. Only Windows is exercised here.
- Browsers (WASM): current and previous major of Chrome/Edge, Firefox, Safari. Only Edge is exercised here.
- Android: API 26+ (builds and runs on the emulator in this repo).
- iOS: 15+ (cannot be built on this machine; needs macOS).
- Licensing: AGPL-3.0-or-later for the engine; distribution terms for bundled fonts still to be audited.

## Open decisions (need the owner)

1. Name low-ref, mobile-ref and wasm-ref devices.
2. Accept or revise the numbers above.
3. Whether 1M cells is the v1 supported spreadsheet size.
