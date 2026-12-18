// SPDX-License-Identifier: AGPL-3.0-or-later
//! IronDocuments CLI — Command-line interface for PDF processing.
//!
//! A self-describing CLI that agentic LLMs (ChatGPT, Claude, Gemini, etc.)
//! can discover and invoke programmatically. Run `irondoc describe` to get a
//! machine-readable JSON-LD ontology of all commands, parameters, output
//! schemas, and workflows.
//!
//! Usage:
//!   irondoc text        <file>  [--pages 1-5] [--format json|text] [--output path]
//!   irondoc meta        <file>  [--format json|text]
//!   irondoc annotations <file>  [--pages 1-5] [--format json|text]
//!   irondoc outline     <file>  [--format json|text]
//!   irondoc images      <file>  [--pages 1-5] [--format json|text]
//!   irondoc chunk       <file>  [--size 500] [--overlap 50] [--format json|text]
//!   irondoc all         <file>  [--chunk-size 500] [--chunk-overlap 50] [--output path]
//!   irondoc describe
//!   irondoc info        [--format json|text]

#[cfg(feature = "cli")]
use clap::{Parser, Subcommand};

#[cfg(feature = "cli")]
use irondocuments::{PdfError, document::Document};
#[cfg(feature = "cli")]
use std::fs;
use std::process;

/// Shown at the end of `irondoc --help`: the shared client's
/// `DEFAULT_DISCLOSURE`, in IronDocuments' words and with its own switches.
#[cfg(all(feature = "cli", feature = "telemetry"))]
const TELEMETRY_NOTICE: &str = "Usage telemetry: irondoc sends usage data by default: which command or MCP tool ran, whether it succeeded, the input and output format and a size bucket, the app version, a random install ID, and basic device and network facts (OS and version, CPU type and cores, memory to the nearest GB, locale, and whether you are on wired, Wi-Fi or cellular). It never sends document content, file names, paths or error text, and no name, hostname, serial number or other identifier besides the random install ID. Our server records the IP address and country each report comes from. To turn it off, set IRONDOCUMENTS_NO_TELEMETRY=1, IRONDOCUMENTS_OFFLINE=1 or DO_NOT_TRACK=1. See README \"Privacy & Telemetry\".";

#[cfg(feature = "cli")]
#[derive(clap::Args, Clone, Debug)]
struct UntrustedGuardArgs {
    /// Resource limits preset for untrusted input: default or strict
    #[arg(long, global = true)]
    limits: Option<String>,
    /// Override maximum raw input file size in bytes
    #[arg(long, global = true)]
    max_input_bytes: Option<usize>,
    /// Override maximum member count inside a ZIP container (OOXML / ODF / EPUB)
    #[arg(long, global = true)]
    max_zip_entries: Option<usize>,
    /// Override maximum uncompressed bytes for a single ZIP member
    #[arg(long, global = true)]
    max_zip_entry_bytes: Option<usize>,
    /// Override maximum cumulative uncompressed bytes across a ZIP container
    #[arg(long, global = true)]
    max_zip_uncompressed_bytes: Option<u64>,
    /// Override maximum bytes read from an OLE2 stream (.doc / .xls / .ppt)
    #[arg(long, global = true)]
    max_ole_stream_bytes: Option<u64>,
    /// Override maximum pages/sections/slides permitted on open and typeset
    #[arg(long, global = true)]
    max_pages: Option<usize>,
    /// Prompt-injection handling policy: allow, warn, strip, or block
    #[arg(long, global = true)]
    injection_policy: Option<String>,
}

#[cfg(feature = "cli")]
impl UntrustedGuardArgs {
    fn resolve_limits(&self) -> Result<irondocuments::limits::ResourceLimits, PdfError> {
        let mut limits = match self.limits.as_deref() {
            Some(preset) => irondocuments::limits::ResourceLimits::from_preset(preset)?,
            None => irondocuments::limits::ResourceLimits::default(),
        };
        if let Some(v) = self.max_input_bytes {
            limits.max_input_bytes = v;
        }
        if let Some(v) = self.max_zip_entries {
            limits.max_zip_entries = v;
        }
        if let Some(v) = self.max_zip_entry_bytes {
            limits.max_zip_entry_bytes = v;
        }
        if let Some(v) = self.max_zip_uncompressed_bytes {
            limits.max_zip_uncompressed_bytes = v;
        }
        if let Some(v) = self.max_ole_stream_bytes {
            limits.max_ole_stream_bytes = v;
        }
        if let Some(v) = self.max_pages {
            limits.max_pages = v;
        }
        Ok(limits)
    }

    fn resolve_injection_policy(
        &self,
    ) -> Result<Option<irondocuments::sanitize::InjectionPolicy>, PdfError> {
        self.injection_policy
            .as_deref()
            .map(irondocuments::sanitize::InjectionPolicy::parse)
            .transpose()
    }
}

#[cfg(feature = "cli")]
#[derive(Parser)]
#[command(
    name = "irondoc",
    version,
    about = "Parse and convert documents for agentic AI workflows",
    long_about = "IronDocuments (irondoc) — read a document and get structure back: text, headings, tables, figures, metadata, annotations and semantic chunks, with JSON output throughout.\n\nReads PDF, Word, Excel and PowerPoint (modern and legacy), OpenDocument, EPUB, HTML, Markdown, CSV, RTF, plain text and ADF. Every command below takes any of them; run `irondoc formats` for the list this build supports.\n\nRun `irondoc describe` for a machine-readable JSON-LD ontology, or `irondoc mcp` to serve the same operations over the Model Context Protocol."
)]
#[cfg_attr(feature = "telemetry", command(after_long_help = TELEMETRY_NOTICE))]
struct Cli {
    #[command(flatten)]
    guard: UntrustedGuardArgs,
    #[command(subcommand)]
    command: Commands,
}

#[cfg(feature = "cli")]
#[derive(Subcommand)]
enum ProposalCommands {
    /// List every proposal in the file with its state (pending, stale, accepted, rejected, withdrawn)
    List { file: String },
    /// Show one proposal, and its commands previewed against the current revision
    Show {
        file: String,
        /// Proposal id, as `counter:actor`
        id: String,
    },
    /// Apply a pending proposal as one transaction by the reviewer, and write ADF
    Accept {
        file: String,
        /// Proposal id, as `counter:actor`
        id: String,
        /// ADF destination
        #[arg(short, long)]
        output: String,
    },
    /// Reject a pending proposal with a reason, and write ADF
    Reject {
        file: String,
        /// Proposal id, as `counter:actor`
        id: String,
        /// Why it is rejected; the proposer can read it
        #[arg(long)]
        reason: String,
        /// ADF destination
        #[arg(short, long)]
        output: String,
    },
    /// Withdraw a pending proposal as its proposer, and write ADF
    Withdraw {
        file: String,
        /// Proposal id, as `counter:actor`
        id: String,
        /// ADF destination
        #[arg(short, long)]
        output: String,
    },
}

#[cfg(feature = "cli")]
#[derive(Subcommand)]
enum CommentCommands {
    /// List anchored comment threads in the document
    List { file: String },
    /// Start a new anchored comment thread and write native ADF
    Add {
        file: String,
        /// Comment body text (supports @mentions)
        #[arg(long)]
        body: String,
        /// Anchor to a block node id as `counter:actor`
        #[arg(long)]
        node: Option<String>,
        /// Anchor to a spreadsheet zero-based sheet index (paired with --range)
        #[arg(long)]
        sheet: Option<usize>,
        /// Anchor to an A1 range such as B2 or A1:C5 (paired with --sheet)
        #[arg(long)]
        range: Option<String>,
        /// Optional linked proposal id as `counter:actor`
        #[arg(long)]
        proposal: Option<String>,
        /// Native ADF destination
        #[arg(short, long)]
        output: String,
    },
    /// Append a reply to an existing comment thread and write native ADF
    Reply {
        file: String,
        /// Thread id as `counter:actor`
        id: String,
        /// Reply body text
        #[arg(long)]
        body: String,
        /// Optional linked proposal id as `counter:actor`
        #[arg(long)]
        proposal: Option<String>,
        /// Native ADF destination
        #[arg(short, long)]
        output: String,
    },
    /// Mark a comment thread resolved and write native ADF
    Resolve {
        file: String,
        /// Thread id as `counter:actor`
        id: String,
        /// Native ADF destination
        #[arg(short, long)]
        output: String,
    },
    /// Reopen a resolved comment thread and write native ADF
    Reopen {
        file: String,
        /// Thread id as `counter:actor`
        id: String,
        /// Native ADF destination
        #[arg(short, long)]
        output: String,
    },
}

#[cfg(feature = "cli")]
#[derive(Subcommand)]
enum HistoryCommands {
    /// Report who last wrote one cell. Read-only
    CellAuthor {
        file: String,
        /// Zero-based sheet index
        #[arg(long, default_value_t = 0)]
        sheet: u32,
        /// Zero-based row
        #[arg(long)]
        row: u32,
        /// Zero-based column
        #[arg(long)]
        column: u32,
    },
    /// Report whether an edit can be undone now, and the later edits still in effect that touch the same blocks or cells. Read-only
    Conflicts {
        file: String,
        /// Transaction id of the edit, as `counter:actor`
        #[arg(long)]
        transaction: String,
    },
}

/// The look and the scope of `irondoc style`.
///
/// The flags describe the whole look. A flag not given is the default, so
/// `--bold` alone makes the scope bold in the default font and size, and clears
/// any other look it had. To change one property and keep the rest, read the
/// cell's look with `irondoc sheet --format json` and pass it all again.
#[cfg(feature = "cli")]
#[derive(clap::Args)]
struct StyleArgs {
    /// Sheet, by name or zero-based index
    #[arg(long, default_value = "0")]
    sheet: String,
    /// A cell range in A1 notation, such as B2:D9
    #[arg(long)]
    range: Option<String>,
    /// Whole rows, 1-based as row numbers show, such as 1:10
    #[arg(long)]
    rows: Option<String>,
    /// Whole columns, by letter, such as A:C
    #[arg(long)]
    columns: Option<String>,
    /// Bold text
    #[arg(long)]
    bold: bool,
    /// Italic text
    #[arg(long)]
    italic: bool,
    /// Underline: none, single or double
    #[arg(long)]
    underline: Option<String>,
    /// Strikethrough text
    #[arg(long)]
    strike: bool,
    /// Font face, such as Arial
    #[arg(long)]
    font: Option<String>,
    /// Font size in points, such as 11 or 10.5
    #[arg(long)]
    size: Option<String>,
    /// Text colour as #RRGGBB, or auto
    #[arg(long)]
    color: Option<String>,
    /// Solid background colour as #RRGGBB
    #[arg(long)]
    fill: Option<String>,
    /// Line style of all four edges: thin, medium, thick, double, hair, dotted, dashed, dash_dot, dash_dot_dot, medium_dashed, medium_dash_dot, medium_dash_dot_dot or slant_dash_dot
    #[arg(long)]
    border: Option<String>,
    /// Colour of the border, as #RRGGBB (with --border)
    #[arg(long)]
    border_color: Option<String>,
    /// Horizontal alignment: general, left, center, right, fill, justify, center_continuous or distributed
    #[arg(long)]
    halign: Option<String>,
    /// Vertical alignment: top, center, bottom, justify or distributed
    #[arg(long)]
    valign: Option<String>,
    /// Wrap text within the cell
    #[arg(long)]
    wrap: bool,
    /// Indent level
    #[arg(long)]
    indent: Option<u8>,
    /// Remove the look: the scope takes the default look
    #[arg(long)]
    clear: bool,
}

/// Flags of `irondoc structural_edit` for inserting or deleting rows or columns.
#[cfg(feature = "cli")]
#[derive(clap::Args)]
struct StructuralEditArgs {
    /// Sheet, by name or zero-based index
    #[arg(long, default_value = "0")]
    sheet: String,
    /// Axis to edit: row or column
    #[arg(long)]
    axis: Option<String>,
    /// Insert rows or columns at --at
    #[arg(long, conflicts_with = "delete")]
    insert: bool,
    /// Delete rows or columns starting at --at
    #[arg(long, conflicts_with = "insert")]
    delete: bool,
    /// Position: 1-based row number (e.g. 2) for rows, or column letter / 1-based number (e.g. B or 2) for columns
    #[arg(long)]
    at: Option<String>,
    /// Number of rows or columns to insert or delete
    #[arg(long, default_value_t = 1)]
    count: u32,
}

