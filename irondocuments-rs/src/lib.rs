// SPDX-License-Identifier: AGPL-3.0-or-later
//! IronDocuments — High-performance PDF processing library in Rust.
//!
//! Core PDF parsing, text extraction, and WASM-exportable operations
//! optimized for agentic AI workflows. Includes a machine-readable ontology
//! for autonomous discovery by agentic LLMs (ChatGPT, Claude, etc.).

#![recursion_limit = "512"]

pub mod adf;
pub mod agent_ops;
pub mod automation;
pub mod calc;
pub mod cell_style;
pub mod command;
pub mod comments;
pub mod compaction;
pub mod container;
pub mod crypt;
pub mod detect;
pub mod doc;
pub mod document;
pub mod editing;
pub mod engine;
pub mod figures;
#[cfg(not(target_arch = "wasm32"))]
pub mod file_io;
pub mod font;
pub mod formats;
pub mod formula;
pub mod history;
pub mod id;
pub mod image;
pub mod layout;
pub mod limits;
#[cfg(feature = "cli")]
pub mod mcp;
pub mod notebook;
pub mod ocr;
mod odf_formula;
mod ods_merges;
pub mod ontology;
pub mod parser;
pub mod pdf_overlay;
pub mod policy;
pub mod proposal;
#[cfg(not(target_arch = "wasm32"))]
pub mod relay;
pub mod replica;
pub mod sandbox;
pub mod sanitize;
pub mod shading;
pub mod sheet;
pub mod sheet_edit;
pub mod slides;
pub mod sync;
pub mod tables;
#[cfg(all(feature = "telemetry", not(target_arch = "wasm32")))]
pub mod telemetry;
pub mod templates;
pub mod testing;
pub mod text_norm;
pub mod typeset;
pub mod writer;
mod writer_docx;
mod writer_odf_doc;
mod writer_ods;
mod writer_pdf;
mod writer_pptx;
pub mod xml;

#[cfg(feature = "wasm")]
pub mod wasm;

use serde::{Deserialize, Serialize};

// ============================================================================
// Core data types
// ============================================================================

/// Parsed PDF document with pages, metadata, and cross-reference table.
#[derive(Debug)]
pub struct PdfDocument {
    pub version: String,
    pub pages: Vec<PdfPage>,
    pub metadata: PdfMetadata,
    pub annotations: Vec<PdfAnnotation>,
    pub outline: Vec<OutlineItem>,
    #[allow(dead_code)]
    xref: Vec<XRefEntry>,
    #[allow(dead_code)]
    data: Vec<u8>,
}

/// A single page in the PDF document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfPage {
    pub index: usize,
    pub width: f64,
    pub height: f64,
    pub text_content: Vec<TextBlock>,
}

/// A block of extracted text with position and style.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextBlock {
    pub text: String,
    /// A marker pointing at something rather than saying it: the raised `1` of
    /// a footnote reference. Drawn like any other text and laid out with it,
    /// but not content -- so retrieval leaves it out, where a subscript or an
    /// exponent, which look exactly the same on the page, stays.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reference: bool,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub font_size: f64,
    pub font_name: String,
    pub page_number: usize,
}

/// Document metadata.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PdfMetadata {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub creator: Option<String>,
    pub producer: Option<String>,
    pub creation_date: Option<String>,
    pub modification_date: Option<String>,
    pub page_count: usize,
    pub file_size: usize,
    /// Source format id (`pdf`, `docx`, `html`, …). Defaulted so existing
    /// PDF-only JSON still deserialises.
    #[serde(default)]
    pub format: String,
    pub pdf_version: String,
    pub encrypted: bool,
    pub has_forms: bool,
    pub has_annotations: bool,
    pub has_outlines: bool,
}

/// A semantic chunk for RAG pipelines.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SemanticChunk {
    pub id: String,
    pub content: String,
    pub page_numbers: Vec<usize>,
    pub token_count: usize,
    pub importance: f64,
}

/// An image extracted from the PDF.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageInfo {
    pub id: String,
    pub width: u32,
    pub height: u32,
    pub color_space: String,
    pub bits_per_component: u8,
    pub filter: String,
    pub page_number: usize,
    pub data_offset: usize,
    pub data_length: usize,
}

/// A PDF annotation (link, highlight, note, widget, etc.).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfAnnotation {
    pub subtype: String,
    pub page_number: usize,
    pub rect: [f64; 4],
    pub contents: Option<String>,
    pub uri: Option<String>,
    pub dest: Option<String>,
    pub title: Option<String>,
    pub color: Option<[f64; 3]>,
}

/// A bookmark / outline entry in the document's table of contents.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutlineItem {
    pub title: String,
    pub page_number: Option<usize>,
    pub dest: Option<String>,
    pub children: Vec<OutlineItem>,
}

/// Cross-reference table entry.
#[derive(Debug, Clone)]
pub struct XRefEntry {
    pub obj_num: u32,
    pub offset: usize,
    pub generation: u16,
    pub in_use: bool,
}

/// Comprehensive extraction result for the `all` command.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FullExtraction {
    pub metadata: PdfMetadata,
    pub pages: Vec<PdfPage>,
    pub annotations: Vec<PdfAnnotation>,
    pub outline: Vec<OutlineItem>,
    pub chunks: Vec<SemanticChunk>,
    /// Reading-order Markdown of the whole document.
    #[serde(default)]
    pub markdown: String,
    /// Reconstructed tables.
    #[serde(default)]
    pub tables: Vec<tables::Table>,
    /// Detected figures linked to captions.
    #[serde(default)]
    pub figures: Vec<figures::Figure>,
    /// Best-effort LaTeX formulas.
    #[serde(default)]
    pub formulas: Vec<formula::Formula>,
    /// Prompt-injection / hidden-text scan report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan: Option<sanitize::ScanReport>,
}

// ============================================================================
// PDF Document implementation
// ============================================================================

impl PdfDocument {
    /// Parse a PDF document from raw bytes.
    pub fn from_bytes(data: &[u8]) -> Result<Self, PdfError> {
        engine::parse_document(data)
    }

    /// Parse a PDF document from raw bytes while failing fast if the page tree
    /// exceeds `max_pages`.
    pub fn from_bytes_with_max_pages(data: &[u8], max_pages: usize) -> Result<Self, PdfError> {
        engine::parse_document_with_max_pages(data, Some(max_pages))
    }

    /// Construct a document from already-extracted parts (used by the engine).
    pub fn from_parts(
        version: String,
        pages: Vec<PdfPage>,
        metadata: PdfMetadata,
        annotations: Vec<PdfAnnotation>,
        outline: Vec<OutlineItem>,
    ) -> Self {
        PdfDocument {
            version,
            pages,
            metadata,
            annotations,
            outline,
            xref: Vec::new(),
            data: Vec::new(),
        }
    }

    /// Render the document as Markdown with reading-order, headings, and lists.
    pub fn to_markdown(&self) -> String {
        layout::to_markdown(self)
    }

    /// Produce a structured, reading-order layout (blocks with type/bbox/page).
    pub fn to_structured(&self) -> layout::StructuredDoc {
        layout::analyze(self)
    }

