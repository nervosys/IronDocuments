// SPDX-License-Identifier: AGPL-3.0-or-later
//! What this engine can be asked to do, declared under NS-ONTO-001.
//!
//! The `describe` command already tells an agent what the commands *are*. This
//! module states the three things a command surface cannot: what an operation
//! does to state, what a caller must hold to ask for it, and whether an
//! autonomous caller should. NS-ONTO-001 §3 keeps those three independent
//! because every attempt to derive one from another has been wrong.
//!
//! # Why this is written by hand
//!
//! NS-ONTO-001 §2.4 — *declared, then verified, never reflected*. A description
//! generated from the code would always be accurate and never mean anything: it
//! could report that `sheet` exists, never that it changes nothing, never how
//! it declines. So the declaration is written, and `tests/ontology.rs` holds it
//! to the running product in both directions — every declared invocation must
//! be reachable, and every entry point the product serves must be declared or
//! named in [`Manifest::unmapped`].
//!
//! That test exists because the drift it catches is not hypothetical. The
//! `sheet` and `recalc` capabilities were added to the command line and to the
//! `describe` output and not to the MCP tool table, which is how agents
//! actually reach this engine. Three hand-maintained surfaces and nothing that
//! noticed one had been missed.

/// The vendored NS-ONTO-001 vocabulary (`nervosys-ontology`), compiled as part of
/// this crate so sibling workspace crates (such as `irondoc-reader`) reconcile
/// their manifests against the exact same standard revision without adding
/// Cargo dependencies.
///
/// The source lives in `vendor/nervosys-ontology/src`, byte for byte as upstream
/// wrote it except that its `crate::` paths are rewritten to point here; it is
/// a module rather than a dependency because crates.io refuses path
/// dependencies. Its unit tests run with this crate's. Re-vendor with
/// `scripts/revendor-ontology.sh` and leave the copy unedited: see
/// `vendor/nervosys-ontology/VENDORED.md`.
//
// Upstream is edition 2021 and this crate is 2024. rustfmt would restyle the
// copy and clippy suggests let-chains, which 2021 lacks, so both are told to
// leave upstream's code as upstream wrote it.
#[path = "../vendor/nervosys-ontology/src/lib.rs"]
#[rustfmt::skip]
#[allow(clippy::collapsible_if)]
pub mod ns_onto;

use ns_onto::capability::{
    Absence, Authority, Capability, Evidence, Invocation, Manifest, Refusal, RefusalStatus,
    Unmapped,
};
use ns_onto::concept::{Concept, Property};
use ns_onto::iri::Iri;
use ns_onto::surface::{Surface, SurfaceKind};
use ns_onto::unit::UnitRef;

/// A field of a returned object.
///
/// What this engine returns is text and structure rather than measurements, so
/// nothing here carries a unit; a property that did would name one.
fn field(name: &'static str, meaning: &'static str) -> Property {
    Property {
        name,
        unit: UnitRef::none(),
        meaning,
        optional: false,
        invariants: Vec::new(),
    }
}

/// The engine's self-description.
pub fn manifest() -> Manifest {
    Manifest {
        schema: 1,
        product: "IronDocuments",
        base: Iri::parse("https://ontology.nervosys.com/entity/irondocuments")
            .expect("the product base is a well-formed IRI"),
        purpose: "Read any document format and answer questions about it in a form an agent can \
                  cite: text, structure, tables, cells, formulas and provenance.",
        principles: vec![
            "A quotation is checkable or it is not offered. Provenance is recorded at import, so \
             `verify` answers matched, drifted or unrecorded — never a guess.",
            "Hidden content is kept and not surfaced. What an author concealed stays in the file \
             and out of every text view.",
            "Formats are adapters. Nothing this engine reads becomes its internal model.",
            "What it cannot do is reported, not approximated. A spreadsheet function this build \
             lacks keeps the stored result, is reported, and the sheet still computes.",
        ],
        capabilities: capabilities(),
        concepts: concepts(),
        surfaces: surfaces(),
        refusal_statuses: vec![
            RefusalStatus {
                code: 1,
                meaning: "refused: the input is not something this command can answer for",
                retryable: false,
            },
            RefusalStatus {
                code: 2,
                meaning: "the arguments do not parse",
                retryable: false,
            },
        ],
        unmapped: unmapped(),
    }
}

/// The authority every capability requires.
///
/// `Public` is the honest answer, not an unexamined one: this is a local
/// binary with no authentication of its own, and the gate on reading a file is
/// the operating system's. Declaring [`Authority::Unaudited`] would say nobody
/// had established what protects it, which is not the case.
fn local() -> Authority {
    Authority::Public
}

/// A read-only capability reachable from the command line and, where it has
/// one, from an MCP tool of a different name.
fn read(name: &'static str, subcommand: &'static str, purpose: &'static str) -> Capability {
    Capability::cli_read(name, subcommand, purpose).requiring(local())
}