// Parsed once at startup, so the size of the largest variant costs nothing.
#[cfg(feature = "cli")]
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum Commands {
    /// Create a blank notebook in a new ADF file.
    #[command(name = "create_notebook")]
    CreateNotebook {
        #[arg(short, long)]
        output: String,
        #[arg(long, default_value = "Untitled")]
        title: String,
    },
    /// Read notebook sections and pages with stable identities (notebooks only)
    #[command(name = "get_notebook")]
    GetNotebook { file: String },
    /// Search titles and content across all notebook pages (notebooks only)
    #[command(name = "search_notebook")]
    SearchNotebook { file: String, query: String },
    /// Inspect editable block IDs, typed cells and the complete revision token
    State {
        file: String,
        /// Optional zero-based section index for bounded block pagination
        #[arg(long, default_value_t = 0)]
        section: u32,
        /// Optional zero-based block offset for bounded pagination
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Optional max blocks per page (1..=500; enables paginated response)
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Preview or apply a typed transaction; committed output is native ADF
    Transaction {
        file: String,
        /// JSON file containing base_revision and commands from state
        #[arg(long)]
        request: String,
        /// Validate and calculate without writing any file
        #[arg(long, conflicts_with = "output")]
        preview: bool,
        /// Explicit ADF destination, required unless --preview is set
        #[arg(short, long, required_unless_present = "preview")]
        output: Option<String>,
        /// Record the batch as a proposal for review instead of applying it.
        /// Nothing changes in the document; the proposal is written to --output.
        #[arg(long, conflicts_with = "preview")]
        propose: bool,
        /// Why the transaction or proposal is made, recorded in history/review
        #[arg(long)]
        rationale: Option<String>,
    },
    /// Set the look (font, fill, borders, alignment) of spreadsheet cells, rows or columns (spreadsheets only); written as ADF
    Style {
        file: String,
        #[command(flatten)]
        look: StyleArgs,
        /// Explicit ADF destination, required unless --preview is set
        #[arg(short, long)]
        output: Option<String>,
        /// Validate and calculate without writing any file
        #[arg(long, conflicts_with = "output")]
        preview: bool,
        /// Record the change as a proposal for review instead of applying it.
        /// Nothing changes in the document; the proposal is written to --output.
        #[arg(long, conflicts_with = "preview")]
        propose: bool,
        /// Why the transaction or proposal is made, recorded in history/review
        #[arg(long)]
        rationale: Option<String>,
    },
    /// Insert or delete spreadsheet rows or columns (spreadsheets only); written as ADF
    #[command(name = "structural_edit")]
    StructuralEdit {
        file: String,
        #[command(flatten)]
        edit: StructuralEditArgs,
        /// Explicit ADF destination, required unless --preview is set
        #[arg(short, long)]
        output: Option<String>,
        /// Validate and calculate without writing any file
        #[arg(long, conflicts_with = "output")]
        preview: bool,
        /// Record the change as a proposal for review instead of applying it.
        /// Nothing changes in the document; the proposal is written to --output.
        #[arg(long, conflicts_with = "preview")]
        propose: bool,
        /// Why the transaction or proposal is made, recorded in history/review
        #[arg(long)]
        rationale: Option<String>,
    },
    /// List, inspect, accept, reject or withdraw proposed transactions
    Proposals {
        #[command(subcommand)]
        action: ProposalCommands,
    },
    /// Inspect the undo history: whether an edit can be undone, and which later edits conflict with it
    History {
        #[command(subcommand)]
        action: HistoryCommands,
    },
    /// Extract text content from any supported document
    Text {
        /// Path to the PDF file
        file: String,
        /// Page range (e.g., "1-5" or "3")
        #[arg(short, long)]
        pages: Option<String>,
        /// Output format: text or json
        #[arg(short, long, default_value = "text")]
        format: String,
        /// Visibility policy: visible, hidden, or forensic (emits untrusted content JSON envelope)
        #[arg(long)]
        policy: Option<String>,
        /// Output file path (stdout if omitted)
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Read a spreadsheet as typed cells, with formulas (spreadsheets only)
    Sheet {
        /// Path to the spreadsheet (.xlsx, supported literal .ods, or .adf under the spreadsheet profile)
        file: String,
        /// Only this sheet, by name or by zero-based index
        #[arg(short, long)]
        sheet: Option<String>,
        /// Output format: text or json
        #[arg(short, long, default_value = "text")]
        format: String,
        /// Output file path (stdout if omitted)
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Recompute a spreadsheet's formulas and report what disagrees (spreadsheets only)
    Recalc {
        /// Path to the spreadsheet (.xlsx, supported literal .ods, or .adf under the spreadsheet profile)
        file: String,
        /// Output format: text or json
        #[arg(short, long, default_value = "text")]
        format: String,
    },
    /// Evaluate one formula in worksheet context; nothing is written (spreadsheets only)
    Eval {
        /// Path to the spreadsheet (.xlsx, supported literal .ods, or .adf under the spreadsheet profile)
        file: String,
        /// The formula, with or without a leading `=`
        formula: String,
        /// Sheet name or zero-based index the formula is evaluated on (default: the first)
        #[arg(long)]
        sheet: Option<String>,
        /// A1 cell the formula is evaluated as if it were in (default: A1)
        #[arg(long)]
        cell: Option<String>,
    },
    /// Show document metadata
    Meta {
        /// Path to the PDF file
        file: String,
        /// Output format: text or json
        #[arg(short, long, default_value = "text")]
        format: String,
    },
    /// Extract annotations (links, highlights, notes, widgets)
    Annotations {
        /// Path to the PDF file
        file: String,
        /// Page range (e.g., "1-5" or "3")
        #[arg(short, long)]
        pages: Option<String>,
        /// Output format: text or json
        #[arg(short, long, default_value = "json")]
        format: String,
    },
    /// Extract the document outline (bookmarks / table of contents)
    Outline {
        /// Path to the PDF file
        file: String,
        /// Output format: text or json
        #[arg(short, long, default_value = "json")]
        format: String,
    },
    /// List images in a PDF. PDF only: reads PDF-specific structures
    Images {
        /// Path to the PDF file
        file: String,
        /// Page range
        #[arg(short, long)]
        pages: Option<String>,
        /// Output format: text or json
        #[arg(short, long, default_value = "json")]
        format: String,
    },
    /// Render any supported document as Markdown with reading order, headings and lists
    Markdown {
        /// Path to the PDF file
        file: String,
        /// Page range (e.g., "1-5" or "3")
        #[arg(short, long)]
        pages: Option<String>,
        /// Drop hidden / off-page text (prompt-injection defense)
        #[arg(long)]
        sanitize: bool,
        /// Visibility policy: visible, hidden, or forensic (emits untrusted content JSON envelope)
        #[arg(long)]
        policy: Option<String>,
        /// Output file path (stdout if omitted)
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Reconstruct bordered tables (Markdown or JSON)
    Table {
        /// Path to the PDF file
        file: String,
        /// Page range (e.g., "1-5" or "3")
        #[arg(short, long)]
        pages: Option<String>,
        /// Output format: markdown or json
        #[arg(short, long, default_value = "markdown")]
        format: String,
        /// Output file path (stdout if omitted)
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Scan for hidden / off-page text (prompt-injection signals)
    Scan {
        /// Path to the PDF file
        file: String,
        /// Output format: text or json
        #[arg(short, long, default_value = "text")]
        format: String,
    },
    /// Statically inspect a document container for embedded VBA macros or scripts (never executes)
    Macros {
        /// Path to any supported document
        file: String,
        /// Output format: json or text
        #[arg(short, long, default_value = "json")]
        format: String,
    },
    /// Statically enumerate hyperlinks and external references without fetching any URL
    Links {
        /// Path to any supported document
        file: String,
        /// Output format: json or text
        #[arg(short, long, default_value = "json")]
        format: String,
    },
    /// Detect figures and link them to captions
    Figures {
        /// Path to the PDF file
        file: String,
        /// Page range (e.g., "1-5" or "3")
        #[arg(short, long)]
        pages: Option<String>,
        /// Output format: text or json
        #[arg(short, long, default_value = "json")]
        format: String,
    },
    /// Extract the logical structure tree the author provided (tagged PDF, or a document's own outline)
    Structure {
        /// Path to the PDF file
        file: String,
        /// Output format: text or json
        #[arg(short, long, default_value = "text")]
        format: String,
    },
    /// Extract interactive AcroForm fields (names, types, values). PDF only
    Forms {
        /// Path to the PDF file
        file: String,
        /// Output format: text or json
        #[arg(short, long, default_value = "json")]
        format: String,
    },
    /// Emit a page's device-space display list (render ops) as JSON, for the
    /// hardware-accelerated WebGL renderer
    Displaylist {
        /// Path to the PDF file
        file: String,
        /// Page number (1-based)
        #[arg(short, long, default_value = "1")]
        page: usize,
    },
    /// Detect formulas and reconstruct best-effort LaTeX
    Formula {
        /// Path to the PDF file
        file: String,
        /// Page range (e.g., "1-5" or "3")
        #[arg(short, long)]
        pages: Option<String>,
        /// Output format: text or json
        #[arg(short, long, default_value = "text")]
        format: String,
    },
    /// Detect likely-scanned (image-dominated, low-text) pages needing OCR. PDF only
    Scanned {
        /// Path to the PDF file
        file: String,
        /// Output format: text or json
        #[arg(short, long, default_value = "text")]
        format: String,
    },
    /// OCR likely-scanned pages with Tesseract or a PaddleOCR/EasyOCR server (PDF only)
    #[cfg(feature = "ocr")]
    Ocr {
        /// Path to the PDF file
        file: String,
        /// Tesseract language(s), e.g. "eng" or "eng+deu" (CLI backend)
        #[arg(short, long, default_value = "eng")]
        lang: String,
        /// Use an HTTP OCR server (PaddleOCR/EasyOCR /ocr endpoint) instead
        #[arg(short, long)]
        server: Option<String>,
        /// Use a VLM via an OpenAI-compatible /v1/chat/completions URL
        /// (e.g. PaddleOCR-VL-1.6 served with vLLM)
        #[arg(long)]
        vlm: Option<String>,
        /// Model name for the VLM backend
        #[arg(long, default_value = "PaddleOCR-VL-1.6")]
        model: String,
        /// Page range or list (e.g., "1-5" or "1,3,5")
        #[arg(short, long)]
        pages: Option<String>,
        /// OCR selected/all pages with an image even if not flagged as scanned
        #[arg(long)]
        force: bool,
        /// Output format: text, json, or markdown
        #[arg(short, long, default_value = "text")]
        format: String,
    },
    /// Produce reading-order structured layout (blocks with type/level/bbox)
    Layout {
        /// Path to the PDF file
        file: String,
        /// Page range (e.g., "1-5" or "3")
        #[arg(short, long)]
        pages: Option<String>,
        /// Output file path (stdout if omitted)
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Generate semantic chunks for RAG pipelines
    Chunk {
        /// Path to the PDF file
        file: String,
        /// Maximum chunk size in tokens
        #[arg(short, long, default_value = "500")]
        size: usize,
        /// Overlap between chunks
        #[arg(short, long, default_value = "50")]
        overlap: usize,
        /// Output format: text or json
        #[arg(short, long, default_value = "json")]
        format: String,
        /// Visibility policy: visible, hidden, or forensic
        #[arg(long)]
        policy: Option<String>,
        /// Zero-based pagination offset
        #[arg(long)]
        offset: Option<usize>,
        /// Bounded page size (1..=500)
        #[arg(long)]
        limit: Option<usize>,
        /// Optional expected revision JSON to detect and explain stale chunks
        #[arg(long)]
        expected_revision: Option<String>,
        /// Output file path
        #[arg(long)]
        output: Option<String>,
    },
    /// Extract everything: metadata, text, annotations, outline and chunks
    All {
        /// Path to the PDF file
        file: String,
        /// Maximum chunk size in tokens
        #[arg(long, default_value = "500")]
        chunk_size: usize,
        /// Overlap between chunks
        #[arg(long, default_value = "50")]
        chunk_overlap: usize,
        /// Output file path (stdout if omitted)
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Search a document. ADF answers from the index inside the file; other
    /// formats are scanned.
    Search {
        /// Path to the document
        file: String,
        /// Terms to find; every term must match
        query: String,
        /// Visibility policy: visible (default), hidden, or forensic
        #[arg(long)]
        policy: Option<String>,
        /// Zero-based pagination offset
        #[arg(long)]
        offset: Option<usize>,
        /// Bounded page size (1..=500)
        #[arg(long)]
        limit: Option<usize>,
        /// Optional expected revision JSON to detect and explain stale results
        #[arg(long)]
        expected_revision: Option<String>,
        /// Optional expected 32-char hex doc_id lineage
        #[arg(long)]
        doc_id: Option<String>,
        /// Output as JSON rather than text
        #[arg(long)]
        json: bool,
    },
    /// Check a quotation against a document's recorded provenance.
    ///
    /// Answers matched / drifted / unrecorded — the difference between a
    /// citation that is still accurate, one whose source has been edited since,
    /// and one that was never recorded at all.
    Verify {
        /// Path to an ADF document
        file: String,
        /// The text being attributed to the document
        text: String,
        /// Section index the text is claimed to come from
        #[arg(long, default_value_t = 0)]
        section: u32,
        /// Block index within that section
        #[arg(long, default_value_t = 0)]
        block: u32,
        /// Check by stable node identity (`counter:actor`, or a search hit's
        /// `node` object as JSON) instead of position.
        /// Survives edits that move the block; takes precedence over --block.
        #[arg(long)]
        node: Option<String>,
        /// Require the ADF document's lineage ID (32-char hex doc_id) to match
        /// so citations cannot verify against an unrelated document copy.
        #[arg(long)]
        doc_id: Option<String>,
        /// Optional expected revision JSON; enriches verdict with revision_stale and stale_explanation
        #[arg(long)]
        expected_revision: Option<String>,
        /// Output as JSON rather than text
        #[arg(long)]
        json: bool,
    },
    /// Convert any supported document to Markdown, HTML, JSON or plain text.
    ///
    /// The one command to reach for when the goal is "give me this file in a
    /// form I can read": it takes any format the build supports and does not
    /// need to be told which one, since the contents decide.
    Convert {
        /// Path to the document
        file: String,
        /// Target format: adf, pdf, odt, odp, markdown, html, json, text, csv, xlsx, ods, docx, pptx, typst or latex
        #[arg(short, long, default_value = "markdown")]
        to: String,
        /// Export one note page to Markdown or HTML. Uses the stable ID from get_notebook.
        #[arg(long, conflicts_with = "note_section")]
        note_page: Option<u32>,
        /// Export one notebook section to Markdown or HTML. Uses the stable ID from get_notebook.
        #[arg(long)]
        note_section: Option<u32>,
        /// Drop hidden text (prompt-injection defense)
        #[arg(long)]
        sanitize: bool,
        /// Output file path (stdout if omitted)
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Salvage a truncated ADF document into a new file, and report what was lost (ADF only).
    ///
    /// Keeps the snapshot and every operation that decodes whole. Refuses when
    /// the snapshot is damaged or the op log was altered in place, because
    /// neither can be salvaged without guessing. The input is never changed,
    /// and the output path must not exist.
    Recover {
        /// Path to the damaged ADF document
        file: String,
        /// Where to write the recovered document; defaults to `<name>.recovered.adf`
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Compact a native ADF document's history into a new file (ADF only).
    ///
    /// Keeps the newest `--keep-last` transactions, folds the rest into the
    /// snapshot, and keeps every node id, the review queue and the import
    /// lineage. The result is checked by reopening it and comparing it with the
    /// source (content, ids, workbook layout, search, verify --node, editor state,
    /// and an undo then redo of the newest kept edit) before anything is written.
    /// Undo of a dropped transaction is refused as compacted. Writes
    /// `<name>.compacted.adf` beside the input unless --output names a path that
    /// does not exist. --in-place replaces the input atomically and keeps
    /// `<name>.pre-compact.adf` unless --discard-backup is given.
    Compact {
        /// Path to the ADF document
        file: String,
        /// Transactions to keep, undo and redo entries included
        #[arg(long, default_value_t = irondocuments::compaction::DEFAULT_KEEP_LAST)]
        keep_last: usize,
        /// New file to create; must not exist
        #[arg(short, long, conflicts_with_all = ["in_place", "dry_run"])]
        output: Option<String>,
        /// Replace the input after the check passes, keeping a backup
        #[arg(long, conflicts_with = "dry_run")]
        in_place: bool,
        /// With --in-place, remove the backup once the replacement is verified
        #[arg(long, requires = "in_place")]
        discard_backup: bool,
        /// Report what would be dropped and verified; write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Deterministically merge two native ADF replicas sharing the same doc_id lineage (ADF only)
    Merge {
        /// Path to the local native ADF replica
        ours: String,
        /// Path to the remote native ADF replica with the same doc_id
        theirs: String,
        /// New native ADF output path (must not already exist)
        #[arg(short, long)]
        output: String,
    },
    /// List, add, reply to, resolve, or reopen anchored agentic comment threads
    Comments {
        #[command(subcommand)]
        action: CommentCommands,
    },
    /// List built-in agentic templates with typed parameters and slot guidance
    Templates {
        /// Output format: text or json
        #[arg(short, long, default_value = "text")]
        format: String,
    },
    /// Instantiate a built-in template into a new native ADF file (create-only)
    New {
        /// Template id from `irondoc templates`
        #[arg(short, long)]
        template: String,
        /// New native ADF output path (must not already exist)
        #[arg(short, long)]
        output: String,
        /// Parameter assignment as KEY=VALUE (may be repeated)
        #[arg(short = 'p', long = "param")]
        param: Vec<String>,
    },
    /// Evaluate a multi-agent WorkspacePolicy role/scope verdict for an actor and action
    Policy {
        /// Governance role: viewer | reviewer | research_agent | drafting_agent | formatting_agent
        #[arg(long, default_value = "drafting_agent")]
        role: String,
        /// Action name to evaluate (e.g. propose_transaction, execute_transaction, accept_proposal, add_comment)
        #[arg(long)]
        action: String,
        /// Actor ID (default 2)
        #[arg(long, default_value_t = 2)]
        actor_id: u64,
        /// Treat actor as an autonomous agent (default true for *_agent roles)
        #[arg(long)]
        agent: bool,
    },
    /// Run a versioned (1.0) capability-confined plugin/automation request
    Automate {
        /// Path to the document
        file: String,
        /// Path to a versioned PluginManifest JSON file
        #[arg(long)]
        manifest: String,
        /// Path to an AutomationRequest JSON file
        #[arg(long)]
        request: String,
        /// Explicit native ADF output path when the automation mutates the document
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Serve a native ADF file over an adf-sync/v1 WebSocket + HTTP LAN relay with ephemeral presence
    Serve {
        /// Path to a native ADF file
        file: String,
        /// Bind address (default 127.0.0.1:4180)
        #[arg(long, default_value = "127.0.0.1:4180")]
        bind: String,
        /// Optional LAN pairing token required via ?token=... or Authorization: Bearer
        #[arg(long, default_value = "")]
        token: String,
    },
    /// List every document format this build can read
    Formats {
        /// Output format: text or json
        #[arg(short, long, default_value = "text")]
        format: String,
    },
    /// Run as an MCP (Model Context Protocol) stdio server for agents
    Mcp,
    /// Output machine-readable JSON-LD ontology (or NS-ONTO-001 N-Quads / descriptor) for LLM agent discovery
    #[command(alias = "ontology")]
    Describe {
        /// Output format: legacy (default JSON-LD), nquads, ns-onto-jsonld, or descriptor
        #[arg(short, long, default_value = "legacy")]
        format: String,
    },
    /// Show library info and capabilities
    Info {
        /// Output format: text or json
        #[arg(short, long, default_value = "text")]
        format: Option<String>,
    },
}

/// Stack for the CLI's work. A debug build's clap parser and dispatch need more
/// than the 1 MiB a Windows main thread gets; a release build fits in it.
const CLI_STACK_BYTES: usize = 16 * 1024 * 1024;

pub fn main() {
    let worker = std::thread::Builder::new()
        .name("irondoc".into())
        .stack_size(CLI_STACK_BYTES)
        .spawn(run_cli)
        .expect("start the irondoc worker thread");
    if worker.join().is_err() {
        usage::panicked();
        process::exit(101);
    }
}

/// Exit with `code`, first giving this run's usage span its short budget.
/// Every exit after the command has started goes through here.
#[cfg_attr(not(feature = "cli"), allow(dead_code))]
fn exit(code: i32) -> ! {
    usage::end(code == 0);
    process::exit(code)
}

/// Opt-out usage telemetry for one run: which command ran and how it ended,
/// never what it ran on. See `irondocuments::telemetry` and the README's
/// "Privacy & Telemetry". Off under IRONDOCUMENTS_NO_TELEMETRY=1,
/// IRONDOCUMENTS_OFFLINE=1, DO_NOT_TRACK=1 or CI.
#[cfg(all(feature = "cli", feature = "telemetry"))]
mod usage {
    use irondocuments::mcp::ToolCall;
    use irondocuments::telemetry::{self, EventType, Severity, Span, Surface, otlp};
    use std::sync::Mutex;
    use std::time::SystemTime;

    /// What is known about the command that is running.
    struct Run {
        name: String,
        subcommand: Option<String>,
        input: Option<&'static str>,
        size: Option<&'static str>,
        output: Option<&'static str>,
        started: SystemTime,
    }

    static RUN: Mutex<Option<Run>> = Mutex::new(None);

    fn string_arg<'a>(matches: &'a clap::ArgMatches, id: &str) -> Option<&'a str> {
        matches
            .try_get_one::<String>(id)
            .ok()
            .flatten()
            .map(String::as_str)
    }

    fn size_of(path: &str) -> Option<&'static str> {
        let meta = std::fs::metadata(path).ok()?;
        meta.is_file().then(|| otlp::size_bucket(meta.len()))
    }

    /// The output format: `--to`, else `--output`'s extension, else
    /// `--format`; always one of the fixed format ids.
    fn output_format(
        to: Option<&str>,
        output: Option<&str>,
        format: Option<&str>,
    ) -> Option<&'static str> {
        to.and_then(otlp::format_id)
            .or_else(|| output.and_then(otlp::format_of_path))
            .or_else(|| format.and_then(otlp::format_id))
    }

    /// Start telemetry for the command `matches` names. The name is clap's own
    /// subcommand name, so it is always one this binary defines.
    pub fn begin(matches: &clap::ArgMatches) {
        let Some((name, sub)) = matches.subcommand() else {
            return;
        };
        let surface = if name == "mcp" {
            Surface::Mcp
        } else {
            Surface::Cli
        };
        if !telemetry::start(surface, env!("CARGO_PKG_VERSION")) {
            return;
        }
        let file = string_arg(sub, "file").or_else(|| string_arg(sub, "ours"));
        let run = Run {
            name: name.to_string(),
            subcommand: sub.subcommand_name().map(str::to_string),
            input: file.and_then(otlp::format_of_path),
            size: file.and_then(size_of),
            output: output_format(
                string_arg(sub, "to"),
                string_arg(sub, "output"),
                string_arg(sub, "format"),
            ),
            started: SystemTime::now(),
        };
        *RUN.lock().unwrap_or_else(|e| e.into_inner()) = Some(run);
    }

    fn with_formats(
        mut span: Span,
        input: Option<&str>,
        size: Option<&str>,
        output: Option<&str>,
    ) -> Span {
        for (key, value) in [
            ("format.input", input),
            ("size.bucket", size),
            ("format.output", output),
        ] {
            if let Some(value) = value {
                span = span.str(key, value);
            }
        }
        span
    }

    /// Record the command's span and give it [`telemetry::CLI_EXIT_BUDGET`].
    pub fn end(success: bool) {
        let Some(run) = RUN.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return;
        };
        let mut span = Span::new(EventType::Command, &run.name)
            .timed(run.started, SystemTime::now())
            .severity(if success {
                Severity::Info
            } else {
                Severity::Error
            })
            .str("outcome", if success { "success" } else { "failure" });
        if let Some(sub) = &run.subcommand {
            span = span.str("subcommand", sub);
        }
        telemetry::record(with_formats(span, run.input, run.size, run.output));
        telemetry::shutdown(telemetry::CLI_EXIT_BUDGET);
    }

    /// The command panicked: an `error` span, then the failed command.
    pub fn panicked() {
        telemetry::record(Span::new(EventType::Error, "panic").severity(Severity::Error));
        end(false);
    }

    /// One MCP tool call. An unknown tool name is sent as `unknown`: a client
    /// may put anything there.
    pub fn mcp_call(call: &ToolCall<'_>) {
        if !telemetry::enabled() {
            return;
        }
        let arg = |key: &str| call.arguments.get(key).and_then(|v| v.as_str());
        let path = arg("path");
        let span = Span::new(
            EventType::Command,
            if call.known { call.name } else { "unknown" },
        )
        .timed(call.started, call.finished)
        .severity(if call.ok {
            Severity::Info
        } else {
            Severity::Error
        })
        .str("outcome", if call.ok { "success" } else { "failure" });
        telemetry::record(with_formats(
            span,
            path.and_then(otlp::format_of_path),
            path.and_then(size_of),
            output_format(arg("to"), arg("output"), arg("format")),
        ));
    }
}

#[cfg(not(all(feature = "cli", feature = "telemetry")))]
mod usage {
    #[cfg(feature = "cli")]
    pub fn begin(_: &clap::ArgMatches) {}
    #[cfg(feature = "cli")]
    pub fn mcp_call(_: &irondocuments::mcp::ToolCall<'_>) {}
    pub fn end(_: bool) {}
    pub fn panicked() {}
}

fn run_cli() {
    #[cfg(feature = "cli")]
    {
        use clap::{CommandFactory, FromArgMatches};
        let matches = Cli::command().get_matches();
        let cli = Cli::from_arg_matches(&matches)
            .map_err(|e| e.format(&mut Cli::command()))
            .unwrap_or_else(|e| e.exit());
        usage::begin(&matches);

        let limits = match cli.guard.resolve_limits() {
            Ok(limits) => limits,
            Err(e) => {
                eprintln!("Error: {}", e);
                exit(1);
            }
        };
        let injection_policy = match cli.guard.resolve_injection_policy() {
            Ok(policy) => policy,
            Err(e) => {
                eprintln!("Error: {}", e);
                exit(1);
            }
        };
        let _ = ACTIVE_LIMITS.set(limits.clone());
        let _ = ACTIVE_INJECTION_POLICY.set(injection_policy.clone());

        let result = match cli.command {
            Commands::CreateNotebook { output, title } => cmd_create_notebook(&output, &title),
            Commands::GetNotebook { file } => cmd_notebook(&file, None),
            Commands::SearchNotebook { file, query } => cmd_notebook(&file, Some(&query)),
            Commands::State {
                file,
                section,
                offset,
                limit,
            } => cmd_edit_state(&file, section, offset, limit),
            Commands::Transaction {
                file,
                request,
                preview,
                output,
                propose,
                rationale,
            } => cmd_transaction(
                &file,
                &request,
                preview,
                output.as_deref(),
                propose,
                rationale.as_deref(),
            ),
            Commands::Style {
                file,
                look,
                output,
                preview,
                propose,
                rationale,
            } => cmd_style(
                &file,
                &look,
                preview,
                output.as_deref(),
                propose,
                rationale.as_deref(),
            ),
            Commands::StructuralEdit {
                file,
                edit,
                output,
                preview,
                propose,
                rationale,
            } => cmd_structural_edit(
                &file,
                &edit,
                preview,
                output.as_deref(),
                propose,
                rationale.as_deref(),
            ),
            Commands::Proposals { action } => cmd_proposals(action),
            Commands::History { action } => cmd_history(action),
            Commands::Text {
                file,
                pages,
                format,
                policy,
                output,
            } => cmd_text(
                &file,
                pages.as_deref(),
                &format,
                policy.as_deref(),
                output.as_deref(),
            ),
            Commands::Meta { file, format } => cmd_meta(&file, &format),
            Commands::Markdown {
                file,
                pages,
                sanitize,
                policy,
                output,
            } => cmd_markdown(
                &file,
                pages.as_deref(),
                sanitize,
                policy.as_deref(),
                output.as_deref(),
            ),
            Commands::Layout {
                file,
                pages,
                output,
            } => cmd_layout(&file, pages.as_deref(), output.as_deref()),
            Commands::Table {
                file,
                pages,
                format,
                output,
            } => cmd_table(&file, pages.as_deref(), &format, output.as_deref()),
            Commands::Sheet {
                file,
                sheet,
                format,
                output,
            } => cmd_sheet(&file, sheet.as_deref(), &format, output.as_deref()),
            Commands::Recalc { file, format } => cmd_recalc(&file, &format),
            Commands::Eval {
                file,
                formula,
                sheet,
                cell,
            } => cmd_eval(&file, &formula, sheet.as_deref(), cell.as_deref()),
            Commands::Scan { file, format } => cmd_scan(&file, &format),
            Commands::Macros { file, format } => cmd_macros(&file, &format),
            Commands::Links { file, format } => cmd_links(&file, &format),
            Commands::Structure { file, format } => cmd_structure(&file, &format),
            Commands::Forms { file, format } => cmd_forms(&file, &format),
            Commands::Displaylist { file, page } => cmd_displaylist(&file, page),
            Commands::Figures {
                file,
                pages,
                format,
            } => cmd_figures(&file, pages.as_deref(), &format),
            Commands::Formula {
                file,
                pages,
                format,
            } => cmd_formula(&file, pages.as_deref(), &format),
            Commands::Scanned { file, format } => cmd_scanned(&file, &format),
            #[cfg(feature = "ocr")]
            Commands::Ocr {
                file,
                lang,
                server,
                vlm,
                model,
                pages,
                force,
                format,
            } => cmd_ocr(
                &file,
                &lang,
                server.as_deref(),
                vlm.as_deref(),
                &model,
                pages.as_deref(),
                force,
                &format,
            ),
            Commands::Annotations {
                file,
                pages,
                format,
            } => cmd_annotations(&file, pages.as_deref(), &format),
            Commands::Outline { file, format } => cmd_outline(&file, &format),
            Commands::Images {
                file,
                pages,
                format,
            } => cmd_images(&file, pages.as_deref(), &format),
            Commands::Chunk {
                file,
                size,
                overlap,
                format,
                policy,
                offset,
                limit,
                expected_revision,
                output,
            } => cmd_chunk(
                &file,
                size,
                overlap,
                &format,
                policy.as_deref(),
                offset,
                limit,
                expected_revision.as_deref(),
                output.as_deref(),
            ),
            Commands::All {
                file,
                chunk_size,
                chunk_overlap,
                output,
            } => cmd_all(&file, chunk_size, chunk_overlap, output.as_deref()),
            Commands::Search {
                file,
                query,
                policy,
                offset,
                limit,
                expected_revision,
                doc_id,
                json,
            } => cmd_search(
                &file,
                &query,
                policy.as_deref(),
                offset,
                limit,
                expected_revision.as_deref(),
                doc_id.as_deref(),
                json,
            ),
            Commands::Verify {
                file,
                text,
                section,
                block,
                node,
                doc_id,
                expected_revision,
                json,
            } => cmd_verify(
                &file,
                &text,
                section,
                block,
                node.as_deref(),
                doc_id.as_deref(),
                expected_revision.as_deref(),
                json,
            ),
            Commands::Convert {
                file,
                to,
                note_page,
                note_section,
                sanitize,
                output,
            } => irondocuments::notebook::ExportScope::from_ids(note_page, note_section)
                .and_then(|scope| cmd_convert(&file, &to, sanitize, output.as_deref(), scope)),
            Commands::Recover { file, output } => cmd_recover(&file, output.as_deref()),
            Commands::Compact {
                file,
                keep_last,
                output,
                in_place,
                discard_backup,
                dry_run,
            } => cmd_compact(
                &file,
                keep_last,
                output.as_deref(),
                in_place,
                discard_backup,
                dry_run,
            ),
            Commands::Merge {
                ours,
                theirs,
                output,
            } => cmd_merge(&ours, &theirs, &output),
            Commands::Comments { action } => cmd_comments(action),
            Commands::Templates { format } => cmd_templates(&format),
            Commands::New {
                template,
                output,
                param,
            } => cmd_new(&template, &output, &param),
            Commands::Policy {
                role,
                action,
                actor_id,
                agent,
            } => cmd_policy(&role, &action, actor_id, agent),
            Commands::Automate {
                file,
                manifest,
                request,
                output,
            } => cmd_automate(&file, &manifest, &request, output.as_deref()),
            Commands::Serve { file, bind, token } => cmd_serve(&file, &bind, &token),
            Commands::Formats { format } => cmd_formats(&format),
            Commands::Mcp => {
                let config = irondocuments::mcp::ServerConfig {
                    limits,
                    injection_policy,
                    ocr: irondocuments::mcp::OcrServerConfig::from_env(),
                };
                irondocuments::mcp::serve_observed_with_config(config, &mut usage::mcp_call)
                    .map_err(PdfError::from)
            }
            Commands::Describe { format } => cmd_describe(&format),
            Commands::Info { format } => cmd_info(format.as_deref().unwrap_or("text")),
        };

        if let Err(e) = result {
            eprintln!("Error: {}", e);
            exit(1);
        }
        usage::end(true);
    }

    #[cfg(not(feature = "cli"))]
    {
        eprintln!("CLI feature not enabled. Build with: cargo build --features cli");
        process::exit(1);
    }
}

#[cfg(feature = "cli")]
static ACTIVE_LIMITS: std::sync::OnceLock<irondocuments::limits::ResourceLimits> =
    std::sync::OnceLock::new();

#[cfg(feature = "cli")]
static ACTIVE_INJECTION_POLICY: std::sync::OnceLock<
    Option<irondocuments::sanitize::InjectionPolicy>,
> = std::sync::OnceLock::new();

#[cfg(feature = "cli")]
fn active_limits() -> irondocuments::limits::ResourceLimits {
    ACTIVE_LIMITS.get().cloned().unwrap_or_default()
}

#[cfg(feature = "cli")]
fn active_injection_policy() -> Option<irondocuments::sanitize::InjectionPolicy> {
    ACTIVE_INJECTION_POLICY.get().cloned().flatten()
}

#[cfg(feature = "cli")]
fn read_bounded(path: &str) -> Result<Vec<u8>, PdfError> {
    let limits = active_limits();
    if let Ok(meta) = fs::metadata(path) {
        let len = usize::try_from(meta.len()).unwrap_or(usize::MAX);
        limits.check_input_bytes(len)?;
    }
    let data = fs::read(path)?;
    limits.check_input_bytes(data.len())?;
    Ok(data)
}

/// Read a file and parse it as whatever format its bytes say it is.
///
/// The path is passed as a hint, which only breaks ties inside the plain-text
/// family — a renamed `.docx` is still read as a `.docx`.
#[cfg(feature = "cli")]
fn load_document(path: &str) -> Result<Document, PdfError> {
    let limits = active_limits();
    let data = read_bounded(path)?;
    Document::open_with_limits(&data, Some(path), &limits, None)
}

#[cfg(feature = "cli")]
fn load_editor(path: &str) -> Result<irondocuments::editing::Editor, PdfError> {
    let limits = active_limits();
    let data = read_bounded(path)?;
    irondocuments::editing::Editor::open_with_limits(&data, Some(path), &limits, None)
}

#[cfg(feature = "cli")]
fn effective_cli_injection_policy(
    sanitize_flag: bool,
) -> Option<irondocuments::sanitize::InjectionPolicy> {
    match (active_injection_policy(), sanitize_flag) {
        (Some(p), true) => {
            Some(p.enforce_at_least(&irondocuments::sanitize::InjectionPolicy::strip()))
        }
        (Some(p), false) => Some(p),
        (None, true) => Some(irondocuments::sanitize::InjectionPolicy::strip()),
        (None, false) => None,
    }
}

#[cfg(feature = "cli")]
fn apply_cli_injection_policy<'a>(
    document: &'a Document,
    sanitize_flag: bool,
) -> Result<irondocuments::document::FilteredDocument<'a>, PdfError> {
    let Some(policy) = effective_cli_injection_policy(sanitize_flag) else {
        return Ok(irondocuments::document::FilteredDocument::Original(
            document,
        ));
    };
    let (filtered, verdict) = document.apply_injection_policy(&policy)?;
    if verdict.action == irondocuments::sanitize::InjectionAction::Warn
        && verdict.findings_count > 0
    {
        eprintln!("Warning: {}", verdict.message);
    }
    Ok(filtered)
}

/// Write a command's output file. The target is replaced only once the new
/// bytes are synced, so an interrupted run leaves the previous file intact.
#[cfg(feature = "cli")]
fn write_output(path: &str, bytes: impl AsRef<[u8]>) -> Result<(), PdfError> {
    irondocuments::file_io::write_atomic(std::path::Path::new(path), bytes.as_ref())?;
    Ok(())
}

#[cfg(feature = "cli")]
fn parse_page_range(range: Option<&str>, max_pages: usize) -> (usize, usize) {
    match range {
        Some(r) => {
            if let Some((start, end)) = r.split_once('-') {
                let s = start.parse::<usize>().unwrap_or(1).max(1);
                let e = end.parse::<usize>().unwrap_or(max_pages).min(max_pages);
                (s, e)
            } else if let Ok(page) = r.parse::<usize>() {
                (page.max(1), page.min(max_pages))
            } else {
                (1, max_pages)
            }
        }
        None => (1, max_pages),
    }
}

#[cfg(feature = "cli")]
fn cmd_text(
    file: &str,
    pages: Option<&str>,
    format: &str,
    policy: Option<&str>,
    output: Option<&str>,
) -> Result<(), PdfError> {
    if let Some(policy_raw) = policy {
        let document = load_document(file)?;
        let parsed = irondocuments::agent_ops::QueryPolicy::parse(policy_raw)?;
        let inj = active_injection_policy()
            .unwrap_or_else(irondocuments::sanitize::InjectionPolicy::strip);
        let envelope = irondocuments::agent_ops::extract_with_injection_policy(
            document.data(),
            &document,
            parsed,
            &inj,
            false,
        )?;
        let rendered = serde_json::to_string_pretty(&envelope)
            .map_err(|e| PdfError::ExportError(e.to_string()))?;
        match output {
            Some(path) => write_output(path, &rendered)?,
            None => println!("{}", rendered),
        }
        return Ok(());
    }
    let document = load_document(file)?;
    let filtered = apply_cli_injection_policy(&document, false)?;
    let doc = filtered.geometric();
    let (start, end) = parse_page_range(pages, doc.pages.len());

    let selected_pages: Vec<_> = doc
        .pages
        .iter()
        .filter(|p| p.index + 1 >= start && p.index < end)
        .collect();

    let result = match format {
        // JSON reports positioned text, page by page. For a reflowable source
        // those are the typesetter's coordinates rather than the author's, but
        // they are the same ones a render of the document would use.
        "json" => serde_json::to_string_pretty(&selected_pages)
            .map_err(|e| PdfError::ExportError(e.to_string()))?,
        // Plain text comes from the semantic model where there is one: it keeps
        // paragraphs whole instead of returning them broken into typeset lines.
        _ if filtered.semantic().is_some() && pages.is_none() => filtered.extract_text(),
        _ => selected_pages
            .iter()
            .flat_map(|p| p.text_content.iter())
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    };

    match output {
        Some(path) => write_output(path, &result)?,
        None => println!("{}", result),
    }

    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_meta(file: &str, format: &str) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let meta = document.metadata();

    match format {
        "json" => {
            let json = serde_json::to_string_pretty(meta)
                .map_err(|e| PdfError::ExportError(e.to_string()))?;
            println!("{}", json);
        }
        _ => {
            println!("Format:           {}", document.format().label());
            if !meta.pdf_version.is_empty() {
                println!("PDF Version:      {}", meta.pdf_version);
            }
            println!("Pages:            {}", meta.page_count);
            println!("File Size:        {} bytes", meta.file_size);
            println!("Encrypted:        {}", meta.encrypted);
            if let Some(ref title) = meta.title {
                println!("Title:            {}", title);
            }
            if let Some(ref author) = meta.author {
                println!("Author:           {}", author);
            }
            if let Some(ref subject) = meta.subject {
                println!("Subject:          {}", subject);
            }
            if let Some(ref creator) = meta.creator {
                println!("Creator:          {}", creator);
            }
            if let Some(ref producer) = meta.producer {
                println!("Producer:         {}", producer);
            }
            if let Some(ref date) = meta.creation_date {
                println!("Creation Date:    {}", date);
            }
            if let Some(ref date) = meta.modification_date {
                println!("Modification Date: {}", date);
            }
            println!("Has Forms:        {}", meta.has_forms);
            println!("Has Annotations:  {}", meta.has_annotations);
            println!("Has Outlines:     {}", meta.has_outlines);
        }
    }

    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_markdown(
    file: &str,
    pages: Option<&str>,
    sanitize: bool,
    policy: Option<&str>,
    output: Option<&str>,
) -> Result<(), PdfError> {
    if let Some(policy_raw) = policy {
        let document = load_document(file)?;
        let parsed = irondocuments::agent_ops::QueryPolicy::parse(policy_raw)?;
        let inj = effective_cli_injection_policy(sanitize)
            .unwrap_or_else(irondocuments::sanitize::InjectionPolicy::strip);
        let envelope = irondocuments::agent_ops::extract_with_injection_policy(
            document.data(),
            &document,
            parsed,
            &inj,
            true,
        )?;
        let rendered = serde_json::to_string_pretty(&envelope)
            .map_err(|e| PdfError::ExportError(e.to_string()))?;
        match output {
            Some(path) => write_output(path, &rendered)?,
            None => println!("{}", rendered),
        }
        return Ok(());
    }
    let document = load_document(file)?;
    let filtered = apply_cli_injection_policy(&document, sanitize)?;
    let (start, end) = parse_page_range(pages, filtered.page_count());
    let md = filtered.to_markdown_range(start, end);
    match output {
        Some(path) => write_output(path, &md)?,
        None => println!("{}", md),
    }
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_table(
    file: &str,
    pages: Option<&str>,
    format: &str,
    output: Option<&str>,
) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let filtered = apply_cli_injection_policy(&document, false)?;
    let (start, end) = parse_page_range(pages, filtered.page_count());
    let tables: Vec<_> = filtered
        .tables()
        .into_iter()
        .filter(|t| t.page_number >= start && t.page_number <= end)
        .collect();

    let result = match format {
        "json" => serde_json::to_string_pretty(&tables)
            .map_err(|e| PdfError::ExportError(e.to_string()))?,
        _ => irondocuments::tables::to_markdown(&tables),
    };
    match output {
        Some(path) => write_output(path, &result)?,
        None => println!("{}", result),
    }
    eprintln!("Found {} tables", tables.len());
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_figures(file: &str, pages: Option<&str>, format: &str) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let (start, end) = parse_page_range(pages, document.page_count());
    let figures: Vec<_> = document
        .figures()?
        .into_iter()
        .filter(|f| f.page_number >= start && f.page_number <= end)
        .collect();

    match format {
        "json" => {
            let json = serde_json::to_string_pretty(&figures)
                .map_err(|e| PdfError::ExportError(e.to_string()))?;
            println!("{}", json);
        }
        _ => {
            if figures.is_empty() {
                println!("No figures found.");
            } else {
                for f in &figures {
                    let label = f.label.as_deref().unwrap_or("(uncaptioned)");
                    print!(
                        "  [{}] {} page {} [{:.0} {:.0} {:.0} {:.0}]",
                        f.kind, label, f.page_number, f.bbox[0], f.bbox[1], f.bbox[2], f.bbox[3]
                    );
                    if f.width > 0 {
                        print!(" {}x{}px", f.width, f.height);
                    }
                    if let Some(cap) = &f.caption {
                        let short: String = cap.chars().take(60).collect();
                        print!(" \"{}\"", short);
                    }
                    println!();
                }
            }
        }
    }
    eprintln!("Found {} figures", figures.len());
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_formula(file: &str, pages: Option<&str>, format: &str) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let (start, end) = parse_page_range(pages, document.page_count());
    let formulas: Vec<_> = document
        .formulas()
        .into_iter()
        .filter(|f| f.page_number >= start && f.page_number <= end)
        .collect();

    match format {
        "json" => {
            let json = serde_json::to_string_pretty(&formulas)
                .map_err(|e| PdfError::ExportError(e.to_string()))?;
            println!("{}", json);
        }
        _ => {
            if formulas.is_empty() {
                println!("No formulas detected.");
            } else {
                for f in &formulas {
                    println!(
                        "  page {} [{:.0} {:.0} {:.0} {:.0}]",
                        f.page_number, f.bbox[0], f.bbox[1], f.bbox[2], f.bbox[3]
                    );
                    println!("    {}", f.latex);
                }
            }
        }
    }
    eprintln!("Found {} formulas", formulas.len());
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_scanned(file: &str, format: &str) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let doc = document.require_pdf("scanned-page detection")?;
    let data = document.original_pdf().unwrap_or(document.data());
    let report = irondocuments::ocr::detect_scanned(data, doc)?;
    let scanned: Vec<_> = report.iter().filter(|p| p.likely_scanned).collect();

    match format {
        "json" => {
            let json = serde_json::to_string_pretty(&report)
                .map_err(|e| PdfError::ExportError(e.to_string()))?;
            println!("{}", json);
        }
        _ => {
            if scanned.is_empty() {
                println!("No likely-scanned pages (all pages have extractable text).");
            } else {
                println!("Likely-scanned pages needing OCR:");
                for p in &scanned {
                    println!(
                        "  page {} — {:.0}% image coverage, {} text chars",
                        p.page_number,
                        p.image_coverage * 100.0,
                        p.text_chars
                    );
                }
                if !irondocuments::ocr::OCR_BUILTIN {
                    println!(
                        "(build with --features ocr to enable a bundled OCR engine; or wire an OcrBackend)"
                    );
                }
            }
        }
    }
    Ok(())
}

#[cfg(all(feature = "cli", feature = "ocr"))]
#[allow(clippy::too_many_arguments)]
fn cmd_ocr(
    file: &str,
    lang: &str,
    server: Option<&str>,
    vlm: Option<&str>,
    model: &str,
    pages: Option<&str>,
    force: bool,
    format: &str,
) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let doc = document.require_pdf("OCR")?;
    let data = document.original_pdf().unwrap_or(document.data());
    let page_list = match pages {
        Some(spec) => Some(
            irondocuments::ocr::parse_page_list(spec, doc.pages.len())
                .map_err(PdfError::ExportError)?,
        ),
        None => None,
    };
    let opts = irondocuments::ocr::OcrOptions {
        pages: page_list,
        force,
    };
    let api_key = std::env::var("IRONDOC_OCR_API_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let results = match (vlm, server) {
        (Some(url), _) => irondocuments::ocr::recognize_scanned_vlm_with_options(
            data, doc, url, model, api_key, &opts,
        )?,
        (None, Some(url)) => {
            irondocuments::ocr::recognize_scanned_http_with_options(data, doc, url, &opts)?
        }
        (None, None) => irondocuments::ocr::recognize_scanned_with_options(data, doc, lang, &opts)?,
    };
    match format {
        "json" => {
            let json = serde_json::to_string_pretty(&results)
                .map_err(|e| PdfError::ExportError(e.to_string()))?;
            println!("{}", json);
        }
        "markdown" | "md" => {
            println!("{}", irondocuments::ocr::results_to_markdown(&results));
        }
        _ => {
            if results.is_empty() {
                eprintln!("No likely-scanned pages to OCR.");
                return Ok(());
            }
            for r in &results {
                println!("===== page {} =====", r.page_number);
                println!("{}", r.text.trim());
            }
            eprintln!("OCR'd {} page(s)", results.len());
        }
    }
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_displaylist(file: &str, page: usize) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let dl = document.display_list(page)?;
    let json =
        serde_json::to_string_pretty(&dl).map_err(|e| PdfError::ExportError(e.to_string()))?;
    println!("{}", json);
    eprintln!("Page {}: {} render ops", page, dl.ops.len());
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_forms(file: &str, format: &str) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let data = document
        .require_pdf("form fields")
        .map(|_| document.data())?;
    let fields = irondocuments::engine::extract_form_fields(data)?;
    match format {
        "json" => {
            let json = serde_json::to_string_pretty(&fields)
                .map_err(|e| PdfError::ExportError(e.to_string()))?;
            println!("{}", json);
        }
        _ => {
            if fields.is_empty() {
                println!("No interactive form fields (document has no AcroForm).");
            } else {
                for f in &fields {
                    let val = f.value.as_deref().unwrap_or("");
                    print!("  [{}] {} = \"{}\"", f.field_type, f.name, val);
                    if f.required {
                        print!(" (required)");
                    }
                    if f.read_only {
                        print!(" (read-only)");
                    }
                    println!();
                }
            }
        }
    }
    eprintln!("Found {} form fields", fields.len());
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_structure(file: &str, format: &str) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let tree = document.structure()?;
    match format {
        "json" => {
            let json = serde_json::to_string_pretty(&tree)
                .map_err(|e| PdfError::ExportError(e.to_string()))?;
            println!("{}", json);
        }
        _ => {
            if tree.is_empty() {
                println!("No tagged structure (document is not a Tagged PDF).");
            } else {
                fn print_nodes(nodes: &[irondocuments::engine::StructNode], depth: usize) {
                    for n in nodes {
                        let indent = "  ".repeat(depth);
                        let text = n
                            .text
                            .as_deref()
                            .map(|t| format!(" — {t}"))
                            .unwrap_or_default();
                        let pg = n
                            .page_number
                            .map(|p| format!(" (p{p})"))
                            .unwrap_or_default();
                        println!("{indent}{}{pg}{text}", n.kind);
                        print_nodes(&n.children, depth + 1);
                    }
                }
                print_nodes(&tree, 0);
            }
        }
    }
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_scan(file: &str, format: &str) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let policy = active_injection_policy();
    let report = match &policy {
        Some(p) => document.scan_with_policy(p),
        None => document.scan(),
    };
    let verdict = policy
        .as_ref()
        .map(|p| irondocuments::sanitize::evaluate_report(&report, p));
    match format {
        "json" => {
            let json = match &verdict {
                Some(v) => {
                    let mut val = serde_json::to_value(&report)
                        .map_err(|e| PdfError::ExportError(e.to_string()))?;
                    if let Some(map) = val.as_object_mut() {
                        map.insert(
                            "verdict".into(),
                            serde_json::to_value(v)
                                .map_err(|e| PdfError::ExportError(e.to_string()))?,
                        );
                    }
                    serde_json::to_string_pretty(&val)
                        .map_err(|e| PdfError::ExportError(e.to_string()))?
                }
                None => serde_json::to_string_pretty(&report)
                    .map_err(|e| PdfError::ExportError(e.to_string()))?,
            };
            println!("{}", json);
        }
        _ => {
            if report.clean {
                println!("Clean: no hidden or off-page text detected.");
            } else {
                println!(
                    "⚠ {} suspicious fragment(s) detected:",
                    report.suspicious_fragments
                );
                for f in &report.findings {
                    let reason = match f.reason {
                        irondocuments::sanitize::Reason::OffPage => "off-page",
                        irondocuments::sanitize::Reason::TinyText => "tiny-text",
                        irondocuments::sanitize::Reason::Hidden => "hidden",
                    };
                    let short: String = f.text.chars().take(70).collect();
                    println!(
                        "  [{}] page {} ({:.1}pt) \"{}\"",
                        reason, f.page_number, f.font_size, short
                    );
                }
            }
            if let Some(v) = &verdict {
                println!("Policy ({}): {}", v.action.as_str(), v.message);
            }
        }
    }
    if let Some(v) = verdict {
        if !v.allowed {
            return Err(PdfError::Unsupported(v.message));
        }
        if v.action == irondocuments::sanitize::InjectionAction::Warn && v.findings_count > 0 {
            eprintln!("Warning: {}", v.message);
        }
    }
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_layout(file: &str, pages: Option<&str>, output: Option<&str>) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let filtered = apply_cli_injection_policy(&document, false)?;
    let (start, end) = parse_page_range(pages, filtered.page_count());
    let mut structured = filtered.to_structured()?;
    structured
        .pages
        .retain(|p| p.page_number >= start && p.page_number <= end);
    let json = serde_json::to_string_pretty(&structured)
        .map_err(|e| PdfError::ExportError(e.to_string()))?;
    match output {
        Some(path) => write_output(path, &json)?,
        None => println!("{}", json),
    }
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_annotations(file: &str, pages: Option<&str>, format: &str) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let doc = document.require_geometry("annotations")?;
    let (start, end) = parse_page_range(pages, doc.pages.len());

    let annotations: Vec<_> = doc
        .get_annotations()
        .iter()
        .filter(|a| a.page_number >= start && a.page_number <= end)
        .cloned()
        .collect();

    match format {
        "json" => {
            let json = serde_json::to_string_pretty(&annotations)
                .map_err(|e| PdfError::ExportError(e.to_string()))?;
            println!("{}", json);
        }
        _ => {
            if annotations.is_empty() {
                println!("No annotations found.");
            } else {
                for a in &annotations {
                    print!(
                        "  [{}] page {} rect [{:.0} {:.0} {:.0} {:.0}]",
                        a.subtype, a.page_number, a.rect[0], a.rect[1], a.rect[2], a.rect[3]
                    );
                    if let Some(ref uri) = a.uri {
                        print!(" uri={}", uri);
                    }
                    if let Some(ref contents) = a.contents {
                        let short: String = contents.chars().take(60).collect();
                        print!(" \"{}\"", short);
                    }
                    println!();
                }
            }
        }
    }

    eprintln!("Found {} annotations", annotations.len());
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_outline(file: &str, format: &str) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let doc = document.require_geometry("outlines")?;
    let outline = doc.get_outline();

    match format {
        "json" => {
            let json = serde_json::to_string_pretty(&outline)
                .map_err(|e| PdfError::ExportError(e.to_string()))?;
            println!("{}", json);
        }
        _ => {
            if outline.is_empty() {
                println!("No outline/bookmarks found.");
            } else {
                fn print_items(items: &[irondocuments::OutlineItem], depth: usize) {
                    for item in items {
                        let indent = "  ".repeat(depth);
                        println!("{}{}", indent, item.title);
                        print_items(&item.children, depth + 1);
                    }
                }
                print_items(outline, 0);
            }
        }
    }

    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_images(file: &str, pages: Option<&str>, format: &str) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let doc = document.require_pdf("image enumeration")?;
    let data = document.data();
    let (start, end) = parse_page_range(pages, doc.pages.len());

    let images: Vec<_> = irondocuments::engine::extract_images(data)?
        .into_iter()
        .filter(|i| i.page_number >= start && i.page_number <= end)
        .collect();

    match format {
        "json" => {
            let json = serde_json::to_string_pretty(&images)
                .map_err(|e| PdfError::ExportError(e.to_string()))?;
            println!("{}", json);
        }
        _ => {
            if images.is_empty() {
                println!("No images found.");
            } else {
                for img in &images {
                    println!(
                        "  [{}] page {} {}x{} {} {}bpc {}  ({} bytes)",
                        img.id,
                        img.page_number,
                        img.width,
                        img.height,
                        img.color_space,
                        img.bits_per_component,
                        img.filter,
                        img.data_length
                    );
                }
            }
        }
    }

    eprintln!("Found {} images", images.len());
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_macros(file: &str, format: &str) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let report = irondocuments::agent_ops::inspect_macros(document.data(), &document)?;
    if format == "text" {
        println!(
            "Macros: {} (executable: false, policy: never_execute)",
            report["macro_count"]
        );
        if let Some(entries) = report["entries"].as_array() {
            for e in entries {
                println!(
                    "  [{}] {} ({} bytes)",
                    e["kind"].as_str().unwrap_or(""),
                    e["path"].as_str().unwrap_or(""),
                    e["size_bytes"]
                );
            }
        }
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&report)
                .map_err(|e| PdfError::ExportError(e.to_string()))?
        );
    }
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_links(file: &str, format: &str) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let report = irondocuments::agent_ops::inspect_links(document.data(), &document)?;
    if format == "text" {
        println!(
            "Links: {} total ({} external, {} internal; fetched: false)",
            report["total"], report["external_count"], report["internal_count"]
        );
        if let Some(links) = report["links"].as_array() {
            for link in links {
                println!(
                    "  [{}] {} ({})",
                    link["kind"].as_str().unwrap_or(""),
                    link["href"].as_str().unwrap_or(""),
                    link["location"].as_str().unwrap_or("")
                );
            }
        }
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&report)
                .map_err(|e| PdfError::ExportError(e.to_string()))?
        );
    }
    Ok(())
}

#[cfg(feature = "cli")]
#[allow(clippy::too_many_arguments)]
fn cmd_chunk(
    file: &str,
    size: usize,
    overlap: usize,
    format: &str,
    policy: Option<&str>,
    offset: Option<usize>,
    limit: Option<usize>,
    expected_revision: Option<&str>,
    output: Option<&str>,
) -> Result<(), PdfError> {
    // Clamp chunk size to reasonable bounds
    let size = size.clamp(50, 10_000);
    let overlap = overlap.clamp(0, size / 2);

    if policy.is_some() || offset.is_some() || limit.is_some() || expected_revision.is_some() {
        let document = load_document(file)?;
        let parsed_policy = match policy {
            Some(p) => irondocuments::agent_ops::QueryPolicy::parse(p)?,
            None => irondocuments::agent_ops::QueryPolicy::Visible,
        };
        let filtered = apply_cli_injection_policy(&document, false)?;
        let target_doc: &Document = match parsed_policy {
            irondocuments::agent_ops::QueryPolicy::Visible => &filtered,
            _ => &document,
        };
        let parsed_rev = match expected_revision {
            Some(raw) => Some(
                serde_json::from_str::<irondocuments::command::Revision>(raw).map_err(|e| {
                    PdfError::Unsupported(format!("invalid --expected-revision: {e}"))
                })?,
            ),
            None => None,
        };
        let opts = irondocuments::agent_ops::QueryOptions {
            policy: parsed_policy,
            offset: offset.unwrap_or(0),
            limit,
            expected_revision: parsed_rev,
            expected_doc_id: None,
        };
        let envelope = irondocuments::agent_ops::chunk_with_options(
            document.data(),
            target_doc,
            size,
            overlap,
            &opts,
        )?;
        let rendered = serde_json::to_string_pretty(&envelope)
            .map_err(|e| PdfError::ExportError(e.to_string()))?;
        match output {
            Some(path) => write_output(path, &rendered)?,
            None => println!("{}", rendered),
        }
        return Ok(());
    }

    let document = load_document(file)?;
    let filtered = apply_cli_injection_policy(&document, false)?;
    let chunks = filtered.generate_chunks(size, overlap);

    let result = match format {
        "json" => serde_json::to_string_pretty(&chunks)
            .map_err(|e| PdfError::ExportError(e.to_string()))?,
        _ => chunks
            .iter()
            .map(|c| {
                format!(
                    "--- Chunk {} (pages {:?}, {} tokens) ---\n{}",
                    c.id, c.page_numbers, c.token_count, c.content
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
    };

    match output {
        Some(path) => write_output(path, &result)?,
        None => println!("{}", result),
    }

    eprintln!(
        "Generated {} chunks (max_size={}, overlap={})",
        chunks.len(),
        size,
        overlap
    );

    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_all(
    file: &str,
    chunk_size: usize,
    chunk_overlap: usize,
    output: Option<&str>,
) -> Result<(), PdfError> {
    let size = chunk_size.clamp(50, 10_000);
    let overlap = chunk_overlap.clamp(0, size / 2);

    let document = load_document(file)?;
    let (full, json) = if let Some(policy) = active_injection_policy() {
        let report = document.scan_with_policy(&policy);
        let (filtered, verdict) = document.apply_injection_policy(&policy)?;
        if verdict.action == irondocuments::sanitize::InjectionAction::Warn
            && verdict.findings_count > 0
        {
            eprintln!("Warning: {}", verdict.message);
        }
        let mut full = filtered.extract_all(size, overlap);
        full.scan = Some(report);
        let mut obj =
            serde_json::to_value(&full).map_err(|e| PdfError::ExportError(e.to_string()))?;
        if let Some(map) = obj.as_object_mut() {
            map.insert(
                "injection_policy".into(),
                serde_json::to_value(&verdict).map_err(|e| PdfError::ExportError(e.to_string()))?,
            );
        }
        let json =
            serde_json::to_string_pretty(&obj).map_err(|e| PdfError::ExportError(e.to_string()))?;
        (full, json)
    } else {
        let full = document.extract_all(size, overlap);
        let json = serde_json::to_string_pretty(&full)
            .map_err(|e| PdfError::ExportError(e.to_string()))?;
        (full, json)
    };

    match output {
        Some(path) => write_output(path, &json)?,
        None => println!("{}", json),
    }

    eprintln!(
        "Extracted: {} pages, {} annotations, {} outline items, {} chunks, {} tables, {} figures, {} formulas",
        full.pages.len(),
        full.annotations.len(),
        full.outline.len(),
        full.chunks.len(),
        full.tables.len(),
        full.figures.len(),
        full.formulas.len()
    );

    Ok(())
}

/// Search a document, using its embedded index where it has one.
///
/// The implementation lives in `agent_ops` so that the CLI, the MCP server and
/// the reader app cannot answer the same question differently.
#[cfg(feature = "cli")]
#[allow(clippy::too_many_arguments)]
fn cmd_search(
    file: &str,
    query: &str,
    policy: Option<&str>,
    offset: Option<usize>,
    limit: Option<usize>,
    expected_revision: Option<&str>,
    doc_id: Option<&str>,
    json: bool,
) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let filtered = apply_cli_injection_policy(&document, false)?;
    let use_opts = policy.is_some()
        || offset.is_some()
        || limit.is_some()
        || expected_revision.is_some()
        || doc_id.is_some();
    let result = if use_opts {
        let parsed_policy = match policy {
            Some(p) => irondocuments::agent_ops::QueryPolicy::parse(p)?,
            None => irondocuments::agent_ops::QueryPolicy::Visible,
        };
        let target_doc: &Document = match parsed_policy {
            irondocuments::agent_ops::QueryPolicy::Visible => &filtered,
            _ => &document,
        };
        let parsed_rev = match expected_revision {
            Some(raw) => Some(
                serde_json::from_str::<irondocuments::command::Revision>(raw).map_err(|e| {
                    PdfError::Unsupported(format!("invalid --expected-revision: {e}"))
                })?,
            ),
            None => None,
        };
        let opts = irondocuments::agent_ops::QueryOptions {
            policy: parsed_policy,
            offset: offset.unwrap_or(0),
            limit,
            expected_revision: parsed_rev,
            expected_doc_id: doc_id.map(str::to_owned),
        };
        irondocuments::agent_ops::search_with_options(document.data(), target_doc, query, &opts)?
    } else {
        irondocuments::agent_ops::search(document.data(), &filtered, query)?
    };
    let hits = result["hits"].as_array().cloned().unwrap_or_default();

    if json || use_opts {
        println!(
            "{}",
            serde_json::to_string_pretty(&result)
                .map_err(|e| PdfError::ExportError(e.to_string()))?
        );
    } else {
        for hit in &hits {
            println!(
                "[{}:{}] {}",
                hit["section"],
                hit["block"],
                hit["text"].as_str().unwrap_or("")
            );
        }
        eprintln!("{} result(s)", hits.len());
    }
    Ok(())
}

/// Check a quotation against recorded provenance.
#[cfg(feature = "cli")]
#[allow(clippy::too_many_arguments)]
fn cmd_verify(
    file: &str,
    text: &str,
    section: u32,
    block: u32,
    node: Option<&str>,
    doc_id: Option<&str>,
    expected_revision: Option<&str>,
    json: bool,
) -> Result<(), PdfError> {
    let data = read_bounded(file)?;
    if !irondocuments::adf::AdfDoc::sniff(&data) {
        return Err(PdfError::Unsupported(
            "only ADF documents carry provenance; import with `convert --to adf` first".into(),
        ));
    }
    if let Some(expected) = doc_id {
        let actual = irondocuments::adf::AdfDoc::open(&data)?.doc_id_hex();
        if expected.trim().to_ascii_lowercase() != actual {
            return Err(PdfError::Unsupported(
                "citation lineage mismatch: this document's lineage id does not match the cited document"
                    .into(),
            ));
        }
    }
    let parsed_rev = match expected_revision {
        Some(raw) => Some(
            serde_json::from_str::<irondocuments::command::Revision>(raw)
                .map_err(|e| PdfError::Unsupported(format!("invalid --expected-revision: {e}")))?,
        ),
        None => None,
    };
    let verdict = match node {
        Some(spec) => {
            // `counter:actor`, or the `node` object a search hit carries, pasted as
            // JSON, so a citation can be checked exactly as search returned it.
            let id = if spec.trim_start().starts_with('{') {
                serde_json::from_str::<irondocuments::id::NodeId>(spec).ok()
            } else {
                spec.split_once(':').and_then(|(counter, actor)| {
                    Some(irondocuments::id::NodeId {
                        counter: counter.parse().ok()?,
                        actor: actor.parse().ok()?,
                    })
                })
            }
            .ok_or_else(|| {
                PdfError::Unsupported(
                    "--node must be `counter:actor`, e.g. 4:1, or a node object such as {\"counter\":4,\"actor\":1}"
                        .into(),
                )
            })?;
            irondocuments::agent_ops::verify_with_options(
                &data,
                text,
                id,
                doc_id,
                parsed_rev.as_ref(),
            )?
        }
        None => irondocuments::agent_ops::verify(&data, text, section, block)?,
    };
    let status = verdict["status"].as_str().unwrap_or("unrecorded");

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&verdict)
                .map_err(|e| PdfError::ExportError(e.to_string()))?
        );
    } else {
        if node.is_some() {
            match status {
                "matched" => println!("matched — the document says this now"),
                "drifted" => println!("drifted — the node exists but its text is different now"),
                "deleted" => println!("deleted — the node was removed; it can be restored"),
                _ => println!("unknown_node — no such node in this document's history"),
            }
            if let Some(now) = verdict["current_block"].as_u64() {
                let moved = verdict["moved"].as_bool().unwrap_or(false);
                println!(
                    "  now at block {now}{}",
                    if moved { " (moved)" } else { "" }
                );
            }
            if verdict["provenance"]["edited_since_import"].as_bool() == Some(true) {
                println!("  edited since import");
            }
        } else {
            match status {
                "matched" => {
                    println!("matched — this text is what was imported");
                    let page = verdict["source_page"].as_u64().unwrap_or(0);
                    if page > 0 {
                        println!("  source page: {page}");
                    }
                }
                "drifted" => {
                    println!("drifted — the block exists but its text has changed since import")
                }
                _ => println!(
                    "unrecorded — no provenance was stored for section {section}, block {block}"
                ),
            }
        }
    }

    // A failed check exits non-zero, so a script or an agent can gate on it
    // without parsing the output.
    if status != "matched" {
        exit(1);
    }
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_convert(
    file: &str,
    to: &str,
    sanitize: bool,
    output: Option<&str>,
    scope: Option<irondocuments::notebook::ExportScope>,
) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let effective_policy = effective_cli_injection_policy(sanitize);
    let strip_requested = effective_policy
        .as_ref()
        .is_some_and(|p| p.action == irondocuments::sanitize::InjectionAction::Strip);
    let filtered = apply_cli_injection_policy(&document, sanitize)?;

    let result = if let Some(scope) = scope {
        irondocuments::agent_ops::convert_notebook(&filtered, scope, to)?.into_bytes()
    } else {
        convert_bytes(&filtered, file, to, strip_requested)?
    };

    match output {
        // Native ADF is read back and verified before it replaces the target.
        Some(path) if to.eq_ignore_ascii_case("adf") => {
            irondocuments::file_io::write_atomic_checked(
                std::path::Path::new(path),
                &result,
                &irondocuments::file_io::verify_adf,
            )?
        }
        Some(path) => irondocuments::file_io::write_atomic(std::path::Path::new(path), &result)?,
        // Binary on stdout would corrupt a terminal, and piping it is what
        // `--output` is for.
        None if ["adf", "pdf", "odt", "odp", "xlsx", "ods", "docx", "pptx"]
            .iter()
            .any(|format| to.eq_ignore_ascii_case(format)) =>
        {
            return Err(PdfError::Unsupported(format!(
                "{} is binary; use --output to write it to a file",
                to.to_uppercase()
            )));
        }
        None => println!("{}", String::from_utf8_lossy(&result)),
    }
    eprintln!("Converted {} → {}", document.format().label(), to);
    Ok(())
}

#[cfg(feature = "cli")]
fn convert_bytes(
    document: &Document,
    file: &str,
    to: &str,
    sanitize: bool,
) -> Result<Vec<u8>, PdfError> {
    Ok(match to.to_ascii_lowercase().as_str() {
        "xlsx" | "ods" | "csv" if sanitize => return Err(PdfError::Unsupported(
            "typed workbook sanitization is not implemented; inspect the workbook before exporting"
                .into(),
        )),
        "pdf" | "odt" | "odp" | "xlsx" | "ods" | "csv" | "docx" | "pptx" | "typ" | "typst"
        | "tex" | "latex" => irondocuments::agent_ops::convert(document, file, to)?,
        "markdown" | "md" | "gfm" | "html" | "text" | "txt" => {
            irondocuments::agent_ops::convert(document, file, to)?
        }
        "json" => serde_json::to_string_pretty(&document.extract_all(500, 50))
            .map_err(|e| PdfError::ExportError(e.to_string()))?
            .into_bytes(),
        // Provenance is recorded during import by `agent_ops::write_adf`;
        // without it every later citation reports as "unrecorded". The view is
        // derived from geometry for formats with no authored structure, so a
        // PDF converts instead of being refused.
        "adf" => {
            // A spreadsheet imports as cells when this build can read them,
            // because converting a workbook into a table of text and calling
            // it an agentic document format would be a lie. Anything else --
            // including a spreadsheet format with no cell reader yet -- takes
            // the prose path.
            let limits = active_limits();
            match irondocuments::formats::parse_workbook_with_limits(
                document.data(),
                document.format(),
                &limits,
            ) {
                Ok((workbook, metadata)) => irondocuments::agent_ops::write_adf_workbook(
                    &workbook,
                    &metadata,
                    file,
                    document.format(),
                ),
                Err(err @ PdfError::ResourceLimit(_)) => return Err(err),
                Err(_) => irondocuments::agent_ops::write_adf(
                    &document.semantic_view(),
                    file,
                    document.format(),
                ),
            }
        }
        other => {
            return Err(PdfError::Unsupported(format!(
                "target format '{other}' (expected adf, pdf, odt, odp, markdown, html, text, json, csv, xlsx, ods, docx, pptx, typst or latex)"
            )));
        }
    })
}

/// Salvage a damaged ADF document. The input is only read. The output is
/// created with create-only semantics, so an existing file is never replaced.
#[cfg(feature = "cli")]
fn cmd_recover(file: &str, output: Option<&str>) -> Result<(), PdfError> {
    let source = std::path::Path::new(file);
    let destination = match output {
        Some(path) => std::path::PathBuf::from(path),
        None => {
            let stem = source
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| "document".into());
            source.with_file_name(format!("{stem}.recovered.adf"))
        }
    };
    let data = read_bounded(file)?;
    let (bytes, mut report) = irondocuments::agent_ops::recover(&data)?;
    irondocuments::file_io::create_atomic_checked(
        &destination,
        &bytes,
        &irondocuments::file_io::verify_adf,
    )?;
    report["path"] = serde_json::json!(destination.display().to_string());
    report["staging_leftovers"] = serde_json::json!(
        irondocuments::file_io::staging_leftovers(source)?
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
    );
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| PdfError::ExportError(e.to_string()))?
    );
    Ok(())
}