    /// Get all text content as a single string.
    pub fn extract_text(&self) -> String {
        self.pages
            .iter()
            .flat_map(|p| p.text_content.iter())
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Get text from a specific page (0-indexed).
    pub fn extract_page_text(&self, page_index: usize) -> Option<String> {
        self.pages.get(page_index).map(|p| {
            p.text_content
                .iter()
                .map(|t| t.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
    }

    /// Generate semantic chunks for RAG processing.
    pub fn generate_chunks(&self, max_chunk_size: usize, overlap: usize) -> Vec<SemanticChunk> {
        self.generate_chunks_with_columns(max_chunk_size, overlap, &[])
    }

    /// [`generate_chunks`](Self::generate_chunks), told where the table columns
    /// of each page are (see [`column_edges`]).
    pub(crate) fn generate_chunks_with_columns(
        &self,
        max_chunk_size: usize,
        overlap: usize,
        columns: &[Vec<f64>],
    ) -> Vec<SemanticChunk> {
        // A reference marker points at content rather than being it, and a
        // chunk holding `[1]` retrieves nothing while gluing the marker to the
        // word before it costs that word instead.
        let fragments: Vec<&TextBlock> = self
            .pages
            .iter()
            .flat_map(|page| page.text_content.iter())
            .filter(|block| !block.reference)
            .collect();
        chunk_fragments(&fragments, columns, max_chunk_size, overlap)
    }

    /// Get document metadata.
    pub fn get_metadata(&self) -> &PdfMetadata {
        &self.metadata
    }

    /// Get all annotations.
    pub fn get_annotations(&self) -> &[PdfAnnotation] {
        &self.annotations
    }

    /// Get the document outline (bookmarks / table of contents).
    pub fn get_outline(&self) -> &[OutlineItem] {
        &self.outline
    }

    /// Extract everything: metadata, pages, annotations, outline, and chunks.
    pub fn extract_all(&self, chunk_size: usize, chunk_overlap: usize) -> FullExtraction {
        FullExtraction {
            metadata: self.metadata.clone(),
            pages: self.pages.clone(),
            annotations: self.annotations.clone(),
            outline: self.outline.clone(),
            chunks: self.generate_chunks(chunk_size, chunk_overlap),
            markdown: self.to_markdown(),
            tables: Vec::new(),
            figures: Vec::new(),
            formulas: formula::extract_formulas(self, &[]),
            scan: Some(sanitize::scan(self)),
        }
    }

    /// Comprehensive single-pass extraction for agentic workflows: metadata,
    /// pages, annotations, outline, chunks, reading-order Markdown, tables,
    /// figures, formulas, and a prompt-injection scan. Needs the raw bytes to
    /// recover ruling geometry and image placements.
    pub fn extract_all_with_data(
        &self,
        data: &[u8],
        chunk_size: usize,
        chunk_overlap: usize,
    ) -> FullExtraction {
        let graphics = engine::extract_graphics(data).unwrap_or_default();
        FullExtraction {
            metadata: self.metadata.clone(),
            pages: self.pages.clone(),
            annotations: self.annotations.clone(),
            outline: self.outline.clone(),
            chunks: self.generate_chunks(chunk_size, chunk_overlap),
            markdown: self.to_markdown(),
            tables: tables::detect_tables(&graphics, &self.pages),
            figures: figures::extract_figures(data, self).unwrap_or_default(),
            formulas: formula::extract_formulas(self, &graphics),
            scan: Some(sanitize::scan(self)),
        }
    }

    /// Export all text as JSON.
    pub fn export_json(&self) -> Result<String, PdfError> {
        serde_json::to_string_pretty(&self.pages).map_err(|e| PdfError::ExportError(e.to_string()))
    }
}

/// Group text fragments into overlapping chunks for RAG pipelines.
///
/// Each fragment is `(page number, text)`. Shared by the geometric path (one
/// fragment per positioned text block) and the semantic path (one per block of
/// authored content), so both formats chunk identically.
/// Whether two fragments sit against each other on the page.
///
/// A page states where its words are, so it also states where the spaces
/// between them are: two fragments on the same line with nothing between them
/// are one word cut in two by a change of style, and a space put there is a
/// space the document does not have. `H`, `2` and `O` are three fragments
/// because the middle one is a subscript, and joining them with spaces made
/// `H2O` unfindable in every chunk it appeared in.
fn touching(previous: &TextBlock, next: &TextBlock) -> bool {
    // Two pages are never the same line, however well their coordinates
    // agree: the last words of one slide joined onto the first of the next,
    // because both sit near the top of their own page.
    if previous.page_number != next.page_number {
        return false;
    }
    // A line is the same line while the baselines agree to within a fraction
    // of the type size; anything further apart is a new line, and a new line
    // is a space at least.
    let same_line = (previous.y - next.y).abs() < previous.font_size.max(1.0) * 0.5;
    let gap = next.x - (previous.x + previous.width);
    same_line && gap < previous.font_size.max(1.0) * 0.25
}

/// The x of every table column edge on each page, ascending, indexed by page.
///
/// The typesetter draws a ruling at each column edge of a table and nowhere
/// else, so these say where the cells are. Pages without tables have none.
pub(crate) fn column_edges(graphics: &[engine::PageGraphics]) -> Vec<Vec<f64>> {
    graphics
        .iter()
        .map(|page| {
            let mut edges: Vec<f64> = page.v_lines.iter().map(|seg| seg.x0).collect();
            edges.sort_by(f64::total_cmp);
            edges.dedup();
            edges
        })
        .collect()
}

/// Whether a table column edge lies between two fragments on one line.
///
/// A word wider than its cell is placed at the cell's left edge all the same,
/// so it runs past the cell's right edge into the next cell: a number in a
/// narrow spreadsheet column ends up overlapping its neighbour. Geometry then
/// reads the two as touching, and welds them into one word. The ruling between
/// them is what says they are in different cells, so they stay apart.
fn crosses_column(previous: &TextBlock, next: &TextBlock, columns: &[Vec<f64>]) -> bool {
    let Some(edges) = next
        .page_number
        .checked_sub(1)
        .and_then(|index| columns.get(index))
    else {
        return false;
    };
    let first_after = edges.partition_point(|edge| *edge <= previous.x);
    edges.get(first_after).is_some_and(|edge| *edge < next.x)
}

pub(crate) fn chunk_fragments(
    fragments: &[&TextBlock],
    columns: &[Vec<f64>],
    max_chunk_size: usize,
    overlap: usize,
) -> Vec<SemanticChunk> {
    let mut chunks = Vec::new();
    let mut current_text = String::new();
    let mut current_pages: Vec<usize> = Vec::new();
    let mut chunk_id = 0usize;
    // Carried rather than recounted. Counting the words of `current_text` on
    // every fragment walks the whole accumulated chunk each time, which is
    // `fragments x max_chunk_size` character scans over a document instead of
    // one pass: chunking a two-million-character document took 3.3 seconds
    // against 24 milliseconds to extract the same text.
    let mut current_words = 0usize;

    let mut previous: Option<&TextBlock> = None;
    for block in fragments {
        let (page_number, text) = (&block.page_number, &block.text);
        let incoming = text.split_whitespace().count();

        if current_words + incoming > max_chunk_size && !current_text.is_empty() {
            let token_count = current_words;
            chunks.push(SemanticChunk {
                id: format!("chunk_{}", chunk_id),
                content: current_text.clone(),
                page_numbers: current_pages.clone(),
                token_count,
                importance: calculate_importance(token_count, &current_pages),
            });
            chunk_id += 1;

            // Carry the tail of the previous chunk forward so a passage split
            // across a boundary is still retrievable from either side.
            if overlap > 0 {
                let words: Vec<&str> = current_text.split_whitespace().collect();
                let keep = words.len().saturating_sub(overlap);
                let carried = words.len() - keep;
                let tail = words[keep..].join(" ");
                current_text = tail;
                current_words = carried;
            } else {
                current_text.clear();
                current_words = 0;
            }
            current_pages.clear();
        }

        // A fragment that continues the one before it joins onto it; the
        // word count is then whatever the joined text comes to, since two
        // halves of one word are one word.
        let joins = previous.is_some_and(|previous| {
            touching(previous, block) && !crosses_column(previous, block, columns)
        }) && !current_text.is_empty();
        match joins {
            true => {
                // The count is adjusted rather than recomputed: walking the
                // accumulated chunk on every fragment is what made chunking a
                // two-million-character document take 3.3 seconds instead of
                // 24 milliseconds, and joining fragments must not bring that
                // back. Two halves of one word are one word, so a join that
                // welds them costs the count one.
                let welds = !current_text.ends_with(char::is_whitespace)
                    && !text.starts_with(char::is_whitespace)
                    && incoming > 0;
                current_text.push_str(text);
                current_words += incoming - usize::from(welds);
            }
            false => {
                if !current_text.is_empty() {
                    current_text.push(' ');
                }
                current_text.push_str(text);
                current_words += incoming;
            }
        }
        previous = Some(block);

        if !current_pages.contains(page_number) {
            current_pages.push(*page_number);
        }
    }

    if !current_text.is_empty() {
        let token_count = current_words;
        chunks.push(SemanticChunk {
            id: format!("chunk_{}", chunk_id),
            content: current_text,
            page_numbers: current_pages,
            token_count,
            importance: calculate_importance(token_count, &[]),
        });
    }

    chunks
}

fn calculate_importance(token_count: usize, pages: &[usize]) -> f64 {
    let mut score: f64 = 0.5;
    if pages.contains(&1) {
        score += 0.15;
    }
    if token_count > 200 {
        score += 0.1;
    }
    score.min(1.0)
}

// ============================================================================
// Ontology — Machine-readable self-description for agentic LLM discovery
// ============================================================================

/// Describe every format the engine can open, for agent capability discovery.
///
/// `paginated` says whether the format carries author-defined page geometry;
/// `capabilities` lists what actually works on it today, so an agent can plan
/// without probing. Generated from [`detect::Format`] rather than hand-written,
/// so it cannot drift from what the code supports.
pub fn describe_formats() -> serde_json::Value {
    use detect::Format;

    let entries: Vec<serde_json::Value> = Format::all()
        .iter()
        .map(|format| {
            // A format the engine can name but not yet read offers nothing but
            // an honest error, so it advertises no capabilities.
            let mut capabilities: Vec<&str> = Vec::new();
            if format.is_supported() {
                capabilities.extend([
                    "text",
                    "markdown",
                    "html",
                    "structure",
                    "table",
                    "chunk",
                    "scan",
                    "meta",
                    "convert",
                    "search",
                    "all",
                    // Geometry: read from the file for PDF, computed by the
                    // typesetter for everything else.
                    "layout",
                    "displaylist",
                    "figures",
                    "formula",
                    "annotations",
                ]);
            }
            // These read PDF structures that a typeset page has no equivalent
            // of: an outline, AcroForm fields, embedded image XObjects, and the
            // scanned-page heuristic that looks for them.
            if *format == Format::Pdf {
                capabilities.extend(["outline", "images", "forms", "scanned"]);
                if cfg!(feature = "ocr") {
                    capabilities.push("ocr");
                }
            }
            serde_json::json!({
                "id": format.id(),
                "name": format.label(),
                "mediaType": format.media_type(),
                "extensions": format.extensions(),
                "supported": format.is_supported(),
                "paginated": format.is_paginated(),
                // Whether the source carries its own page geometry. When false,
                // the coordinates in `layout` and `displaylist` are computed by
                // the typesetter rather than read from the file.
                "authoredGeometry": *format == Format::Pdf,
                "capabilities": capabilities,
            })
        })
        .collect();

    serde_json::json!(entries)
}

/// Returns the full CLI ontology as a JSON string.
/// This allows agentic LLMs (ChatGPT, Claude, Gemini, etc.) to programmatically
/// discover the CLI's commands, parameters, output schemas, and workflows.
pub fn describe_ontology() -> String {
    serde_json::to_string_pretty(&build_ontology()).unwrap_or_default()
}

/// Build the structured ontology object.
pub fn build_ontology() -> serde_json::Value {
    let mut ontology = build_ontology_inner();

    // The ontology must describe *this* binary, not the project. `ocr` is
    // behind a build feature, and advertising a command the running binary does
    // not have is worse than omitting it: an agent plans around a capability
    // and then gets "unrecognized subcommand".
    if !cfg!(feature = "ocr")
        && let Some(commands) = ontology["commands"].as_array_mut()
    {
        commands.retain(|command| command["name"] != "ocr");
    }
    ontology
}

fn build_ontology_inner() -> serde_json::Value {
    serde_json::json!({
        "@context": "https://schema.org",
        "@type": "SoftwareApplication",
        "name": "irondoc",
        "version": env!("CARGO_PKG_VERSION"),
        "license": "AGPL-3.0-or-later",
        "description": "Rust library and CLI that reads a document and returns its structure: text, headings, tables, figures, metadata, annotations and semantic chunks, as JSON. Reads PDF, Word, Excel and PowerPoint (modern and legacy), OpenDocument, EPUB, HTML, Markdown, CSV, RTF, plain text and ADF; the format is detected from the contents, not the extension. Designed for agentic AI workflows.",
        "applicationCategory": "DeveloperApplication",
        "operatingSystem": "Windows, macOS, Linux",
        "programmingLanguage": "Rust",
        "url": "https://github.com/nervosys/IronDocuments",
        "installInstructions": "cargo install irondocuments  OR  download pre-built binary from GitHub Releases",
        "invocation": {
            "binary": "irondoc",
            "shell": "irondoc <COMMAND> [OPTIONS]",
            "help": "irondoc --help",
            "version": "irondoc --version"
        },
        "commands": [
            {"name":"templates","description":"List built-in agentic document, spreadsheet, presentation, and notebook templates with their typed parameter schemas and agent slot guidance.","usage":"irondoc templates [--format text|json]","parameters":[{"name":"--format","type":"enum","values":["text","json"],"default":"text","description":"Output format"}]},
            {"name":"new","description":"Instantiate a built-in template into a new native ADF file (create-only; never overwrites an existing file) and emit live doc_id, revision, and addressable slot coordinates.","usage":"irondoc new --template <ID> --output <PATH> [--param KEY=VALUE ...]","parameters":[{"name":"--template","type":"string","required":true,"description":"Template id from `irondoc templates`"},{"name":"--output","type":"string","required":true,"description":"New native ADF output path (must not already exist)"},{"name":"--param","type":"string","required":false,"description":"Repeatable KEY=VALUE parameter assignment"}]},
            {"name":"merge","description":"Deterministically merge two native ADF replicas sharing the same doc_id lineage into a new create-only ADF file (ADF only), reporting added operations and any concurrent conflicts.","usage":"irondoc merge <OURS> <THEIRS> --output <PATH>","parameters":[{"name":"ours","type":"string","required":true,"description":"Path to local native ADF replica"},{"name":"theirs","type":"string","required":true,"description":"Path to remote native ADF replica with matching doc_id"},{"name":"--output","type":"string","required":true,"description":"New merged native ADF output path (must not already exist)"}]},
            {"name":"comments","description":"List, add, reply to, resolve, or reopen anchored agentic comment threads stored in a native ADF document.","usage":"irondoc comments list <FILE> | irondoc comments add <FILE> --body text [--node COUNTER:ACTOR | --sheet N --range A1:B2] --output path | irondoc comments reply|resolve|reopen <FILE> <THREAD_ID> --output path","parameters":[{"name":"file","type":"string","required":true,"description":"Path to the document"},{"name":"--body","type":"string","required":false,"description":"Comment text (add/reply)"},{"name":"--output","type":"string","required":false,"description":"Native ADF output path (mutating subcommands)"}]},
            {"name":"policy","description":"Evaluate a WorkspacePolicy role and scope verdict for an actor and action against a document (NS-ONTO-001 multi-agent governance).","usage":"irondoc policy --role viewer|reviewer|research_agent|drafting_agent|formatting_agent --action <ACTION> [--actor-id N] [--agent]","parameters":[{"name":"--role","type":"string","required":false,"description":"Built-in governance role to evaluate"},{"name":"--action","type":"string","required":true,"description":"Action name (e.g. propose_transaction, execute_transaction, accept_proposal, add_comment)"}]},
            {"name":"serve","description":"Run a local adf-sync/v1 WebSocket + HTTP relay server with token-gated LAN pairing, ephemeral presence, and remote CancelToken signaling for one native ADF document.","usage":"irondoc serve <FILE> [--bind 127.0.0.1:4180] [--token SECRET]","parameters":[{"name":"file","type":"string","required":true,"description":"Path to a native ADF document"},{"name":"--bind","type":"string","required":false,"default":"127.0.0.1:4180","description":"Bind address"},{"name":"--token","type":"string","required":false,"description":"Optional pairing bearer/query token"}]},
            {"name":"create_notebook","description":"Create a blank notebook in a new ADF file (ADF 1.19).","usage":"irondoc create_notebook --output path [--title text]","parameters":[{"name":"--output","type":"string","required":true},{"name":"--title","type":"string","required":false,"default":"Untitled"}]},
            {"name":"get_notebook","description":"Read notebook sections and pages with their stable identities and revision.","usage":"irondoc get_notebook <FILE>","parameters":[{"name":"file","type":"string","required":true}]},
            {"name":"search_notebook","description":"Search titles, tags and blocks across all pages of a notebook.","usage":"irondoc search_notebook <FILE> <QUERY>","parameters":[{"name":"file","type":"string","required":true},{"name":"query","type":"string","required":true}]},
            {"name":"state","description":"Read editable root block IDs, typed workbook cells, and a clock-free schema-3 revision token.","usage":"irondoc state <FILE>","parameters":[{"name":"file","type":"string","required":true}]},
            {"name":"transaction","description":"Preview or apply a typed transaction through the shared runtime. Applying writes native ADF to an explicit output path; previews write nothing.","usage":"irondoc transaction <FILE> --request request.json (--preview | --propose | --output result.adf) [--rationale text]","parameters":[{"name":"file","type":"string","required":true},{"name":"--request","type":"string","required":true},{"name":"--preview","type":"boolean","required":false},{"name":"--propose","type":"boolean","required":false},{"name":"--rationale","type":"string","required":false},{"name":"--output","type":"string","required":false}]},
            {
                "name": "convert",
                "description": "Convert a document to ADF, PDF, ODT, or a text target, export typed workbooks to XLSX/ODS/CSV, export slide decks to PPTX/ODP, or export a supported prose subset to DOCX. Writers preserve modeled content only; PDF renders from the shared display list (untagged; PDF/UA not emitted); DOCX/ODS/PPTX refuse unsupported modeled objects.",
                "usage": "irondoc convert <FILE> --to adf|pdf|odt|odp|markdown|html|text|json|csv|xlsx|ods|docx|pptx|typst|latex [--sanitize] [--output path]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the document" },
                    { "name": "--to", "type": "enum", "values": ["adf", "pdf", "odt", "odp", "markdown", "html", "text", "json", "csv", "xlsx", "ods", "docx", "pptx", "typst", "latex"], "default": "markdown", "description": "Target format" },
                    { "name": "--sanitize", "type": "boolean", "required": false, "description": "Drop hidden text (prompt-injection defense)" },
                    { "name": "--output", "type": "string", "required": false, "description": "Write to a file. Required for binary formats (adf, pdf, odt, odp, xlsx, ods, docx, pptx)." }
                ]
            },
            {
                "name": "recover",
                "description": "Salvage an ADF file that failed its integrity check. Reports whether the file was intact, or how many operations were kept and how many are lost at least. Writes a verified copy and never changes the input.",
                "usage": "irondoc recover <FILE> [--output path]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the damaged ADF file" },
                    { "name": "--output", "type": "string", "required": false, "description": "Where to write the recovered file. Defaults to <stem>.recovered.adf beside the input." }
                ]
            },
            {
                "name": "compact",
                "description": "Compact a native ADF file's history (ADF only). Keeps the newest --keep-last transactions, folds the rest into the snapshot, and keeps node ids, the review queue and the import lineage. The compacted result is checked against the source before anything is written: content, ids, workbook layout, search, verify --node, editor state, and an undo then redo of the newest kept edit. Undo of a dropped transaction and revision tokens from before the compaction are refused as compacted. Writes <stem>.compacted.adf beside the input (create-only) unless --output names a new path; --in-place replaces the input after the check and keeps <stem>.pre-compact.adf unless --discard-backup; --dry-run writes nothing.",
                "usage": "irondoc compact <FILE> [--keep-last N] [--output path | --in-place [--discard-backup]] [--dry-run]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the ADF file" },
                    { "name": "--keep-last", "type": "integer", "required": false, "default": 50, "description": "Transactions to keep, undo and redo entries included" },
                    { "name": "--output", "type": "string", "required": false, "description": "New file to create; must not exist" },
                    { "name": "--in-place", "type": "boolean", "required": false, "description": "Replace the input after the check passes; keeps a backup" },
                    { "name": "--discard-backup", "type": "boolean", "required": false, "description": "With --in-place, remove the backup once the replacement is verified" },
                    { "name": "--dry-run", "type": "boolean", "required": false, "description": "Report what would be dropped and verified; write nothing" }
                ]
            },
            {
                "name": "proposals",
                "description": "List, show, accept, reject or withdraw proposed transactions in a file's review queue. A proposal is made with `transaction --propose` and changes nothing until a reviewer accepts it. Accept and reject act as the human reviewer and need editing authority; withdraw acts as the proposer. Accept, reject and withdraw write native ADF to an explicit output path.",
                "usage": "irondoc proposals list|show <FILE> [ID] | irondoc proposals accept|withdraw <FILE> <ID> --output path | irondoc proposals reject <FILE> <ID> --reason text --output path",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the ADF file holding the queue" },
                    { "name": "id", "type": "string", "required": false, "description": "Proposal id as counter:actor, from list" },
                    { "name": "--reason", "type": "string", "required": false, "description": "Why a proposal is rejected (reject only)" },
                    { "name": "--output", "type": "string", "required": false, "description": "Native ADF destination (accept, reject and withdraw)" }
                ]
            },
            {
                "name": "history",
                "description": "Inspect a file's undo history. `history conflicts` reports whether one recorded edit can be undone now, and the later edits still in effect that touch the same blocks or cells, with the reason an undo is refused. An edit in a typing unit is undone with its unit. Read-only.",
                "usage": "irondoc history conflicts <FILE> --transaction COUNTER:ACTOR",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the ADF file holding the history" },
                    { "name": "--transaction", "type": "string", "required": true, "description": "Transaction id of the edit, as counter:actor, from state" }
                ]
            },
            {
                "name": "style",
                "description": "Set the look (font, fill, borders, alignment) of spreadsheet cells, rows or columns (spreadsheets only), and write native ADF. The look given replaces the scope's whole look; --clear resets the scope to the default. A flag not given is the default. --preview checks without writing; --propose records a proposal for review instead of applying it.",
                "usage": "irondoc style <FILE> (--range A1:B2 | --rows 1:10 | --columns A:C) [--sheet NAME|N] [--bold] [--italic] [--underline none|single|double] [--strike] [--font NAME] [--size PT] [--color #RRGGBB|auto] [--fill #RRGGBB] [--border STYLE --border-color #RRGGBB] [--halign X] [--valign X] [--wrap] [--indent N] [--clear] (--output path | --preview | --propose --output path [--rationale text])",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the spreadsheet" },
                    { "name": "--range", "type": "string", "required": false, "description": "A1 cell range, such as B2:D9" },
                    { "name": "--rows", "type": "string", "required": false, "description": "Whole rows, 1-based, such as 1:10" },
                    { "name": "--columns", "type": "string", "required": false, "description": "Whole columns by letter, such as A:C" },
                    { "name": "--sheet", "type": "string", "required": false, "default": "0", "description": "Sheet name or zero-based index" },
                    { "name": "--output", "type": "string", "required": false, "description": "Native ADF destination" },
                    { "name": "--preview", "type": "boolean", "required": false, "description": "Validate and calculate without writing" },
                    { "name": "--propose", "type": "boolean", "required": false, "description": "Record a proposal instead of applying" },
                    { "name": "--clear", "type": "boolean", "required": false, "description": "Remove the look: the scope takes the default" }
                ]
            },
            {
                "name": "structural_edit",
                "description": "Insert or delete spreadsheet rows or columns (spreadsheets only), and write native ADF. Rewrites formula references, merges, defined names, frozen panes, widths, heights, hidden flags and style runs. --preview checks without writing; --propose records a proposal for review instead of applying it.",
                "usage": "irondoc structural_edit <FILE> --axis row|column (--insert | --delete) --at POS [--count N] [--sheet NAME|N] (--output path | --preview | --propose --output path [--rationale text])",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the spreadsheet" },
                    { "name": "--axis", "type": "enum", "values": ["row", "column"], "required": true, "description": "Whether to edit rows or columns" },
                    { "name": "--insert", "type": "boolean", "required": false, "description": "Insert rows or columns at --at" },
                    { "name": "--delete", "type": "boolean", "required": false, "description": "Delete rows or columns starting at --at" },
                    { "name": "--at", "type": "string", "required": true, "description": "1-based row number or column letter/number" },
                    { "name": "--count", "type": "integer", "required": false, "default": 1, "description": "Number of rows or columns" },
                    { "name": "--sheet", "type": "string", "required": false, "default": "0", "description": "Sheet name or zero-based index" },
                    { "name": "--output", "type": "string", "required": false, "description": "Native ADF destination" },
                    { "name": "--preview", "type": "boolean", "required": false, "description": "Validate and calculate without writing" },
                    { "name": "--propose", "type": "boolean", "required": false, "description": "Record a proposal instead of applying" },
                    { "name": "--rationale", "type": "string", "required": false, "description": "Why the edit is made or proposed" }
                ]
            },
            {
                "name": "displaylist",
                "description": "Emit one page's device-space display list (fills, strokes, text runs, images) as JSON, for GPU rendering. Available for every format: PDF geometry is read from the file, and everything else is laid out by the typesetter.",
                "usage": "irondoc displaylist <FILE> [--page N]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the document" },
                    { "name": "--page", "type": "integer", "required": false, "default": 1, "description": "Page number (1-based)" }
                ]
            },
            {
                "name": "formats",
                "description": "List every format the engine reads, with the capabilities each supports. Use this to discover what can be done with a file before opening it.",
                "usage": "irondoc formats [--format text|json]",
                "parameters": [
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "text", "description": "Output format" }
                ]
            },
            {
                "name": "search",
                "description": "Find blocks matching every term in a query. An ADF document answers from the retrieval index stored inside the file; every other format is scanned. Each hit names its section and block, so a result can be cited and then checked with `verify`.",
                "usage": "irondoc search <FILE> <QUERY> [--json]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the document" },
                    { "name": "query", "type": "string", "required": true, "description": "Terms to find; every term must match" },
                    { "name": "--json", "type": "boolean", "required": false, "description": "Emit {section, block, text} hits as JSON" }
                ]
            },
            {
                "name": "verify",
                "description": "Check a quotation against a document's recorded provenance. Answers 'matched' (the text is exactly what was imported), 'drifted' (the block exists but its text changed since), or 'unrecorded' (no provenance stored). Exits non-zero unless matched, so it can gate a pipeline without parsing output. ADF only — import other formats with `convert --to adf` first.",
                "usage": "irondoc verify <FILE> <TEXT> [--section N] [--block N] [--json]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to an ADF document" },
                    { "name": "text", "type": "string", "required": true, "description": "The text being attributed to the document" },
                    { "name": "--section", "type": "integer", "required": false, "default": 0, "description": "Section index the text is claimed to come from" },
                    { "name": "--block", "type": "integer", "required": false, "default": 0, "description": "Block index within that section" },
                    { "name": "--json", "type": "boolean", "required": false, "description": "Emit the verdict as JSON" }
                ]
            },
            {
                "name": "text",
                "description": "Extract text content from a PDF with positioning, font metadata, and page structure.",
                "usage": "irondoc text <FILE> [--pages 1-5] [--format text|json] [--output path]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--pages", "type": "string", "required": false, "description": "Page range (e.g. '1-5' or '3'). Defaults to all pages." },
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "text", "description": "Output format. Use 'json' for structured output with positioning." },
                    { "name": "--output", "type": "string", "required": false, "description": "Write output to file instead of stdout" }
                ],
                "outputSchema": {
                    "text": "Concatenated text strings separated by newlines",
                    "json": {
                        "type": "array",
                        "items": {
                            "type": "PdfPage",
                            "properties": {
                                "index": { "type": "integer", "description": "0-based page index" },
                                "width": { "type": "number", "description": "Page width in points" },
                                "height": { "type": "number", "description": "Page height in points" },
                                "text_content": {
                                    "type": "array",
                                    "items": {
                                        "type": "TextBlock",
                                        "properties": {
                                            "text": { "type": "string" },
                                            "x": { "type": "number", "description": "Horizontal position in points" },
                                            "y": { "type": "number", "description": "Vertical position in points" },
                                            "width": { "type": "number" },
                                            "height": { "type": "number" },
                                            "font_size": { "type": "number" },
                                            "font_name": { "type": "string" },
                                            "page_number": { "type": "integer", "description": "1-based page number" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
                "examples": [
                    "irondoc text document.pdf",
                    "irondoc text document.pdf --format json",
                    "irondoc text document.pdf --pages 1-3 --format json --output extracted.json"
                ]
            },
            {
                "name": "meta",
                "description": "Show PDF metadata: title, author, subject, creator, producer, dates, page count, encryption status, and feature flags.",
                "usage": "irondoc meta <FILE> [--format text|json]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "text", "description": "Output format" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "PdfMetadata",
                        "properties": {
                            "title": { "type": "string|null" },
                            "author": { "type": "string|null" },
                            "subject": { "type": "string|null" },
                            "creator": { "type": "string|null" },
                            "producer": { "type": "string|null" },
                            "creation_date": { "type": "string|null" },
                            "modification_date": { "type": "string|null" },
                            "page_count": { "type": "integer" },
                            "file_size": { "type": "integer", "description": "File size in bytes" },
                            "pdf_version": { "type": "string" },
                            "encrypted": { "type": "boolean" },
                            "has_forms": { "type": "boolean" },
                            "has_annotations": { "type": "boolean" },
                            "has_outlines": { "type": "boolean" }
                        }
                    }
                },
                "examples": [
                    "irondoc meta document.pdf",
                    "irondoc meta document.pdf --format json"
                ]
            },
            {
                "name": "markdown",
                "description": "Render the PDF as clean Markdown in correct reading order, with detected headings, paragraphs, and lists. Multi-column layouts are read column-by-column via XY-cut analysis. Ideal for feeding documents to an LLM context window.",
                "usage": "irondoc markdown <FILE> [--pages 1-5] [--output path]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--pages", "type": "string", "required": false, "description": "Page range (e.g. '1-5' or '3'). Defaults to all pages." },
                    { "name": "--sanitize", "type": "boolean", "required": false, "description": "Drop hidden / off-page text (prompt-injection defense)" },
                    { "name": "--output", "type": "string", "required": false, "description": "Write output to file instead of stdout" }
                ],
                "outputSchema": { "type": "string", "format": "Markdown" },
                "examples": [
                    "irondoc markdown document.pdf",
                    "irondoc markdown paper.pdf --pages 1-3 --output paper.md",
                    "irondoc markdown untrusted.pdf --sanitize"
                ]
            },
            {
                "name": "layout",
                "description": "Produce a reading-order structured layout: an array of typed blocks (heading/paragraph/list_item) with heading level, font size, and [left, bottom, right, top] bounding boxes in PDF points for precise source citations.",
                "usage": "irondoc layout <FILE> [--pages 1-5] [--output path]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--pages", "type": "string", "required": false, "description": "Page range" },
                    { "name": "--output", "type": "string", "required": false, "description": "Write output to file" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "StructuredDoc",
                        "properties": {
                            "pages": {
                                "type": "array",
                                "items": {
                                    "type": "StructuredPage",
                                    "properties": {
                                        "page_number": { "type": "integer" },
                                        "width": { "type": "number" },
                                        "height": { "type": "number" },
                                        "blocks": {
                                            "type": "array",
                                            "items": {
                                                "type": "Block",
                                                "properties": {
                                                    "kind": { "type": "enum", "values": ["heading", "paragraph", "list_item"] },
                                                    "text": { "type": "string" },
                                                    "level": { "type": "integer", "description": "Heading level 1-6; 0 for non-headings" },
                                                    "page_number": { "type": "integer" },
                                                    "bbox": { "type": "array", "items": { "type": "number" }, "description": "[left, bottom, right, top] in PDF points" },
                                                    "font_size": { "type": "number" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
                "examples": [
                    "irondoc layout document.pdf --format json",
                    "irondoc layout paper.pdf --pages 1 --output layout.json"
                ]
            },
            {
                "name": "table",
                "description": "Reconstruct tables (bordered, booktabs-style, and borderless) from ruling lines and text alignment. Rows come from baseline clustering; columns from vertical rules or text-coverage gaps. Output as GitHub-flavored Markdown or structured JSON with per-table bounding boxes.",
                "usage": "irondoc table <FILE> [--pages 1-5] [--format markdown|json] [--output path]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--pages", "type": "string", "required": false, "description": "Page range" },
                    { "name": "--format", "type": "enum", "values": ["markdown", "json"], "default": "markdown", "description": "Output format" },
                    { "name": "--output", "type": "string", "required": false, "description": "Write output to file" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "array",
                        "items": {
                            "type": "Table",
                            "properties": {
                                "page_number": { "type": "integer" },
                                "rows": { "type": "integer" },
                                "cols": { "type": "integer" },
                                "bbox": { "type": "array", "items": { "type": "number" }, "description": "[left, bottom, right, top] in PDF points" },
                                "cells": { "type": "array", "description": "Row-major array of cell-text rows" }
                            }
                        }
                    }
                },
                "examples": [
                    "irondoc table report.pdf",
                    "irondoc table report.pdf --format json --output tables.json"
                ]
            },
            {
                "name": "scan",
                "description": "Scan for hidden / off-page text used in prompt-injection attacks: fragments positioned outside the visible page or rendered at a sub-perceptible font size. Use before feeding a PDF to an LLM; combine with `markdown --sanitize` to strip the hidden content.",
                "usage": "irondoc scan <FILE> [--format text|json]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "text", "description": "Output format" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "ScanReport",
                        "properties": {
                            "clean": { "type": "boolean" },
                            "suspicious_fragments": { "type": "integer" },
                            "findings": {
                                "type": "array",
                                "items": {
                                    "type": "Finding",
                                    "properties": {
                                        "reason": { "type": "enum", "values": ["off_page", "tiny_text"] },
                                        "page_number": { "type": "integer" },
                                        "text": { "type": "string" },
                                        "x": { "type": "number" },
                                        "y": { "type": "number" },
                                        "font_size": { "type": "number" }
                                    }
                                }
                            }
                        }
                    }
                },
                "examples": [
                    "irondoc scan suspicious.pdf",
                    "irondoc scan suspicious.pdf --format json"
                ]
            },
            {
                "name": "figures",
                "description": "Detect figures (placed image XObjects) and link them to their captions ('Figure N', 'Chart N') by spatial proximity. Caption-only vector figures are also surfaced. Each record carries page, bounding box, label, caption, and pixel dimensions.",
                "usage": "irondoc figures <FILE> [--pages 1-5] [--format text|json]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--pages", "type": "string", "required": false, "description": "Page range" },
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "json", "description": "Output format" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "array",
                        "items": {
                            "type": "Figure",
                            "properties": {
                                "id": { "type": "string" },
                                "kind": { "type": "enum", "values": ["image", "figure", "chart", "table"] },
                                "page_number": { "type": "integer" },
                                "bbox": { "type": "array", "items": { "type": "number" }, "description": "[left, bottom, right, top] in PDF points" },
                                "label": { "type": "string|null", "description": "e.g. 'Figure 3'" },
                                "caption": { "type": "string|null" },
                                "width": { "type": "integer", "description": "Image pixel width (0 for caption-only)" },
                                "height": { "type": "integer" }
                            }
                        }
                    }
                },
                "examples": [
                    "irondoc figures paper.pdf",
                    "irondoc figures paper.pdf --pages 1-5 --format json"
                ]
            },
            {
                "name": "formula",
                "description": "Detect mathematical formulas (by math fonts and Unicode math characters) and reconstruct best-effort LaTeX, mapping symbols to commands and rebuilding super/subscripts from baseline shifts. Symbol-level reconstruction — not full 2-D math layout.",
                "usage": "irondoc formula <FILE> [--pages 1-5] [--format text|json]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--pages", "type": "string", "required": false, "description": "Page range" },
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "text", "description": "Output format" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "array",
                        "items": {
                            "type": "Formula",
                            "properties": {
                                "page_number": { "type": "integer" },
                                "bbox": { "type": "array", "items": { "type": "number" }, "description": "[left, bottom, right, top] in PDF points" },
                                "latex": { "type": "string", "description": "Best-effort LaTeX reconstruction" },
                                "text": { "type": "string", "description": "Raw extracted text of the span" }
                            }
                        }
                    }
                },
                "examples": [
                    "irondoc formula paper.pdf",
                    "irondoc formula paper.pdf --pages 2 --format json"
                ]
            },
            {
                "name": "annotations",
                "description": "Extract all annotations (links, highlights, notes, widgets, file attachments, etc.) from a PDF.",
                "usage": "irondoc annotations <FILE> [--pages 1-5] [--format text|json]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--pages", "type": "string", "required": false, "description": "Page range" },
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "json", "description": "Output format" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "array",
                        "items": {
                            "type": "PdfAnnotation",
                            "properties": {
                                "subtype": { "type": "string", "description": "Annotation type: Link, Text, Highlight, Widget, FileAttachment, etc." },
                                "page_number": { "type": "integer", "description": "1-based page number" },
                                "rect": { "type": "array", "items": { "type": "number" }, "description": "[x1, y1, x2, y2] bounding box" },
                                "contents": { "type": "string|null", "description": "Text content of the annotation" },
                                "uri": { "type": "string|null", "description": "URL for Link annotations" },
                                "dest": { "type": "string|null", "description": "Internal destination reference" },
                                "title": { "type": "string|null", "description": "Author or title of the annotation" },
                                "color": { "type": "array|null", "description": "[r, g, b] color values 0-1" }
                            }
                        }
                    }
                },
                "examples": [
                    "irondoc annotations document.pdf",
                    "irondoc annotations document.pdf --pages 1-5 --format json"
                ]
            },
            {
                "name": "outline",
                "description": "Extract the document outline (bookmarks / table of contents) as a hierarchical tree.",
                "usage": "irondoc outline <FILE> [--format text|json]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "json", "description": "Output format" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "array",
                        "items": {
                            "type": "OutlineItem",
                            "properties": {
                                "title": { "type": "string" },
                                "page_number": { "type": "integer|null", "description": "1-based destination page" },
                                "dest": { "type": "string|null" },
                                "children": { "type": "array", "items": { "$ref": "OutlineItem" } }
                            }
                        }
                    }
                },
                "examples": [
                    "irondoc outline document.pdf",
                    "irondoc outline document.pdf --format text"
                ]
            },
            {
                "name": "images",
                "description": "List images embedded in a PDF with dimensions, color space, compression filter, and byte offsets.",
                "usage": "irondoc images <FILE> [--pages 1-5] [--format text|json]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--pages", "type": "string", "required": false, "description": "Page range" },
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "json", "description": "Output format" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "array",
                        "items": {
                            "type": "ImageInfo",
                            "properties": {
                                "id": { "type": "string" },
                                "width": { "type": "integer" },
                                "height": { "type": "integer" },
                                "color_space": { "type": "string" },
                                "bits_per_component": { "type": "integer" },
                                "filter": { "type": "string" },
                                "page_number": { "type": "integer" },
                                "data_offset": { "type": "integer" },
                                "data_length": { "type": "integer" }
                            }
                        }
                    }
                },
                "examples": [
                    "irondoc images document.pdf",
                    "irondoc images document.pdf --pages 1-3"
                ]
            },
            {
                "name": "chunk",
                "description": "Generate semantic chunks for RAG pipelines with configurable size and overlap. Chunks include importance scoring and page provenance.",
                "usage": "irondoc chunk <FILE> [--size 500] [--overlap 50] [--format text|json] [--output path]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--size", "type": "integer", "default": 500, "description": "Maximum chunk size in words (clamped to 50-10000)" },
                    { "name": "--overlap", "type": "integer", "default": 50, "description": "Word overlap between chunks (clamped to 0-size/2)" },
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "json", "description": "Output format" },
                    { "name": "--output", "type": "string", "required": false, "description": "Write output to file" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "array",
                        "items": {
                            "type": "SemanticChunk",
                            "properties": {
                                "id": { "type": "string", "description": "Unique chunk identifier (chunk_0, chunk_1, ...)" },
                                "content": { "type": "string" },
                                "page_numbers": { "type": "array", "items": { "type": "integer" } },
                                "token_count": { "type": "integer" },
                                "importance": { "type": "number", "description": "0.0 to 1.0 importance score" }
                            }
                        }
                    }
                },
                "examples": [
                    "irondoc chunk document.pdf",
                    "irondoc chunk document.pdf --size 1000 --overlap 100 --format json --output chunks.json"
                ]
            },
            {
                "name": "all",
                "description": "Extract everything from a PDF in a single pass: metadata, all pages with text, annotations, outline, semantic chunks, reading-order Markdown, reconstructed tables, figures linked to captions, best-effort LaTeX formulas, and a prompt-injection scan. The one call an agent needs for comprehensive document understanding.",
                "usage": "irondoc all <FILE> [--chunk-size 500] [--chunk-overlap 50] [--output path]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--chunk-size", "type": "integer", "default": 500, "description": "Chunk size for semantic chunking" },
                    { "name": "--chunk-overlap", "type": "integer", "default": 50, "description": "Overlap for semantic chunking" },
                    { "name": "--output", "type": "string", "required": false, "description": "Write output to file" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "FullExtraction",
                        "properties": {
                            "metadata": { "$ref": "PdfMetadata" },
                            "pages": { "type": "array", "items": { "$ref": "PdfPage" } },
                            "annotations": { "type": "array", "items": { "$ref": "PdfAnnotation" } },
                            "outline": { "type": "array", "items": { "$ref": "OutlineItem" } },
                            "chunks": { "type": "array", "items": { "$ref": "SemanticChunk" } },
                            "markdown": { "type": "string", "description": "Reading-order Markdown of the whole document" },
                            "tables": { "type": "array", "items": { "$ref": "Table" } },
                            "figures": { "type": "array", "items": { "$ref": "Figure" } },
                            "formulas": { "type": "array", "items": { "$ref": "Formula" } },
                            "scan": { "$ref": "ScanReport", "description": "Prompt-injection / hidden-text report" }
                        }
                    }
                },
                "examples": [
                    "irondoc all document.pdf",
                    "irondoc all document.pdf --chunk-size 1000 --output full.json"
                ]
            },
            {
                "name": "structure",
                "description": "Extract the tagged-PDF logical structure tree from /StructTreeRoot: author-provided headings, paragraphs, lists, tables, and figures with their types, page numbers, and alt/actual text. The highest-accuracy structure when present (no heuristics). Empty for untagged PDFs.",
                "usage": "irondoc structure <FILE> [--format text|json]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "text", "description": "Output format" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "array",
                        "items": {
                            "type": "StructNode",
                            "properties": {
                                "kind": { "type": "string", "description": "Structure type (Document, H1..H6, P, L, LI, Table, Figure, …)" },
                                "text": { "type": "string|null", "description": "ActualText / Alt / Title" },
                                "page_number": { "type": "integer|null" },
                                "children": { "type": "array", "items": { "$ref": "StructNode" } }
                            }
                        }
                    }
                },
                "examples": ["irondoc structure tagged.pdf", "irondoc structure tagged.pdf --format json"]
            },
            {
                "name": "forms",
                "description": "Extract interactive AcroForm fields: fully-qualified name, type (text/button/choice/signature), value, default, selectable options, widget rectangle, page, and required/read-only flags. The structured form data PDF.js exposes via getFieldObjects.",
                "usage": "irondoc forms <FILE> [--format text|json]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "json", "description": "Output format" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "array",
                        "items": {
                            "type": "FormField",
                            "properties": {
                                "name": { "type": "string" },
                                "field_type": { "type": "enum", "values": ["text", "button", "choice", "signature", "unknown"] },
                                "value": { "type": "string|null" },
                                "default_value": { "type": "string|null" },
                                "rect": { "type": "array|null", "items": { "type": "number" } },
                                "page_number": { "type": "integer|null" },
                                "options": { "type": "array", "items": { "type": "string" } },
                                "required": { "type": "boolean" },
                                "read_only": { "type": "boolean" }
                            }
                        }
                    }
                },
                "examples": ["irondoc forms invoice.pdf", "irondoc forms form.pdf --format json"]
            },
            {
                // Present only in builds with the `ocr` feature. Listed
                // unconditionally so the ontology describes the tool's full
                // surface; `irondoc info` reports which features this binary was
                // actually built with.
                "name": "ocr",
                "description": "Recognise text on likely-scanned pages. Requires the 'ocr' build feature. Three backends: the Tesseract CLI (default), an HTTP server speaking the PaddleOCR/EasyOCR /ocr protocol, or a vision model behind an OpenAI-compatible /v1/chat/completions endpoint.",
                "usage": "irondoc ocr <FILE> [--lang eng] [--server URL] [--vlm URL] [--model NAME] [--pages RANGE] [--force] [--format text|json|markdown]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--lang", "type": "string", "required": false, "default": "eng", "description": "Tesseract language(s), e.g. 'eng' or 'eng+deu'" },
                    { "name": "--server", "type": "string", "required": false, "description": "HTTP OCR server exposing /ocr" },
                    { "name": "--vlm", "type": "string", "required": false, "description": "OpenAI-compatible chat-completions URL for a vision model" },
                    { "name": "--model", "type": "string", "required": false, "default": "PaddleOCR-VL-1.6", "description": "Model name for the VLM backend" },
                    { "name": "--pages", "type": "string", "required": false, "description": "1-based page range or list (e.g. '1-5' or '1,3,5')" },
                    { "name": "--force", "type": "boolean", "required": false, "default": false, "description": "OCR selected/all image pages even if not flagged as scanned" },
                    { "name": "--format", "type": "enum", "values": ["text", "json", "markdown"], "required": false, "default": "text", "description": "Output format" }
                ]
            },
            {
                "name": "sheet",
                "description": "Read a spreadsheet as typed cells rather than as text: the type of every value, the formula behind computed cells, and the number format that says whether a number is a date. Reads .xlsx, and .adf written under the spreadsheet profile. Where the other commands answer what a document says, this answers what a workbook is.",
                "usage": "irondoc sheet <FILE> [--sheet NAME|INDEX] [--format text|json]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the spreadsheet" },
                    { "name": "--sheet", "type": "string", "required": false, "description": "Only this sheet, by name or zero-based index" },
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "text", "description": "Output format" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "Workbook",
                        "properties": {
                            "sheets": {
                                "type": "array",
                                "items": {
                                    "type": "Sheet",
                                    "properties": {
                                        "name": { "type": "string" },
                                        "hidden": { "type": "boolean", "description": "The author hid this sheet; it is kept but excluded from text output" },
                                        "cells": {
                                            "type": "array",
                                            "items": {
                                                "type": "Cell",
                                                "properties": {
                                                    "row": { "type": "integer", "description": "Zero-based" },
                                                    "column": { "type": "integer", "description": "Zero-based" },
                                                    "value": { "type": "object", "description": "Tagged value: {type: empty|number|text|bool|error, value}" },
                                                    "formula": { "type": "string", "description": "Expression without its leading =, when the cell is computed" },
                                                    "number_format": { "type": "string", "description": "Format code; the only thing distinguishing a date from its serial number" },
                                                    "href": { "type": "string" }
                                                }
                                            }
                                        },
                                        "merges": { "type": "array", "items": { "type": "Range" } },
                                        "frozen": { "type": "array", "description": "Frozen [rows, columns], when the sheet has a frozen pane" }
                                    }
                                }
                            },
                            "defined_names": { "type": "array", "items": { "type": "DefinedName" } }
                        }
                    }
                },
                "examples": ["irondoc sheet budget.xlsx", "irondoc sheet budget.xlsx --sheet Ledger --format json", "irondoc sheet imported.adf --sheet 0"]
            },
            {
                "name": "eval",
                "description": "Evaluate one formula in worksheet context and print its typed result as JSON. Cell references and defined names resolve against the workbook. Nothing is written back.",
                "usage": "irondoc eval <FILE> <FORMULA> [--sheet NAME|INDEX] [--cell A1]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the spreadsheet" },
                    { "name": "formula", "type": "string", "required": true, "description": "The expression, with or without a leading =" },
                    { "name": "--sheet", "type": "string", "required": false, "description": "Sheet name or zero-based index (default: first)" },
                    { "name": "--cell", "type": "string", "required": false, "description": "A1 cell the formula is evaluated as if located in (default: A1)" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "EvalResult",
                        "properties": {
                            "formula": { "type": "string" },
                            "sheet": { "type": "string" },
                            "cell": { "type": "string" },
                            "result": { "type": "Value", "description": "Typed: {type, value}" },
                            "text": { "type": "string", "description": "The result as a person reads it" }
                        }
                    }
                },
                "examples": ["irondoc eval budget.xlsx \"=SUM(A1:A10)*2\"", "irondoc eval budget.xlsx \"=B2+1\" --sheet Ledger --cell C3"]
            },
            {
                "name": "recalc",
                "description": "Recompute a spreadsheet's formulas and report where the stored result no longer follows from the formula beside it. Nothing is written back; the file is audited rather than repaired. A cell that disagrees is stale or hand-edited, which is what an agent about to quote the number in it needs to know. Cycles and unparseable formulas are reported rather than resolved.",
                "usage": "irondoc recalc <FILE> [--format text|json]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the spreadsheet" },
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "text", "description": "Output format" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "RecalcReport",
                        "properties": {
                            "evaluated": { "type": "integer", "description": "Formulas evaluated" },
                            "disagreements": {
                                "type": "array",
                                "items": {
                                    "type": "Disagreement",
                                    "properties": {
                                        "sheet": { "type": "string" },
                                        "cell": { "type": "string", "description": "A1 reference" },
                                        "cached": { "type": "object", "description": "The value stored in the file" },
                                        "computed": { "type": "object", "description": "What the formula evaluates to now" }
                                    }
                                }
                            },
                            "cycles": { "type": "array", "description": "Cells that refer to themselves; left as stored" },
                            "unparsed": { "type": "array", "description": "Formulas this build could not parse" },
                            "unsupported": { "type": "array", "description": "Formulas that call a function this build does not implement; the stored result is kept" }
                        }
                    }
                },
                "examples": ["irondoc recalc budget.xlsx", "irondoc recalc budget.adf --format json"]
            },
            {
                "name": "scanned",
                "description": "Detect likely-scanned pages (image-dominated with little extractable text) that need OCR. Deterministic detection is built in; recognition is delegated to a pluggable OcrBackend (or a bundled engine via the 'ocr' build feature).",
                "usage": "irondoc scanned <FILE> [--format text|json]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to the PDF file" },
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "text", "description": "Output format" }
                ],
                "outputSchema": {
                    "json": {
                        "type": "array",
                        "items": {
                            "type": "ScannedPage",
                            "properties": {
                                "page_number": { "type": "integer" },
                                "image_coverage": { "type": "number", "description": "Fraction of page covered by raster images (0-1)" },
                                "text_chars": { "type": "integer" },
                                "likely_scanned": { "type": "boolean" }
                            }
                        }
                    }
                },
                "examples": ["irondoc scanned doc.pdf", "irondoc scanned doc.pdf --format json"]
            },
            {
                "name": "macros",
                "description": "Statically inspect a document container (OOXML/ODF ZIP, OLE2 CFB, or PDF) for embedded VBA macros, macro sheets, ODF Basic scripts, or PDF JavaScript/Launch actions. Imported VBA never executes.",
                "usage": "irondoc macros <FILE> [--format json|text]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to any supported document" },
                    { "name": "--format", "type": "enum", "values": ["json", "text"], "default": "json", "description": "Output format" }
                ],
                "examples": ["irondoc macros report.xlsm", "irondoc macros report.docx --format json"]
            },
            {
                "name": "links",
                "description": "Statically enumerate hyperlinks and external references across prose, slides, spreadsheets, PDF URI annotations, and OOXML TargetMode=External relationships without fetching any URL.",
                "usage": "irondoc links <FILE> [--format json|text]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to any supported document" },
                    { "name": "--format", "type": "enum", "values": ["json", "text"], "default": "json", "description": "Output format" }
                ],
                "examples": ["irondoc links report.docx", "irondoc links budget.xlsx --format json"]
            },
            {
                "name": "automate",
                "description": "Run a versioned (1.0) capability-confined plugin/automation request against a document, enforcing NS-ONTO-001 manifest confinement, WorkspacePolicy governance, per-operation ResourceLimits, and bounded audit logging.",
                "usage": "irondoc automate <FILE> --manifest <JSON> --request <JSON> [--output <ADF>]",
                "parameters": [
                    { "name": "file", "type": "string", "required": true, "description": "Path to any supported document" },
                    { "name": "--manifest", "type": "string", "required": true, "description": "Path to a versioned PluginManifest JSON file" },
                    { "name": "--request", "type": "string", "required": true, "description": "Path to an AutomationRequest JSON file" },
                    { "name": "--output", "type": "string", "required": false, "description": "Explicit native ADF output path required when the automation action mutates the document" }
                ],
                "examples": ["irondoc automate brief.adf --manifest plugin.json --request req.json --output revised.adf"]
            },
            {
                "name": "mcp",
                "description": "Run as a Model Context Protocol (MCP) stdio server, exposing the PDF capabilities as MCP tools (extract_text, markdown, layout, tables, figures, scan_injection, metadata, outline, annotations, images, chunk) over newline-delimited JSON-RPC 2.0 on stdin/stdout. Configure as an MCP server in an agent client.",
                "usage": "irondoc mcp",
                "parameters": [],
                "outputSchema": { "type": "JSON-RPC", "transport": "stdio (newline-delimited)" },
                "examples": ["irondoc mcp"]
            },
            {
                "name": "describe",
                "description": "Output this machine-readable JSON-LD ontology describing all commands, parameters, output schemas, and workflows. Used by agentic LLMs for capability discovery.",
                "usage": "irondoc describe",
                "parameters": [],
                "outputSchema": { "type": "LibraryOntology", "format": "JSON-LD" },
                "examples": ["irondoc describe"]
            },
            {
                "name": "info",
                "description": "Show library version, capabilities summary, and supported formats.",
                "usage": "irondoc info [--format text|json]",
                "parameters": [
                    { "name": "--format", "type": "enum", "values": ["text", "json"], "default": "text", "description": "Output format" }
                ],
                "examples": ["irondoc info", "irondoc info --format json"]
            }
        ],
        "workflows": [
            {
                "id": "basic-text-extraction",
                "name": "Basic Text Extraction",
                "description": "Extract readable text from a PDF",
                "steps": [
                    "irondoc text document.pdf"
                ]
            },
            {
                "id": "structured-extraction",
                "name": "Structured JSON Extraction",
                "description": "Extract text with full positional and font metadata as JSON",
                "steps": [
                    "irondoc text document.pdf --format json"
                ]
            },
            {
                "id": "rag-pipeline",
                "name": "RAG Pipeline Preparation",
                "description": "Generate semantic chunks for vector store ingestion",
                "steps": [
                    "irondoc chunk document.pdf --size 1000 --overlap 100 --format json --output chunks.json"
                ]
            },
            {
                "id": "llm-context-markdown",
                "name": "Markdown for LLM Context",
                "description": "Render a PDF as reading-order Markdown to feed directly into an LLM context window",
                "steps": [
                    "irondoc markdown document.pdf --output document.md"
                ]
            },
            {
                "id": "citation-grounded-layout",
                "name": "Citation-Grounded Layout Extraction",
                "description": "Extract typed blocks with bounding boxes so an agent can cite exact source regions",
                "steps": [
                    "irondoc layout document.pdf --output layout.json"
                ]
            },
            {
                "id": "table-extraction",
                "name": "Table Extraction",
                "description": "Reconstruct tables as Markdown or structured JSON for analysis or RAG",
                "steps": [
                    "irondoc table report.pdf --format json --output tables.json"
                ]
            },
            {
                "id": "untrusted-ingestion",
                "name": "Safe Ingestion of Untrusted PDFs",
                "description": "Scan for prompt-injection signals, then extract sanitized Markdown with hidden text removed",
                "steps": [
                    "irondoc scan untrusted.pdf --format json",
                    "irondoc markdown untrusted.pdf --sanitize --output clean.md"
                ]
            },
            {
                "id": "comprehensive-analysis",
                "name": "Comprehensive Document Analysis",
                "description": "Extract all data from a PDF in one pass for full document understanding",
                "steps": [
                    "irondoc all document.pdf --output full.json"
                ]
            },
            {
                "id": "metadata-triage",
                "name": "Document Triage via Metadata",
                "description": "Quickly inspect document properties before full processing",
                "steps": [
                    "irondoc meta document.pdf --format json"
                ]
            },
            {
                "id": "navigation-extraction",
                "name": "Table of Contents Extraction",
                "description": "Extract the document outline/bookmarks for navigation",
                "steps": [
                    "irondoc outline document.pdf --format json"
                ]
            },
            {
                "id": "link-annotation-audit",
                "name": "Link & Annotation Audit",
                "description": "List all links, highlights, notes, and other annotations",
                "steps": [
                    "irondoc annotations document.pdf --format json"
                ]
            }
        ],
        "capabilities": [
            "text_extraction",
            "text_positioning",
            "unicode_decoding",
            "tounicode_cmap",
            "winansi_encoding",
            "composite_font_identity_h",
            "cid_codespace_cmap",
            "cid_unicode_predefined_cmap",
            "font_metadata",
            "metadata_parsing",
            "semantic_chunking",
            "annotation_extraction",
            "outline_extraction",
            "image_enumeration",
            "markdown_export",
            "reading_order_analysis",
            "column_detection_xy_cut",
            "heading_detection",
            "list_detection",
            "table_reconstruction",
            "ruling_line_detection",
            "borderless_table_inference",
            "tagged_structure_extraction",
            "form_field_extraction",
            "display_list_extraction",
            "webgl_hardware_renderer",
            "stencil_clip_paths",
            "image_soft_mask_alpha",
            "figure_detection",
            "caption_linking",
            "image_placement_bbox",
            "formula_to_latex",
            "math_symbol_mapping",
            "fraction_reconstruction",
            "nested_fractions",
            "operator_limits",
            "matrix_reconstruction",
            "nested_radicals",
            "diacritic_normalization",
            "positional_accent_reconstruction",
            "scanned_page_detection",
            "ocr_backend_interface",
            "tesseract_cli_backend",
            "http_ocr_backend",
            "paddleocr_integration",
            "vlm_ocr_backend",
            "paddleocr_vl_integration",
            "bilevel_image_decode",
            "indexed_palette_decode",
            "ccitt_g3_decode",
            "ccitt_g4_decode",
            "jbig2_decode",
            "jpx_decode",
            "cmyk_image_decode",
            "mcp_server",
            "prompt_injection_scan",
            "hidden_text_detection",
            "sanitized_extraction",
            "structured_layout",
            "bounding_boxes",
            "flatedecode_decompression",
            "ascii_hex_decode",
            "ascii85_decode",
            "png_predictor_unfiltering",
            "xref_table_parsing",
            "xref_stream_parsing",
            "object_stream_parsing",
            "page_tree_traversal",
            "inherited_attributes",
            "encryption_detection",
            "structured_json_output",
            "page_range_filtering",
            "file_output",
            "wasm_compilation"
        ],
        "outputFormats": ["text", "json", "markdown"],
        "supportedFormats": describe_formats(),
        "formatDetection": "by content, not file extension; the extension is a hint only for the plain-text family",
        "supportedPdfVersions": ["1.0", "1.1", "1.2", "1.3", "1.4", "1.5", "1.6", "1.7", "2.0"],
        "limits": {
            "maxXRefEntries": 1000000,
            "maxStreamSize": "256MB",
            "maxObjects": 500000,
            "maxRecursionDepth": 64,
            "chunkSizeRange": "50-10000 words"
        }
    })
}