fn capabilities() -> Vec<Capability> {
    #[allow(unused_mut)]
    let mut caps = vec![
        read(
            "engine.templates",
            "templates",
            "List built-in agentic document, spreadsheet, presentation, and notebook templates with typed parameter schemas and slot guidance.",
        )
        .reachable(Invocation::machine("list_templates")),
        Capability::cli_read(
            "document.create_from_template",
            "new",
            "Instantiate a built-in template into a new native ADF file (create-only) and return its live doc_id, schema-3 revision, and addressable template slots.",
        )
        .mutating(local(), true)
        .agent_safe_because("Creates a new native ADF file create-only; never overwrites an existing document.")
        .refusing(Refusal {
            when: "the template id is unknown, a parameter fails validation, or the output path already exists",
            response: "exit 1 with the reason; nothing is written",
            because: "silently ignoring invalid parameters or clobbering an existing file would corrupt user data.",
        })
        .reachable(Invocation::machine("create_from_template")),
        Capability::cli_read(
            "document.merge",
            "merge",
            "Deterministically merge two native ADF replicas sharing the same doc_id lineage into a new create-only ADF file, reporting added operations and any concurrent Lamport conflicts.",
        )
        .mutating(local(), true)
        .agent_safe_because("Creates a new verified merged ADF file create-only; never mutates either input replica.")
        .refusing(Refusal {
            when: "either input is not native ADF, the two files have different doc_id lineages or profiles, or the output path already exists",
            response: "exit 1 with the reason; nothing is written",
            because: "merging unrelated documents or clobbering an existing archive would corrupt provenance and lineage.",
        })
        .reachable(Invocation::machine("merge_documents")),
        read(
            "document.comments_list",
            "comments",
            "List anchored agentic comment threads (open, resolved, or orphaned) with mentions, citations, and linked proposals.",
        )
        .reachable(Invocation::machine("list_comments")),
        Capability::cli_read(
            "document.comments_add",
            "comments",
            "Create a new anchored comment thread on a document, block node, cell range, or PDF region without changing content revision, writing native ADF to an explicit output path.",
        )
        .mutating(local(), true)
        .agent_safe_because("Comments are append-only discussion metadata outside the document revision and never mutate document content.")
        .reachable(Invocation::machine("add_comment")),
        Capability::cli_read(
            "document.comments_reply",
            "comments",
            "Append a reply to an existing anchored comment thread without changing content revision, writing native ADF to an explicit output path.",
        )
        .mutating(local(), true)
        .agent_safe_because("Replies are append-only discussion metadata outside the document revision and never mutate document content.")
        .reachable(Invocation::machine("reply_comment")),
        Capability::cli_read(
            "document.comments_resolve",
            "comments",
            "Resolve or reopen an existing anchored comment thread, writing native ADF to an explicit output path.",
        )
        .mutating(local(), true)
        .agent_safe_because("Thread resolution updates discussion metadata outside the document revision and is reversible via reopen.")
        .reachable(Invocation::machine("resolve_comment")),
        Capability::cli_read("notebook.create", "create_notebook", "Create a blank notebook in a new ADF file.")
            .mutating(local(), false).reachable(Invocation::machine("create_notebook")),
        read("notebook.hierarchy", "get_notebook", "Read note sections and pages with stable identities.")
            .reachable(Invocation::machine("get_notebook")),
        read("notebook.search", "search_notebook", "Search note titles and blocks across all pages.")
            .reachable(Invocation::machine("search_notebook")),
        // -- reading a document ------------------------------------------
        read("document.edit_state","state","Read editable blocks, typed cells and a complete revision token (schema 3, clock-free; a schema-2 token is accepted only while it names the current history). `blocks` is the first prose section, as before; `sections` lists every prose section as [node id, block] pairs under its section index, so a block in a later section can be addressed. insert_block takes an optional `section` (default 0; with an `after` anchor, the anchor's section). A section that was empty at import is listed with no blocks and takes its first block by number.")
            .reachable(Invocation::machine("edit_state")),
        Capability::cli_read("document.transaction_preview","preview_transaction","Preview typed prose, cell, structural_edit (insert/delete rows or columns), merge_cells/unmerge_cells, add_sheet/remove_sheet/rename_sheet, move_sheet {sheet,to}, set_sheet_hidden {sheet,hidden} and resize {sheet,axis,at,sizes} (row heights in points, column widths in characters, 0 for the default) commands and, for a presentation, add_slide/duplicate_slide/remove_slide/move_slide/set_slide_title/set_slide_notes commands (slides are named by their stable id from the reader's get_slides), slide frames (insert_block of a {block:frame,x,y,width,height,z,blocks} block in points, and place_frame {target,x,y,width,height,z} to move or resize one) and notebook edit_notebook hierarchy commands, plus full before/after modeled block/cell diffs without writing; validates authority and revisions using the commit executor.")
            .on_surface(SurfaceKind::Machine).requiring(local()),
        Capability::cli_read("document.transaction_apply","transaction","Apply typed prose, cell, structural_edit (insert/delete rows or columns), merge_cells/unmerge_cells, add_sheet/remove_sheet/rename_sheet, move_sheet {sheet,to}, set_sheet_hidden {sheet,hidden} and resize {sheet,axis,at,sizes} (row heights in points, column widths in characters, 0 for the default) commands and, for a presentation, add_slide/duplicate_slide/remove_slide/move_slide/set_slide_title/set_slide_notes commands (slides are named by their stable id from the reader's get_slides), slide frames (insert_block of a {block:frame,x,y,width,height,z,blocks} block in points, and place_frame {target,x,y,width,height,z} to move or resize one) and notebook edit_notebook/set_note_task commands (propose-only for agents), and atomically write native ADF to an explicit authorized path. Optional idempotency keys recognize persisted retries; invalid or stale new batches leave files unchanged. This is also the guarded write the reader's Save and Save As use for a document's own file, so the same bytes come out of either surface.")
            .mutating(local(),false)
            .reachable(Invocation::machine("execute_transaction")),
        read(
            "document.text",
            "text",
            "Extract the text of any supported document.",
        )
        .returning(&["TextExtraction"])
        .reachable(Invocation::machine("extract_text")),
        read(
            "document.markdown",
            "markdown",
            "Render a document as Markdown, preserving headings, tables and lists.",
        )
        .reachable(Invocation::machine("markdown")),
        read(
            "document.meta",
            "meta",
            "Document metadata: title, author, dates, producer.",
        )
        .returning(&["DocumentMeta"])
        .absent(Absence {
            concept: "title",
            when: "the document carries none. Absent rather than the file name, which is not a \
                   title and would read as one.",
        })
        .reachable(Invocation::machine("metadata")),
        read(
            "document.outline",
            "outline",
            "The document's bookmark or heading tree.",
        )
        .absent(Absence {
            concept: "outline",
            when: "the document has no bookmarks and no heading structure to derive one from.",
        })
        .reachable(Invocation::machine("outline")),
        read(
            "document.structure",
            "structure",
            "The semantic structure tree: sections, blocks and their kinds.",
        )
        .reachable(Invocation::machine("structure")),
        read(
            "document.annotations",
            "annotations",
            "Links, highlights, notes and widget annotations.",
        )
        .reachable(Invocation::machine("annotations")),
        read(
            "document.images",
            "images",
            "Raster images embedded in the document.",
        )
        .reachable(Invocation::machine("images")),
        read(
            "document.figures",
            "figures",
            "Figures with their captions, linked to the text that refers to them.",
        )
        .reachable(Invocation::machine("figures")),
        read(
            "document.tables",
            "table",
            "Reconstructed tables, as Markdown or JSON.",
        )
        .reachable(Invocation::machine("tables")),
        read("document.forms", "forms", "Form fields and their values.")
            .reachable(Invocation::machine("forms")),
        read(
            "document.formula",
            "formula",
            "Mathematical formulas, reconstructed to LaTeX where possible.",
        )
        .reachable(Invocation::machine("formula")),
        read(
            "document.layout",
            "layout",
            "Per-block bounding boxes, so a citation can name a place on a page.",
        )
        .reachable(Invocation::machine("layout")),
        read(
            "document.all",
            "all",
            "Metadata, Markdown, tables, chunks and an injection scan in one call.",
        )
        .reachable(Invocation::machine("extract_all")),
        read(
            "document.html",
            "html",
            "Render a document as an HTML fragment with semantic elements.",
        )
        .on_surface(SurfaceKind::Machine),
        // -- retrieval and provenance ------------------------------------
        read(
            "document.chunk",
            "chunk",
            "Split a document into retrieval chunks at block boundaries, each carrying the \
             section and block it came from.",
        )
        .returning(&["RetrievalChunk"])
        .with_evidence(Evidence {
            records: "the section and block every chunk was taken from, against provenance \
                      recorded at import",
            verify_command: Some(
                "irondoc verify <file> \"<chunk text>\" --section <n> --block <n>",
            ),
        })
        .reachable(Invocation::machine("chunk")),
        read(
            "document.search",
            "search",
            "Search a document. ADF answers from the index inside the file; every other format \
             is scanned.",
        )
        .returning(&["RetrievalChunk"])
        .with_evidence(Evidence {
            records: "the section and block of every hit, and its stable node id where the \
                      document has one, so a quotation can be checked rather than trusted",
            verify_command: Some(
                "irondoc verify <file> \"<hit text>\" --node '<hit node as JSON>' (or --section <n> --block <n> when the hit has no node)",
            ),
        })
        .reachable(Invocation::machine("search")),
        read(
            "document.verify",
            "verify",
            "Check a quotation against the provenance recorded when the document was imported.              By position it answers in import-time coordinates and names the node; by node              identity it checks the document as it stands, survives insertions that shift              positions, and reports deleted, moved and edited-since-import.",
        )
        .returning(&["Verification"])
        .with_evidence(Evidence {
            records: "a content hash per block, written at import and compared here",
            verify_command: None,
        })
        .absent(Absence {
            concept: "source_page",
            when: "the source format has no pages. Zero means unpaginated, not page zero.",
        })
        .refusing(Refusal {
            when: "the file is not ADF",
            response: "exit 1, `only ADF documents carry provenance`",
            because: "provenance is recorded at import and stored in the file; no other format \
                      carries it, and answering from the text alone would be the confabulation \
                      this command exists to prevent.",
        })
        .reachable(Invocation::machine("verify")),
        // -- spreadsheets -------------------------------------------------
        read(
            "sheet.cells",
            "sheet",
            "Read a spreadsheet as typed cells: the type of every value, the formula behind the \
             computed ones, and the number format that says whether a number is a date.",
        )
        .returning(&["Workbook"])
        .absent(Absence {
            concept: "number_format",
            when: "the cell uses General, which is the absence of a format rather than a format.",
        })
        .refusing(Refusal {
            when: "the file is not a spreadsheet this build can read as cells",
            response: "exit 1, `has no cell model yet; read it as a document instead`",
            because: "a report is not a workbook with one sheet, and returning an empty grid for \
                      one would answer a question the caller did not ask.",
        })
        .reachable(Invocation::machine("sheet")),
        read(
            "sheet.recalc",
            "recalc",
            "Recompute a spreadsheet's formulas and report where the stored result no longer \
             follows from the formula beside it. Nothing is written back.",
        )
        .returning(&["RecalcReport"])
        .refusing(Refusal {
            when: "a cell refers to itself, directly or through others",
            response: "the cycle is listed and the cell keeps its stored value",
            because: "replacing a circular result with a zero would substitute this build's \
                      invention for the source's answer.",
        })
        .reachable(Invocation::machine("recalc")),
        read(
            "sheet.eval",
            "eval",
            "Evaluate one formula in worksheet context and return its typed result, resolving              cell references and defined names against the workbook. Nothing is written back.",
        )
        .refusing(Refusal {
            when: "the formula does not parse, or the sheet or cell given does not exist",
            response: "exit 1 with the reason",
            because: "answering an unparseable formula with a zero would invent a number.",
        })
        .reachable(Invocation::machine("eval")),
        Capability::cli_read(
            "document.style_apply",
            "style",
            "Set the look (font, fill, borders, alignment) of spreadsheet cells, rows or columns, and write native ADF. The look given replaces the scope's whole look; --clear resets the scope to the default. Undo restores each cell's exact prior look.",
        )
        .mutating(local(), true)
        .refusing(Refusal {
            when: "the sheet or scope is outside the worksheet, a cell scope covers more than 250,000 cells, or the default look would reach a cell that a styled row or column covers",
            response: "exit 1 with the reason; nothing is written",
            because: "a look applied to cells the author did not address, or a change too large to review, would be an edit nobody asked for.",
        }),
        Capability::cli_read(
            "document.style_proposal",
            "style",
            "Propose a look change for review with `style --propose`: it is validated and previewed against the current revision and recorded in the review queue as a proposal. Nothing is applied and the revision does not change. Over MCP, `set_style` makes the same proposal.",
        )
        .mutating(local(), true)
        .agent_safe_because("A proposal changes no content and no revision, and takes effect only if a reviewer with editing authority accepts it.")
        .reachable(Invocation::machine("set_style")),
        Capability::cli_read(
            "document.structure_apply",
            "structural_edit",
            "Insert or delete rows or columns of a spreadsheet worksheet, rewriting formula references, merges, defined names, frozen panes, widths, heights, hidden flags and style runs, and write native ADF. Undo restores the exact prior layout and deleted cells.",
        )
        .mutating(local(), true)
        .refusing(Refusal {
            when: "the document is not a spreadsheet, the sheet or position is outside worksheet bounds, or the edit would push cells past the worksheet limit",
            response: "exit 1 with the reason; nothing is written",
            because: "silently truncating cells or writing an unrewritten reference would corrupt formulas.",
        }),
        Capability::cli_read(
            "document.structure_proposal",
            "structural_edit",
            "Propose a row or column insert or delete for review with `structural_edit --propose`: it is validated and previewed against the current revision and recorded in the review queue as a proposal. Nothing is applied and the revision does not change. Over MCP, `structural_edit` makes the same proposal.",
        )
        .mutating(local(), true)
        .agent_safe_because("A proposal changes no content and no revision, and takes effect only if a reviewer with editing authority accepts it.")
        .reachable(Invocation::machine("structural_edit")),
        // -- inspection ---------------------------------------------------
        read(
            "document.scan",
            "scan",
            "Detect hidden, off-page and prompt-injection text.",
        )
        .taking(&["file"])
        .returning(&["ScanReport"])
        .reachable(Invocation::machine("scan_injection")),
        read(
            "document.inspect_macros",
            "macros",
            "Statically inspect a document container (OOXML/ODF ZIP, OLE2 CFB, or PDF) for embedded VBA macros, macro sheets, Basic scripts, or PDF JavaScript/Launch actions. Imported VBA and scripts NEVER execute.",
        )
        .taking(&["file"])
        .returning(&["MacroReport"])
        .refusing(Refusal {
            when: "the caller attempts to execute imported VBA or embedded scripts",
            response: "refused unconditionally; no execution entry point exists",
            because: "executing untrusted document macros compromises host and agent safety.",
        })
        .reachable(Invocation::machine("inspect_macros")),
        read(
            "document.inspect_links",
            "links",
            "Statically enumerate hyperlinks and external references across prose, slides, spreadsheets (including external workbook formula references), PDF URI annotations, and OOXML TargetMode=External relationships without fetching any URL.",
        )
        .taking(&["file"])
        .returning(&["LinkReport"])
        .refusing(Refusal {
            when: "the caller expects the document engine to fetch an external URL automatically",
            response: "every link is returned statically with fetched: false",
            because: "dereferencing untrusted external URLs requires an explicit capability outside the document engine.",
        })
        .reachable(Invocation::machine("inspect_links")),
        read(
            "document.scanned",
            "scanned",
            "Detect image-dominated pages that carry no extractable text and need OCR.",
        )
        .reachable(Invocation::machine("scanned")),
        read(
            "document.displaylist",
            "displaylist",
            "The GPU display list for a page, typeset from the document's structure.",
        ),
        // -- the engine describing itself ---------------------------------
        read(
            "engine.formats",
            "formats",
            "The formats this build can read.",
        )
        .reachable(Invocation::machine("formats")),
        read(
            "engine.describe",
            "describe",
            "A machine-readable JSON-LD ontology of every command, its parameters and its output \
             schema.",
        ),
        read(
            "engine.info",
            "info",
            "What this build is: version, features compiled in, limits.",
        ),
        // -- the two that are not read-only -------------------------------
        Capability::cli_read(
            "document.convert",
            "convert",
            "Convert a document to ADF, PDF (untagged display-list PDF 1.7 with searchable text, images, and URI links), ODT (OpenDocument 1.3 text), ODP (OpenDocument 1.3 presentation), Markdown, HTML, text, JSON, PPTX or a DOCX prose subset, and typed workbooks to XLSX, ODS or single-sheet CSV. Markdown and HTML take a stable note page or section ID from get_notebook. Typst conversion reads supported markup and names unsupported constructs. Typst export writes the markup subset or preserves exact source. LaTeX export preserves its source block. DOCX refuses unsupported modeled content. XLSX exports typed model fields; charts, macros, pivots and drawings are not preserved. ADF records provenance per \
             block as it imports, and is the only target that can later be searched by index or \
             verified.",
        )
        .mutating(local(), false)
        .refusing(Refusal {
            when: "the target is binary (ADF, PDF, ODT, ODP, XLSX, ODS, PPTX or DOCX) and no --output path is given",
            response: "exit 1, `ADF is binary; use --output to write it to a file`",
            because: "binary on a terminal corrupts it, and a caller who wanted bytes wanted a \
                      file.",
        })
        .reachable(Invocation::machine("convert")),
        Capability::cli_read(
            "document.compact",
            "compact",
            "Compact a native ADF document's history: keep the newest transactions, fold the rest into the snapshot, and keep node ids, the review queue and the import lineage. The result is checked against the source (content, ids, workbook layout, search, verify --node, editor state, and an undo then redo of the newest kept edit) before a new file is written. Undo of a dropped transaction and revision tokens from before the compaction are refused as compacted. Writes a new file only; --in-place replaces the input and keeps a backup. Dry runs write nothing.",
        )
        .mutating(local(), false)
        .refusing(Refusal {
            when: "the recovery check finds any difference between the source and the compacted result, or the output already exists",
            response: "exit 1, naming the first mismatch or the existing file; nothing is written",
            because: "a compaction that changed what the document says would be a silent edit of it, and dropping history is only safe when the check proves it did not.",
        })
        .reachable(Invocation::machine("compact")),
        Capability::cli_read(
            "document.recover",
            "recover",
            "Salvage a truncated native ADF document: keep its snapshot and every operation that \
             decodes whole, write the result to a new path that must not exist, and report which \
             operations were kept and which were lost. Never changes the input.",
        )
        .mutating(local(), false)
        .refusing(Refusal {
            when: "the snapshot is damaged, or the op log was altered in place rather than cut short",
            response: "exit 1, naming the failed chunk or the op-log checksum",
            because: "a chunk dropped from the snapshot changes the document without telling \
                      anyone, and an operation in a log altered in place cannot be located to \
                      exclude; either would be a guess presented as recovery.",
        })
        .reachable(Invocation::machine("recover")),
        // -- undo units and conflicts ----------------------------------------
        Capability::cli_read(
            "document.history_conflicts",
            "history",
            "Report whether one recorded edit can be undone now (`undoable`, with the `reason` it cannot), and the later edits still in effect that touch the same blocks or cells (`conflicts`, each with its transaction and overlapping targets). An edit in a typing unit is undone with its unit, and the report names the unit's latest transaction. Read-only.",
        )
        .requiring(local())
        .reachable(Invocation::machine("history_conflicts")),
        Capability::cli_read(
            "document.cell_author",
            "history",
            "Report who last wrote one cell: `known`, and when known the `author`, `by_agent` and `timestamp`. `known` is false when the cell is as imported, or when rows, columns, merges or sheets changed after the last write. Read-only.",
        )
        .requiring(local())
        .reachable(Invocation::machine("get_cell_author")),
        // -- the staged-change review queue -------------------------------
        Capability::cli_read(
            "document.proposal_list",
            "proposals",
            "List the proposed transactions in a document's review queue with their state (pending, stale, accepted, rejected or withdrawn), proposer, rationale and commands. `show` adds the commands previewed against the current revision. Read-only.",
        )
        .requiring(local())
        .reachable(Invocation::machine("list_proposals")),
        Capability::cli_read(
            "document.proposal_create",
            "transaction",
            "Propose a typed transaction for review with `transaction --propose`. The proposal is validated and previewed against the current revision, then written atomically to an explicit authorized path. PDF highlights and notes use set_pdf_annotation or remove_pdf_annotation. Use the annotation ID and revision from edit_state to update or remove an existing mark. Save PDF proposals to a separate ADF file, which embeds the original PDF. The document's content and revision stay unchanged until review.",
        )
        .mutating(local(), true)
        .agent_safe_because("A proposal changes no content and no revision, and takes effect only if a reviewer with editing authority accepts it.")
        .reachable(Invocation::machine("propose_transaction")),
        Capability::cli_read(
            "document.proposal_review",
            "proposals",
            "Accept a pending proposal, which applies its commands as one transaction by the reviewer and records both actors, or reject it with a reason, or withdraw it as its proposer. Accept and reject need editing authority and are refused for the proposer and for a caller without it. A stale proposal, whose base revision is no longer current, is refused rather than rebased. Written atomically to an explicit authorized path.",
        )
        .mutating(local(), false)
        .refusing(Refusal {
            when: "the proposal is stale, already resolved, or the caller is its proposer or lacks editing authority to accept or reject it",
            response: "exit 1 with the reason; nothing is written",
            because: "applying a change that was previewed against an older document, or one a reviewer has not approved, would be an edit nobody reviewed.",
        })
        .reachable(Invocation::machine("resolve_proposal")),
        Capability::cli_read(
            "document.proposal_repreview",
            "proposals",
            "Re-preview a stale proposal against the current revision, reporting whether intervening edits are disjoint and returning a fresh before/after diff so a reviewer can decide explicitly without silent rebasing. Read-only.",
        )
        .requiring(local())
        .reachable(Invocation::machine("repreview_stale_proposal")),
        Capability::cli_read(
            "document.policy_evaluate",
            "policy",
            "Evaluate a multi-agent WorkspacePolicy role and scope verdict for an actor and action or command batch without mutating state. Read-only.",
        )
        .reachable(Invocation::machine("evaluate_policy")),
        Capability::cli_read(
            "automation.run",
            "automate",
            "Execute a versioned (1.0) plugin/automation request strictly confined to declared NS-ONTO-001 capabilities, WorkspacePolicy governance, per-operation ResourceLimits, and the shared command executor, recording every outcome in a bounded audit log.",
        )
        .taking(&["file", "manifest", "request"])
        .returning(&["AutomationResponse"])
        .mutating(local(), true)
        .agent_safe_because("Confined strictly to declared NS-ONTO-001 capabilities, WorkspacePolicy roles, clamped ResourceLimits, and the command executor; imported VBA never executes.")
        .refusing(Refusal {
            when: "api_version is unsupported, a plugin declares an unknown capability, WorkspacePolicy denies the role/action, ResourceLimits are exceeded, or macro execution is attempted",
            response: "structured AutomationResponse refusal (allowed: false) and bounded audit record; document unchanged",
            because: "automation scripts must never escalate capabilities, bypass governance, exceed budgets, or execute embedded macros.",
        })
        .reachable(Invocation::machine("run_automation")),
        Capability::cli_read(
            "document.sync_serve",
            "serve",
            "Run a local adf-sync/v1 WebSocket + HTTP relay with token-gated LAN pairing, ephemeral presence frames, and remote CancelToken signaling for a native ADF file.",
        )
        .requiring(local()),
        Capability::cli_read(
            "engine.mcp",
            "mcp",
            "Serve the engine's capabilities over the Model Context Protocol on stdio.",
        )
        .on_surface(SurfaceKind::Cli),
    ];
    #[cfg(feature = "ocr")]
    caps.push(
        read(
            "document.ocr",
            "ocr",
            "Recognize text on likely-scanned PDF pages using Tesseract CLI, a host-configured HTTP /ocr server (PaddleOCR/EasyOCR), or an OpenAI-compatible vision model. Client-supplied endpoint URLs on MCP are refused unless explicitly allowed by host policy.",
        )
        .taking(&["file"])
        .returning(&["OcrResult"])
        .refusing(Refusal {
            when: "the input is not a PDF, the Tesseract language code is invalid, or an MCP caller supplies an endpoint URL without host opt-in",
            response: "returns an error without running OCR or contacting external endpoints",
            because: "OCR decodes PDF image streams, validates CLI language arguments, and prevents untrusted agents from triggering SSRF.",
        })
        .reachable(Invocation::machine("ocr")),
    );
    caps
}

