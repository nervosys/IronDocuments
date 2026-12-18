<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# IronDocuments — Roadmap

> **Last updated:** 2026-12-18
> **Direction:** the Rust crate `irondocuments-rs/` is the engine; new capability
> goes there.

This file says where the work is going and what it is measured against. What
already shipped is in [`CHANGELOG.md`](CHANGELOG.md); how the render engine is
built and why is in
[`docs/development/RENDERING_ARCHITECTURE.md`](docs/development/RENDERING_ARCHITECTURE.md);
the harnesses, reproduction steps and known traps are in
[`docs/development/HANDOFF.md`](docs/development/HANDOFF.md).

---

## Where it stands

| | |
| --- | --- |
| Render agreement with PDF.js | **681 of 681** comparable pages, across 285 reference sets |
| Document formats read | **17** — PDF, OOXML, legacy Office, OpenDocument, EPUB, HTML, Markdown, CSV, RTF, text, ADF |
| Tests | 1,300+ Rust lib, 370+ desktop reader, 200+ integration, 950 TypeScript |
| Hostile input | 3,739 damage cases and 10 structural attacks, none panicking or exceeding budget |
| Hosts | desktop, headless image buffer, browser, Android, iOS *(iOS never built — needs macOS)* |
| Advisories | 0 npm; 2 Rust, both triaged and unreachable from document input |

"Measured" throughout this project means checked against something outside the
repository — a reference renderer, a file a real producer wrote, a running
device. A passing test is not evidence that a page rendered correctly, and the
distinction is kept deliberately.

---

## Direction

**One engine, in Rust.** `irondocuments-rs/` is the single source of truth. The
24k-line `irondocuments.ts` is the legacy reference implementation: it is
maintained and shipped, but capability is not added to it, and long term the
npm package should be backed by Rust compiled to WASM.

**The wedge is footprint, reach and agent-native output.** A single static
binary with no runtime, reaching edge, serverless and browser; a document
available as queryable structure rather than only as pixels; JSON-LD ontology
and MCP for agents to discover and drive.

**Rendering is judged against PDF.js, and that is a floor rather than a
ceiling.** Agreement on every page means agreement with one renderer's choices,
including its own approximations. It is a strong practical reference, not ground
truth.

## Compatibility