// ============================================================================
// Error types
// ============================================================================

/// Errors that can occur during document processing.
///
/// The first group is PDF-specific and predates multi-format support; the
/// second group applies to any format and mirrors the vocabulary that document
/// converters converge on (unsupported / malformed / encrypted / missing part /
/// resource limit), so callers can react to *why* a conversion failed rather
/// than string-matching a message.
#[derive(Debug)]
pub enum PdfError {
    InvalidHeader,
    XRefNotFound,
    InvalidXRef(String),
    ObjectParseError(String),
    StreamError(String),
    DecompressError(String),
    ExportError(String),
    IoError(std::io::Error),
    /// The input is a recognised format the engine cannot process (or an
    /// unrecognised format entirely).
    Unsupported(String),
    /// The input is the right format but structurally broken.
    Malformed(String),
    /// The document is encrypted or password-protected.
    Encrypted,
    /// A required part of a container document is absent (e.g. a `.docx` with
    /// no `word/document.xml`).
    MissingPart(String),
    /// Processing would exceed a safety limit (size, entry count, nesting).
    ResourceLimit(String),
}

impl std::fmt::Display for PdfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PdfError::InvalidHeader => write!(f, "Invalid PDF header"),
            PdfError::XRefNotFound => write!(f, "Cross-reference table not found"),
            PdfError::InvalidXRef(msg) => write!(f, "Invalid xref: {}", msg),
            PdfError::ObjectParseError(msg) => write!(f, "Object parse error: {}", msg),
            PdfError::StreamError(msg) => write!(f, "Stream error: {}", msg),
            PdfError::DecompressError(msg) => write!(f, "Decompression error: {}", msg),
            PdfError::ExportError(msg) => write!(f, "Export error: {}", msg),
            PdfError::IoError(e) => write!(f, "I/O error: {}", e),
            PdfError::Unsupported(msg) => write!(f, "Unsupported: {}", msg),
            PdfError::Malformed(msg) => write!(f, "Malformed document: {}", msg),
            PdfError::Encrypted => write!(f, "Document is encrypted"),
            PdfError::MissingPart(name) => write!(f, "Missing required part: {}", name),
            PdfError::ResourceLimit(msg) => write!(f, "Resource limit exceeded: {}", msg),
        }
    }
}