fn concepts() -> Vec<Concept> {
    vec![
        Concept {
            name: "RetrievalChunk",
            meaning: "A span of a document an agent may quote, with the place it came from.",
            found_in: "search, chunk",
            properties: vec![
                field(
                    "section",
                    "Index of the section, or the sheet for a workbook.",
                ),
                field(
                    "blocks",
                    "First and last block covered, or the row for a workbook.",
                ),
                field("text", "The quotable text itself."),
            ],
        },
        Concept {
            name: "Verification",
            meaning: "The answer to whether a quotation is what was imported.",
            found_in: "verify",
            properties: vec![field(
                "status",
                "matched, drifted or unrecorded. Never a guess: `unrecorded` means no \
                          provenance was stored, which is a different fact from `drifted`.",
            )],
        },
        Concept {
            name: "Workbook",
            meaning: "Sheets of typed cells, with formulas kept alongside the results the source \
                      cached for them.",
            found_in: "sheet",
            properties: vec![
                field("sheets", "Worksheets, hidden ones included and marked."),
                field("defined_names", "Named references such as Tax_Rate."),
            ],
        },
        Concept {
            name: "RecalcReport",
            meaning: "Where a stored result no longer follows from its own formula.",
            found_in: "recalc",
            properties: vec![
                field(
                    "disagreements",
                    "Cells whose cached value differs from the recomputed one.",
                ),
                field(
                    "cycles",
                    "Cells that refer to themselves. Reported, not resolved.",
                ),
                field(
                    "unsupported",
                    "Formulas that call a function this build does not implement. Their stored \
                     result is kept, not recomputed, and they are not disagreements.",
                ),
            ],
        },
        Concept {
            name: "ScanReport",
            meaning: "Hidden, off-page and prompt-injection text found in a document.",
            found_in: "scan",
            properties: vec![field(
                "clean",
                "Whether anything was found. False is a finding; true is a check that \
                          ran and found nothing.",
            )],
        },
        Concept {
            name: "MacroReport",
            meaning: "Static inventory of embedded VBA projects, macro sheets, ODF scripts, or PDF active-content actions. Imported macros never execute.",
            found_in: "macros, inspect_macros",
            properties: vec![
                field(
                    "has_macros",
                    "Whether any macro or script container artifact was found.",
                ),
                field(
                    "executable",
                    "Always false: IronDocuments never executes imported macros.",
                ),
                field("execution_policy", "Always \"never_execute\"."),
            ],
        },
        Concept {
            name: "LinkReport",
            meaning: "Static inventory of hyperlinks and external references extracted from document content and package relationships without fetching any remote target.",
            found_in: "links, inspect_links",
            properties: vec![
                field("total", "Total distinct link entries discovered."),
                field(
                    "external_count",
                    "Number of links targeting external schemes, URLs, or workbooks.",
                ),
                field(
                    "fetched",
                    "Always false: external URLs are never auto-fetched.",
                ),
            ],
        },
        Concept {
            name: "AutomationResponse",
            meaning: "Audited result of a versioned capability-confined plugin/automation invocation.",
            found_in: "automate, run_automation",
            properties: vec![
                field(
                    "api_version",
                    "Pinned automation API contract version (\"1.0\").",
                ),
                field(
                    "allowed",
                    "Whether manifest confinement, WorkspacePolicy, and ResourceLimits permitted execution.",
                ),
                field(
                    "mutated",
                    "Whether the open document's operation log changed.",
                ),
            ],
        },
        Concept {
            name: "OcrResult",
            meaning: "Recognized text returned for one PDF page by an OCR backend.",
            found_in: "ocr",
            properties: vec![
                field("page_number", "1-based PDF page number."),
                field("text", "Recognized plain text or Markdown for the page."),
            ],
        },
    ]
}