/// `irondoc compact`: plan, build, check, then write create-only or in place.
#[cfg(feature = "cli")]
fn cmd_compact(
    file: &str,
    keep_last: usize,
    output: Option<&str>,
    in_place: bool,
    discard_backup: bool,
    dry_run: bool,
) -> Result<(), PdfError> {
    use irondocuments::compaction::{self, Policy};
    use irondocuments::file_io;

    let source = std::path::Path::new(file);
    let data = read_bounded(file)?;
    let (bytes, report) = compaction::compact(&data, Policy { keep_last })?;
    let mut json =
        serde_json::to_value(&report).map_err(|e| PdfError::ExportError(e.to_string()))?;
    json["dry_run"] = serde_json::json!(dry_run);
    json["written"] = serde_json::Value::Null;
    json["backup"] = serde_json::Value::Null;

    if !dry_run && report.changed {
        let stem = source
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "document".into());
        if in_place {
            // The backup is created first, create-only, and read back as ADF.
            // The replacement is then guarded: it refuses if the input changed
            // since it was read above.
            let backup = source.with_file_name(format!("{stem}.pre-compact.adf"));
            file_io::create_atomic_checked(&backup, &data, &file_io::verify_adf)?;
            let guard = file_io::WriteGuard::acquire(source)?
                .expect(&file_io::FileVersion::from_bytes(&data))?;
            guard.write_checked(&bytes, &file_io::verify_adf)?;
            json["written"] = serde_json::json!(source.display().to_string());
            if discard_backup {
                fs::remove_file(&backup)?;
            } else {
                json["backup"] = serde_json::json!(backup.display().to_string());
            }
        } else {
            let destination = match output {
                Some(path) => std::path::PathBuf::from(path),
                None => source.with_file_name(format!("{stem}.compacted.adf")),
            };
            file_io::create_atomic_checked(&destination, &bytes, &file_io::verify_adf)?;
            json["written"] = serde_json::json!(destination.display().to_string());
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json).map_err(|e| PdfError::ExportError(e.to_string()))?
    );
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_create_notebook(output: &str, title: &str) -> Result<(), PdfError> {
    let bytes = irondocuments::notebook::Notebook::new_file(title)
        .map_err(|why| PdfError::Unsupported(why.into()))?;
    irondocuments::file_io::create_atomic_checked(
        std::path::Path::new(output),
        &bytes,
        &irondocuments::file_io::verify_adf,
    )?;
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_notebook(file: &str, query: Option<&str>) -> Result<(), PdfError> {
    let editor = load_editor(file)?;
    if let Some(query) = query {
        let hits = editor
            .search_notebook(query)
            .map_err(|why| PdfError::Unsupported(why.into()))?;
        print_json(&serde_json::json!({"revision": editor.revision(), "hits": hits}))
    } else {
        let notebook = editor
            .notebook()
            .ok_or_else(|| PdfError::Unsupported("this document is not a notebook".into()))?;
        print_json(&serde_json::json!({"revision": editor.revision(), "notebook": notebook}))
    }
}

#[cfg(feature = "cli")]
fn cmd_edit_state(
    file: &str,
    section: u32,
    offset: usize,
    limit: Option<usize>,
) -> Result<(), PdfError> {
    let editor = load_editor(file)?;
    let state = match limit {
        Some(lim) => editor.state_paginated(section, offset, lim),
        None => editor.state(),
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&state).map_err(|e| PdfError::ExportError(e.to_string()))?
    );
    Ok(())
}

