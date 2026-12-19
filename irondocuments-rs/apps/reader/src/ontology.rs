// SPDX-License-Identifier: AGPL-3.0-or-later
//! The ontology an agent discovers the app through.
//!
//! This is the app's contract with agents, and the reason it exists rather than
//! a chat panel: an agent asks the running program what it can do and gets a
//! machine-readable answer, instead of relying on a description that drifts
//! from the code. Dewey serves these over its JSON-Lines protocol
//! (`query_ontology`, `get_schema`, `get_tree`, `get_state`).
//!
//! The rule to hold to as this grows: **every capability here must be a call
//! into `session::Session`**, the same one the buttons make. An action that
//! exists only for agents is a second implementation waiting to disagree with
//! the first.

use dewey::ontology::{OntologyRegistry, WidgetSchema};
use dewey::prelude::SemanticRole;

/// Register the app's schemas.
pub fn register(registry: &mut OntologyRegistry) {
    registry.register_schema(WidgetSchema::new(
        "DocumentReader",
        "Opens documents, workbooks, slides and typesetting source, and keeps edit history in ADF. Open a file, \
         navigate pages, search, edit blocks, and save or export.",
        SemanticRole::Container,
    ));

    registry.register_schema(WidgetSchema::new(
        "DocumentCanvas",
        "The typeset page. Reports the page number and its operation count. \
         Formats that carry no geometry report that rather than showing an \
         invented layout.",
        SemanticRole::Display,
    ));

    registry.register_schema(WidgetSchema::new(
        "DocumentOutline",
        "The document as an ordered list of editable blocks. Blocks written by \
         an agent are prefixed with the actor that wrote them.",
        SemanticRole::Selection,
    ));

    registry.register_schema(WidgetSchema::new(
        "DocumentSearch",
        "Full-text search. ADF documents answer from the index stored inside \
         the file; other formats are scanned. All query terms must match.",
        SemanticRole::Input,
    ));
}

/// Versioned cross-shell runtime interface shared across Desktop, Web (WASM),
/// Android (JNI), iOS (C ABI), and Expo Go mobile shells.
pub const RUNTIME_API_VERSION: &str = "1.0";
/// Numeric schema generation for the cross-shell runtime interface.
pub const RUNTIME_API_SCHEMA: u32 = 1;

