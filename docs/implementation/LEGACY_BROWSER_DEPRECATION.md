<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
# Legacy Browser Processing Deprecation & Rust/WASM Convergence

## Single Versioned Runtime (`runtime_api_version: "1.0"`, schema `1`)

All browser document parsing, rendering, editing, formula evaluation, proposal review, anchored comment threads, export preview, and PDF/OOXML/ODF export now execute through the single Rust/WASM `WebReader` core (`irondocuments-rs/apps/reader/src/web.rs`), identical to the Desktop, Android (JNI), iOS (C ABI), and Expo Go shells.

Cross-shell interface parity is enforced automatically by `irondocuments-rs/apps/reader/tests/stage6_cross_shell_parity.rs` on every test run.

## Deprecation Status

| Legacy path / capability | Replacement in Rust/WASM (`WebReader`) | Status |
| --- | --- | --- |
| Legacy browser-side PDF/text extraction wrappers (`irondocuments.ts` legacy JS fallback) | `WebReader::open` / `render_page` / `execute("export" \| "search" \| "get_blocks")` | **Deprecated** — retained only for backwards-compatible Node CLI/TS wrapper tests (`npm run test`); no new browser features are added outside `WebReader`. |
| Legacy single-call `WebReader::save()` / `irondoc_save()` / `nativeSave()` | Token-bearing `prepare_save` → host write + verification → `acknowledge_save` (or `cancel_save`) | **Deprecated** — kept for compatibility; leaves edits dirty until explicitly acknowledged. |
| Single-document browser shell (`index.html` pre-Stage 6) | Multi-tab `WorkspaceManager` (`workspace.js`), unified `CommandPalette` (`command-palette.js`), and WASM-backed `PrintPreview` (`print-preview.js`) | **Replaced** (2026-12-10). |

## Migration Guidance

1. Browser and mobile hosts should call `capabilities()` at boot and assert `runtime_api_version === "1.0"` and `runtime_api_schema === 1`.
2. Use `execute` / `execute_user` with the declared `actions` vocabulary (including `list_tabs`, `switch_tab`, `close`) rather than host-specific JS parsers.
3. For saving native `.adf` files, migrate from `save()` to `prepare_save` + `acknowledge_save` so interrupted downloads never clear dirty state prematurely.