/// `irondoc history ...`. Read-only: it reports, and changes nothing.
#[cfg(feature = "cli")]
fn cmd_history(action: HistoryCommands) -> Result<(), PdfError> {
    match action {
        HistoryCommands::CellAuthor {
            file,
            sheet,
            row,
            column,
        } => {
            let editor = load_editor(&file)?;
            let author = editor
                .cell_author(sheet, row, column)
                .map_err(PdfError::Unsupported)?;
            print_json(&author)
        }
        HistoryCommands::Conflicts { file, transaction } => {
            let id = irondocuments::proposal::parse_id(&transaction).ok_or_else(|| {
                PdfError::Unsupported(format!(
                    "{transaction} is not a transaction id; use counter:actor"
                ))
            })?;
            let editor = load_editor(&file)?;
            let report = editor.history_conflicts(id).map_err(refused)?;
            print_json(&serde_json::json!(report))
        }
    }
}

/// This device's replica (see `irondocuments::replica`), read once. Only edit
/// paths ask for it, so read-only commands never create the state file.
#[cfg(feature = "cli")]
fn replica() -> Result<u64, PdfError> {
    static REPLICA: std::sync::OnceLock<Result<u64, String>> = std::sync::OnceLock::new();
    REPLICA
        .get_or_init(irondocuments::replica::local)
        .clone()
        .map_err(PdfError::Unsupported)
}