/// A machine-readable description of what the app can be asked to do.
///
/// Dewey's registry describes the *widgets*; this describes the *operations*,
/// which is what an agent planning a change actually needs. Kept as data rather
/// than prose so it can be served verbatim and diffed when it changes.
pub fn capabilities() -> serde_json::Value {
    serde_json::json!({
        "application": "irondoc-reader",
        "runtime_api_version": RUNTIME_API_VERSION,
        "runtime_api_schema": RUNTIME_API_SCHEMA,
        "reads": irondocuments::detect::Format::all()
            .iter()
            .map(|format| format.id())
            .collect::<Vec<_>>(),
        "writes": ["adf", "pdf", "odt", "odp", "markdown", "html", "text", "csv", "xlsx", "ods", "docx", "pptx", "typst", "latex"],
        "chrome": chrome_commands_json(),
        "ribbon": crate::ribbon::ribbon_json(),
        // Taken from the dispatcher's own list, so this cannot advertise an
        // action the app does not implement.
        "actions": crate::actions::ACTIONS,
        "operations": [
            {"name":"get_cell_region","summary":"Read a sparse bounded workbook window without mutating state. Hidden sheets/rows/columns are excluded unless include_hidden is explicitly true.","arguments":{"sheet":"optional worksheet index; defaults to first visible","row":"zero-based origin, default 0","column":"zero-based origin, default 0","rows":"1–50, default 20","columns":"1–25, default 8","include_hidden":"boolean, default false"},"limits":"at most 500 window positions, 128 sheet summaries, 256 intersecting merges; truncation flags require conservative editing","returns":"complete revision, visible indices, populated typed cells, sheet summaries, merges and hidden index metadata"},
            {"name":"preview_block_edit","summary":"Parse an insert, whole-block replacement or deletion into an exact typed transaction and validate a read-only preview. Replace requires exactly one Markdown block; insertion accepts up to 256 blocks and 1 MiB of Markdown. Commit the returned request through execute_transaction at the same revision.","arguments":{"operation":"insert | replace | delete","base_revision":"required complete revision or null","markdown":"required for insert/replace","target":"block ID for replace/delete","after":"optional block ID or null for insert","idempotency_key":"optional retry key retained in the generated request"},"returns":"request and semantic preview, or a refusal without mutation"},
            { "name": "create", "summary": "Create a native document, workbook or slide document in the same reader.", "arguments": { "kind": "document | spreadsheet | presentation | notebook" } },
            { "name": "list_templates", "summary": "List built-in agentic document, spreadsheet, presentation, and notebook templates with typed parameter schemas and agent slot guidance.", "returns": "templates array of TemplateSpec objects" },
            { "name": "create_from_template", "summary": "Instantiate a built-in template with typed parameters into a native ADF document in the reader, returning live doc_id, schema-3 revision, and addressable template slots.", "arguments": { "template_id": "string id from list_templates", "params": "optional map of template parameter names to scalar values" }, "returns": "open summary plus template_id, kind, doc_id, revision, and slots" },
            { "name": "open_bytes", "summary": "Open a document from supplied bytes; the only way in on platforms with no filesystem.", "arguments": { "bytes": "array of integers 0..=255", "name": "optional file name; its extension tells CSV and other plain-text formats apart" }, "returns": "an open summary, or a refusal naming why the bytes could not be opened" },
            { "name": "get_blocks", "summary": "Read the blocks with their stable IDs, attribution and edit history, plus the complete revision to pass as base_revision. `blocks` is the first prose section; `sections` lists every prose section in document order with `editable` and, when false, the `reason` it is read-only (a section the history does not address; a section empty at import is editable). Only editable blocks have an id.", "returns": "history, revision, blocks (section 0) and sections: [{section, editable, reason, blocks}]" },
            { "name": "get_cell_author", "summary": "Read who last wrote one cell: arguments sheet, row and column, counted from 0. known is false when the cell is as imported, or when rows, columns, merges or sheets changed after the last write.", "returns": "known, and when known: author, by_agent, timestamp (ms)" },
            { "name": "get_notebook", "summary": "Read stable notebook section and page identities and revision." },
            { "name": "search_notebook", "summary": "Search note titles and text across the notebook." },
            { "name": "get_slides", "summary": "Read a presentation's slides in order: stable id (what edits name), page number (its position), title, body block count and speaker notes as plain text. Change them with execute_transaction or propose_transaction commands add_slide ({\"command\":\"add_slide\",\"at\":1,\"title\":\"Agenda\"}; at defaults to the end), duplicate_slide ({\"command\":\"duplicate_slide\",\"id\":0}; the copy follows the original), remove_slide ({\"command\":\"remove_slide\",\"id\":2}; the last slide is refused), move_slide ({\"command\":\"move_slide\",\"id\":2,\"to\":0}), set_slide_title and set_slide_notes ({\"command\":\"set_slide_notes\",\"id\":0,\"notes\":\"one paragraph per line\"}). Empty for a document that is not a deck.", "returns": "slides: [{id, page, title, blocks, notes}] and the page now shown" },
            { "name": "goto_page", "summary": "Move the viewport to a page. Changes view state only; never the document.", "arguments": { "page": "required page number" }, "returns": "the page now shown and the page count" },
            { "name": "capabilities", "summary": "Describe this application: formats read and written, every operation, and the concurrency model.", "returns": "this description" },
            { "name": "list_tabs", "summary": "List the open documents in the window: index, title, format, whether each is edited and unsaved, and which is active. Answered by the window, which owns the tabs.", "returns": "tabs and active index" },
            { "name": "switch_tab", "summary": "Make another open document the active tab. Answered by the window, which owns the tabs.", "arguments": { "index": "zero-based tab index, as list_tabs reports it" } },
            { "name": "close", "summary": "Close a tab. A document with unsaved changes is refused with the same message the window shows, unless the call saves it first (path) or discards it (discard: true). Answered by the window, which owns the tabs.", "arguments": { "index": "optional tab index; default the active tab", "path": "optional native save destination written before closing; must not already exist", "discard": "optional boolean; true drops unsaved changes" }, "refusal": "This document has unsaved changes. Save it, or discard the changes, before closing it." },
            { "name": "get_workbook", "summary": "Read the current typed workbook and revision; unavailable for documents without a cell model." },
            { "name":"get_revision", "summary":"Read the complete history revision and dirty flag without serializing blocks or workbook content." },
            { "name":"get_pdf_annotations", "summary":"Read page-anchored highlights and notes in the PDF's ADF overlay, with stable annotation IDs and the current revision. Agents use propose_transaction with set_pdf_annotation or remove_pdf_annotation. To create, omit id and pass annotation {kind: highlight, page, bounds: [left, bottom, right, top]} or {kind: note, page, anchor: [x, y], text}. Update by supplying the id returned here. Page numbers start at 1. Coordinates are fractions of the rendered page measured from its lower-left corner.", "returns":"revision, pdf_pages and pdf_annotations" },
            {
                "name": "execute_transaction",
                "summary": "Atomically edit blocks or typed workbook cells at an expected revision. The host assigns the agent actor; optional idempotency keys recognize committed retries; invalid or stale new batches leave state unchanged. A run of edits to one block or cell may pass coalesce {group, window_ms?} to share one undo unit.",
                "arguments": { "coalesce": "optional {group: text, window_ms: optional, default 1500}; only for one replace_block, set_cell or clear_cell target. Joins the previous edit by this actor on this target when it is in effect, within the window of the transaction's timestamp, and nothing else touched the target since; undo of any member reverts the unit", "idempotency_key":"optional actor-scoped durable retry key; keep the original base and commands", "base_revision": "complete revision token from get_blocks/get_workbook or null; the token is clock-free (schema 3); schema-2 tokens are accepted only while they name the current history; old operation-id-only tokens are refused", "commands": "insert_block, replace_block, delete_block, restore_block, set_cell, clear_cell, set_style, structural_edit (insert or delete rows or columns: {\"command\":\"structural_edit\",\"sheet\":0,\"edit\":{\"axis\":\"row\",\"delete\":false,\"at\":1,\"count\":1}}; formulas follow the moved cells, deleted targets become #REF!), merge_cells (\"command\":\"merge_cells\",\"sheet\":0,\"range\":\"A1:C1\"; keeps the top-left cell; refuses covered cells that hold content unless \"discard\":true; undo gives them back), unmerge_cells (\"command\":\"unmerge_cells\",\"sheet\":0,\"range\":\"A1:C1\", exactly an existing merge), add_sheet (\"command\":\"add_sheet\",\"name\":\"Notes\",\"index\":0; index optional, the end by default; Excel name rules, unique without regard to case), remove_sheet (\"command\":\"remove_sheet\",\"sheet\":1; formulas that refer to it become #REF!; the last sheet cannot be removed), rename_sheet (\"command\":\"rename_sheet\",\"sheet\":0,\"name\":\"Q1\"; formulas and names that refer to it follow), move_sheet, set_sheet_hidden, resize or recalculate; undo/redo must each be a standalone command naming an original transaction id. Workbooks accept cell, style, structural, merge and sheet commands and their undo/redo only." },
                "returns": "receipt with current revision, original operation/transaction ids, changed identities and replayed flag, or a refusal with because"
            },
            {
                "name": "preview_transaction",
                "summary": "Validate and calculate a proposed transaction without changing session state. Uses the same authority and revision checks as commit.",
                "arguments": {"idempotency_key":"optional actor-scoped durable retry key; preview does not reserve it", "base_revision":"complete revision token from get_blocks/get_workbook or null", "commands":"same typed command array as execute_transaction"},
                "returns":"preview with base revision, proposed receipt, root blocks, typed workbook, and diff containing full before/after modeled blocks and cells; commit by resubmitting the commands at this base revision"
            },
            {"name":"compact","summary":"Write a compacted copy of the open document's history as a new native ADF file. Keeps the newest keep_last transactions (undo and redo entries included) and folds the rest into the snapshot; keeps node ids, the review queue and the import lineage; and passes a recovery check before anything is returned. The open document is not changed and no file is replaced.","arguments":{"keep_last":"optional non-negative integer, default 50","output":"native hosts only: new path, must not already exist; default <stem>.compacted.adf beside the document"},"returns":"report, plus bytes (browser hosts) or path (native hosts); or written: false when the history is already within keep_last","limitations":"Undo and redo of transactions older than the cut are lost, and revision tokens from before the compaction are refused. Embeddings are not carried."},
            {"name":"history_conflicts","summary":"Report whether one recorded edit can be undone now, and the later edits still in effect that touch the same blocks or cells. Read-only. An edit in a typing unit is undone with its whole unit, so the report is for the unit's latest transaction.","arguments":{"transaction":"required {counter, actor} id of the edit"},"returns":"transaction, undoable, reason (when not undoable) and conflicts: [{transaction, targets}]"},
            {"name":"list_proposals","summary":"List the staged-change review queue: every proposed transaction with its state (pending, stale, accepted, rejected, withdrawn), proposer, rationale and commands, and a queue_revision that moves when the queue changes while the revision does not.","returns":"proposals and queue_revision"},
            {"name":"preview_proposal","summary":"Preview a proposal's stored commands against the current revision. Changes nothing; a stale proposal must be proposed again.","arguments":{"proposal":"required {counter, actor} id from list_proposals"},"returns":"preview, or a refusal"},
            {"name":"repreview_stale_proposal","summary":"Explicitly re-preview an open (typically stale) proposal against the current revision, reporting whether intervening edits are disjoint and returning a fresh before/after diff without mutating state.","arguments":{"proposal":"required {counter, actor} id from list_proposals"},"returns":"rebase check with disjoint flag, conflicting_transactions, current_revision, and preview"},
            {"name":"propose_transaction","summary":"Propose a typed transaction for review. The agent is not given editing authority: the batch is checked against the current revision and recorded in the queue; nothing is applied and the revision does not change.","arguments":{"base_revision":"complete revision token from get_blocks/get_workbook","commands":"same typed command array as execute_transaction","rationale":"optional text the reviewer reads"},"returns":"proposal id, base revision and preview, or a refusal"},
            {"name":"preview_source","summary":"Compile the open Typst or LaTeX source to a PDF in a scratch directory and report its page count and extracted text. Reads only: the source, revision and history are unchanged, and nothing is written next to the file. Typst runs `typst compile`; LaTeX is translated with `pandoc --sandbox` first. Blocks up to 30 seconds.","arguments":{},"limits":"requires `typst` (and `pandoc` for LaTeX) on PATH; output capped at 64 MiB","returns":"format, page count, extracted text and the revision, or the compiler's diagnostic"},
            {"name":"find_replace","summary":"Replace text across paragraphs, headings and code blocks in one transaction. Agents get a proposal (propose_transaction) for a reviewer to accept; a person at the window applies it as one undo step. A match split across differently styled runs is counted in skipped_across_runs and left alone.","arguments":{"find":"required non-empty text","replace":"required replacement, may be empty","case_sensitive":"default true; false folds ASCII case only","dry_run":"default false; true reports matches and changes nothing","occurrence":"optional match number from 1 in document order; replaces only that match","idempotency_key":"optional durable retry key"},"returns":"matches, changed block ids, skipped_across_runs, applied, and the proposal or transaction receipt"},
            {"name":"evaluate_formula","summary":"Evaluate one formula in worksheet context and return its typed result. Reads only: the workbook, its revision and the history are unchanged. The same engine function as the CLI and MCP `eval`.","arguments":{"formula":"required expression, with or without a leading =","sheet":"zero-based worksheet index, default 0","cell":"A1 cell to evaluate as if located there, default A1"},"returns":"formula, sheet name, cell, typed result, display text and the revision"},
            {"name":"set_style","summary":"Propose a look change (font, fill, borders, alignment) to a sheet's cells, rows or columns. The agent is not given editing authority: the change is validated against the base revision and recorded in the queue, and a reviewer accepts it. Changes no content and no revision until accepted. Read the look back with get_workbook or get_cell_region, which carry a `style` field on each styled cell and `row_styles`/`column_styles` runs.","arguments":{"base_revision":"required complete revision token from get_workbook","sheet":"zero-based sheet index, default 0","scope":"required {\"scope\":\"cells\",\"range\":\"A1:B2\"}, or {\"scope\":\"rows\",\"first\":0,\"last\":9} or {\"scope\":\"columns\",\"first\":0,\"last\":2} (zero-based, inclusive)","look":"optional whole look (font, fill, border, align); omitted means the default look. Colours are \"#RRGGBB\" or \"auto\"","rationale":"optional text the reviewer reads"},"returns":"proposal id, base revision and preview, or a refusal"},
            {"name":"accept_proposal","summary":"Apply a pending proposal (or a selected subset of its commands via selected_commands, or an explicitly re-previewed stale proposal via rebased_revision) as one transaction by the human reviewer, attributed to the reviewer, and record the acceptance against the proposal. Refused for the proposer, for a caller without editing authority, and for a stale proposal without an explicit matching rebased_revision.","arguments":{"proposal":"required {counter, actor} id","selected_commands":"optional array of zero-based command indices for selective hunk acceptance","rebased_revision":"optional current revision token returned by repreview_stale_proposal for explicit human-assisted rebase"},"returns":"acceptance with the transaction id and receipt, or a refusal"},
            {"name":"reject_proposal","summary":"Reject a pending proposal with a reason the proposer can read. The human reviewer only.","arguments":{"proposal":"required {counter, actor} id","reason":"required, non-empty"},"returns":"rejection operation id, or a refusal"},
            {"name":"withdraw_proposal","summary":"Withdraw a pending proposal. Only its proposer may.","arguments":{"proposal":"required {counter, actor} id"},"returns":"withdrawal operation id, or a refusal"},
            {"name":"list_comments","summary":"List anchored comment threads stored in the document's append-only ADF log (block, cell-range, PDF region, or document anchors), along with comments_revision. Comments never invalidate document revisions.","arguments":{"status":"optional filter: all | open | resolved | orphaned"},"returns":"comments and comments_revision"},
            {"name":"add_comment","summary":"Create a new anchored comment thread with @mention extraction, optional verifiable citations, and optional linked_proposal reference.","arguments":{"body":"required non-empty comment text","anchor":"optional CommentAnchor object (defaults to {\"anchor_kind\":\"document\"})","citations":"optional array of {doc_id, node, quote_hash}","linked_proposal":"optional {counter, actor} proposal id","untrusted_data":"optional boolean taint flag"},"returns":"thread and comments_revision"},
            {"name":"reply_comment","summary":"Append a reply to an existing anchored comment thread.","arguments":{"thread":"required {counter, actor} or 'counter:actor' thread id","body":"required non-empty reply text","citations":"optional citations","linked_proposal":"optional {counter, actor} proposal id","untrusted_data":"optional boolean taint flag"},"returns":"updated thread and comments_revision"},
            {"name":"resolve_comment","summary":"Mark an open anchored comment thread as resolved.","arguments":{"thread":"required {counter, actor} or 'counter:actor' thread id"},"returns":"updated thread and comments_revision"},
            {"name":"reopen_comment","summary":"Reopen a previously resolved anchored comment thread.","arguments":{"thread":"required {counter, actor} or 'counter:actor' thread id"},"returns":"updated thread and comments_revision"},
            {"name":"evaluate_policy","summary":"Evaluate a WorkspacePolicy role and scope verdict for an actor and action without mutating state (NS-ONTO-001 governance).","arguments":{"action":"required action name","role":"optional built-in role (viewer | reviewer | research_agent | drafting_agent | formatting_agent)","actor_id":"optional actor id","is_agent":"optional boolean","policy":"optional full WorkspacePolicy JSON"},"returns":"decision {allowed, actor_id, role, action, reason}"},
            {"name":"undo","summary":"Undo a recorded edit transaction through the shared executor; restores prior content and refuses divergent later work.","arguments":{"base_revision":"complete token from get_blocks/get_workbook","idempotency_key":"optional durable retry key; requires explicit transaction id","transaction":"optional original edit transaction id; defaults to most recent active edit"}},
            {"name":"redo","summary":"Redo a previously undone edit through the shared executor; refuses divergent later work.","arguments":{"base_revision":"complete token from get_blocks/get_workbook","idempotency_key":"optional durable retry key; requires explicit transaction id","transaction":"optional original edit transaction id; defaults to most recently undone edit"}},
            {
                "name": "open",
                "summary": "Open a document from a path.",
                "arguments": { "path": "string" }
            },
            {
                "name": "search",
                "summary": "Find blocks matching every term in a query. Supports optional policy (visible | hidden | forensic), bounded pagination (offset, limit), and expected_revision for stale-result explanations.",
                "arguments": { "query": "string", "policy": "optional visible (default) | hidden | forensic", "offset": "optional zero-based offset", "limit": "optional page size (1..=500)", "expected_revision": "optional revision token to check staleness" },
                "returns": "hits with section, block, node (the stable id to verify; null where the document has none), page, text, revision, stale, stale_explanation, and pagination metadata"
            },
            {
                "name": "verify",
                "summary": "Check a quotation against a node: matched, drifted, deleted or unknown_node, with where the node sits now and whether it moved. Answers for the document as it stands, unsaved edits included, and matches `irondoc verify --node` and MCP verify on the saved file. Verifies only ADF documents; other formats are refused.",
                "arguments": { "text": "required, the quotation", "node": "required {counter, actor}, as search returns it", "doc_id": "optional 32-char hex lineage id", "expected_revision": "optional revision token; when supplied, enriches the verdict with revision_stale and stale_explanation" },
                "returns": "the verdict (status, node, section, current_block, moved, provenance), or an error for a missing argument or a non-ADF document"
            },
            {
                "name": "inspect_macros",
                "summary": "Statically inspect the open document container for embedded VBA projects, macro sheets, ODF scripts, or PDF active-content actions. Imported VBA and scripts NEVER execute.",
                "returns": "format, has_macros, executable (always false), execution_policy (never_execute), macro_count, entries, and warnings"
            },
            {
                "name": "inspect_links",
                "summary": "Statically enumerate hyperlinks and external references across prose, slides, spreadsheets (including external workbook formula references), PDF URI annotations, and OOXML external relationships. Never fetches any URL automatically.",
                "returns": "format, total, external_count, internal_count, fetched (always false), fetch_policy (never_auto_fetch), and links"
            },
            {
                "name": "search_similar",
                "summary": "Rank blocks by embedding similarity. Requires a \
                            document that carries embeddings.",
                "arguments": { "vector": "array of f32", "limit": "integer" }
            },
            {
                "name": "insert_block",
                "summary": "Insert blocks after an anchor block, or at the start of a prose section. An after anchor decides the section and a disagreeing section is refused. With no anchor, `section` (default 0) names the section to open; that section must be one the history addresses, which includes a section empty at import.",
                "arguments": { "after": "op id or null", "markdown": "string; or instead a typed block such as {\"block\":\"page_break\"} or {\"block\":\"divider\"} (exactly one of markdown or block)", "block": "typed block object, alternative to markdown", "section": "optional prose section number, default 0; with an after anchor it must match the anchor's section" },
                "attribution": "recorded against the agent actor"
            },
            {
                "name": "replace_block",
                "summary": "Replace a block's content, last-writer-wins. The target's id decides its section, so any section's block can be replaced.",
                "arguments": { "target": "op id", "markdown": "string" }
            },
            { "name": "delete_block", "summary": "Delete a block by id, in any prose section.", "arguments": { "target": "op id" } },
            {
                "name": "save",
                "summary": "Save native ADF. Native hosts use guarded replacement at the opened/last-saved target; imports default to a sibling .adf. Conflicts preserve pending state. Browser hosts return bytes.",
                "arguments": {"path":"optional native save-as destination; a new destination must not already exist"},
                "limitations":"Native save checks content/existence since open or last successful save and cooperative locks; programs ignoring locks can race final verification/rename. Browser hosts must confirm delivery themselves."
            },
            {
                "name":"recovery_snapshot",
                "summary":"Return schema-1 native ADF recovery bytes, revision and checksum without changing dirty state, saved baseline, or pending save delivery. Maximum 64 MiB."
            },
            {
                "name":"restore_recovery",
                "summary":"Restore validated native history as unsaved work. Requires matching checksum/revision and refuses to replace an already dirty session.",
                "arguments":{"schema":"1","bytes":"native ADF byte array, at most 64 MiB","sha256":"32-byte checksum","revision":"complete revision token or null"}
            },
            {
                "name":"recover_file",
                "summary":"Salvage a damaged native ADF file that failed to open. Keeps the snapshot and every operation that decodes whole, and reports what was kept and what was lost (outcome, exact, operation and byte counts). Browser hosts pass bytes and receive the recovered bytes; native hosts pass a path and receive <stem>.recovered.adf beside it, written create-only. Needs no open document and never changes the input.",
                "arguments":{"bytes":"damaged ADF byte array (browser hosts)","path":"damaged ADF path (native hosts)","output":"optional new native path; must not already exist"},
                "limitations":"A file cut inside its chunk table, a chunk that fails its hash, and a complete file whose parts disagree are refused rather than guessed. A truncated log's operation counts are lower bounds unless exact is true."
            },
            {
                "name":"prepare_save",
                "summary":"Prepare validated frozen ADF bytes with a token, revision and SHA-256 checksum without changing the saved baseline or dirty state. Replaces any earlier pending delivery."
            },
            {
                "name":"acknowledge_save",
                "summary":"A trusted host confirms delivery of prepared bytes. Refuses stale or superseded tokens; duplicate acknowledgement cannot clear later edits.",
                "arguments":{"token":"token returned by prepare_save (or browser save)"}
            },
            {
                "name":"cancel_save",
                "summary":"Release the matching pending delivery without acknowledging it or discarding edits.",
                "arguments":{"token":"pending save token"}
            },
            {
                "name": "preview_export",
                "summary": "Run a read-only pre-flight export loss analysis for the open document or workbook before generating exchange bytes. Reports deliverable status and structured info, warning, and blocking losses.",
                "arguments": { "to": "pdf | odt | odp | markdown | html | text | csv | xlsx | ods | docx | pptx | typst | latex", "sheet": "optional zero-based worksheet index for CSV" },
                "returns": "format, deliverable, losses: [{code, severity, message, location?, count?}], warnings, and revision"
            },
            {
                "name": "export",
                "note_scope": "For Markdown or HTML, pass one stable note_page or note_section ID from get_notebook. Omit both to export the whole document.",
                "typst": "Export Typst source exactly or write common markup from structured content. Markdown, HTML and text conversions read supported Typst markup. Agent edits to Typst source require a proposal.",
                "arguments": { "to": "pdf | odt | odp | markdown | html | text | csv | xlsx | ods | docx | pptx | typst | latex", "sheet":"optional zero-based visible worksheet index for CSV; default 0" },
                "limitations": "ODS writes literal typed cells, links, visibility, validated merge ranges and number formats built from digit places, grouping, percent, literal, currency and date or time codes; unsupported modeled fields are refused and literal ODS reimport is supported; unsupported features retain document reading only. XLSX writes typed workbook fields only; CSV supports a single visible sheet and uses cached formula results. DOCX supports prose runs, headings, simple lists and tables; unsupported modeled content is refused. Binary exports return bytes with fidelity warnings."
            }
        ],
        "concurrency": {
            "model": "append-only CRDT log, block granularity",
            "merges": "edits to different blocks always merge",
            "conflicts": "edits to the same block resolve last-writer-wins by \
                          Lamport clock; one is discarded",
            "attribution": "every operation records its actor, including \
                            whether it was an agent"
        },
        "provenance": {
            "summary": "Imported blocks keep a content hash and their source \
                        page and bounding box.",
            "verify": "a quotation is reported as matching, drifted, or \
                       unrecorded — never guessed"
        }
    })
}