fn surfaces() -> Vec<Surface> {
    vec![
        Surface {
            id: "cli",
            kind: SurfaceKind::Cli,
            purpose: "The command line, and the primary door for every capability but one.",
            implemented: true,
            not_built: None,
            source: Some("irondocuments-rs/src/main.rs"),
            views: Vec::new(),
        },
        Surface {
            id: "mcp",
            kind: SurfaceKind::Machine,
            purpose: "Model Context Protocol over stdio: how an agent actually reaches this \
                      engine.",
            implemented: true,
            not_built: None,
            source: Some("irondocuments-rs/src/mcp.rs"),
            views: Vec::new(),
        },
        Surface {
            id: "wasm",
            kind: SurfaceKind::Machine,
            purpose: "The engine compiled to WebAssembly, for a browser or an edge runtime.",
            implemented: true,
            not_built: None,
            source: Some("irondocuments-rs/src/wasm.rs"),
            views: Vec::new(),
        },
    ]
}

/// What this declaration leaves out, and why.
///
/// NS-ONTO-001 §2.5: a model that cannot say what it omits invites the reader
/// to assume it is complete. Under §7.4 this list is also what excuses an entry
/// point the product serves and no capability declares.
fn unmapped() -> Vec<Unmapped> {
    #[allow(unused_mut)]
    let mut items = vec![
        Unmapped {
            area: "help",
            why: "the argument parser's own subcommand. It answers about the parser, not about \
                  any document, and is not a capability of the engine.",
        },
        Unmapped {
            area: "spreadsheet writing",
            why: "XLSX, ODS and CSV write modeled workbook fields. Preservation of \
                  unmodeled charts, macros, pivots, drawings and original package parts is \
                  not implemented.",
        },
        Unmapped {
            area: "formula function library",
            why: "the evaluator implements the functions a document pipeline meets; anything \
                  else answers #NAME?. The set is deliberately small and is not enumerated here, \
                  because a list that drifts is worse than a stated boundary.",
        },
        Unmapped {
            area: "document session lifecycle (new document, close, tabs, unsaved-close prompt)",
            why: "the command line and MCP are stateless: each call reads a file, applies one \
                  request and writes it, so there is no open session to create, hold, close \
                  or hold unsaved work in. Opening a file and writing one are declared above. \
                  The reader declares new, close and the tab operations in its own ontology, \
                  answered by the window; nothing here can refuse a close it does not hold.",
        },
        Unmapped {
            area: "VBA execution",
            why: "macros are parsed and their presence reported; none is executed, and no \
                  capability offers to.",
        },
    ];
    #[cfg(not(feature = "ocr"))]
    items.push(Unmapped {
        area: "ocr",
        why: "present only in builds with the `ocr` feature. When compiled with `--features ocr`, \
              `document.ocr` is declared as a first-class capability on both CLI and MCP.",
    });
    items
}