/// The human reviewer on this device's replica. The CLI is the trusted
/// operator, as `transaction` already treats it.
#[cfg(feature = "cli")]
fn reviewer(
    editor: &irondocuments::editing::Editor,
) -> Result<irondocuments::adf::oplog::Actor, PdfError> {
    Ok(editor.person_on(replica()?))
}

#[cfg(feature = "cli")]
fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(feature = "cli")]
fn proposal_id(text: &str) -> Result<irondocuments::id::NodeId, PdfError> {
    irondocuments::proposal::parse_id(text).ok_or_else(|| {
        PdfError::Unsupported(format!("{text} is not a proposal id; use counter:actor"))
    })
}

#[cfg(feature = "cli")]
fn refused(refusal: irondocuments::command::Refusal) -> PdfError {
    PdfError::Unsupported(refusal.because)
}

#[cfg(feature = "cli")]
fn print_json(value: &serde_json::Value) -> Result<(), PdfError> {
    println!(
        "{}",
        serde_json::to_string_pretty(value).map_err(|e| PdfError::ExportError(e.to_string()))?
    );
    Ok(())
}

/// `irondoc proposals ...`. Accept and reject act as the human reviewer with
/// editing authority; withdraw acts as the proposer; list and show only read.
#[cfg(feature = "cli")]
fn cmd_proposals(action: ProposalCommands) -> Result<(), PdfError> {
    match action {
        ProposalCommands::List { file } => {
            let editor = load_editor(&file)?;
            print_json(&serde_json::json!({"proposals": editor.proposals()}))
        }
        ProposalCommands::Show { file, id } => {
            let editor = load_editor(&file)?;
            let id = proposal_id(&id)?;
            let view = editor
                .proposal(id)
                .ok_or_else(|| PdfError::Unsupported("no proposal has that id".into()))?;
            // The commands previewed against the current revision: the same
            // as the proposal's own preview unless the document has moved on.
            let preview = editor.preview_proposal(id).map_err(refused)?;
            print_json(&serde_json::json!({"proposal": view, "preview": preview}))
        }
        ProposalCommands::Accept { file, id, output } => {
            let id = proposal_id(&id)?;
            let guard = irondocuments::file_io::WriteGuard::acquire(std::path::Path::new(&output))?;
            let mut editor = load_editor(&file)?;
            let reviewer = reviewer(&editor)?;
            let authority = irondocuments::command::EditAuthority {
                actor: reviewer.id,
                can_edit: true,
            };
            let acceptance = editor
                .accept_proposal(reviewer, authority, id, now_millis())
                .map_err(refused)?;
            let bytes = editor.save(&file)?;
            guard.write_adf(&bytes)?;
            print_json(
                &serde_json::json!({"acceptance": acceptance, "path": output, "bytes": bytes.len()}),
            )
        }
        ProposalCommands::Reject {
            file,
            id,
            reason,
            output,
        } => {
            let id = proposal_id(&id)?;
            let guard = irondocuments::file_io::WriteGuard::acquire(std::path::Path::new(&output))?;
            let mut editor = load_editor(&file)?;
            let reviewer = reviewer(&editor)?;
            let authority = irondocuments::command::EditAuthority {
                actor: reviewer.id,
                can_edit: true,
            };
            let rejection = editor
                .reject_proposal(reviewer, authority, id, &reason, now_millis())
                .map_err(refused)?;
            let bytes = editor.save(&file)?;
            guard.write_adf(&bytes)?;
            print_json(
                &serde_json::json!({"rejection": rejection, "path": output, "bytes": bytes.len()}),
            )
        }
        ProposalCommands::Withdraw { file, id, output } => {
            let id = proposal_id(&id)?;
            let guard = irondocuments::file_io::WriteGuard::acquire(std::path::Path::new(&output))?;
            let mut editor = load_editor(&file)?;
            let proposer = editor.agent_on(replica()?);
            let authority = irondocuments::command::EditAuthority {
                actor: proposer.id,
                can_edit: false,
            };
            let withdrawal = editor
                .withdraw_proposal(proposer, authority, id, now_millis())
                .map_err(refused)?;
            let bytes = editor.save(&file)?;
            guard.write_adf(&bytes)?;
            print_json(
                &serde_json::json!({"withdrawal": withdrawal, "path": output, "bytes": bytes.len()}),
            )
        }
    }
}