/// How a window control relates to the agent vocabulary.
///
/// Every control is either a declared action (the same name an agent calls, so
/// the GUI and the agent drive one `Session` method) or a recorded GUI-only
/// exclusion with its reason. Nothing is silently GUI-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    /// Dispatches the named entry of [`crate::actions::ACTIONS`].
    Action(&'static str),
    /// Changes only window state (view, display, workspace selection). Carries
    /// the reason it has no agent equivalent.
    GuiOnly(&'static str),
    /// Drawn, disabled, and never run. `action` is the capability the control
    /// will call once the engine has it. It must be listed in [`PLANNED`] and
    /// must not be in `actions::ACTIONS` yet. `reason` says what it waits for.
    /// The palette does not offer it.
    Planned {
        action: &'static str,
        reason: &'static str,
    },
}

/// One entry in the window's command registry: a menu item, a rail button or a
/// toolbar control. The menu bar and the command palette are built from this
/// table, so the two cannot drift apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChromeCommand {
    pub id: &'static str,
    /// The menu it appears in: File, Edit, View, Insert, Tools or Workspace.
    pub menu: &'static str,
    pub label: &'static str,
    /// The key that triggers it today, or empty.
    pub shortcut: &'static str,
    pub binding: Binding,
}

/// The recovery actions the desktop shell adds to its capability list. They are
/// not in `actions::ACTIONS` because the shell answers them itself.
pub const NATIVE_RECOVERY_ACTIONS: [&str; 4] = [
    "list_recoveries",
    "restore_latest_recovery",
    "restore_checkpoint",
    "discard_checkpoint",
];