impl std::error::Error for PdfError {}

impl From<std::io::Error> for PdfError {
    fn from(e: std::io::Error) -> Self {
        PdfError::IoError(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_metadata_default() {
        let meta = PdfMetadata::default();
        assert_eq!(meta.page_count, 0);
        assert!(!meta.encrypted);
    }

    #[test]
    fn test_chunk_generation() {
        let doc = PdfDocument {
            version: "1.7".to_string(),
            pages: vec![PdfPage {
                index: 0,
                width: 612.0,
                height: 792.0,
                text_content: vec![
                    TextBlock {
                        reference: false,
                        text: "Hello world this is a test document with several words".to_string(),
                        x: 0.0,
                        y: 0.0,
                        width: 100.0,
                        height: 12.0,
                        font_size: 12.0,
                        font_name: "Helvetica".to_string(),
                        page_number: 1,
                    },
                    TextBlock {
                        reference: false,
                        text: "Second paragraph with more content for chunking".to_string(),
                        x: 0.0,
                        y: 20.0,
                        width: 100.0,
                        height: 12.0,
                        font_size: 12.0,
                        font_name: "Helvetica".to_string(),
                        page_number: 1,
                    },
                ],
            }],
            metadata: PdfMetadata::default(),
            annotations: vec![],
            outline: vec![],
            xref: vec![],
            data: vec![],
        };

        let chunks = doc.generate_chunks(10, 2);
        assert!(!chunks.is_empty());
        assert!(chunks[0].content.contains("Hello"));
    }

    #[test]
    fn extract_all_bundles_everything() {
        let doc = PdfDocument::from_parts(
            "1.7".into(),
            vec![PdfPage {
                index: 0,
                width: 612.0,
                height: 792.0,
                text_content: vec![TextBlock {
                    reference: false,
                    text: "Hello world this is content".into(),
                    x: 72.0,
                    y: 700.0,
                    width: 120.0,
                    height: 12.0,
                    font_size: 12.0,
                    font_name: "F".into(),
                    page_number: 1,
                }],
            }],
            PdfMetadata::default(),
            vec![],
            vec![],
        );
        let full = doc.extract_all(100, 10);
        assert!(!full.markdown.is_empty());
        assert!(full.scan.is_some());
        assert!(full.scan.unwrap().clean); // no hidden text
        // Doc-only path leaves data-dependent collections empty.
        assert!(full.tables.is_empty());
    }

    #[test]
    fn test_extract_text() {
        let doc = PdfDocument {
            version: "1.7".to_string(),
            pages: vec![PdfPage {
                index: 0,
                width: 612.0,
                height: 792.0,
                text_content: vec![TextBlock {
                    reference: false,
                    text: "Test content".to_string(),
                    x: 0.0,
                    y: 0.0,
                    width: 50.0,
                    height: 12.0,
                    font_size: 12.0,
                    font_name: "Helvetica".to_string(),
                    page_number: 1,
                }],
            }],
            metadata: PdfMetadata::default(),
            annotations: vec![],
            outline: vec![],
            xref: vec![],
            data: vec![],
        };

        assert_eq!(doc.extract_text(), "Test content");
    }
}