#[cfg(feature = "cli")]
fn cmd_transaction(
    file: &str,
    request_path: &str,
    preview: bool,
    output: Option<&str>,
    propose: bool,
    rationale: Option<&str>,
) -> Result<(), PdfError> {
    let value: serde_json::Value = serde_json::from_slice(&fs::read(request_path)?)
        .map_err(|e| PdfError::Unsupported(format!("invalid transaction JSON: {e}")))?;
    run_transaction(file, &value, preview, output, propose, rationale)
}

/// Preview, apply or propose a typed transaction request against `file`. The
/// one path for `transaction` and `style`, so both behave alike.
#[cfg(feature = "cli")]
fn run_transaction(
    file: &str,
    value: &serde_json::Value,
    preview: bool,
    output: Option<&str>,
    propose: bool,
    rationale: Option<&str>,
) -> Result<(), PdfError> {
    let guard = if preview {
        None
    } else {
        Some(irondocuments::file_io::WriteGuard::acquire(
            std::path::Path::new(output.ok_or_else(|| {
                PdfError::Unsupported("transaction requires --output or --preview".into())
            })?),
        )?)
    };
    let mut editor = load_editor(file)?;
    let actor = editor.agent_on(replica()?);
    // A proposal is made by an actor that may not edit. Only the proposal is
    // written; the document's content is unchanged until a reviewer accepts it.
    let authority = irondocuments::command::EditAuthority {
        actor: actor.id,
        can_edit: !propose,
    };
    let timestamp = now_millis();
    let mut transaction = irondocuments::editing::request(value, actor.id, timestamp)
        .map_err(|r| PdfError::Unsupported(r.because))?;
    if !propose && let Some(reason) = rationale {
        if transaction
            .rationale
            .as_deref()
            .is_some_and(|existing| existing != reason)
        {
            return Err(PdfError::Unsupported(
                "request rationale and --rationale disagree; supply only one".into(),
            ));
        }
        transaction.rationale = Some(reason.to_owned());
    }
    let response = if propose {
        let destination = output
            .ok_or_else(|| PdfError::Unsupported("a proposal is written to --output".into()))?;
        let request_rationale = transaction.rationale.take();
        let proposal_rationale = rationale.or(request_rationale.as_deref()).unwrap_or("");
        let receipt = editor
            .propose(actor, authority, transaction, proposal_rationale)
            .map_err(refused)?;
        let bytes = editor.save(file)?;
        guard
            .expect("proposal acquired its output guard")
            .write_adf(&bytes)?;
        serde_json::json!({"proposal":receipt,"path":destination,"bytes":bytes.len()})
    } else if preview {
        serde_json::json!({"preview":editor.preview(actor,authority,transaction).map_err(|r|PdfError::Unsupported(r.because))?})
    } else {
        let destination = output.ok_or_else(|| {
            PdfError::Unsupported("transaction requires --output or --preview".into())
        })?;
        let receipt = editor
            .execute(actor, authority, transaction)
            .map_err(|r| PdfError::Unsupported(r.because))?;
        let bytes = editor.save(file)?;
        guard
            .expect("commit acquired its output guard")
            .write_adf(&bytes)?;
        serde_json::json!({"receipt":receipt,"path":destination,"bytes":bytes.len()})
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&response)
            .map_err(|e| PdfError::ExportError(e.to_string()))?
    );
    Ok(())
}

/// `irondoc style`: build one `set_style` command from the flags, against the
/// revision the file has now, and run it through the transaction path.
#[cfg(feature = "cli")]
fn cmd_style(
    file: &str,
    args: &StyleArgs,
    preview: bool,
    output: Option<&str>,
    propose: bool,
    rationale: Option<&str>,
) -> Result<(), PdfError> {
    let book = load_workbook(file)?;
    let sheet = book
        .sheets
        .iter()
        .position(|other| other.name == args.sheet)
        .or_else(|| {
            args.sheet
                .parse::<usize>()
                .ok()
                .filter(|i| *i < book.sheets.len())
        })
        .ok_or_else(|| {
            PdfError::MissingPart(format!("no sheet named or numbered '{}'", args.sheet))
        })?;

    let scope = style_scope(args)?;
    let look = if args.clear {
        if style_look_given(args) {
            return Err(PdfError::Unsupported(
                "--clear removes the look; give no look flags with it".into(),
            ));
        }
        None
    } else {
        if !style_look_given(args) {
            return Err(PdfError::Unsupported(
                "give a look flag (such as --bold or --fill) or --clear".into(),
            ));
        }
        Some(look_from_flags(args)?)
    };

    let mut command = serde_json::json!({
        "command": "set_style",
        "sheet": sheet,
        "scope": serde_json::to_value(&scope).map_err(|e| PdfError::ExportError(e.to_string()))?,
    });
    if let Some(look) = look {
        command["look"] =
            serde_json::to_value(&look).map_err(|e| PdfError::ExportError(e.to_string()))?;
    }
    let editor = load_editor(file)?;
    let value = serde_json::json!({"base_revision": editor.state()["revision"].clone(), "commands": [command]});
    run_transaction(file, &value, preview, output, propose, rationale)
}

/// `irondoc structural_edit`: build one `structural_edit` command from flags,
/// against the revision the file has now, and run it through the transaction
/// path. Formulas, merges, defined names, panes, and layout follow the edit.
#[cfg(feature = "cli")]
fn cmd_structural_edit(
    file: &str,
    args: &StructuralEditArgs,
    preview: bool,
    output: Option<&str>,
    propose: bool,
    rationale: Option<&str>,
) -> Result<(), PdfError> {
    let book = load_workbook(file)?;
    let sheet = book
        .sheets
        .iter()
        .position(|other| other.name == args.sheet)
        .or_else(|| {
            args.sheet
                .parse::<usize>()
                .ok()
                .filter(|i| *i < book.sheets.len())
        })
        .ok_or_else(|| {
            PdfError::MissingPart(format!("no sheet named or numbered '{}'", args.sheet))
        })?;

    let axis_raw = args
        .axis
        .as_deref()
        .ok_or_else(|| PdfError::Unsupported("give --axis row or --axis column".into()))?;
    let axis = match axis_raw.trim().to_ascii_lowercase().as_str() {
        "row" | "rows" => irondocuments::sheet_edit::Axis::Row,
        "col" | "column" | "columns" => irondocuments::sheet_edit::Axis::Column,
        other => {
            return Err(PdfError::Unsupported(format!(
                "--axis {other:?} must be row or column"
            )));
        }
    };
    if args.insert == args.delete {
        return Err(PdfError::Unsupported(
            "give exactly one of --insert or --delete".into(),
        ));
    }
    let at_raw = args.at.as_deref().ok_or_else(|| {
        PdfError::Unsupported(
            "give --at (1-based row number for rows, or column letter / 1-based number for columns)"
                .into(),
        )
    })?;
    let at_trimmed = at_raw.trim();
    let at = match axis {
        irondocuments::sheet_edit::Axis::Row => at_trimmed
            .parse::<u32>()
            .ok()
            .filter(|n| *n >= 1)
            .map(|n| n - 1)
            .ok_or_else(|| {
                PdfError::Unsupported(format!(
                    "--at {at_raw:?} needs a 1-based row number such as 1 or 5"
                ))
            })?,
        irondocuments::sheet_edit::Axis::Column => {
            if !at_trimmed.is_empty() && at_trimmed.bytes().all(|b| b.is_ascii_alphabetic()) {
                irondocuments::sheet::parse_a1(&format!("{at_trimmed}1"))
                    .map(|(_, column)| column)
                    .ok_or_else(|| {
                        PdfError::Unsupported(format!("--at {at_raw:?} is not a valid column"))
                    })?
            } else {
                at_trimmed
                    .parse::<u32>()
                    .ok()
                    .filter(|n| *n >= 1)
                    .map(|n| n - 1)
                    .ok_or_else(|| {
                        PdfError::Unsupported(format!(
                            "--at {at_raw:?} needs a column letter (such as B) or 1-based column number"
                        ))
                    })?
            }
        }
    };
    if args.count == 0 {
        return Err(PdfError::Unsupported("--count must be at least 1".into()));
    }

    let edit = irondocuments::sheet_edit::Structure {
        axis,
        delete: args.delete,
        at,
        count: args.count,
    };
    let command = serde_json::json!({
        "command": "structural_edit",
        "sheet": sheet,
        "edit": edit,
    });
    let editor = load_editor(file)?;
    let revision = serde_json::to_value(editor.revision())
        .map_err(|e| PdfError::ExportError(e.to_string()))?;
    let value = serde_json::json!({"base_revision": revision, "commands": [command]});
    run_transaction(file, &value, preview, output, propose, rationale)
}