/// The reason most view controls give for having no agent action.
pub const VIEW_STATE: &str = "changes only which view the window shows; no document state";
/// The reason display preferences give.
pub const DISPLAY: &str = "a display preference; no document state";

/// Capabilities that ribbon buttons are drawn for before the engine has them.
/// Each name is a [`Binding::Planned`] action. The list is the reviewable
/// backlog: a name leaves it when it joins `actions::ACTIONS`.
pub const PLANNED: &[&str] = &[
    "clipboard_cut",
    "clipboard_copy",
    "clipboard_paste",
    "copy_range",
    "format_painter",
    "format_text",
    "clear_format",
    "format_list",
    "format_paragraph",
    "set_line_spacing",
    "set_block_style",
    "replace_cells",
    "select_all",
    "insert_break",
    "insert_table",
    "insert_picture",
    "insert_link",
    "set_header_footer",
    "insert_field",
    "insert_text",
    "insert_text_box",
    "insert_footnote",
    "delete_comment",
    "track_changes",
    "review_next_change",
    "spell_check",
    "thesaurus",
    "word_count",
    "set_page_setup",
    "set_print_area",
    "set_print_titles",
    "print",
    "set_font_family",
    "set_font_size",
    "set_script",
    "set_border_style",
    "set_vertical_align",
    "set_indent",
    "set_number_format",
    "define_cell_style",
    "insert_cells",
    "delete_cells",
    "set_column_width",
    "set_hidden",
    "insert_formula",
    "sort_range",
    "filter_range",
    "freeze_panes",
    "format_as_table",
    "insert_chart",
    "create_pivot_table",
    "insert_function",
    "define_name",
    "trace_precedents",
    "trace_dependents",
    "show_formulas",
    "set_data_validation",
    "group_rows",
    "protect_sheet",
    "set_gridlines_visible",
    "set_slide_layout",
    "insert_shape",
    "set_theme",
    "set_background",
    "set_transition",
    "set_animation",
    "preview_animation",
    "start_presentation",
    "record_timings",
    "show_slide_sorter",
    "new_section",
    "add_ink",
    "change_case",
    "sort_paragraphs",
    "set_shading",
    "dictate",
    "insert_table_row",
    "insert_smartart",
    "insert_bookmark",
    "insert_cross_reference",
    "insert_equation",
    "compare_documents",
    "check_accessibility",
    "set_conditional_format",
    "add_slide_section",
    "format_shape",
    "edit_ink",
    "ink_to_text",
    "apply_page_template",
    "page_history",
    "export_notebook",
    "navigate_pages",
];

/// Every command the window offers. Order is the order items appear in menus.
pub const CHROME_COMMANDS: &[ChromeCommand] = &[
    ChromeCommand {
        id: "pdf_highlight",
        menu: "Insert",
        label: "Highlight PDF area",
        shortcut: "",
        binding: Binding::Action("propose_transaction"),
    },
    ChromeCommand {
        id: "pdf_note",
        menu: "Insert",
        label: "Add PDF note",
        shortcut: "",
        binding: Binding::Action("propose_transaction"),
    },
    ChromeCommand {
        id: "edit_source",
        menu: "Edit",
        label: "Edit typesetting source",
        shortcut: "",
        binding: Binding::Action("replace_block"),
    },
    ChromeCommand {
        id: "preview_source",
        menu: "View",
        label: "Preview typesetting source as PDF",
        shortcut: "",
        binding: Binding::Action("preview_source"),
    },
    ChromeCommand {
        id: "sheet_calculate",
        menu: "Tools",
        label: "Formula calculator",
        shortcut: "",
        binding: Binding::Action("evaluate_formula"),
    },
    ChromeCommand {
        id: "sheet_commands",
        menu: "Tools",
        label: "Run workbook commands",
        shortcut: "",
        binding: Binding::Action("execute_transaction"),
    },
    ChromeCommand {
        id: "open",
        menu: "File",
        label: "Open...",
        shortcut: "Ctrl+O",
        binding: Binding::Action("open"),
    },
    ChromeCommand {
        id: "save",
        menu: "File",
        label: "Save",
        shortcut: "Ctrl+S",
        binding: Binding::Action("save"),
    },
    ChromeCommand {
        id: "save_as",
        menu: "File",
        label: "Save As...",
        shortcut: "Ctrl+Shift+S",
        binding: Binding::Action("save"),
    },
    ChromeCommand {
        id: "close_tab",
        menu: "File",
        label: "Close tab",
        shortcut: "Ctrl+W",
        binding: Binding::Action("close"),
    },
    ChromeCommand {
        id: "export",
        menu: "File",
        label: "Export...",
        shortcut: "",
        binding: Binding::Action("export"),
    },
    ChromeCommand {
        id: "export_markdown",
        menu: "File",
        label: "Export as Markdown",
        shortcut: "",
        binding: Binding::Action("export"),
    },
    ChromeCommand {
        id: "export_note_page_markdown",
        menu: "File",
        label: "Export note page as Markdown",
        shortcut: "",
        binding: Binding::Action("export"),
    },
    ChromeCommand {
        id: "export_note_page_html",
        menu: "File",
        label: "Export note page as HTML",
        shortcut: "",
        binding: Binding::Action("export"),
    },
    ChromeCommand {
        id: "export_note_section_markdown",
        menu: "File",
        label: "Export notebook section as Markdown",
        shortcut: "",
        binding: Binding::Action("export"),
    },
    ChromeCommand {
        id: "export_note_section_html",
        menu: "File",
        label: "Export notebook section as HTML",
        shortcut: "",
        binding: Binding::Action("export"),
    },
    ChromeCommand {
        id: "export_xlsx",
        menu: "File",
        label: "Export as Excel (.xlsx)",
        shortcut: "",
        binding: Binding::Action("export"),
    },
    ChromeCommand {
        id: "export_ods",
        menu: "File",
        label: "Export as OpenDocument (.ods)",
        shortcut: "",
        binding: Binding::Action("export"),
    },
    ChromeCommand {
        id: "export_docx",
        menu: "File",
        label: "Export as Word (.docx)",
        shortcut: "",
        binding: Binding::Action("export"),
    },
    ChromeCommand {
        id: "export_pptx",
        menu: "File",
        label: "Export as PowerPoint (.pptx)",
        shortcut: "",
        binding: Binding::Action("export"),
    },
    ChromeCommand {
        id: "export_html",
        menu: "File",
        label: "Export as web page (.html)",
        shortcut: "",
        binding: Binding::Action("export"),
    },
    ChromeCommand {
        id: "export_text",
        menu: "File",
        label: "Export as plain text (.txt)",
        shortcut: "",
        binding: Binding::Action("export"),
    },
    ChromeCommand {
        id: "recover_latest",
        menu: "File",
        label: "Restore last session",
        shortcut: "",
        binding: Binding::Action("restore_latest_recovery"),
    },
    ChromeCommand {
        id: "recover_file",
        menu: "File",
        label: "Repair damaged file",
        shortcut: "",
        binding: Binding::Action("recover_file"),
    },
    ChromeCommand {
        id: "compact_history",
        menu: "File",
        label: "Compact history into a copy",
        shortcut: "",
        binding: Binding::Action("compact"),
    },
    ChromeCommand {
        id: "undo",
        menu: "Edit",
        label: "Undo",
        shortcut: "Ctrl+Z",
        binding: Binding::Action("undo"),
    },
    ChromeCommand {
        id: "redo",
        menu: "Edit",
        label: "Redo",
        shortcut: "Ctrl+Shift+Z",
        binding: Binding::Action("redo"),
    },
    ChromeCommand {
        id: "delete_block",
        menu: "Edit",
        label: "Delete selected block",
        shortcut: "",
        binding: Binding::Action("delete_block"),
    },
    ChromeCommand {
        id: "new_document",
        menu: "Insert",
        label: "New document",
        shortcut: "Ctrl+N",
        binding: Binding::Action("create"),
    },
    ChromeCommand {
        id: "new_spreadsheet",
        menu: "Insert",
        label: "New spreadsheet",
        shortcut: "",
        binding: Binding::Action("create"),
    },
    ChromeCommand {
        id: "new_notebook",
        menu: "Insert",
        label: "New notebook",
        shortcut: "",
        binding: Binding::Action("create"),
    },
    ChromeCommand {
        id: "new_presentation",
        menu: "Insert",
        label: "New slides",
        shortcut: "",
        binding: Binding::Action("create"),
    },
    ChromeCommand {
        id: "next_tab",
        menu: "View",
        label: "Next tab",
        shortcut: "Ctrl+Tab",
        binding: Binding::Action("switch_tab"),
    },
    ChromeCommand {
        id: "command_palette",
        menu: "Tools",
        label: "Command palette",
        shortcut: "Ctrl+K",
        binding: Binding::GuiOnly(
            "opens the command palette; window state, and every entry it runs is itself a command",
        ),
    },
    ChromeCommand {
        id: "show_page",
        menu: "View",
        label: "Page",
        shortcut: "P",
        binding: Binding::GuiOnly(VIEW_STATE),
    },
    ChromeCommand {
        id: "show_outline",
        menu: "View",
        label: "Outline",
        shortcut: "O",
        binding: Binding::GuiOnly(VIEW_STATE),
    },
    ChromeCommand {
        id: "show_search",
        menu: "View",
        label: "Search results",
        shortcut: "",
        binding: Binding::GuiOnly(VIEW_STATE),
    },
    ChromeCommand {
        id: "zoom_in",
        menu: "View",
        label: "Zoom in",
        shortcut: "+",
        binding: Binding::GuiOnly("viewport zoom; no document state"),
    },
    ChromeCommand {
        id: "zoom_out",
        menu: "View",
        label: "Zoom out",
        shortcut: "-",
        binding: Binding::GuiOnly("viewport zoom; no document state"),
    },
    ChromeCommand {
        id: "fit_width",
        menu: "View",
        label: "Fit width",
        shortcut: "",
        binding: Binding::GuiOnly("viewport zoom; no document state"),
    },
    ChromeCommand {
        id: "fit_page",
        menu: "View",
        label: "Fit page",
        shortcut: "",
        binding: Binding::GuiOnly("viewport zoom; no document state"),
    },
    ChromeCommand {
        id: "toggle_inspector",
        menu: "View",
        label: "Inspector",
        shortcut: "",
        binding: Binding::GuiOnly(VIEW_STATE),
    },
    ChromeCommand {
        id: "toggle_page_numbers",
        menu: "View",
        label: "Page numbers",
        shortcut: "",
        binding: Binding::GuiOnly(VIEW_STATE),
    },
    ChromeCommand {
        id: "toggle_margin_guides",
        menu: "View",
        label: "Margin guides",
        shortcut: "",
        binding: Binding::GuiOnly(VIEW_STATE),
    },
    ChromeCommand {
        id: "toggle_document_details",
        menu: "View",
        label: "Page and file details",
        shortcut: "",
        binding: Binding::GuiOnly(VIEW_STATE),
    },
    ChromeCommand {
        id: "theme_dark",
        menu: "View",
        label: "Dark theme",
        shortcut: "",
        binding: Binding::GuiOnly(DISPLAY),
    },
    ChromeCommand {
        id: "reduce_motion",
        menu: "View",
        label: "Reduce motion",
        shortcut: "",
        binding: Binding::GuiOnly(DISPLAY),
    },
    ChromeCommand {
        id: "choose_color_theme",
        menu: "View",
        label: "Color themes…",
        shortcut: "",
        binding: Binding::GuiOnly(DISPLAY),
    },
    ChromeCommand {
        id: "ribbon_pin",
        menu: "View",
        label: "Ribbon always open",
        shortcut: "Ctrl+F1",
        binding: Binding::GuiOnly(VIEW_STATE),
    },
    ChromeCommand {
        id: "find",
        menu: "Tools",
        label: "Find",
        shortcut: "Ctrl+F",
        binding: Binding::Action("search"),
    },
    ChromeCommand {
        id: "previous_page",
        menu: "Tools",
        label: "Previous page",
        shortcut: "Left",
        binding: Binding::Action("goto_page"),
    },
    ChromeCommand {
        id: "next_page",
        menu: "Tools",
        label: "Next page",
        shortcut: "Right",
        binding: Binding::Action("goto_page"),
    },
    ChromeCommand {
        id: "ws_documents",
        menu: "Workspace",
        label: "Documents",
        shortcut: "",
        binding: Binding::GuiOnly("selects the workspace for new files; view state"),
    },
    ChromeCommand {
        id: "ws_spreadsheets",
        menu: "Workspace",
        label: "Spreadsheets",
        shortcut: "",
        binding: Binding::GuiOnly("selects the workspace for new files; view state"),
    },
    ChromeCommand {
        id: "ws_notes",
        menu: "Workspace",
        label: "Notes",
        shortcut: "",
        binding: Binding::GuiOnly("selects the workspace for new files; view state"),
    },
    ChromeCommand {
        id: "ws_slides",
        menu: "Workspace",
        label: "Slides",
        shortcut: "",
        binding: Binding::GuiOnly("selects the workspace for new files; view state"),
    },
    ChromeCommand {
        id: "tab_close",
        menu: "Tabs",
        label: "Close this tab",
        shortcut: "",
        binding: Binding::GuiOnly(
            "the close control on each tab; an agent closes a tab with close(index), which Close tab also offers",
        ),
    },
];

