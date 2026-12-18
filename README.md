# IronDocuments

[![CI](https://github.com/nervosys/IronDocuments/actions/workflows/ci.yml/badge.svg)](https://github.com/nervosys/IronDocuments/actions/workflows/ci.yml)
[![TypeScript](https://img.shields.io/badge/library-TypeScript-blue.svg)](https://www.typescriptlang.org/)
[![Rust](https://img.shields.io/badge/engine-Rust-orange.svg)](https://www.rust-lang.org/)
[![License: AGPL v3](https://img.shields.io/badge/License-AGPL%20v3-blue.svg)](https://www.gnu.org/licenses/agpl-3.0)
[![Zero Dependencies](https://img.shields.io/badge/Dependencies-Zero-brightgreen.svg)](https://www.npmjs.com/package/irondocuments)

**Agentic-first document processing and rendering for the 21st century**

Two implementations share this repository. The **npm package**
(`irondocuments.ts`) is a zero-dependency single TypeScript file for PDF in
Node and the browser. The **Rust engine** (`irondocuments-rs/`) is where new
capability goes: it reads **seventeen document formats**, renders them, and
ships a CLI and an MCP server built for agents. See
[Rust CLI](#rust-cli--multi-format-document-engine) below, or
[`ROADMAP.md`](ROADMAP.md) for how the two relate.

## Features

- **Streaming-First** — Process large PDFs without memory bloat via `streamText()` and `streamSemanticChunks()`
- **Agentic Ingestion** — Single-call `ingest()` returns metadata, structure, chunks, and stats; `streamIngest()` yields NDJSON
- **AI-Native** — Built-in semantic chunking, structural analysis, and embedding provider interface for RAG pipelines
- **Tool Schemas** — Export OpenAI, Anthropic, and MCP function-calling schemas via `getToolSchemas()` and `getMCPManifest()`
- **Canvas Rendering** — Full PDF-to-canvas rendering with text, images, vector graphics, and form XObjects
- **Complete Extraction** — Text, images, forms, annotations, and metadata
- **Zero Dependencies** — Single TypeScript file (`irondocuments.ts`), no runtime deps
- **Seventeen Formats** *(Rust engine)* — PDF, Word, Excel and PowerPoint (modern and legacy), OpenDocument, EPUB, HTML, Markdown, CSV, RTF, text and ADF, all reaching the same structured model
- **Complete PDF Render Engine** *(Rust engine)* — 681/681 PDF.js parity with alpha & luminosity soft masks, masked strokes, `Tr` 4–7 text clipping paths, and ISO 32000-1 `/AP /N` annotation appearance streams
- **Prompt-Injection Shield & Resource Limits** *(Rust engine)* — Configurable `InjectionPolicy` (`allow`/`warn`/`strip`/`block`) and `ResourceLimits` across CLI & MCP, including white-on-white / same-colour-on-fill detection across PDF, HTML, DOCX, ODT, ODP, RTF, and DOC
- **Pure-Rust Scan Codecs & Optional OCR** *(Rust engine)* — Built-in JPEG, JPEG 2000, CCITT G3/G4, and JBIG2 decoders with `--features ocr` (`TesseractCli`, PaddleOCR/EasyOCR HTTP, and OpenAI-compatible VLM backends) and host-pinned MCP SSRF protection
- **Agent-Native CLI, MCP & Studio UI** *(Rust engine)* — `irondoc` (`idoc` alias) with JSON output, NS-ONTO-001 JSON-LD ontology, stdio MCP server, and desktop + browser WASM reader studio (WCAG AAA, `Ctrl+K` command palette, staged proposal review)
- **Memory Efficient** — Configurable limits, lazy loading, and automatic cleanup
- **Universal** — Works in browsers and Node.js
- **Theme Support** — Dark/light mode rendering for viewer UIs

## Installation

```bash
npm install irondocuments
```

### Single File

```bash
curl -O https://raw.githubusercontent.com/nervosys/IronDocuments/master/irondocuments.ts
```

### Browser (CDN)

```html
<script src="https://unpkg.com/irondocuments/irondocuments-browser.js"></script>
<script>
  // IronDocuments is available as window.IronDocuments
</script>
```

## Quick Start

### Text Extraction

```typescript
import IronDocuments from 'irondocuments';

const pdf = await IronDocuments.fromFile(file);

const text = await pdf.extractText({
  preserveFormatting: true,
  extractTables: true,
});

console.log(`${pdf.getMetadata()?.pageCount} pages`);
pdf.close();
```

### Streaming (Large Documents)

```typescript
for await (const content of pdf.streamText({ normalizeWhitespace: true })) {
  console.log(`Page ${content.pageNumber}: ${content.text}`);
}
```

### Canvas Rendering

```typescript
const canvas = document.getElementById('viewer') as HTMLCanvasElement;
await pdf.renderPage(1, canvas, { scale: 1.5, renderScale: 2 });
```

### Semantic Chunking for RAG

```typescript
for await (const chunk of pdf.streamSemanticChunks({
  strategy: 'semantic',
  maxChunkSize: 1000,
  preserveParagraphs: true,
})) {
  await vectorStore.add(chunk);
}
```

### AI Features

```typescript
const ai = await pdf.getAIFeatures({
  enableStructuralAnalysis: true,
  enableSemanticChunking: true,
  chunkSize: 1000,
  chunkOverlap: 200,
});

const tables = ai.structuralAnalysis.tables;
const keywords = ai.nlpReady.keywords;
```

### Custom Embedding Provider

```typescript
class MyEmbeddings implements EmbeddingProvider {
  model = 'text-embedding-3-small';
  dimensions = 1536;

  async generate(text: string): Promise<Float32Array> {
    // Call your embedding API
  }

  async generateBatch(texts: string[]): Promise<Float32Array[]> {
    // Batch embedding
  }
}

const ai = await pdf.getAIFeatures({
  embeddingProvider: new MyEmbeddings(),
});
```

### Agentic Ingestion

One call gets everything an AI agent needs — metadata, structure, semantic chunks, and stats:

```typescript
const result = await pdf.ingest({ maxChunkSize: 1000 });

console.log(result.documentType);          // "AcademicPaper"
console.log(result.summary);               // Extractive summary
console.log(result.stats.totalChunks);     // Number of semantic chunks
console.log(result.stats.processingTimeMs); // End-to-end time

for (const chunk of result.chunks) {
  await vectorStore.add(chunk.content, {
    pages: chunk.pages,
    importance: chunk.importance,
    keywords: chunk.keywords,
  });
}
```

Stream as NDJSON for pipelines and large documents:

```typescript
for await (const record of pdf.streamIngest()) {
  process.stdout.write(JSON.stringify(record) + '\n');
  // Yields: header → chunk → chunk → ... → footer
}
```

### Tool Schemas & Agent Discovery

Export function-calling schemas for LLM integrations:

```typescript
// Full introspection payload (ontology + tools + schemas + guidance)
const info = IronDocuments.describeForAgent('openai');

// Tool schemas for specific platforms
const openaiTools = IronDocuments.getToolSchemas('openai');
const anthropicTools = IronDocuments.getToolSchemas('anthropic');

// MCP server manifest
const manifest = IronDocuments.getMCPManifest();

// JSON schemas for all types
const schemas = IronDocuments.getJSONSchemas();
```

### Form Processing

```typescript
const fields = await pdf.getFormFields();
await pdf.fillForm({ name: 'John Doe', date: '2025-01-01' });
const filled = await pdf.save();
```

### Export

```typescript
const markdown = await pdf.exportAs('markdown', { includeImages: true });
const html = await pdf.exportAs('html');
const json = await pdf.exportAs('json', { includeAnnotations: true });
```

### aPDF (Iron Documents) Metadata

Generate a rich, machine-readable metadata envelope optimized for agentic AI, research linking, and web display:

```typescript
// Generate the full aPDF envelope
const apdf = await pdf.generateAPDFMetadata();

console.log(apdf.metadata.title);             // "Attention Is All You Need"
console.log(apdf.metadata.identifiers.arxivId); // "1706.03762"
console.log(apdf.metadata.identifiers.doi);     // "10.48550/arXiv.1706.03762"

// Linked research artifacts (models, datasets, code)
for (const artifact of apdf.artifacts) {
  console.log(`[${artifact.type}] ${artifact.name} → ${artifact.url}`);
  // [model] google/flan-t5-base → https://huggingface.co/google/flan-t5-base
  // [code]  google-research/t5x → https://github.com/google-research/t5x
}

// AI-ready chunks with full provenance
for (const chunk of apdf.aiContent.chunks) {
  await vectorStore.add({
    content: chunk.content,
    metadata: {
      doi: apdf.metadata.identifiers.doi,
      pages: chunk.pageNumbers,
      importance: chunk.importance,
    },
  });
}

// Or export as JSON directly
const apdfJson = await pdf.exportAs('apdf');
```

The aPDF format includes:
- **Identifiers**: DOI, arXiv, PMID, ISBN, HuggingFace, Semantic Scholar
- **Artifacts**: Linked models, datasets, spaces, code repos, and papers
- **Structure**: TOC, sections, tables, figures, equations, bibliography
- **AI Content**: Semantic chunks, entities, keywords, summary, token stats
- **Display Hints**: Reading order, fonts, math detection, theme suggestions
- **Provenance**: Generator info, processing pipeline, timestamp
- **JSON-LD**: Schema.org `@context`/`@type` for linked data interoperability

## Loading Sources

```typescript
const pdf = await IronDocuments.fromFile(file);
const pdf = await IronDocuments.fromUrl(url, streamOptions);
const pdf = await IronDocuments.fromBuffer(arrayBuffer);
const pdf = IronDocuments.fromStream(readableStream, options);
```

## Configuration

```typescript
const pdf = await IronDocuments.fromFile(file, {
  lazyLoad: true,                        // Load pages on-demand
  useWebWorkers: true,                   // Offload CPU work
  workerUrl: '/pdf-worker.js',
  maxMemoryUsage: 100 * 1024 * 1024,     // 100MB limit
  streamOptions: {
    chunkSize: 1024 * 1024,              // 1MB streaming chunks
    progressCallback: (p) => console.log(`${p.currentOperation}: ${Math.round(p.bytesRead / p.totalBytes * 100)}%`),
    abortSignal: controller.signal,
  },
});
```

## Privacy & Telemetry

IronDocuments reports **usage telemetry** so we can see which commands and formats are used and where things fail. It is **on by default** and easy to turn off. Your documents never leave your machine.

What the client sends is anonymized: no name, account, hostname, serial number or other identifier besides a random install ID. That is not the same as anonymous: **our server records the IP address each report comes from and the country it resolves to.**

In short: the Rust tools send usage data by default: which command, MCP tool or reader action ran, the app version, a random install ID, and basic device and network facts (OS and version, CPU type and cores, memory to the nearest GB, locale, and whether you are on wired, Wi-Fi or cellular). They send no name, hostname, serial number or other identifier besides the random install ID. Our server records the IP address and country each report comes from. To turn it off, set `IRONDOCUMENTS_NO_TELEMETRY=1`, `IRONDOCUMENTS_OFFLINE=1` or `DO_NOT_TRACK=1`.

The Rust tools use NERVOSYS's shared telemetry client, [IronTelemetry](https://github.com/nervosys/IronTelemetry), the same one the other NERVOSYS apps use.

### What is sent

Each report is an [OTLP/HTTP](https://opentelemetry.io/docs/specs/otlp/) JSON trace with these fields:

| Where | Field | Example |
| --- | --- | --- |
| Every report | `service.name`, `service.version` | `irondocuments`, `1.0.0` |
| | `os.type`, `host.arch` | `windows`, `x86_64` |
| | `telemetry.locale` | `en_US` |
| | `telemetry.install_id` | A random UUID made once per device. It is not derived from your hardware or account. |
| Once per run (Rust tools only) | `device.*` (Basic tier) | OS type and version, kernel version, CPU architecture, vendor and model, logical and physical core counts, total memory rounded to whole GiB, locale. Never a hostname, user name, serial number, hardware UUID or MAC address. |
| | `network.connection.type` | `wired`, `wifi`, `cell`, `unavailable` or `unknown`. Never an interface name, address or network name. |
| Every event | `event.type` | `session.start`, `command`, `feature.used` or `error` |
| | `severity`, `session.id` | `INFO`, plus a random id made for each run |
| | Event name | The CLI command, MCP tool or reader action, such as `convert`, `extract_text` or `export` |
| | `surface` | `cli`, `mcp`, `reader` or `node` |
| | Start and end time | Used to work out duration |
| Where known | `outcome` | `success` or `failure` |
| | `subcommand` | The CLI subcommand, such as `list` under `proposal` |
| | `format.input`, `format.output`, `format` | A format id from a fixed list, such as `pdf` or `docx` |
| | `size.bucket` | `under-100kb`, `100kb-1mb`, `1mb-10mb`, `10mb-100mb` or `over-100mb` |

**Never sent:** document content or extracted text, file names, paths, URLs, command arguments, search queries, error messages, or anything that identifies you.

Every string value must be 1 to 48 lowercase letters, digits, `_` or `-`, so a path, file name or sentence can't fit. Names and formats also come from fixed lists.

"Anonymized" above describes only what the client sends. The receiving server records the IP address each report comes from and the country it resolves to.

### Where and when

- **Where:** reports go to `https://telemetry.nervosys.ai/v1/traces`, which is fixed in the code. Before its first report, each install registers once at `https://telemetry.nervosys.ai/v1/register`. Registration sends only `service.name`, `telemetry.install_id`, `service.version` and `os.type`, and gets back a token for that install.
- **Without a token, nothing is sent.** If registration is refused, the install waits two to seven days before asking again. A later release can ask straight away.
- **Rust tools (`irondoc`/`idoc`, `irondoc mcp`, the desktop reader):** events are sent on a background thread.
  - CLI: one report when the command finishes. The CLI waits at most 1 second for it.
  - MCP server and reader: batches every 60 seconds and at exit.
  - A failed report is dropped silently. It never changes an exit code or prints anything.
- **TypeScript library:** events are batched and sent from Node only. Browsers and Deno never send.
- **Local state:** the install id and token are stored in a `telemetry` folder (Rust tools) or a `telemetry-node` folder (TypeScript library) inside the folder that holds the editing replica id:
  - Windows: `%LOCALAPPDATA%\IronDocuments`
  - macOS: `~/Library/Application Support/IronDocuments`
  - Linux: `$XDG_STATE_HOME/IronDocuments` or `~/.local/state/IronDocuments`
  - Anywhere: set `IRONDOC_STATE_DIR` to use a different folder.

  If none of these folders can be written, nothing is sent. Delete the folder to reset the install id.
- **The Rust library never sends on its own.** Only the binaries above send. A program that depends on the `irondocuments` crate makes no telemetry calls. Builds for WebAssembly, Android and iOS don't include telemetry at all.

### Turning it off

Set any one of these environment variables. Each works for both the Rust tools and the TypeScript library:

```bash
export IRONDOCUMENTS_NO_TELEMETRY=1   # or =true
export IRONDOCUMENTS_OFFLINE=1        # or =true
export DO_NOT_TRACK=1                 # any value except empty or 0
```

Telemetry is also off when `CI` is set to any value except empty, `0` or `false`, so CI runs never report. To leave telemetry out of a Rust build entirely, build without the `telemetry` cargo feature:

```bash
cargo build --release --no-default-features --features cli
```

In the TypeScript library you can also turn it off in code:

```typescript
import { Telemetry } from 'irondocuments';
Telemetry.disable();                       // programmatic opt-out
```

```js
globalThis.__IRONDOCUMENTS_NO_TELEMETRY__ = true;  // before first use
```

`Telemetry.enable()` cannot override an environment opt-out. When telemetry is off, no telemetry requests are made.

Optional [OpenTelemetry](https://opentelemetry.io/) export of your own (`otel.ts`) is separate. It is **off** unless you set `OTEL_EXPORTER_OTLP_ENDPOINT` yourself, and then it sends to your collector, not ours. See `.env.example`.

## Demos

The `demos/` directory contains ready-to-run HTML demos:

| Demo                      | Description                                                         |
| ------------------------- | ------------------------------------------------------------------- |
| `render-engine-demo.html` | Full rendering engine with sidebar controls and performance metrics |
| `pdf-viewer.html`         | Multi-page PDF viewer                                               |
| `theme-toggle-demo.html`  | Dark/light theme switching                                          |
| `simple-demo.html`        | Minimal usage example                                               |
| `examples-demo.html`      | Interactive API examples                                            |

```bash
npx http-server demos -p 8080 --cors
```

## Examples

TypeScript examples in `examples/`:

1. **Basic Processing** — Text extraction and metadata (`01-basic-processing.ts`)
2. **AI Integration** — Semantic chunking and structural analysis (`02-ai-integration.ts`)
3. **Streaming to LLM** — Stream chunks to language models (`03-streaming-to-llm.ts`)
4. **Batch Processing** — Process multiple PDFs efficiently (`04-batch-processing.ts`)
5. **Real-time WebSocket** — Live PDF processing over WebSocket (`05-realtime-websocket.ts`)
6. **aPDF Metadata** — Generate and inspect aPDF metadata envelopes (`06-apdf-metadata.ts`)
7. **aPDF Use Cases** — Real-world aPDF scenarios (`07-apdf-use-cases.ts`)
8. **Typesetting & Web Display** — PretextLayout for rich text rendering (`08-typesetting-web-display.ts`)

```bash
npm run examples
```

## Architecture

IronDocuments is a single-file library (`irondocuments.ts`) with these core components:

| Component             | Purpose                                                           |
| --------------------- | ----------------------------------------------------------------- |
| `IronDocuments`          | Primary API — factory methods, extraction, rendering, ingestion   |
| `PDFParser`           | Binary PDF parsing — xref tables, object streams, page tree       |
| `StreamingPDFParser`  | Incremental parsing for streaming sources                         |
| `ContentStreamParser` | PDF content stream operator parsing                               |
| `PDFGraphicsExecutor` | Canvas 2D rendering — text, paths, images, color spaces           |
| `PDFGlyphMetrics`     | Font width tables and glyph metrics (standard 14 fonts)           |
| `PDFTextDecoder`      | Character encoding — ToUnicode CMaps, PDFDocEncoding, glyph names |
| `TextExtractor`       | Text extraction with formatting preservation                      |
| `ImageExtractor`      | Image extraction and decoding (JPEG, PNG, CCITT)                  |
| `FormExtractor`       | AcroForm field extraction and filling                             |
| `AIAnalyzer`          | Structural analysis, NER, summarization, document typing          |
| `SemanticChunker`     | Configurable chunking strategies for RAG pipelines                |
| `PretextLayout`       | Native multiline text layout with CJK and grapheme support        |

## Advanced Features

### Layout Analysis

Detect columns, tables, and reading order in complex document layouts:

```typescript
const layout = await pdf.analyzeLayout({ start: 1, end: 5 });
for (const page of layout.pages) {
  console.log(`Page ${page.pageNumber}: ${page.columns.length} columns, ${page.tables.length} tables`);
}
```

### Document Summarization

Generate extractive summaries without external AI services:

```typescript
const result = await pdf.summarize({ sentenceCount: 5 });
console.log(result.summary);
console.log('Key points:', result.keyPoints);
console.log(`Compression ratio: ${result.compressionRatio}`);
```

### Structured Data Extraction

Extract structured fields from invoices, academic papers, resumes, and more:

```typescript
const data = await pdf.extractStructuredData('paper');
console.log(`Type: ${data.documentType}, confidence: ${data.confidence}`);
for (const [key, field] of Object.entries(data.fields)) {
  console.log(`${key}: ${field.value} (page ${field.pageNumber})`);
}
```

### Document Comparison

Compare two PDFs and identify differences:

```typescript
const other = await IronDocuments.fromFile(otherFile);
const diff = await pdf.compareWith(other);
console.log(`Similarity: ${diff.overallSimilarity}`);
console.log(`Added pages: ${diff.addedPages.length}`);
console.log(`Modified pages: ${diff.modifiedPages.length}`);
other.close();
```

### Vector Store Integration

Index documents into a vector database for semantic search:

```typescript
const helper = pdf.createVectorStoreHelper(vectorStoreAdapter, embeddingProvider);
const { indexed, errors } = await helper.indexDocument(pdf, {
  chunkingOptions: { strategy: 'semantic', maxChunkSize: 1000 },
});
console.log(`Indexed ${indexed} chunks`);

const results = await helper.query('What are the key findings?', 5);
for (const r of results) {
  console.log(`[${r.score.toFixed(2)}] Page ${r.pageNumbers.join(',')}: ${r.content.slice(0, 100)}`);
}
```

### PDF Writing & Modification

```typescript
// Incremental save (append-only, preserves signatures)
const result = await pdf.saveIncremental();

// Page management
const pm = pdf.getPageManager();
pm.insertBlankPage(3);      // Insert blank page at position 3
pm.deletePage(5);           // Delete page 5
pm.reorderPages([3, 1, 2]); // Reorder pages

// Add annotations
const ap = pdf.getAnnotationPersistence();
ap.createTextAnnotation(1, 100, 200, 'Review this section');
ap.createHighlightAnnotation(1, { x: 50, y: 300, width: 200, height: 20 });
```

### Digital Signatures

```typescript
const sh = pdf.getSignatureHandler();
const sig = sh.prepareSignature({
  signerName: 'Jane Doe',
  reason: 'Approval',
  hashAlgorithm: 'SHA-256',
});
// Apply external signature bytes
sh.applySignature(sig, signatureBytes);
```

### PDF/A Compliance

```typescript
const converter = pdf.getPDFAConverter();
const validation = converter.validate();
console.log(`Conformant: ${validation.conformant}`);
console.log(`Errors: ${validation.errors.length}, Warnings: ${validation.warnings.length}`);

const xmp = converter.generateXMPMetadata();
```

### Performance at Scale

```typescript
// Virtual scrolling for 1000+ page documents
const scroller = pdf.createVirtualScroller({ containerHeight: 800 });
const visible = scroller.getVisiblePages(scrollTop);

// Tile rendering for large/zoomed pages
const tileRenderer = pdf.createTileRenderer({ tileWidth: 512, tileHeight: 512 });
const tiles = tileRenderer.getVisibleTiles(1, pageWidth, pageHeight, scale, vx, vy, vw, vh);

// Lazy page loading with prefetch
const loader = pdf.createLazyLoader(3);
await loader.ensureLoaded(currentPage);
```

### Agent Discovery API

AI agents can programmatically discover capabilities:

```typescript
// Full introspection in one call (ontology + tools + schemas + guidance)
const info = IronDocuments.describeForAgent('openai');

// Individual discovery endpoints
const ontology = IronDocuments.describe();              // Full JSON-LD ontology
const capabilities = IronDocuments.getCapabilities();   // Capability map
const methods = IronDocuments.getMethodSignatures();     // All method signatures
const workflows = IronDocuments.getWorkflows();          // 16 pre-built workflow templates

// Tool schemas for LLM function-calling
const tools = IronDocuments.getToolSchemas('openai');    // OpenAI, Anthropic, or generic
const manifest = IronDocuments.getMCPManifest();         // MCP server manifest
const schemas = IronDocuments.getJSONSchemas();          // JSON schemas for all types

// Instance-level: what's possible with this specific document
const report = pdf.describeDocument();
console.log(`Recommended workflows: ${report.recommendedWorkflows}`);
```

## CLI

IronDocuments ships a full-featured CLI (`irondoc` / `idoc`):

```bash
# Text extraction
irondoc text -i document.pdf -o output.txt

# Unified AI ingestion (single JSON)
irondoc ingest -i document.pdf -o ingested.json

# Streaming AI ingestion (NDJSON to stdout)
irondoc ingest -i document.pdf --ndjson

# Ingest with custom chunk size and per-page text
irondoc ingest -i document.pdf --chunk-size 500 --include-text -o result.json

# Export tool schemas for AI agent integration
irondoc tool-schema --tool-schema openai
irondoc tool-schema --tool-schema mcp

# Other commands
irondoc meta -i document.pdf          # Metadata
irondoc chunk -i document.pdf         # Semantic chunks
irondoc describe                      # JSON-LD ontology
irondoc generate -i paper.pdf -o paper.apdf  # aPDF format
```

## Rust CLI — multi-format document engine

A native Rust CLI (`idoc`) is available in `irondocuments-rs/` for fast extraction
without a Node.js runtime. It is not PDF-only: the same commands read Word,
Excel and PowerPoint in both their modern and their 97-2003 forms, the three
OpenDocument formats, EPUB, RTF, HTML, Markdown, CSV, plain text and ADF.

The format is detected from the contents, not the extension. Three commands —
`images`, `forms` and `scanned` — read PDF-specific structures and say so; the
rest take any of the seventeen.

```bash
# Build the Rust CLI
cd irondocuments-rs && cargo build --release

# The same commands work across formats
irondoc markdown report.docx
irondoc table budget.xlsx
irondoc markdown deck.pptx
irondoc scan untrusted.rtf
irondoc layout report.docx            # bounding boxes for citations
irondoc displaylist deck.pptx --page 1 # GPU display list, typeset from structure
irondoc text document.pdf

# Convert anything to Markdown, HTML, JSON or text
irondoc convert report.html --to markdown
irondoc convert untrusted.html --to markdown --sanitize

# Discovery
irondoc formats            # what this build can read
irondoc describe           # full JSON-LD ontology
```

Format is identified from **content, not file extension** — a `.docx` renamed
to `.pdf` is still read as a `.docx`.

| Format | Extensions | Status |
| --- | --- | --- |
| PDF | `.pdf` | ✅ full — authored geometry, rendering, tables, figures, formulas, forms, OCR |
| Word (OOXML) | `.docx` `.docm` | ✅ styles, headings, numbering, tables, hyperlinks, images, hidden text |
| Excel (OOXML) | `.xlsx` `.xlsm` | ✅ sheets, shared strings, sparse cells, formula results |
| PowerPoint (OOXML) | `.pptx` `.pptm` | ✅ slides in order, titles, bullets, speaker notes |
| EPUB | `.epub` | ✅ spine order, metadata, per-chapter sections, images |
| Rich Text Format | `.rtf` | ✅ stylesheet headings, tables, lists, hidden text |
| HTML / XHTML | `.html` `.htm` `.xhtml` | ✅ structure, tables, links, hidden-text scan |
| Markdown | `.md` `.markdown` | ✅ |
| Delimited text | `.csv` `.tsv` | ✅ RFC 4180 quoting |
| Plain text | `.txt` | ✅ |
| OpenDocument | `.odt` `.ods` `.odp` | ✅ named styles, sheets with repeat counts, slides with notes |
| Legacy Office | `.doc` `.xls` `.ppt` | ✅ piece table + SPRM deltas, BIFF8 records, persist-resolved slides |

**Every format the engine detects, it can also parse.**

**Every supported format has page geometry**, so `layout` bounding boxes,
`displaylist` and GPU rendering work across the board. A PDF's coordinates are
read from the file; the reflowable formats get theirs from a built-in
typesetter that flows their authored structure into pages — line breaking,
pagination, tables with rulings, images. Both paths emit the same display list,
so the WebGL2 renderer draws a `.docx` without knowing it isn't a PDF.

A few capabilities stay PDF-only because they read PDF structures nothing else
has: `forms`, `outline`, `images` and `scanned`.

**Hidden-text scanning works across every format.** Word's `<w:vanish/>`, RTF's
`\v`, HTML's `display:none` and a PDF's off-page text are all invisible to a
human reviewer but fully readable by a model — a prompt-injection vector.
`irondoc scan` reports them and `--sanitize` strips them.

See [irondocuments-rs/README.md](irondocuments-rs/README.md) for details.

## Scripts

```bash
npm run build            # Generate TypeScript declarations
npm run build:browser    # Build browser IIFE bundle
npm test                 # Run all tests (Jest, 950 tests across 25 suites)
npm run test:coverage    # Tests with coverage report
npm run typecheck        # TypeScript type checking
npm run lint             # ESLint
npm run ci               # Full CI: typecheck + lint + test:coverage
```

## Browser Bundle

The browser bundle (`irondocuments-browser.js`) is an IIFE that exposes `window.IronDocuments`:

```bash
npm run build:browser
```

```html
<script src="irondocuments-browser.js"></script>
<script>
  const pdf = await IronDocuments.fromUrl('document.pdf');
  const text = await pdf.extractText();
  pdf.close();
</script>
```

## Memory Management

Always call `pdf.close()` when done. For large documents, use streaming APIs:

```typescript
const pdf = await IronDocuments.fromFile(file, {
  lazyLoad: true,
  maxMemoryUsage: 50 * 1024 * 1024,
});

try {
  for await (const chunk of pdf.streamSemanticChunks()) {
    await processChunk(chunk);
  }
} finally {
  pdf.close();
}
```

## Security

Audited 2026-08-11 against CVE/CVSS, MITRE ATT&CK, NIST FIPS 140-3, and CMMC 2.0
Level 2, and remediated the same day. Findings below are stated as measured,
including what remains open. Report vulnerabilities per
[SECURITY.md](SECURITY.md) — please do not open a public issue.

| Audit finding | State |
| --- | --- |
| Unrestricted agent file access (T1005 / T1565.001) | **Fixed** — MCP confined to configured roots |
| ADF provenance used a non-cryptographic hash | **Fixed** — SHA-256, full 32-byte digest |
| 26 production dependency CVEs, 1 critical | **Fixed** — 0 remaining |
| Security scanners disabled and failing | **Fixed** — re-enabled, and the failing step repaired |
| Mutable GitHub Action refs | **Fixed** — pinned to commit SHAs |
| Workflows taking default token scope | **Fixed** — `contents: read` |
| No branch protection on `master` | **Open** — repository setting, not a code change |
| Dev-only dependency CVEs | **Fixed** — 0 remaining (`npm audit` clean across root and `website/`) |

### Threat model

The product parses **untrusted documents** and exposes them to **autonomous
agents**. Those two facts drive everything here: a malicious document is the
expected input, not an edge case, and an agent acting on that document is a
confused deputy with the operator's privileges.

### Parser hardening (ATT&CK T1203, Exploitation for Client Execution)

| Control | Where |
| --- | --- |
| No `unsafe` in the engine core | `unsafe` appears only in the mobile FFI shims, each with a documented safety contract, bounds and null checks, and `catch_unwind` at the boundary |
| XXE and entity expansion impossible by construction | `xml.rs` never processes `<!ENTITY>` declarations and skips `<!DOCTYPE>` wholesale; asserted by test, not just by policy |
| Zip-bomb and decompression caps | 128 MB per entry, 512 MB total, 65,536 entries, 64 KB EOCD search window |
| Depth and count caps on every recursive format | XML, HTML, ADF, PDF objects, OLE2 streams, PPT records, spreadsheet cells |
| No network egress in the core | Verified across the crate. The library's only outbound call is the optional `ocr` feature, to an endpoint the caller supplies. The binaries also send opt-out usage telemetry to one fixed host, with no content, paths or names (see [Privacy & Telemetry](#privacy--telemetry)). |

Memory-unsafe parsing is the historical root of document-format CVEs. Rust plus
the above closes that class structurally rather than by patching instances.

### Prompt injection (ATT&CK T1204 / T1059, adapted to agents)

`irondoc scan` reports text a human reader cannot see but a model ingests —
off-page, zero-size, white-on-white, and format-specific hiding (`w:vanish`,
`display:none`, hidden rows). Documents are an injection vector into any
retrieval pipeline; this is a differentiator, and we know of no comparable
extractor that checks.

### Provenance is a cryptographic commitment

ADF records a content hash per block so a quotation is reported as matching,
drifted, or unrecorded. That hash is **SHA-256, stored as a full 32-byte
digest**.

It was FNV-1a, which was wrong for the job and is now removed from the crate
entirely. FNV is a hash-table function with no collision or preimage
resistance, so a fabricated citation could be made to report as `Matches` by
anyone able to choose the text — and a 64-bit field falls to a generic
birthday search regardless of the function feeding it. Detecting accidental
drift only needed a checksum; withstanding a forged citation needs a
cryptographic hash.

Chunk and header checksums are truncated SHA-256 to fit fixed-width fields, so
those remain **corruption** checks; the authenticity anchor is the full digest
in the provenance table. Signing the chunk table, which would extend this from
tamper *evidence* to tamper *proof* against someone who can rewrite the whole
file, is still future work.

### FIPS 140-3

**The product performs no keyed cryptographic operations and makes no FIPS
claim.** It does not encrypt, sign, or derive keys, so no FIPS 140-3 validated
module is in use and none is required.

The product hashes with SHA-256, an algorithm specified in FIPS 180-4.
Native builds use RustCrypto and WebAssembly uses the crate's portable
implementation. The tests verify digests against published vectors.
Where a validated module is mandated, this does not satisfy SC-13 by itself.

### Agent file access — **fixed**

The MCP server previously read and wrote **any path the process could reach**,
with no root, allowlist, or confirmation, while the *model* chose that path.
Both halves were demonstrated: `irondoc text <non-document>` returned the bytes
verbatim (ATT&CK **T1005**), and `convert --output` silently overwrote an
existing file (**T1565.001**).

MCP file access is now confined to a set of roots:

```bash
irondoc mcp                                   # confined to the working directory
APDF_MCP_ROOTS=/srv/docs:/srv/reports irondoc mcp   # explicit roots
APDF_MCP_ROOTS='*' irondoc mcp                # confinement off, deliberately
```

Enforcement is by canonicalization rather than string matching, so `..`
traversal and symlinks planted inside a root are both refused; writes
canonicalize the parent and re-check any pre-existing target, which may itself
be a symlink pointing out.

**The CLI is deliberately not confined.** A person running `irondoc` already has a
shell, so `irondoc text /etc/passwd` grants nothing `cat` does not. The boundary
exists only where a model picks the path.

### Dependency CVEs

Scope matters more than the totals; the engine and the GUI differ sharply.

| Surface | Result |
| --- | --- |
| **Rust core library** (`irondocuments`, 53 crates) | **Zero advisories** (`cargo audit`) |
| Rust reader app (desktop GUI) | 2 high (`quick-xml` RUSTSEC-2026-0194/0195, DoS) via `accesskit_unix` → **Linux desktop only**, absent on Windows, macOS, wasm and mobile; 2 unmaintained (`paste`, `ttf-parser`) via egui |
| **npm, production** | **Zero** (was 26, 1 critical) |
| **npm, including dev** | **Zero** (was 42; root and `website/` both clean) |

Production findings were all in the OpenTelemetry tree, including the critical
`protobufjs` arbitrary code execution (GHSA-xq3m-2v4x-88gg). Upgrading the SDK
from 0.57/1.30 to 0.221/2.10 cleared them, and subsequent upgrades (Jest 30,
ESLint 9, patched `glob`/`minimatch`/`semver`) cleared the remaining dev-only
findings as well. SDK 2.x replaced the `Resource` class with
`resourceFromAttributes`; both spellings are accepted, and a failed OTEL start
now warns rather than silently falling back to no-op — silence is how such a
break disables audit records unnoticed.

### CMMC 2.0 Level 2 posture

Assessed for practices a source repository can satisfy. This is a
self-assessment of the project, not a certification, and the product is not an
authorized CUI boundary.

| Practice | State |
| --- | --- |
| AC.L2-3.1.5 least privilege | Met — every workflow scopes `permissions:`; MCP is confined to configured roots |
| AC.L2-3.1.3 control of information flow | Met — MCP path confinement by canonicalization |
| CM.L2-3.4.1 baseline config | Met — pinned toolchains, committed lockfiles, Dewey pinned by commit rev rather than a mutable branch |
| CM.L2-3.4.9 third-party software | Met — all GitHub Actions pinned to commit SHAs |
| RA.L2-3.11.2 vulnerability scanning | Met — CodeQL, Trivy, Semgrep, gitleaks and TruffleHog re-enabled and running; `cargo audit` and `npm audit` in CI |
| SI.L2-3.14.1 flaw remediation | Met — 0 npm CVEs (production and dev); 0 Rust core library CVEs |
| SI.L2-3.14.2 malicious content protection | Met — `irondoc scan`, parser caps, no egress |
| SI.L2-3.14.6 monitoring | **Partial.** Optional OpenTelemetry export (`otel.ts`) is opt-in and now warns on failed start. Usage telemetry is opt-out and reports usage, not security events. There is no security event log. |
| IR.L2-3.6.1 incident handling | Met — [SECURITY.md](SECURITY.md) defines private disclosure and response targets |
| AU.L2-3.3.1 audit records | Met for documents — the ADF op log records every edit with its author and whether that author was a model |
| CA.L2-3.12.1 control assessment | This audit; no external assessment has been performed |

### Still open

1. **Branch protection is not enabled on `master`**, so no status check is
   required to merge; CI passing is a convention here, not an enforced gate.
   This is a repository setting rather than a code change.
2. **Signing the ADF chunk table.** Provenance is now tamper *evidence*; a
   signature would make it hold against someone who can rewrite the whole file.
3. **Two Rust advisories in the Linux desktop GUI only** (`quick-xml` via
   `accesskit_unix`), which upstream `egui`/`accesskit` must move.

## License

IronDocuments is dual-licensed:

- **[AGPLv3](https://www.gnu.org/licenses/agpl-3.0.html)** for open-source use
- **[Commercial License](https://nervosys.ai/licensing)** for proprietary use

See [LICENSE](LICENSE) for details.
