# IronDocuments v2.1.0 Release Notes

**Release Date:** December 18, 2026
**License:** AGPL-3.0-or-later / Commercial (see [LICENSE](LICENSE))

IronDocuments 2.1.0 completes the pure-Rust PDF rendering engine, hardens prompt-injection and resource-limit defenses across all 17 formats, unifies pure-Rust OCR codecs with CLI/MCP wiring, completes OOXML figure/table/caption writers, and polishes the Desktop Reader, Browser Studio, WASM Playground, and documentation site for humans and agents.

## Installation

```bash
npm install irondocuments@2.1.0
cargo install irondocuments --version 2.1.0 --locked
```

Prebuilt `irondoc` / `idoc` CLI archives (Linux, Windows, macOS Intel & Apple Silicon), engine and reader WebAssembly bundles, the single-file `irondocuments.ts`, and the npm tarball are published on the GitHub Release with `SHA256SUMS.txt`.

## Highlights

### Complete Pure-Rust PDF Render Engine
- **Alpha soft masks & `/TR` transfer functions** across transparency groups (`SoftMaskKind::Alpha`), plus exact polyline clipping for **soft-masked strokes** without double-stroking shared seams.
- **Text as a clipping path (`Tr` 4–7)** extracting embedded Type 1, TrueType, CFF, Type 0 CID, Type 3, and standard-14 glyph outlines into device-space `RenderOp::Clip` polygons.
- **ISO 32000-1 §12.5.5 annotation normal appearance streams (`/AP /N`)**, covering direct Form streams and `/AS`/`/V` checkbox/widget state subdictionaries, `/AcroForm /DR` default resources, stamp/widget texture extraction, and translucent softening for opaque `/BM /Multiply` highlights.

### Prompt-Injection Defense & Untrusted Input Bounds
- **Configurable `InjectionPolicy`** (`allow`, `warn`, `strip`, `block`, host-enforced floor via `enforce_at_least`) and **`ResourceLimits`** (`default` / `strict` presets, host ceiling via `clamp_to`) enforced across library, CLI, MCP, ZIP inflation, OLE2 streams, PDF page trees, and typesetter pagination.
- **White-on-white & same-colour-on-fill detection** extended across `.odt`, `.odp`, `.rtf`, `.doc`, and footnotes with 100% recall on hidden payloads and 0% false positives across 38 clean real-producer fixtures.

### Document Understanding, Writers & Pure-Rust OCR
- **Borderless & semi-bordered PDF table reconstruction** with exact text-matrix advancement, `TJ` column-gap splitting, and hardened vertical-rule coverage.
- **Caption linking & OOXML writers**: DOCX figures, blockquotes, and linked captions; PPTX tables and captions; ODF caption linking; table caption typesetting; and Stage 4d independent round-trip validation.
- **Pure-Rust OCR unification & MCP `ocr` tool**: dropped redundant `image` and `fax` dependencies (`ocr` feature pulls lightweight `ureq` only), unified `decode_blob` on built-in JPEG, JPEG 2000, CCITT G3/G4, JBIG2 (+ `/JBIG2Globals`), CMYK, and `/Decode [1 0]` decoders with a 64 MP cap and pure-Rust grayscale PNG encoder, resolved Form XObject scans, and added CLI `irondoc ocr` plus host-pinned SSRF-guarded MCP `ocr`.

### Human & Agent UI Studio Polish
- **Desktop Reader**: unified brand emblem, search-loupe command bar, keycap shortcut pills & `Agent` badges in Command Palette, promoted child-node editing/commenting by `NodeId`, and card-based Agent panel with one-click proposal review.
- **Browser Studio**: hairline toolbar dividers, inline SVG icons, `Ctrl+K` hint, Welcome Hero capability strip, Command Palette JSON capability copy, and live `Agent API` readiness pill — verified WCAG AAA (`>= 7:1`) and 0px mobile overflow.
- **WASM Playground & Website**: dark/light adaptive 17-format WASM inspector (`irondocuments-rs/demo.html`), unified SVG brand mark, and `crates.io` links.

### Privacy & Telemetry
- Opt-out usage telemetry is enabled by default for the CLI, MCP server, desktop reader, and Node TypeScript library (never containing document content, file names, paths, or error text). Disable with `IRONDOCUMENTS_NO_TELEMETRY=1`, `IRONDOCUMENTS_OFFLINE=1`, `DO_NOT_TRACK=1`, or `CI=1`.

For the complete itemized changelog, see [CHANGELOG.md](CHANGELOG.md#210---2026-12-18).