/// A planned binding is honest only when its capability is on the backlog,
/// is not yet an action, and says what it is waiting for.
pub fn planned_is_declared(action: &str, reason: &str) -> bool {
    PLANNED.contains(&action)
        && !crate::actions::ACTIONS.contains(&action)
        && !reason.trim().is_empty()
}

/// The chrome commands as data for `capabilities`: each one names its action or
/// its reason for having none.
pub fn chrome_commands_json() -> serde_json::Value {
    serde_json::Value::Array(
        CHROME_COMMANDS
            .iter()
            .map(|command| {
                let binding = match command.binding {
                    Binding::Action(action) => serde_json::json!({"action": action}),
                    Binding::GuiOnly(reason) => serde_json::json!({"gui_only": reason}),
                    Binding::Planned { action, reason } => {
                        serde_json::json!({"planned": action, "reason": reason})
                    }
                };
                serde_json::json!({
                    "id": command.id,
                    "menu": command.menu,
                    "label": command.label,
                    "shortcut": command.shortcut,
                    "binding": binding,
                })
            })
            .collect(),
    )
}

// ============================================================================
// NS-ONTO-001 Reconciliation with Core Engine Manifest
// ============================================================================

/// Reconciliation table mapping every Reader action (in [`crate::actions::ACTIONS`]
/// and [`NATIVE_RECOVERY_ACTIONS`]) to its corresponding capability in
/// `irondocuments::ontology::manifest()`, or `None` when the action is a
/// stateful Reader session, viewport, tab, or host-persistence lifecycle
/// capability explicitly declared in [`ns_onto_manifest`] and accounted for in
/// the core manifest's `unmapped` list.
pub const ENGINE_CAPABILITY_MAP: &[(&str, Option<&str>)] = &[
    ("create", None),
    ("list_templates", Some("engine.templates")),
    (
        "create_from_template",
        Some("document.create_from_template"),
    ),
    ("open", None),
    ("open_bytes", None),
    ("search", Some("document.search")),
    ("search_similar", None),
    ("find_replace", None),
    ("verify", Some("document.verify")),
    ("inspect_macros", Some("document.inspect_macros")),
    ("inspect_links", Some("document.inspect_links")),
    ("get_blocks", Some("document.edit_state")),
    ("get_slides", Some("document.edit_state")),
    ("get_pdf_annotations", Some("document.edit_state")),
    ("get_notebook", Some("notebook.hierarchy")),
    ("search_notebook", Some("notebook.search")),
    ("get_cell_author", Some("document.cell_author")),
    ("get_revision", Some("document.edit_state")),
    ("get_workbook", Some("sheet.cells")),
    ("get_cell_region", Some("sheet.cells")),
    ("evaluate_formula", Some("sheet.eval")),
    ("execute_transaction", Some("document.transaction_apply")),
    ("preview_transaction", Some("document.transaction_preview")),
    ("preview_block_edit", Some("document.transaction_preview")),
    ("undo", Some("document.transaction_apply")),
    ("redo", Some("document.transaction_apply")),
    ("insert_block", Some("document.transaction_apply")),
    ("replace_block", Some("document.transaction_apply")),
    ("delete_block", Some("document.transaction_apply")),
    ("goto_page", None),
    ("save", Some("document.transaction_apply")),
    ("prepare_save", None),
    ("acknowledge_save", None),
    ("cancel_save", None),
    ("recovery_snapshot", None),
    ("restore_recovery", None),
    ("recover_file", Some("document.recover")),
    ("compact", Some("document.compact")),
    ("preview_export", Some("document.convert")),
    ("export", Some("document.convert")),
    ("preview_source", None),
    ("list_proposals", Some("document.proposal_list")),
    ("preview_proposal", Some("document.proposal_list")),
    (
        "repreview_stale_proposal",
        Some("document.proposal_repreview"),
    ),
    ("propose_transaction", Some("document.proposal_create")),
    ("set_style", Some("document.style_proposal")),
    ("accept_proposal", Some("document.proposal_review")),
    ("reject_proposal", Some("document.proposal_review")),
    ("withdraw_proposal", Some("document.proposal_review")),
    ("list_comments", Some("document.comments_list")),
    ("add_comment", Some("document.comments_add")),
    ("reply_comment", Some("document.comments_reply")),
    ("resolve_comment", Some("document.comments_resolve")),
    ("reopen_comment", Some("document.comments_resolve")),
    ("evaluate_policy", Some("document.policy_evaluate")),
    ("history_conflicts", Some("document.history_conflicts")),
    ("capabilities", Some("engine.describe")),
    ("list_tabs", None),
    ("switch_tab", None),
    ("close", None),
    ("list_recoveries", None),
    ("restore_latest_recovery", None),
    ("restore_checkpoint", None),
    ("discard_checkpoint", None),
];