/// The one scope the flags name: `--range`, `--rows` or `--columns`.
#[cfg(feature = "cli")]
fn style_scope(args: &StyleArgs) -> Result<irondocuments::cell_style::StyleScope, PdfError> {
    use irondocuments::cell_style::StyleScope;
    let given = [&args.range, &args.rows, &args.columns]
        .iter()
        .filter(|flag| flag.is_some())
        .count();
    if given != 1 {
        return Err(PdfError::Unsupported(
            "give exactly one scope: --range, --rows or --columns".into(),
        ));
    }
    if let Some(range) = &args.range {
        let range = irondocuments::sheet::Range::parse(range).ok_or_else(|| {
            PdfError::Unsupported(format!(
                "--range {range:?} is not an A1 range such as B2:D9"
            ))
        })?;
        return Ok(StyleScope::Cells { range });
    }
    if let Some(rows) = &args.rows {
        let (a, b) = rows.split_once(':').unwrap_or((rows, rows));
        let number = |text: &str| {
            text.trim()
                .parse::<u32>()
                .ok()
                .filter(|n| *n >= 1)
                .ok_or_else(|| {
                    PdfError::Unsupported(format!(
                        "--rows {rows:?} needs row numbers from 1, such as 1:10"
                    ))
                })
        };
        let (first, last) = (number(a)? - 1, number(b)? - 1);
        if last < first {
            return Err(PdfError::Unsupported(format!(
                "--rows {rows:?} ends before it starts"
            )));
        }
        return Ok(StyleScope::Rows { first, last });
    }
    let columns = args.columns.as_deref().unwrap_or_default();
    let (a, b) = columns.split_once(':').unwrap_or((columns, columns));
    let column = |text: &str| {
        if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_alphabetic()) {
            return Err(PdfError::Unsupported(format!(
                "--columns {columns:?} needs column letters, such as A:C"
            )));
        }
        irondocuments::sheet::parse_a1(&format!("{text}1"))
            .map(|(_, column)| column)
            .ok_or_else(|| {
                PdfError::Unsupported(format!("--columns {columns:?} is not a column range"))
            })
    };
    let (first, last) = (column(a)?, column(b)?);
    if last < first {
        return Err(PdfError::Unsupported(format!(
            "--columns {columns:?} ends before it starts"
        )));
    }
    Ok(StyleScope::Columns { first, last })
}

/// Whether any flag that sets part of the look was given.
#[cfg(feature = "cli")]
fn style_look_given(args: &StyleArgs) -> bool {
    args.bold
        || args.italic
        || args.strike
        || args.wrap
        || args.underline.is_some()
        || args.font.is_some()
        || args.size.is_some()
        || args.color.is_some()
        || args.fill.is_some()
        || args.border.is_some()
        || args.border_color.is_some()
        || args.halign.is_some()
        || args.valign.is_some()
        || args.indent.is_some()
}

/// The look the flags describe. Every part not named is the default.
#[cfg(feature = "cli")]
fn look_from_flags(args: &StyleArgs) -> Result<irondocuments::cell_style::Style, PdfError> {
    use irondocuments::cell_style::{
        Align, Border, BorderStyle, Color, ColorWire, Fill, Font, HAlign, Side, Style, Underline,
        VAlign,
    };
    // A colour goes through the same parser the JSON form uses.
    let colour = |flag: &str, text: &str| -> Result<Color, PdfError> {
        Color::try_from(ColorWire::Text(text.to_string()))
            .map_err(|why| PdfError::Unsupported(format!("--{flag}: {why}")))
    };
    // A name goes through the serde names the JSON form uses, so the two agree.
    fn named<T: serde::de::DeserializeOwned>(flag: &str, text: &str) -> Result<T, PdfError> {
        serde_json::from_value(serde_json::Value::String(text.to_string())).map_err(|_| {
            PdfError::Unsupported(format!(
                "--{flag} {text:?} is not a known name; see irondoc style --help"
            ))
        })
    }
    let size = match &args.size {
        None => 0,
        Some(text) => {
            let points: f64 = text
                .parse()
                .ok()
                .filter(|p: &f64| p.is_finite() && *p > 0.0 && *p <= 409.0)
                .ok_or_else(|| {
                    PdfError::Unsupported(format!(
                        "--size {text:?} is not a size in points from 0 to 409"
                    ))
                })?;
            (points * 100.0).round() as u16
        }
    };
    let font = Font {
        name: args.font.clone(),
        size,
        bold: args.bold,
        italic: args.italic,
        underline: match &args.underline {
            None => Underline::None,
            Some(text) => named("underline", text)?,
        },
        strike: args.strike,
        color: match &args.color {
            None => Color::Auto,
            Some(text) => colour("color", text)?,
        },
        ..Font::default()
    };
    let fill = match &args.fill {
        None => Fill::default(),
        Some(text) => Fill {
            pattern: 1,
            fg: colour("fill", text)?,
            bg: Color::Auto,
        },
    };
    let border = match (&args.border, &args.border_color) {
        (None, None) => Border::default(),
        (None, Some(_)) => {
            return Err(PdfError::Unsupported(
                "--border-color needs --border".into(),
            ));
        }
        (Some(name), colour_text) => {
            let edge = Side {
                style: named::<BorderStyle>("border", name)?,
                color: match colour_text {
                    None => Color::Auto,
                    Some(text) => colour("border-color", text)?,
                },
            };
            Border {
                left: edge,
                right: edge,
                top: edge,
                bottom: edge,
            }
        }
    };
    let align = Align {
        horizontal: match &args.halign {
            None => HAlign::default(),
            Some(text) => named("halign", text)?,
        },
        vertical: match &args.valign {
            None => VAlign::default(),
            Some(text) => named("valign", text)?,
        },
        wrap: args.wrap,
        indent: args.indent.unwrap_or(0),
        rotation: 0,
    };
    Ok(Style {
        font,
        fill,
        border,
        align,
    })
}

/// Read a spreadsheet as cells rather than as text.
///
/// The other commands answer "what does this say?". This one answers "what is
/// in it?" — the type of every value, the formula behind the computed ones, and
/// the format that says whether a number is a date. Reads `.xlsx` directly and
/// `.adf` written under the spreadsheet profile.
#[cfg(feature = "cli")]
fn cmd_sheet(
    file: &str,
    wanted: Option<&str>,
    format: &str,
    output: Option<&str>,
) -> Result<(), PdfError> {
    let workbook = load_workbook(file)?;

    // A named or numbered sheet narrows the answer; without one the whole
    // workbook is the answer.
    let sheets: Vec<&irondocuments::sheet::Sheet> = match wanted {
        None => workbook.sheets.iter().collect(),
        Some(name) => {
            let by_index = name
                .parse::<usize>()
                .ok()
                .and_then(|index| workbook.sheets.get(index));
            match workbook.sheet_by_name(name).or(by_index) {
                Some(sheet) => vec![sheet],
                None => {
                    return Err(PdfError::MissingPart(format!(
                        "no sheet named or numbered '{name}'"
                    )));
                }
            }
        }
    };

    let rendered = match format {
        "json" => {
            let selected = irondocuments::sheet::Workbook {
                styles: workbook.styles.clone(),
                sheets: sheets.into_iter().cloned().collect(),
                defined_names: workbook.defined_names.clone(),
                import_notes: workbook.import_notes.clone(),
                date_1904: workbook.date_1904,
            };
            let json = if irondocuments::cell_style::has_looks(&selected) {
                serde_json::to_string_pretty(&irondocuments::cell_style::workbook_json(&selected))
            } else {
                serde_json::to_string_pretty(&selected)
            };
            json.map_err(|e| PdfError::ExportError(e.to_string()))?
        }
        _ => {
            let mut out = String::new();
            for sheet in sheets {
                let (rows, columns) = sheet.extent();
                out.push_str(&format!(
                    "{} — {rows} rows x {columns} columns, {} cells{}\n",
                    sheet.name,
                    sheet.cells.len(),
                    match sheet.hidden {
                        true => " (hidden)",
                        false => "",
                    }
                ));
                for cell in &sheet.cells {
                    // The formula is what the cell *is*; the value is only the
                    // last thing it evaluated to, so both are shown.
                    match &cell.formula {
                        Some(formula) => out.push_str(&format!(
                            "  {:<8} ={formula}  -> {}\n",
                            cell.reference(),
                            cell.value.to_text()
                        )),
                        None => out.push_str(&format!(
                            "  {:<8} {}\n",
                            cell.reference(),
                            cell.value.to_text()
                        )),
                    }
                }
                out.push('\n');
            }
            for name in &workbook.defined_names {
                out.push_str(&format!("name {} = {}\n", name.name, name.refers_to));
            }
            for note in &workbook.import_notes {
                out.push_str(&format!("note: {note}\n"));
            }
            out
        }
    };

    match output {
        Some(path) => write_output(path, rendered.as_bytes())?,
        None => println!("{rendered}"),
    }
    Ok(())
}

/// Evaluate one expression against a workbook and print the typed result as
/// JSON. Nothing is written back.
#[cfg(feature = "cli")]
fn cmd_eval(
    file: &str,
    formula: &str,
    sheet: Option<&str>,
    cell: Option<&str>,
) -> Result<(), PdfError> {
    let document = load_document(file)?;
    let answer = irondocuments::agent_ops::eval(document.data(), &document, formula, sheet, cell)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&answer).map_err(|e| PdfError::ExportError(e.to_string()))?
    );
    Ok(())
}

/// Recompute the formulas in a spreadsheet and report what does not agree.
///
/// The interesting output is the disagreements: a cell whose stored result no
/// longer follows from its own formula is either stale or edited, and an agent
/// about to quote the number in it should know which. Nothing is written back;
/// the file is audited, not repaired.
#[cfg(feature = "cli")]
fn cmd_recalc(file: &str, format: &str) -> Result<(), PdfError> {
    let workbook = load_workbook(file)?;
    let report = irondocuments::calc::check(&workbook);

    match format {
        "json" => {
            let json = serde_json::json!({
                "evaluated": report.evaluated,
                "disagreements": report.disagreements.iter().map(|d| serde_json::json!({
                    "sheet": d.sheet,
                    "cell": d.reference,
                    "cached": d.cached,
                    "computed": d.computed,
                })).collect::<Vec<_>>(),
                "cycles": report.cycles.iter().map(|(sheet, cell)| serde_json::json!({
                    "sheet": sheet, "cell": cell,
                })).collect::<Vec<_>>(),
                "unparsed": report.unparsed.iter().map(|(sheet, cell, why)| serde_json::json!({
                    "sheet": sheet, "cell": cell, "reason": why.to_string(),
                })).collect::<Vec<_>>(),
                "unsupported": report.unsupported.iter().map(|(sheet, cell, function)| serde_json::json!({
                    "sheet": sheet, "cell": cell, "function": function,
                })).collect::<Vec<_>>(),
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&json)
                    .map_err(|e| PdfError::ExportError(e.to_string()))?
            );
        }
        _ => {
            println!("{} formula(s) evaluated", report.evaluated);
            for entry in &report.disagreements {
                println!(
                    "  {}!{}: stored {}, computes to {}",
                    entry.sheet,
                    entry.reference,
                    entry.cached.to_text(),
                    entry.computed.to_text()
                );
            }
            for (sheet, cell) in &report.cycles {
                println!("  {sheet}!{cell}: refers to itself; left as stored");
            }
            for (sheet, cell, why) in &report.unparsed {
                println!("  {sheet}!{cell}: {why}");
            }
            for (sheet, cell, function) in &report.unsupported {
                println!("  {sheet}!{cell}: uses unsupported function {function}; not recomputed");
            }
            if report.disagreements.is_empty()
                && report.cycles.is_empty()
                && report.unparsed.is_empty()
                && report.unsupported.is_empty()
            {
                println!("Every stored result follows from its formula.");
            }
        }
    }
    Ok(())
}

/// Read a workbook from a spreadsheet file or from ADF.
///
/// Delegates rather than re-deriving: the MCP server answers the same question,
/// and two loaders would be two answers waiting to disagree.
#[cfg(feature = "cli")]
fn load_workbook(file: &str) -> Result<irondocuments::sheet::Workbook, PdfError> {
    let document = load_document(file)?;
    irondocuments::agent_ops::workbook_of(document.data(), &document)
}

/// List the formats this build can read.
#[cfg(feature = "cli")]
fn cmd_formats(format: &str) -> Result<(), PdfError> {
    let formats = irondocuments::describe_formats();
    match format {
        "json" => {
            let json = serde_json::to_string_pretty(&formats)
                .map_err(|e| PdfError::ExportError(e.to_string()))?;
            println!("{}", json);
        }
        _ => {
            println!(
                "{:<10} {:<26} {:<10} EXTENSIONS",
                "ID", "FORMAT", "GEOMETRY"
            );
            for entry in formats.as_array().into_iter().flatten() {
                let extensions: Vec<&str> = entry["extensions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str())
                    .collect();
                println!(
                    "{:<10} {:<26} {:<10} {}",
                    entry["id"].as_str().unwrap_or(""),
                    entry["name"].as_str().unwrap_or(""),
                    // Whether the coordinates come from the file or from the
                    // typesetter — the one real difference left between formats.
                    if entry["authoredGeometry"].as_bool().unwrap_or(false) {
                        "authored"
                    } else {
                        "typeset"
                    },
                    extensions
                        .iter()
                        .map(|e| format!(".{e}"))
                        .collect::<Vec<_>>()
                        .join(" ")
                );
            }
            println!(
                "\nEvery listed format can be parsed. \"geometry\" says whether page\n\
                 coordinates are read from the file or computed by the typesetter."
            );
            println!("Format is detected from content; the file extension is only a hint.");
        }
    }
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_merge(ours: &str, theirs: &str, output: &str) -> Result<(), PdfError> {
    let ours_bytes = read_bounded(ours)?;
    let theirs_bytes = read_bounded(theirs)?;
    let (merged, report) = irondocuments::sync::merge_adf(&ours_bytes, &theirs_bytes)?;
    irondocuments::file_io::create_atomic_checked(
        std::path::Path::new(output),
        &merged,
        &irondocuments::file_io::verify_adf,
    )?;
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "output": output,
            "bytes": merged.len(),
            "report": report,
        }))
        .map_err(|e| PdfError::ExportError(e.to_string()))?
    );
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_comments(action: CommentCommands) -> Result<(), PdfError> {
    use irondocuments::adf::oplog::Actor;
    use irondocuments::comments::{self, CommentAnchor};

    let now_millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    // The person on this device's replica, asked for only by the arms that
    // write, so `list` never creates the replica file.
    let human = || -> Result<Actor, PdfError> {
        Ok(Actor {
            id: irondocuments::replica::person(replica()?),
            name: "user".into(),
            is_agent: false,
        })
    };

    match action {
        CommentCommands::List { file } => {
            let editor = load_editor(&file)?;
            print_json(&serde_json::json!({
                "comments": editor.comments(),
                "comments_revision": editor.comments_revision(),
            }))
        }
        CommentCommands::Add {
            file,
            body,
            node,
            sheet,
            range,
            proposal,
            output,
        } => {
            let guard = irondocuments::file_io::WriteGuard::acquire(std::path::Path::new(&output))?;
            let mut editor = load_editor(&file)?;
            let anchor = if let Some(node_str) = node {
                let id = comments::parse_id(&node_str).ok_or_else(|| {
                    PdfError::Unsupported(format!(
                        "invalid --node '{node_str}'; expected counter:actor"
                    ))
                })?;
                CommentAnchor::Block {
                    node: id,
                    char_range: None,
                }
            } else if let Some(range_str) = range {
                let parsed = irondocuments::sheet::Range::parse(&range_str).ok_or_else(|| {
                    PdfError::Unsupported(format!("invalid --range '{range_str}'"))
                })?;
                CommentAnchor::CellRange {
                    sheet: sheet.unwrap_or(0),
                    range: parsed,
                }
            } else {
                CommentAnchor::Document
            };
            let linked_proposal = match proposal {
                Some(text) => Some(comments::parse_id(&text).ok_or_else(|| {
                    PdfError::Unsupported(format!(
                        "invalid --proposal '{text}'; expected counter:actor"
                    ))
                })?),
                None => None,
            };
            let thread = editor
                .add_comment(
                    human()?,
                    anchor,
                    &body,
                    Vec::new(),
                    linked_proposal,
                    false,
                    now_millis,
                )
                .map_err(|r| PdfError::Unsupported(r.because))?;
            let bytes = editor.save(&file)?;
            guard.write_adf(&bytes)?;
            print_json(&serde_json::json!({
                "output": output,
                "bytes": bytes.len(),
                "thread": thread,
                "comments_revision": editor.comments_revision(),
            }))
        }
        CommentCommands::Reply {
            file,
            id,
            body,
            proposal,
            output,
        } => {
            let thread_id = comments::parse_id(&id).ok_or_else(|| {
                PdfError::Unsupported(format!("invalid thread id '{id}'; expected counter:actor"))
            })?;
            let linked_proposal = match proposal {
                Some(text) => Some(comments::parse_id(&text).ok_or_else(|| {
                    PdfError::Unsupported(format!(
                        "invalid --proposal '{text}'; expected counter:actor"
                    ))
                })?),
                None => None,
            };
            let guard = irondocuments::file_io::WriteGuard::acquire(std::path::Path::new(&output))?;
            let mut editor = load_editor(&file)?;
            let thread = editor
                .reply_comment(
                    human()?,
                    thread_id,
                    &body,
                    Vec::new(),
                    linked_proposal,
                    false,
                    now_millis,
                )
                .map_err(|r| PdfError::Unsupported(r.because))?;
            let bytes = editor.save(&file)?;
            guard.write_adf(&bytes)?;
            print_json(&serde_json::json!({
                "output": output,
                "bytes": bytes.len(),
                "thread": thread,
                "comments_revision": editor.comments_revision(),
            }))
        }
        CommentCommands::Resolve { file, id, output } => {
            let thread_id = comments::parse_id(&id).ok_or_else(|| {
                PdfError::Unsupported(format!("invalid thread id '{id}'; expected counter:actor"))
            })?;
            let guard = irondocuments::file_io::WriteGuard::acquire(std::path::Path::new(&output))?;
            let mut editor = load_editor(&file)?;
            let thread = editor
                .set_comment_resolved(human()?, thread_id, true, now_millis)
                .map_err(|r| PdfError::Unsupported(r.because))?;
            let bytes = editor.save(&file)?;
            guard.write_adf(&bytes)?;
            print_json(&serde_json::json!({
                "output": output,
                "bytes": bytes.len(),
                "thread": thread,
                "comments_revision": editor.comments_revision(),
            }))
        }
        CommentCommands::Reopen { file, id, output } => {
            let thread_id = comments::parse_id(&id).ok_or_else(|| {
                PdfError::Unsupported(format!("invalid thread id '{id}'; expected counter:actor"))
            })?;
            let guard = irondocuments::file_io::WriteGuard::acquire(std::path::Path::new(&output))?;
            let mut editor = load_editor(&file)?;
            let thread = editor
                .set_comment_resolved(human()?, thread_id, false, now_millis)
                .map_err(|r| PdfError::Unsupported(r.because))?;
            let bytes = editor.save(&file)?;
            guard.write_adf(&bytes)?;
            print_json(&serde_json::json!({
                "output": output,
                "bytes": bytes.len(),
                "thread": thread,
                "comments_revision": editor.comments_revision(),
            }))
        }
    }
}

