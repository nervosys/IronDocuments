# IronDocuments v2.2.0 Release Notes

**Release Date:** December 19, 2026
**License:** AGPL-3.0-or-later / Commercial (see [LICENSE](LICENSE))

IronDocuments 2.2.0 makes the Desktop Reader and Browser Studio open documents at fit width, so text is readable without zooming, and adds scrolling within a page that is taller than the window.

## Installation

```bash
npm install irondocuments@2.2.0
cargo install irondocuments --version 2.2.0 --locked
```

Prebuilt `irondoc` / `idoc` CLI archives (Linux, Windows, macOS Intel & Apple Silicon), engine and reader WebAssembly bundles, the single-file `irondocuments.ts`, and the npm tarball are published on the GitHub Release with `SHA256SUMS.txt`.

## Highlights

### Reader
- **Fit width is the default zoom** on the desktop and in the browser. The zoom button switches between *Fit width* and *Fit page*, and shows the zoom level after zooming in or out; a click returns to fit width.
- **Scrolling within a page**: a page taller than the window scrolls with the mouse wheel and the ↑/↓ keys, with a slim scrollbar, and turns to the next or previous page past its bottom or top. Inline editing scrolls the line being edited into view.
- **Agent parity**: agents get a `fit_width` command beside `fit_page`, and the desktop automation state reports `zoom_mode` and `page_scroll`.

### Privacy & Telemetry
- Unchanged from 2.1.0: opt-out usage telemetry never contains document content, file names, paths, or error text. Disable with `IRONDOCUMENTS_NO_TELEMETRY=1`, `IRONDOCUMENTS_OFFLINE=1`, `DO_NOT_TRACK=1`, or `CI=1`.

For the complete itemized changelog, see [CHANGELOG.md](CHANGELOG.md#220---2026-12-19).