// ============================================================================
// RDF Projection, §7.2 Currency Check, and WASM Runtime Inventory
// ============================================================================

/// The NS-ONTO-001 standard revision this crate was compiled against.
pub fn standard_revision() -> &'static str {
    ns_onto::spec::REVISION
}

/// Project the engine [`Manifest`] into canonical N-Quads using NS-ONTO-001 IRIs.
pub fn emit_nquads() -> String {
    let quads = ns_onto::emit::to_quads(&manifest());
    ns_onto::emit::to_nquads(&quads)
}

/// Project the engine [`Manifest`] into JSON-LD using the NS-ONTO-001 context.
pub fn emit_jsonld() -> serde_json::Value {
    ns_onto::emit::to_jsonld(&manifest())
}

/// Deterministic SHA-256 fingerprint of the projected RDF graph.
pub fn graph_fingerprint() -> ns_onto::fingerprint::Fingerprint {
    let quads = ns_onto::emit::to_quads(&manifest());
    ns_onto::fingerprint::fingerprint(&quads)
}

/// Publishable specification descriptor for offline and hub §7.2 currency checks.
pub fn spec_descriptor() -> ns_onto::spec::Descriptor {
    ns_onto::spec::descriptor()
}

/// Evaluate NS-ONTO-001 §7.2 currency against a published specification descriptor.
pub fn check_currency(published: &ns_onto::spec::Descriptor) -> ns_onto::spec::Currency {
    ns_onto::spec::currency(published)
}

/// Declared JavaScript entry points exported by `src/wasm.rs` (`#[wasm_bindgen(js_name = ...)]`).
///
/// Held in bi-directional sync with `src/wasm.rs` by `tests/ontology.rs` so
/// runtime WASM exports cannot drift away from the engine ontology.
pub const WASM_EXPORTS: &[&str] = &[
    "detectFormat",
    "supportedFormats",
    "parsePdfMetadata",
    "extractText",
    "extractPageText",
    "generateChunks",
    "toMarkdown",
    "toLayout",
    "listImages",
    "extractTables",
    "scanInjection",
    "extractFigures",
    "extractFormulas",
    "extractStructure",
    "extractFormFields",
    "displayList",
    "pageImages",
    "detectScanned",
    "extractAll",
    "decompressFlate",
    "getPageCount",
];