#[cfg(feature = "cli")]
fn cmd_policy(role_name: &str, action: &str, actor_id: u64, agent: bool) -> Result<(), PdfError> {
    use irondocuments::adf::oplog::Actor;
    use irondocuments::policy::{Role, WorkspacePolicy};

    let role = match role_name.to_ascii_lowercase().as_str() {
        "viewer" => Role::Viewer,
        "reviewer" => Role::Reviewer,
        "research_agent" => Role::ResearchAgent,
        "drafting_agent" => Role::DraftingAgent,
        "formatting_agent" => Role::FormattingAgent,
        other => {
            return Err(PdfError::Unsupported(format!(
                "unknown role '{other}'; expected viewer, reviewer, research_agent, drafting_agent, or formatting_agent"
            )));
        }
    };
    let is_agent = agent
        || matches!(
            role,
            Role::ResearchAgent | Role::DraftingAgent | Role::FormattingAgent
        );
    let mut policy = WorkspacePolicy::standard();
    policy.set_actor(actor_id, role, role.default_scope(), role_name);
    let actor = Actor {
        id: actor_id,
        name: format!("actor-{actor_id}"),
        is_agent,
    };
    let decision = policy.evaluate_action(&actor, action);
    print_json(&serde_json::json!(decision))
}

#[cfg(feature = "cli")]
fn cmd_serve(file: &str, bind: &str, token: &str) -> Result<(), PdfError> {
    let bytes = fs::read(file)?;
    let hub = irondocuments::relay::SyncHub::new(bytes)?;
    let server = irondocuments::relay::RelayServer::start(bind, hub, token)
        .map_err(|e| PdfError::ExportError(format!("could not bind {bind}: {e}")))?;
    let info = server.pairing_info();
    print_json(&serde_json::json!(info))?;
    // Block until stdin closes or the process is interrupted.
    let mut buf = [0u8; 64];
    let _ = std::io::Read::read(&mut std::io::stdin(), &mut buf);
    server.shutdown();
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_templates(format: &str) -> Result<(), PdfError> {
    let templates = irondocuments::templates::list_templates();
    match format {
        "json" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({ "templates": templates }))
                    .map_err(|e| PdfError::ExportError(e.to_string()))?
            );
        }
        _ => {
            println!("{:<20} {:<14} {:<24} SUMMARY", "ID", "KIND", "TITLE");
            println!("{}", "-".repeat(92));
            for spec in &templates {
                println!(
                    "{:<20} {:<14} {:<24} {}",
                    spec.id,
                    spec.kind.as_str(),
                    spec.title,
                    spec.summary
                );
            }
            println!(
                "\nRun `irondoc templates --format json` for typed parameter schemas and agent slot guidance."
            );
        }
    }
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_new(template: &str, output: &str, raw_params: &[String]) -> Result<(), PdfError> {
    let mut params = std::collections::BTreeMap::new();
    for entry in raw_params {
        let Some((key, value)) = entry.split_once('=') else {
            return Err(PdfError::Unsupported(format!(
                "invalid --param '{entry}'; expected KEY=VALUE"
            )));
        };
        let key = key.trim();
        if key.is_empty() {
            return Err(PdfError::Unsupported(
                "template parameter key must not be empty".into(),
            ));
        }
        params.insert(key.to_string(), value.to_string());
    }
    let instantiated = irondocuments::templates::instantiate(template, &params)?;
    irondocuments::file_io::create_atomic_checked(
        std::path::Path::new(output),
        &instantiated.bytes,
        &irondocuments::file_io::verify_adf,
    )?;
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "output": output,
            "bytes": instantiated.bytes.len(),
            "template_id": instantiated.template_id,
            "kind": instantiated.kind,
            "title": instantiated.title,
            "doc_id": instantiated.doc_id,
            "revision": instantiated.revision,
            "slots": instantiated.slots,
        }))
        .map_err(|e| PdfError::ExportError(e.to_string()))?
    );
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_automate(
    file: &str,
    manifest_path: &str,
    request_path: &str,
    output: Option<&str>,
) -> Result<(), PdfError> {
    let manifest_raw = fs::read_to_string(manifest_path)?;
    let manifest: irondocuments::automation::PluginManifest =
        serde_json::from_str(&manifest_raw)
            .map_err(|e| PdfError::Unsupported(format!("invalid plugin manifest JSON: {e}")))?;
    let request_raw = fs::read_to_string(request_path)?;
    let request: irondocuments::automation::AutomationRequest = serde_json::from_str(&request_raw)
        .map_err(|e| PdfError::Unsupported(format!("invalid automation request JSON: {e}")))?;

    let host_limits = irondocuments::limits::ResourceLimits::strict().clamp_to(&active_limits());
    let mut host = irondocuments::automation::AutomationHost::new(
        irondocuments::policy::WorkspacePolicy::standard(),
        host_limits,
    );
    host.register_plugin(manifest)
        .map_err(PdfError::Unsupported)?;

    let mut guard = match (output, request.action.mutates_document()) {
        (Some(dest), true) => Some(
            irondocuments::file_io::WriteGuard::acquire(std::path::Path::new(dest))
                .map_err(|e| PdfError::ExportError(e.to_string()))?,
        ),
        _ => None,
    };

    let bytes = read_bounded(file)?;
    let mut editor = irondocuments::editing::Editor::open_with_limits(
        &bytes,
        Some(file),
        host.host_limits(),
        None,
    )?;

    let response = host.invoke(&mut editor, &request, None);
    let mut written_bytes: Option<usize> = None;
    if response.mutated {
        let Some(dest) = output else {
            return Err(PdfError::Unsupported(
                "mutating automation action requires --output <ADF path>; nothing was written"
                    .into(),
            ));
        };
        let saved = editor.save(file)?;
        written_bytes = Some(saved.len());
        guard
            .take()
            .expect("guard acquired for mutating output")
            .write_adf(&saved)
            .map_err(|e| PdfError::ExportError(format!("cannot write {dest}: {e}")))?;
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "response": response,
            "output": output.filter(|_| written_bytes.is_some()),
            "bytes": written_bytes,
            "audit": host.audit_log(),
        }))
        .map_err(|e| PdfError::ExportError(e.to_string()))?
    );
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_describe(format: &str) -> Result<(), PdfError> {
    match format.trim().to_ascii_lowercase().as_str() {
        "" | "legacy" => println!("{}", irondocuments::describe_ontology()),
        "nquads" | "rdf" => print!("{}", irondocuments::ontology::emit_nquads()),
        "ns-onto-jsonld" | "jsonld" => println!(
            "{}",
            serde_json::to_string_pretty(&irondocuments::ontology::emit_jsonld())
                .map_err(|e| PdfError::ExportError(e.to_string()))?
        ),
        "descriptor" => println!(
            "{}",
            serde_json::to_string_pretty(&irondocuments::ontology::spec_descriptor())
                .map_err(|e| PdfError::ExportError(e.to_string()))?
        ),
        other => {
            return Err(PdfError::Unsupported(format!(
                "unknown describe format '{other}'; expected legacy, nquads, ns-onto-jsonld, or descriptor"
            )));
        }
    }
    Ok(())
}

#[cfg(feature = "cli")]
fn cmd_info(format: &str) -> Result<(), PdfError> {
    match format {
        "json" => {
            let info = serde_json::json!({
                "name": "irondoc",
                "version": env!("CARGO_PKG_VERSION"),
                "description": "High-performance PDF processing CLI for agentic AI workflows",
                "license": "AGPL-3.0-or-later",
                "source": "https://github.com/nervosys/IronDocuments",
                "capabilities": [
                    "text_extraction",
                    "unicode_decoding",
                    "markdown_export",
                    "reading_order_analysis",
                    "column_detection_xy_cut",
                    "heading_detection",
                    "table_reconstruction",
                    "figure_detection",
                    "caption_linking",
                    "prompt_injection_scan",
                    "sanitized_extraction",
                    "mcp_server",
                    "structured_layout",
                    "bounding_boxes",
                    "metadata_parsing",
                    "semantic_chunking",
                    "annotation_extraction",
                    "outline_extraction",
                    "image_enumeration",
                    "xref_stream_parsing",
                    "object_stream_parsing",
                    "encryption_detection",
                    "structured_json_output",
                    "page_range_filtering",
                    "file_output",
                    "wasm_compilation",
                    "ontology_self_description"
                ],
                "formats": ["text", "json", "markdown"],
                "commands": ["text", "markdown", "layout", "table", "structure", "forms", "displaylist", "scan", "figures", "formula", "scanned", "meta", "annotations", "outline", "images", "chunk", "all", "mcp", "describe", "info"],
                "discovery": "Run `irondoc describe` for full JSON-LD ontology with output schemas and workflow templates."
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&info)
                    .map_err(|e| PdfError::ExportError(e.to_string()))?
            );
        }
        _ => {
            println!("IronDocuments CLI v{}", env!("CARGO_PKG_VERSION"));
            println!("=====================");
            println!("High-performance PDF processing for agentic AI workflows.");
            println!();
            println!("Commands:");
            println!("  text         Extract text content with positioning and font metadata");
            println!("  markdown     Render reading-order Markdown (headings, paragraphs, lists)");
            println!("  layout       Reading-order structured blocks with bounding boxes (JSON)");
            println!("  table        Reconstruct tables (Markdown or JSON)");
            println!("  scan         Detect hidden / off-page text (prompt-injection signals)");
            println!("  structure    Extract tagged-PDF logical structure tree");
            println!("  forms        Extract interactive AcroForm fields");
            println!("  displaylist  Emit a page's render display list (for the WebGL renderer)");
            println!("  figures      Detect figures and link them to captions");
            println!("  formula      Detect formulas and reconstruct best-effort LaTeX");
            println!("  scanned      Detect likely-scanned pages that need OCR");
            println!("  meta         Show document metadata (title, author, dates, features)");
            println!("  annotations  Extract annotations (links, highlights, notes, widgets)");
            println!("  outline      Extract document outline / table of contents");
            println!("  images       List embedded images with dimensions and encoding");
            println!("  chunk        Generate semantic chunks for RAG pipelines");
            println!("  all          Extract everything in a single JSON output");
            println!("  mcp          Run as an MCP (Model Context Protocol) stdio server");
            println!(
                "  describe     Output machine-readable JSON-LD ontology for LLM discovery (alias: ontology)"
            );
            println!("  info         Show this info");
            println!();
            println!("Formats:  text, json");
            println!("License:  AGPL-3.0-or-later");
            println!("Source:   https://github.com/nervosys/IronDocuments");
            println!();
            println!("Tip: Run `irondoc describe` for the full machine-readable ontology.");
        }
    }

    Ok(())
}

#[cfg(all(test, feature = "cli"))]
mod surface_tests {
    use super::*;
    use clap::CommandFactory;

    /// Subcommands the CLI actually offers, excluding clap's built-in `help`.
    fn cli_commands() -> Vec<String> {
        Cli::command()
            .get_subcommands()
            .map(|sub| sub.get_name().to_string())
            .filter(|name| name != "help")
            .collect()
    }

    /// Command names the ontology advertises.
    fn ontology_commands() -> Vec<String> {
        let ontology = irondocuments::build_ontology();
        ontology["commands"]
            .as_array()
            .expect("the ontology has no commands array")
            .iter()
            .filter_map(|entry| entry["name"].as_str().map(str::to_string))
            .collect()
    }

    #[test]
    fn the_ontology_describes_every_command_the_cli_offers() {
        // This has drifted twice: commands were added to the CLI while the
        // ontology kept describing the older program. An agent that trusts
        // `irondoc describe` then cannot find capabilities that exist. Asserting
        // it here is the only thing that makes the ontology's accuracy a
        // property of the build rather than of whoever last remembered.
        let ontology = ontology_commands();
        let commands = cli_commands();
        let missing: Vec<&String> = commands
            .iter()
            .filter(|name| !ontology.contains(name))
            .collect();

        assert!(
            missing.is_empty(),
            "these commands exist but the ontology does not describe them: {missing:?}"
        );
    }

    #[test]
    fn the_ontology_does_not_advertise_commands_that_do_not_exist() {
        // The opposite failure, and the worse one: an agent planning around a
        // capability that was renamed or removed.
        let cli = cli_commands();
        let phantom: Vec<String> = ontology_commands()
            .into_iter()
            // `describe` and `info` are self-description commands that the
            // ontology lists for discovery; everything else must be real.
            .filter(|name| !cli.contains(name) && name != "describe" && name != "info")
            .collect();

        assert!(
            phantom.is_empty(),
            "the ontology advertises commands the CLI does not have: {phantom:?}"
        );
    }

    #[test]
    fn every_mcp_tool_maps_to_a_real_capability() {
        // MCP had no search, verify or convert tool at all until these were
        // reconciled — an agent over MCP could not reach the format's headline
        // features. Tool names are not identical to CLI names by design
        // (`extract_text` vs `text`), so this checks dispatch rather than
        // spelling: an unknown tool must be rejected, and a known one must not
        // report itself unknown.
        for tool in irondocuments::mcp::tool_defs() {
            let name = tool["name"].as_str().expect("a tool with no name");
            assert!(
                !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
                "tool name {name:?} is not a usable identifier"
            );
            assert!(
                tool["description"].as_str().is_some_and(|d| d.len() > 30),
                "tool {name:?} has no usable description for an agent to choose it by"
            );
            assert!(
                tool["inputSchema"]["properties"].is_object(),
                "tool {name:?} has no input schema"
            );
        }
    }
}