/// Every machine action route actually served by `irondoc-reader` (portable
/// action dispatcher plus desktop native recovery handlers).
pub fn served_routes() -> Vec<irondocuments::ontology::ns_onto::spec::Route> {
    use irondocuments::ontology::ns_onto::spec::Route;
    use irondocuments::ontology::ns_onto::surface::SurfaceKind;

    let mut routes = Vec::new();
    for action in crate::actions::ACTIONS {
        routes.push(Route::on(SurfaceKind::Machine, "", *action));
    }
    for action in NATIVE_RECOVERY_ACTIONS {
        routes.push(Route::on(SurfaceKind::Machine, "", action));
    }
    routes
}

/// Formal NS-ONTO-001 [`Manifest`](irondocuments::ontology::ns_onto::Manifest)
/// for `irondoc-reader`, declaring inputs, effects, reversibility, authority,
/// agent safety, and refusals for every served action and reconciling stateful
/// session/window capabilities with the stateless engine manifest.
pub fn ns_onto_manifest() -> irondocuments::ontology::ns_onto::Manifest {
    use irondocuments::ontology::ns_onto::capability::{
        Authority, Capability, Manifest, Refusal, RefusalStatus, Unmapped,
    };
    use irondocuments::ontology::ns_onto::iri::Iri;
    use irondocuments::ontology::ns_onto::surface::{Surface, SurfaceKind};

    let reader_read = |name: &'static str, action: &'static str, purpose: &'static str| {
        Capability::read(name, "", action, purpose)
            .on_surface(SurfaceKind::Machine)
            .requiring(Authority::Public)
    };
    let reader_mutate = |name: &'static str,
                         action: &'static str,
                         purpose: &'static str,
                         authority: Authority,
                         reversible: bool,
                         agent_safe_reason: Option<&'static str>,
                         refusal_when: &'static str,
                         refusal_because: &'static str| {
        let cap = Capability::read(name, "", action, purpose)
            .on_surface(SurfaceKind::Machine)
            .mutating(authority, reversible)
            .refusing(Refusal {
                when: refusal_when,
                response: "structured refusal JSON with error and because; state unchanged",
                because: refusal_because,
            });
        match agent_safe_reason {
            Some(reason) => cap.agent_safe_because(reason),
            None => cap,
        }
    };

    let edit_scope = || Authority::Scope { name: "can_edit" };
    let host_scope = || Authority::Scope {
        name: "host_persistence",
    };

    let caps = vec![
        // -- Session lifecycle ------------------------------------------------
        reader_mutate(
            "reader.create",
            "create",
            "Create a blank native ADF document, spreadsheet, presentation, or notebook in the active session.",
            Authority::Public,
            true,
            Some("Creates an in-memory draft only and refuses to discard unsaved work."),
            "the open document has unsaved edits",
            "discarding unsaved work silently would lose user edits.",
        ),
        reader_read(
            "reader.list_templates",
            "list_templates",
            "List built-in agentic templates with typed parameter schemas and slot guidance.",
        ),
        reader_mutate(
            "reader.create_from_template",
            "create_from_template",
            "Instantiate a built-in template into a live native ADF session with doc_id, revision, and addressable slots.",
            Authority::Public,
            true,
            Some("Creates an in-memory session only and refuses to discard unsaved work."),
            "template_id is unknown, a parameter fails validation, or unsaved edits are open",
            "invalid template parameters or silent overwrites would lose data.",
        ),
        reader_mutate(
            "reader.open",
            "open",
            "Open a document from a native filesystem path into the reader session.",
            Authority::Public,
            true,
            Some("Refuses to discard unsaved edits and never modifies the source file on open."),
            "the active session is dirty or the path cannot be parsed",
            "opening over dirty work would silently discard unsaved edits.",
        ),
        reader_mutate(
            "reader.open_bytes",
            "open_bytes",
            "Open a document from supplied raw bytes (browser, mobile, and sandboxed hosts).",
            Authority::Public,
            true,
            Some(
                "Refuses to discard unsaved edits and validates every byte before replacing state.",
            ),
            "the active session is dirty or bytes are invalid",
            "opening over dirty work would silently discard unsaved edits.",
        ),
        reader_read(
            "reader.list_tabs",
            "list_tabs",
            "List open document tabs in the window, their dirty state, and active index.",
        ),
        reader_mutate(
            "reader.switch_tab",
            "switch_tab",
            "Switch the active window tab without modifying any document.",
            Authority::Public,
            true,
            Some("Changes window focus only; never mutates document history."),
            "the requested tab index is out of range",
            "switching to a nonexistent tab has no defined target.",
        ),
        reader_mutate(
            "reader.close",
            "close",
            "Close an open tab; refuses unsaved changes unless saved explicitly or discarded.",
            Authority::Public,
            false,
            None,
            "the tab has unsaved edits and neither path nor discard=true was given",
            "closing a dirty document without explicit save or discard would lose user work.",
        ),
        reader_mutate(
            "reader.goto_page",
            "goto_page",
            "Move the reader viewport to a 1-based page number without modifying document state.",
            Authority::Public,
            true,
            Some("Changes viewport position only; document bytes and history are untouched."),
            "no document is open or the requested page is outside 1..=page_count",
            "navigating to a nonexistent page would lie about viewport position.",
        ),
        // -- Read, search, citation, security & inspection --------------------
        reader_read(
            "reader.search",
            "search",
            "Search the open document with visible/hidden/forensic policy, bounded pagination, stable node IDs, and stale-revision explanations.",
        ),
        reader_read(
            "reader.search_similar",
            "search_similar",
            "Rank blocks by embedding similarity on documents carrying vector embeddings.",
        ),
        reader_read(
            "reader.verify",
            "verify",
            "Verify a quotation against a stable NodeId in live memory with optional doc_id lineage and expected_revision staleness explanation.",
        ),
        reader_read(
            "reader.inspect_macros",
            "inspect_macros",
            "Statically inspect the open document container for VBA macros, macro sheets, ODF scripts, or PDF actions. Imported VBA NEVER executes.",
        ),
        reader_read(
            "reader.inspect_links",
            "inspect_links",
            "Statically enumerate hyperlinks and external references without fetching any URL.",
        ),
        reader_read(
            "reader.get_blocks",
            "get_blocks",
            "Read editable prose sections, stable block IDs, attribution, history, and schema-3 revision.",
        ),
        reader_read(
            "reader.get_slides",
            "get_slides",
            "Read ordered presentation slides with stable IDs, titles, block counts, and speaker notes.",
        ),
        reader_read(
            "reader.get_pdf_annotations",
            "get_pdf_annotations",
            "Read page-anchored PDF highlights and notes in the ADF overlay with stable IDs.",
        ),
        reader_read(
            "reader.get_notebook",
            "get_notebook",
            "Read stable notebook section and page hierarchy and revision.",
        ),
        reader_read(
            "reader.search_notebook",
            "search_notebook",
            "Search note titles and block text across every notebook page.",
        ),
        reader_read(
            "reader.get_cell_author",
            "get_cell_author",
            "Report who last edited a worksheet cell (human or agent) and timestamp.",
        ),
        reader_read(
            "reader.get_revision",
            "get_revision",
            "Read the schema-3 history revision, comments_revision, and dirty flag without serializing content.",
        ),
        reader_read(
            "reader.get_workbook",
            "get_workbook",
            "Read the typed workbook model, styles, import_notes, and schema-3 revision.",
        ),
        reader_read(
            "reader.get_cell_region",
            "get_cell_region",
            "Read a sparse bounded worksheet window (up to 500 positions) excluding hidden sheets/rows/columns by default.",
        ),
        reader_read(
            "reader.evaluate_formula",
            "evaluate_formula",
            "Evaluate one spreadsheet formula in worksheet context without mutating state.",
        ),
        reader_read(
            "reader.preview_transaction",
            "preview_transaction",
            "Validate, calculate, and diff a typed transaction against base_revision without mutating live state.",
        ),
        reader_read(
            "reader.preview_block_edit",
            "preview_block_edit",
            "Parse Markdown into an exact typed block transaction and return a read-only semantic diff.",
        ),
        reader_read(
            "reader.preview_export",
            "preview_export",
            "Run pre-flight structured export loss analysis before generating exchange bytes.",
        ),
        reader_read(
            "reader.export",
            "export",
            "Generate frozen exchange-format bytes or text (PDF, ODT, ODP, DOCX, XLSX, ODS, PPTX, CSV, HTML, Markdown, Text, Typst, LaTeX) with loss disclosures without mutating native state.",
        ),
        reader_read(
            "reader.preview_source",
            "preview_source",
            "Compile Typst or LaTeX source into a scratch PDF preview without mutating document state.",
        ),
        reader_read(
            "reader.history_conflicts",
            "history_conflicts",
            "Inspect whether a recorded transaction can be selectively undone and list conflicting later transactions.",
        ),
        reader_read(
            "reader.capabilities",
            "capabilities",
            "Return the machine-readable reader capability contract, formats, chrome bindings, and concurrency model.",
        ),
        // -- Direct & convenience editing -------------------------------------
        reader_mutate(
            "reader.execute_transaction",
            "execute_transaction",
            "Atomically execute a revision-checked batch of typed commands through the shared executor.",
            edit_scope(),
            true,
            None,
            "base_revision is stale, authority lacks can_edit, or any command fails validation",
            "applying stale or unauthorized edits would corrupt concurrent work.",
        ),
        reader_mutate(
            "reader.find_replace",
            "find_replace",
            "Replace matching text across blocks as one undo step (for humans) or a staged proposal (for agents).",
            Authority::Public,
            true,
            Some("Agent calls stage a proposal rather than directly committing changes."),
            "find is empty or occurrence is out of range",
            "unbounded empty replacements would corrupt every block.",
        ),
        reader_mutate(
            "reader.undo",
            "undo",
            "Undo a recorded edit transaction or coalesced typing unit through the shared executor.",
            edit_scope(),
            true,
            None,
            "base_revision is stale or later edits conflict with the target transaction",
            "undoing over conflicting later edits would silently discard newer changes.",
        ),
        reader_mutate(
            "reader.redo",
            "redo",
            "Redo a previously undone edit transaction through the shared executor.",
            edit_scope(),
            true,
            None,
            "base_revision is stale or later edits conflict with the target transaction",
            "redoing over conflicting later edits would silently discard newer changes.",
        ),
        reader_mutate(
            "reader.insert_block",
            "insert_block",
            "Insert typed or Markdown blocks into a prose section.",
            edit_scope(),
            true,
            None,
            "target section is read-only or anchor is invalid",
            "inserting into an unlogged section would desynchronize provenance.",
        ),
        reader_mutate(
            "reader.replace_block",
            "replace_block",
            "Replace a block's content by stable NodeId.",
            edit_scope(),
            true,
            None,
            "target block does not exist or is deleted",
            "replacing an unknown block has no valid target.",
        ),
        reader_mutate(
            "reader.delete_block",
            "delete_block",
            "Tombstone a block by stable NodeId (recoverable via restore_block or undo).",
            edit_scope(),
            true,
            None,
            "target block does not exist or is already deleted",
            "deleting a missing node is not a valid mutation.",
        ),
        // -- Staged proposal review queue -------------------------------------
        reader_read(
            "reader.list_proposals",
            "list_proposals",
            "List all staged agent proposals with state, proposer, rationale, and queue_revision.",
        ),
        reader_read(
            "reader.preview_proposal",
            "preview_proposal",
            "Preview a staged proposal against the current revision without mutating state.",
        ),
        reader_read(
            "reader.repreview_stale_proposal",
            "repreview_stale_proposal",
            "Explicitly check whether intervening edits are disjoint from a stale proposal and return a fresh diff.",
        ),
        reader_mutate(
            "reader.propose_transaction",
            "propose_transaction",
            "Stage a validated transaction proposal in the review queue without changing document content or revision.",
            Authority::Public,
            true,
            Some(
                "Staging a proposal changes neither content nor revision and awaits human review.",
            ),
            "base_revision is stale or any proposed command is invalid",
            "staging an invalid or stale proposal would waste reviewer effort.",
        ),
        reader_mutate(
            "reader.set_style",
            "set_style",
            "Propose a spreadsheet cell, row, or column style change for human review.",
            Authority::Public,
            true,
            Some("Staged as a review proposal; leaves document content and revision unchanged."),
            "scope exceeds 250,000 cells or base_revision is stale",
            "unbounded or stale style proposals cannot be reviewed safely.",
        ),
        reader_mutate(
            "reader.accept_proposal",
            "accept_proposal",
            "Accept a pending proposal (whole, selective hunk subset, or explicitly re-previewed stale rebase) as a human reviewer.",
            edit_scope(),
            true,
            None,
            "caller is the proposer, lacks can_edit, or proposal is stale without matching rebased_revision",
            "agents cannot self-approve proposals and stale proposals never rebase silently.",
        ),
        reader_mutate(
            "reader.reject_proposal",
            "reject_proposal",
            "Reject a pending proposal with a mandatory non-empty reason.",
            edit_scope(),
            false,
            None,
            "caller is the proposer, lacks can_edit, or reason is empty",
            "every rejection must be human-authorized and explain why.",
        ),
        reader_mutate(
            "reader.withdraw_proposal",
            "withdraw_proposal",
            "Withdraw a pending proposal authored by the calling actor.",
            Authority::Public,
            false,
            Some("An agent may withdraw only its own unresolved proposal."),
            "caller is not the proposer or proposal is already resolved",
            "only the proposer may withdraw an open proposal.",
        ),
        // -- Anchored agentic comments & governance ---------------------------
        reader_read(
            "reader.list_comments",
            "list_comments",
            "List anchored comment threads (block, cell-range, PDF region, or document) and comments_revision.",
        ),
        reader_mutate(
            "reader.add_comment",
            "add_comment",
            "Add an anchored comment thread with @mentions and optional citations outside the content revision.",
            Authority::Public,
            true,
            Some("Comments are append-only discussion metadata outside the content revision."),
            "body is empty or exceeds 4096 bytes",
            "empty or unbounded comments violate the ADF 1.21 comment contract.",
        ),
        reader_mutate(
            "reader.reply_comment",
            "reply_comment",
            "Append a reply to an existing anchored comment thread.",
            Authority::Public,
            true,
            Some("Replies are append-only discussion metadata outside the content revision."),
            "thread does not exist or body is invalid",
            "replies must target an existing thread with valid text.",
        ),
        reader_mutate(
            "reader.resolve_comment",
            "resolve_comment",
            "Resolve an open anchored comment thread (reversible via reopen_comment).",
            Authority::Public,
            true,
            Some("Reversible thread status transition outside document content revision."),
            "thread does not exist",
            "cannot resolve a nonexistent comment thread.",
        ),
        reader_mutate(
            "reader.reopen_comment",
            "reopen_comment",
            "Reopen a resolved anchored comment thread.",
            Authority::Public,
            true,
            Some("Reversible thread status transition outside document content revision."),
            "thread does not exist",
            "cannot reopen a nonexistent comment thread.",
        ),
        reader_read(
            "reader.evaluate_policy",
            "evaluate_policy",
            "Evaluate a WorkspacePolicy role and scope verdict for an actor and action without mutating state.",
        ),
        // -- Guarded persistence, browser delivery & recovery -----------------
        reader_mutate(
            "reader.save",
            "save",
            "Save native ADF through guarded atomic replacement (native) or token-bearing preparation (browser/mobile).",
            host_scope(),
            true,
            None,
            "destination changed on disk, save-as target already exists, or no document is open",
            "overwriting concurrent external changes would destroy user data.",
        ),
        reader_read(
            "reader.prepare_save",
            "prepare_save",
            "Prepare validated frozen ADF bytes with a delivery token and SHA-256 without clearing dirty state.",
        ),
        reader_mutate(
            "reader.acknowledge_save",
            "acknowledge_save",
            "Acknowledge completed host persistence for a matching prepare_save token and clear dirty state if unchanged.",
            host_scope(),
            false,
            None,
            "token is unknown, cancelled, superseded, or history changed after preparation",
            "clearing dirty state after newer edits would silently lose those edits.",
        ),
        reader_mutate(
            "reader.cancel_save",
            "cancel_save",
            "Release a pending prepare_save token without discarding edits.",
            host_scope(),
            true,
            None,
            "token does not match the active pending delivery",
            "cancelling an unknown token must report the mismatch explicitly.",
        ),
        reader_read(
            "reader.recovery_snapshot",
            "recovery_snapshot",
            "Return schema-1 native ADF recovery bytes, revision, and SHA-256 without changing dirty state.",
        ),
        reader_mutate(
            "reader.restore_recovery",
            "restore_recovery",
            "Restore a checksum- and revision-verified schema-1 recovery checkpoint as unsaved work.",
            host_scope(),
            true,
            None,
            "active session is dirty or checksum/revision verification fails",
            "restoring corrupted bytes or clobbering dirty edits would lose work.",
        ),
        reader_mutate(
            "reader.recover_file",
            "recover_file",
            "Salvage a truncated native ADF archive into a new copy without modifying the damaged input.",
            Authority::Public,
            true,
            Some("Reads the damaged input read-only and writes recovered output create-only."),
            "snapshot chunks are corrupted or in-place tampering broke checksums",
            "guessing damaged snapshot bytes would fabricate document content.",
        ),
        reader_mutate(
            "reader.compact",
            "compact",
            "Compact history into a verified create-only ADF copy after passing full reopen equivalence checks.",
            Authority::Public,
            false,
            None,
            "compaction equivalence check finds any discrepancy or output already exists",
            "compaction must prove semantic equivalence before discarding old history.",
        ),
        reader_read(
            "reader.list_recoveries",
            "list_recoveries",
            "List persisted native desktop recovery checkpoint metadata without loading payloads.",
        ),
        reader_mutate(
            "reader.restore_latest_recovery",
            "restore_latest_recovery",
            "Restore the newest valid persisted desktop recovery checkpoint into a clean session.",
            host_scope(),
            true,
            None,
            "active session is dirty or no valid checkpoint exists",
            "restoring over unsaved edits would lose active work.",
        ),
        reader_mutate(
            "reader.restore_checkpoint",
            "restore_checkpoint",
            "Restore a named persisted recovery checkpoint by ID into a clean session.",
            host_scope(),
            true,
            None,
            "active session is dirty, checkpoint ID is unknown, or payload fails verification",
            "restoring over dirty work or corrupt payloads would lose work.",
        ),
        reader_mutate(
            "reader.discard_checkpoint",
            "discard_checkpoint",
            "Explicitly discard one persisted recovery checkpoint by ID without altering the open document.",
            host_scope(),
            false,
            None,
            "checkpoint ID does not exist",
            "discarding an unknown checkpoint must report the mismatch explicitly.",
        ),
    ];

    Manifest {
        schema: 1,
        product: "IronDocuments Reader",
        base: Iri::parse("https://ontology.nervosys.com/entity/irondocuments-reader")
            .expect("reader base IRI is valid"),
        purpose: "Stateful cross-platform document reader and editor (Desktop, Web, Mobile) sharing one session, executor, and NS-ONTO-001 contract with the IronDocuments engine.",
        principles: vec![
            "Every GUI control either invokes a declared Session action or is recorded as an explicit GUI-only or planned exclusion.",
            "Human and agent callers share one command executor; agents never self-approve proposals and imported VBA never executes.",
            "Persistence uses guarded replacement or explicit token-bearing delivery acknowledgement; unsaved edits are never silently discarded.",
        ],
        capabilities: caps,
        concepts: Vec::new(),
        surfaces: vec![Surface {
            id: "reader-actions",
            kind: SurfaceKind::Machine,
            purpose: "Shared action dispatcher invoked identically by Desktop (Dewey), Web (WASM), and Mobile (Expo Go / JNI / C ABI).",
            implemented: true,
            not_built: None,
            source: Some("irondocuments-rs/apps/reader/src/actions.rs"),
            views: Vec::new(),
        }],
        refusal_statuses: vec![RefusalStatus {
            code: 1,
            meaning: "structured refusal JSON with error/because; live session unchanged",
            retryable: false,
        }],
        unmapped: vec![
            Unmapped {
                area: "GUI-only viewport and theme chrome controls",
                why: "listed explicitly in CHROME_COMMANDS with Binding::GuiOnly and non-empty reason; they change window presentation only and never touch document state.",
            },
            Unmapped {
                area: "Planned ribbon backlog controls",
                why: "listed explicitly in PLANNED with Binding::Planned; drawn disabled and never executed until backed by a Session action.",
            },
            Unmapped {
                area: "VBA macro execution",
                why: "imported VBA and document scripts are inspected statically via inspect_macros and never executed.",
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_chrome_command_is_declared_or_a_recorded_exclusion() {
        let mut ids = std::collections::HashSet::new();
        for command in CHROME_COMMANDS {
            assert!(
                ids.insert(command.id),
                "duplicate command id {}",
                command.id
            );
            match command.binding {
                Binding::Action(action) => assert!(
                    crate::actions::ACTIONS.contains(&action)
                        || NATIVE_RECOVERY_ACTIONS.contains(&action),
                    "{} names {action}, which is not an agent action",
                    command.id
                ),
                Binding::GuiOnly(reason) => assert!(
                    !reason.trim().is_empty(),
                    "{} is GUI-only without a reason",
                    command.id
                ),
                Binding::Planned { action, reason } => assert!(
                    planned_is_declared(action, reason),
                    "{} is planned as {action} without a listed capability and reason",
                    command.id
                ),
            }
        }
    }

    #[test]
    fn every_action_the_window_offered_before_stays_reachable() {
        // The actions the fixed toolbar and outline buttons dispatched. Open
        // was never a button (it is drag-and-drop and the command line), so it
        // is reported as a GUI-only exclusion rather than checked here.
        for action in [
            "create",
            "save",
            "export",
            "undo",
            "redo",
            "delete_block",
            "goto_page",
            "search",
            "restore_latest_recovery",
            "recover_file",
        ] {
            assert!(
                CHROME_COMMANDS
                    .iter()
                    .any(|c| c.binding == Binding::Action(action)),
                "no menu item reaches {action}"
            );
        }
    }

    #[test]
    fn the_registry_describes_every_pane_the_app_shows() {
        let mut registry = OntologyRegistry::new();
        register(&mut registry);

        for widget in [
            "DocumentReader",
            "DocumentCanvas",
            "DocumentOutline",
            "DocumentSearch",
        ] {
            assert!(
                registry.get_schema(widget).is_some(),
                "{widget} is not discoverable by an agent"
            );
        }
    }

    #[test]
    fn capabilities_advertise_only_formats_the_engine_really_reads() {
        let capabilities = capabilities();
        let reads = capabilities["reads"].as_array().unwrap();

        assert_eq!(reads.len(), irondocuments::detect::Format::all().len());
        assert!(reads.iter().any(|f| f == "adf"));
        assert!(reads.iter().any(|f| f == "pdf"));
        // Writing is deliberately narrower than reading; advertising otherwise
        // would have agents attempt saves that cannot work.
        let writes = capabilities["writes"].as_array().unwrap();
        assert!(writes.iter().any(|f| f == "docx"));
        assert!(writes.iter().any(|f| f == "pptx"));
    }

    #[test]
    fn every_documented_operation_is_a_real_action() {
        // The two lists are written separately — the prose descriptions here
        // and the dispatcher's `ACTIONS` — so this is what stops the ontology
        // describing an operation the app cannot perform.
        let capabilities = capabilities();
        let documented: Vec<&str> = capabilities["operations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|op| op["name"].as_str().unwrap())
            .collect();

        for name in &documented {
            assert!(
                crate::actions::ACTIONS.contains(name),
                "'{name}' is documented but not dispatchable"
            );
        }
        // The other direction: an action an agent can call but cannot discover
        // is a hidden door. Four were found in exactly that state.
        for action in crate::actions::ACTIONS {
            assert!(
                documented.contains(action),
                "'{action}' is dispatchable but not documented"
            );
        }
    }

    #[test]
    fn the_conflict_model_is_stated_rather_than_implied() {
        // An agent needs to know that same-block edits lose data. If this key
        // ever disappears, the ontology has started overpromising.
        let capabilities = capabilities();
        let conflicts = capabilities["concurrency"]["conflicts"].as_str().unwrap();
        assert!(conflicts.contains("discarded"));
    }

    #[test]
    fn reader_ns_onto_manifest_conforms_and_catches_drift_bidirectionally() {
        use irondocuments::ontology::ns_onto::spec::{self, Route};
        use irondocuments::ontology::ns_onto::surface::SurfaceKind;

        let manifest = ns_onto_manifest();
        let routes = served_routes();
        let cert = spec::certify_manifest(&manifest, &routes);
        assert!(cert.conforms(), "{}", cert.report());
        assert_eq!(cert.checked, spec::CLAUSES.len());

        // Paired negative test (§2.1): undeclared served route must fail.
        let mut extra = routes.clone();
        extra.push(Route::on(
            SurfaceKind::Machine,
            "",
            "undeclared_reader_action",
        ));
        let extra_cert = spec::certify_manifest(&manifest, &extra);
        assert!(!extra_cert.conforms());
        assert!(
            extra_cert
                .findings
                .iter()
                .any(|f| f.clause == "served-entry-points-are-declared")
        );

        // Paired negative test (§2.1): declared route missing from server must fail.
        let truncated = routes[..routes.len() - 1].to_vec();
        let trunc_cert = spec::certify_manifest(&manifest, &truncated);
        assert!(!trunc_cert.conforms());
        assert!(
            trunc_cert
                .findings
                .iter()
                .any(|f| f.clause == "declared-paths-are-served")
        );
    }

    #[test]
    fn reader_and_engine_ontologies_reconcile_cleanly() {
        use std::collections::BTreeSet;

        let engine = irondocuments::ontology::manifest();
        let engine_caps: BTreeSet<&str> = engine.capabilities.iter().map(|c| c.name).collect();
        let mapped_actions: BTreeSet<&str> =
            ENGINE_CAPABILITY_MAP.iter().map(|(a, _)| *a).collect();
        let all_served: BTreeSet<&str> = crate::actions::ACTIONS
            .iter()
            .copied()
            .chain(NATIVE_RECOVERY_ACTIONS.iter().copied())
            .collect();

        assert_eq!(
            mapped_actions, all_served,
            "ENGINE_CAPABILITY_MAP must cover every Reader action and native recovery action bi-directionally"
        );
        for (action, core_cap) in ENGINE_CAPABILITY_MAP {
            if let Some(cap_name) = core_cap {
                assert!(
                    engine_caps.contains(cap_name),
                    "Reader action '{action}' maps to core capability '{cap_name}', which is absent from irondocuments::ontology::manifest()"
                );
            }
        }

        // Verify projected RDF N-Quads parse cleanly and satisfy SHACL shapes.
        let quads = irondocuments::ontology::ns_onto::emit::to_quads(&ns_onto_manifest());
        let nquads = irondocuments::ontology::ns_onto::emit::to_nquads(&quads);
        let parsed = irondocuments::ontology::ns_onto::parse::parse_nquads(&nquads)
            .expect("reader N-Quads projection must parse cleanly");
        let shapes = irondocuments::ontology::ns_onto::shapes::shapes();
        let report = irondocuments::ontology::ns_onto::conform::check(&shapes, &parsed);
        assert!(
            report.conforms(),
            "reader RDF projection failed SHACL: {report:?}"
        );
    }
}
