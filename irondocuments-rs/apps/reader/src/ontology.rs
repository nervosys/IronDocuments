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

/// A machine-readable description of what the app can be asked to do.
///
/// Dewey's registry describes the *widgets*; this describes the *operations*,
/// which is what an agent planning a change actually needs. Kept as data rather
/// than prose so it can be served verbatim and diffed when it changes.
pub fn capabilities() -> serde_json::Value {
    serde_json::json!({
        "application": "irondoc-reader",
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
                "summary": "Find blocks matching every term in a query.",
                "arguments": { "query": "string" },
                "returns": "hits with section, block, node (the stable id to verify; null where the document has none), page and text"
            },
            {
                "name": "verify",
                "summary": "Check a quotation against a node: matched, drifted, deleted or unknown_node, with where the node sits now and whether it moved. Answers for the document as it stands, unsaved edits included, and matches `irondoc verify --node` and MCP verify on the saved file. Verifies only ADF documents; other formats are refused.",
                "arguments": { "text": "required, the quotation", "node": "required {counter, actor}, as search returns it" },
                "returns": "the verdict (status, node, section, current_block, moved, provenance), or an error for a missing argument or a non-ADF document"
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
}