ADF is the native editable format for the first release. Prose, workbooks,
slides, and PDF annotation overlays save as `.adf`. The
[support matrix](docs/implementation/SUPPORT_MATRIX.md#first-release-scope)
records the supported editing and exchange paths. The proposed `.adoc` and
separate spreadsheet extensions are deferred.

The published `irondocuments` TypeScript package is in maintenance mode.
Existing import paths and public APIs continue to ship. Add new capabilities
in Rust and expose them through the CLI, MCP, or WASM as appropriate. Migrate
callers to those interfaces as equivalent operations become available. A
future WASM-backed package needs a versioned migration path for existing
TypeScript callers.

Existing aPDF files continue to use the legacy reader. Preserve the
`%aPDF-1.0` and `%aPDF-1.1` signatures, the `.apdf` extension, and the
`apdf-*` MCP tool names. ADF and aPDF have separate on-disk formats.

---

## Next

Ordered by evidence rather than by appetite. The counts come from
`what_the_corpus_declines`, which walks a directory of documents and tallies
every construct the engine turns down.

### Measurement gaps

- [ ] **iOS has never been built or run.** The code paths exist; nothing has
      executed them. Needs macOS.
- [ ] Non-PDF formats and the ADF container are covered by their test suites and
      by 111 real-producer files, but not by a corpus at the scale the PDF path
      enjoys.
- [ ] Only two producers, and only on Windows. Nothing here has met a document
      written by Google Docs, Apple Pages, or an older Office than the one
      installed.

**What the real-producer files have been worth so far.** Writing one document
out of Office in every format it supports and diffing the readers against each
other has found **over forty defects** that fixtures written in this repository
could not: a parser panic on a multi-byte character, a spreadsheet number
reported to seventeen digits, several style-inheritance gaps, off-by-one walks
through the legacy `.doc` list definitions, speaker notes attached to the wrong
slide, dates reported as their serial number, an error code reported as zero,
tracked deletions read as text, hidden text and comments read as content, notes
and text boxes dropped entirely, and table styles ignored.

The rule the technique rests on: **a document saved in several formats must read
back the same.** Where two readers differ, at least one is wrong, and no ground
truth is needed to know that.

**Two producers, not one.** Every file above came out of Microsoft Office, so
the comparison was only ever between *formats*. Converting the same documents
with LibreOffice added the missing axis and immediately found nine more
defects, including one that had never been exercised at all: the `.ppt` reader
took the document container from the wrong field of the `UserEditAtom`, and
only ever worked because PowerPoint writes zeros there. A rule written from a
specification and never run against the producer it describes has not been
tested. Calibre and LibreOffice also gave EPUB its first real-producer files,
which found that the reader ignored the stylesheets an EPUB carries inside
itself -- text lost, and a way past the hidden-text scan.

Not every difference is a defect: a converter loses things of its own, and each
one has to be read out of the file before it is attributed. LibreOffice's EPUB
export writes headings as paragraphs and bullets as `<ol>`; Calibre flattens
nested lists. Those are recorded, not fixed.

**A third oracle, needing no second implementation.** Render a document to
Markdown, read that Markdown, render it again: any difference is something the
writer emits and the reader does not understand. Markdown is the form this tool
most often hands to a caller, so a caller reading it back should get the
document rather than an approximation. The check found footnotes and inline
HTML unreadable by our own reader, and two places where the writer emitted
whitespace that re-rendering did not reproduce. 107 of 111 real-producer files
now render identically twice over; the four that do not differ only in blank
lines between adjacent lists, which Markdown cannot keep apart.

Applied to the HTML writer it found five more, and one of them was a plain
reading defect rather than a matter of fidelity: a paragraph holding only a
picture was dropped for having no text in it, so any HTML with a standalone
figure lost the figure — the same rule that had already cost four other
readers theirs, with this one left behind when they were fixed. The others
were footnotes, `<section>` divisions, the `<aside>` beside a slide, a
`<figure>`'s pairing of picture and caption, and an explicit page break: all
written by this tool and none read by it. 110 of 111 files now survive that
round trip.

Applied to the two remaining surfaces it gave one clean result and one defect.
Every one of the 111 documents comes back from **ADF** identical in both
renderings and in its assets, which is the answer an archival format wants;
the check is kept as a test over the corpus rather than over a hand-built
document, since the constructs nobody thinks to hand-build are the ones real
producers write. **JSON** failed on the first document: the block model is an
internally tagged enum, which has nowhere to put a sequence with no name, so a
document containing a quotation could not be serialised at all — and every
consumer of the model as JSON would have hit that.

**A fourth oracle: conservation.** A retrieval pipeline never sees the
document, only the chunks, so a word that falls between two of them cannot be
retrieved, cited or quoted — and nothing downstream can tell it is missing.
Asserting that every word of every corpus document lands in some chunk, at four
chunk sizes, found five defects in the path between the model and the page:
fragments joined with a space that broke `H2O` into `H 2 O` and made it
unfindable, that same join running across a page boundary, a table inside a
cell laid out and then discarded, footnote text on no page at all, and a
picture's alt text — the only words a picture has — in the extracted text and
nowhere else. None was visible from any comparison of readers, because they all
sit downstream of reading.

The same question asked of **search** — every word a document holds must bring
back at least one result — found that the scan walked each section's body
blocks and nothing else. A spreadsheet's sheet names and a deck's slide titles,
the first thing anyone would type, could not be found at all; nor could the
notes beside a slide, nor a footnote's text. A word present and unfindable is
worse than one absent, because the answer comes back confidently empty.

Asked end to end — every line `search` hands over must verify as `matched` at
the locator `search` gave for it — it found the cost of that fix: the new hits
carried a locator that already meant something else, and `verify` does not
answer "I cannot tell". Asked about a slide's title at block zero it found the
first body block recorded there and reported the source as *edited since
import*, which is a claim about the document's history and was false. There is
now one index space for everything quotable, and provenance records all of it:
2,153 citations verify where the body alone offered 479.

**Agreement is not correctness.** A differential between readers is blind to
anything they all get wrong together, and no amount of extra formats or extra
producers can see past that — only new content can. The first fixture built to
provoke it (merged cells across and down, a table inside a cell, a captioned
picture, and run properties that carry meaning) found six more defects, one of
them invisible by construction: every reader read sub- and superscript
correctly and the Markdown writer threw them away, so `H<sub>2</sub>O` came
back as `H2O` in all eight files at once. The others were figures dropped
because the paragraph holding one has no text in it, a merged cell's blank
padded onto the end of its row instead of the column it covers, and a picture's
bytes left behind a header nobody followed.

**Injection scan: white-on-white and same-colour-on-fill detection now covers
`.docx`, HTML, `.odt`, `.odp`, `.rtf`, and `.doc`.** The question is never "is
this white" but "is this the colour of what it sits on", so every reader follows
shading at every level the format states — run, paragraph, style, cell, table
template, frame/shape, and slide/page background — and leaves runs over unknown
non-solid fills (gradients, bitmaps, hatches, unparsed text boxes) unjudged:

- `.odt` & `.odp` (`src/formats/odf/mod.rs`): tracks `fo:background-color`,
  `draw:fill` / `draw:fill-color`, `<style:background-image>` (non-empty `href`),
  `<table:table-template>` parts & banding, master/slide drawing-page fills, and
  footnote page surfaces.
- `.rtf` (`src/formats/rtf.rs`): tracks `\chcbpat`/`\cb`/`\chcfpat`/`\chshdng`,
  `\highlight`, `\cbpat`/`\cfpat`/`\shading`, stylesheet shading, `\clcbpat*` /
  `\clcfpat*` / `\clshdng*` across leading and trailing `\trowd` definitions, and
  defers on `{\*\background ...}` custom page backgrounds.
- `.doc` (`src/formats/legacy/sprm.rs`, `src/formats/legacy/doc.rs`): decodes
  `sprmCShd` / `sprmCShd80` / `sprmCHighlight`, `sprmPShd` / `sprmPShd80`
  (including stylesheet inheritance), and `sprmTDefTableShd*` / `sprmTSetShd*` /
  `sprmTTableShd` cell fills while leaving unparsed OfficeArt text boxes unjudged.
- Footnotes are now included in both `flag_unreadable_text` and
  `SemanticDoc::hidden_text()` alongside `strip_hidden`.

Verified by `tests/white_on_white.rs` and `tests/hidden_text_recall.rs`: 100%
recall on `shaded.{docx,odt,rtf,doc}` and `invisible.{docx,odt,rtf,doc}` (both
Word and LibreOffice exports) with **0 false positives** across all 38 clean
`.odt`/`.odp`/`.rtf`/`.doc` fixtures (including styled table headers, dark
paragraphs, and slide decks).

### Render engine

- [x] Alpha (non-`/Luminosity`) soft masks — **6** occurrences in 304 documents.
      Implemented in `src/engine.rs` (`SoftMaskKind::Alpha`, reading fill/stroke
      alpha, image `/SMask`/alpha + op `ca`, and `/TR` transfer functions).
- [x] Strokes inside a masked group — **4** occurrences in 304 documents. Both
      strokes inside masked transparency groups and direct page strokes under an
      active soft mask are clipped cleanly to mask regions via exact polyline
      clipping (`src/shading.rs` + `src/engine.rs`), without double-stroking
      shared grid seams.
- [x] Text as a clipping path (`Tr` 4–7). Embedded Type 1, TrueType, CFF, Type 0
      CID, and Type 3 glyph outlines (plus standard-14 substitutes where present)
      are lazily extracted into device-space `RenderOp::Clip` polygons on `ET`,
      and `apps/reader/src/canvas.rs` clips images, fills (including shading
      bands), and strokes to arbitrary multi-contour polygon clips with holes;
      unresolvable fonts retain the safe image-decline fallback.
- [x] Annotation appearance streams — visible `/AP /N` normal appearance streams
      (direct Form streams and `/AS` / `/V`-keyed subdictionaries for checkboxes
      and widgets) are now aligned via ISO 32000-1 §12.5.5 (`BBox` + `Matrix` →
      `Rect`, shifted into the page's visible box) and painted on top of page
      content in `src/engine.rs`, with `/AcroForm /DR` default-resource merging,
      stamp/widget texture extraction in `extract_page_textures`, `Hidden` /
      `NoView` / `Popup` filtering, and translucent alpha softening for opaque
      `/BM /Multiply` `Highlight` annotations on `src-over` painters.

### Agentic surface

The CLI and its JSON-LD ontology are now pinned to each other by
`tests/agent_surface.rs`: the ontology must list exactly the commands the binary
has and exactly the formats the build reads, and a command claiming to take any
document must actually take one. An agent has no way to tell a stale description
from an accurate one, so the description is tested rather than maintained.


- [x] Table reconstruction beyond bordered tables. Ported `run_content`'s
      exact text-matrix advancement, `TextState` (`Tc`/`Tw`/`Tz`), measured
      glyph widths, and `TJ` column-gap splitting (`>= 1 em`) into PDF text
      extraction (`engine.rs`); hardened `columns_from_vlines` to require
      vertical rule height coverage (`>= 65%`) so single-cell highlight fills
      never corrupt booktabs columns; and added whitespace-aligned borderless
      and semi-bordered table reconstruction (`tables.rs`) handling fully
      borderless tables, single header-underline tables, shaded-header-bar
      tables, spanning super-headers, and tables embedded inside one column of
      a two-column page while rejecting two-column prose, bulleted/numbered
      lists, pseudocode line numbers, dot-leader TOCs, author/affiliation
      blocks, and displayed math equations. Measured on `demos/sample.pdf`
      (5/5 tables, 0 false positives — up from 3/5 with mangled columns) and
      `shannon1948.pdf` (5/5 tables across 54 pages including 3 borderless
      tables, 0 equation false positives).
- [x] Figure and caption linking. PDF pages link captions to images by
      position (`figures.rs`); the caption reader keeps chapter numbers
      (`Figure 2-1`, `Table 2.1`), reads Springer's unpunctuated bold labels
      and Wiley's `FIGURE 1 |`, and refuses sentences that mention a figure.
      Across the 540 PDFs here, images with a caption went from 1,167 to
      1,535 and labels repeated within a document from 1,696 to 695.
      Word (`.docx`) and OpenDocument (`.odt`/`.odp`) readers now link
      `Caption`-family paragraphs (including `basedOn` / `parent-style-name`
      inheritance, LibreOffice's `Illustration`/`Table` styles and native
      inline caption frames, `<w:tblCaption>`, and `<table:title>`) onto
      `Block::Figure { caption }` and `Table.caption`, and the typesetter
      renders both figure and table captions.
- [x] Optional OCR behind a feature flag, keeping the default build pure Rust
      with no heavy ML dependency. Scanned-page detection (including scans
      wrapped inside Form XObjects), pure-Rust decoding of embedded PDF scan
      images (JPEG, JPEG 2000, CCITT G3/G4, JBIG2 with globals, Indexed,
      DeviceGray/RGB/CMYK, `/Decode [1 0]`, 64 MP pixel cap), pure-Rust PNG
      encoding, `apply_ocr_results`, and the `OcrBackend` / `ImageOcrBackend`
      traits ship in the default build with zero extra dependencies; `--features ocr`
      pulls only lightweight `ureq` (dropping the redundant `image` and `fax`
      crates) to enable `TesseractCli` (with language-arg validation),
      `HttpOcrBackend` (PaddleOCR/EasyOCR `/ocr`), `VlmOcrBackend` (OpenAI-compatible
      `/v1/chat/completions`), `irondoc ocr` (`--pages`, `--force`, `--format text|json|markdown`),
      and the NS-ONTO-001 declared `ocr` MCP tool with host-pinned SSRF protection
      (`OcrServerConfig`).
- [x] Prompt-injection filtering of hidden and off-page text. Added a
      configurable `InjectionPolicy` (`allow` | `warn` | `strip` | `block`, plus
      configurable `min_font_size`, `off_page_margin`, and per-reason toggles
      for `Hidden`, `OffPage`, and `TinyText`) wired through
      `Document::scan_with_policy` / `sanitized_with_policy` /
      `apply_injection_policy`, `agent_ops::extract_with_injection_policy`,
      CLI `--injection-policy`, and MCP `injection_policy` (with host-level
      floor clamping via `enforce_at_least` so clients cannot loosen a
      server-configured policy).
- [x] A tighter, configurable bound for untrusted input. Threaded
      `ResourceLimits` (`default` and `strict` presets plus per-dimension
      overrides) end-to-end through `ZipArchive` (enforcing actual cumulative
      inflated bytes as well as declared headers, defeating lying-header ZIP
      bombs), `Ole2` (`max_ole_stream_bytes`), all format parsers
      (`ooxml`, `odf`, `epub`, `legacy`), PDF page-tree fast-fail
      (`from_bytes_with_max_pages`), the typesetter (`typeset_with_max_pages`
      bounding both prose and multi-page tables with `truncated` signaling),
      `Document::open_with_limits`, CLI (`--limits`, `--max-input-bytes`,
      `--max-zip-entries`, `--max-zip-entry-bytes`,
      `--max-zip-uncompressed-bytes`, `--max-ole-stream-bytes`, `--max-pages`),
      and MCP (per-request `limits` clamped to the server host ceiling via
      `clamp_to`).

---

## Waiting on a decision

These are the owner's, not the engine's.

- [ ] **Rotate the exposed OTEL token.** Verified 2026-09-01: the repository is
      clean. `.env.example` has a single commit and it contains placeholders
      only; no tracked file carries a bearer token or a real collector endpoint.
      The exposure predates the history rewrite — and rewriting history does not
      un-publish what forks, clones and caches already took. Rotation at the
      collector is the only thing that closes it, and nothing in this repository
      can do it.
- [ ] **Branch protection on `master`.** There is none, and the choice of rule
      is the decision — requiring pull requests changes a solo maintainer's
      workflow, while blocking force-pushes and deletions costs nothing. Both
      are one command:

      ```bash
      # Minimal: prevent history rewrites and accidental deletion.
      gh api -X PUT repos/nervosys/IronDocuments/branches/master/protection \
        -F required_status_checks=null \
        -F enforce_admins=false \
        -F required_pull_request_reviews=null \
        -F restrictions=null \
        -F allow_force_pushes=false \
        -F allow_deletions=false
      ```
- [ ] **Is a FIPS-capable build a product requirement?** Assessed in
      [`docs/development/FIPS_ASSESSMENT.md`](docs/development/FIPS_ASSESSMENT.md):
      only two primitives have to move, but a validated module is a native
      dependency that does not build for WASM — so it costs the footprint and
      reach this project positions itself on. The decision is whether a buyer
      is asking.

---

## Constraints worth knowing

- **`irondocuments.ts` is one file by design**, with CRLF line endings; use `.cjs`
  helper scripts for programmatic edits, since `package.json` sets
  `"type": "module"`.
- **Real Office fixtures are gitignored** at `irondocuments-rs/tests/fixtures/`,
  because Office stamps the author's name into every file it writes. Tests that
  use them skip when they are absent — which means an empty directory looks
  exactly like a passing suite. Regenerate them with Office COM automation when
  the format readers change.
- **The render corpus is not in the repository.** It is the maintainer's own
  documents, referred to by kind rather than by name.
