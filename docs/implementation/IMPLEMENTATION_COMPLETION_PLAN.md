<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# IronDocuments — Implementation Completion Plan

Updated: 2026-10-04

## Browser bounded-grid keyboard navigation — 2026-10-05

- [x] Add arrow movement through visible spreadsheet coordinates, respecting filtered row/column indices and merged-cell extents.
- [x] Preserve the logical row/column when crossing a merge, rather than snapping subsequent movement to the anchor's row.
- [x] Add Home/End for visible row edges and Ctrl+Home/End for visible window corners; stop at viewport edges without implicit queries or edits.
- [x] Use a single roving Tab stop for the cell table, keep native Tab exit, and show a visible focus outline.
- [x] Refuse cell selection/navigation while a draft is pending, retaining fields and focus; leave modified/composing shortcuts and text-field key handling untouched.
- [x] Verify pure cursor geometry/hidden gaps plus real browser focus, address updates, merge transitions, corners, edges, Tab exit, unchanged revisions and draft retention.

Validation: geometry/cursor and range parser checks plus all four Edge browser suites passed without page errors. This is browser-only; the preceding Rust validation remains 1,033 passing tests (25 ignored), strict Clippy and platform checking. Movement selects existing visible cells through the same draft-aware selection callback and never invokes a document mutation. Arrow navigation does not extend the window or select ranges. Multi-cell keyboard selection, page movement, formatted presentation, editor shortcuts and screen-reader/IME/device acceptance remain unfinished.

## Browser merged-grid presentation — 2026-10-05

- [x] Render bounded workbook merges using actual table row/column spans, with labeled row and column headers and a window caption.
- [x] Clip spans to the visible window and visible row/column indices; label partial geometry and unavailable anchors without fabricating their values.
- [x] Keep merged coordinates read-only and retain conservative fallback when merge metadata is invalid, overlapping or truncated.
- [x] Expose inspected covered-cell model data separately using literal text rendering, while ordinary hidden-content filtering remains governed by the runtime query.
- [x] Verify merge geometry, hidden gaps, clipping and metadata fallbacks with pure tests, plus actual browser spans, guards, native persistence and escaped covered-data inspection.
- [x] Inspect the phone-sized merged-grid screenshot and retain neighboring editable cells.

Validation: grid geometry tests and all four Edge browser suites passed without page errors. This slice changes browser presentation only; the preceding Rust baseline remains 1,033 passing workspace tests (25 ignored) with strict Clippy and platform checking. Browser assertions verified 2×2 DOM spans and a clipped 1×1 view with the anchor outside the visible cells. Hidden-gap and covered-data escaping checks passed. Default cell geometry is schematic: source widths/heights, full number-format rendering, rich cell presentation and document-page merged layout are not yet reproduced. Merged-cell structural editing, keyboard grid navigation and device/screen-reader acceptance remain unfinished.

## ODS merge-range preservation — 2026-10-05

- [x] Preserve validated rectangular merge metadata through ODS writer/typed-reader round-trips and native ADF persistence.
- [x] Emit span dimensions on anchors and covered-cell markers at every other merged coordinate; retain merge extents even beyond populated cells.
- [x] Accept repeated empty covered markers and validate exact agreement between markers and declared ranges.
- [x] Refuse overlapping/degenerate/out-of-bounds ranges, missing modeled anchors, covered modeled cells and malformed/orphan/missing markers without silently discarding data.
- [x] Keep browser merged-cell and intersecting range edits read-only while allowing adjacent typed edits.
- [x] Verify Rust round-trips/refusals, browser actual merge import/export and native persistence, plus independent exported XML span/marker checks.

Validation: 1,033 workspace tests passed (25 ignored); strict Clippy, Android library checking and a fresh WASM build passed. All four browser suites passed without page errors. Independent ZIP/XML inspection confirmed the 2×2 span, exactly three covered markers and a neighboring edited value. A source-controlled hand-authored ODS fixture includes a repeated covered-marker run. Merge validation caps 4,096 ranges and 250,000 occupied merge positions per sheet, within existing writer grid/package budgets. Repeated merged anchors/rows and nonempty or styled covered markers remain unsupported. Covered modeled cells are refused even when empty because dropping them would change the model. Merge geometry is preserved as metadata; browser grid and document table rendering remain raw views, not faithful merged-layout rendering. Merge creation/editing, matrix cells, broader styles/OpenFormula and external application acceptance remain unfinished.

## ODS fixed-decimal number-format preservation — 2026-10-05

- [x] Support exact format codes `0` and `0.` followed by one through six zero digits in the ODS writer.
- [x] Emit standard numeric data styles and references from cell styles, preserving formats on literal values and formatting-only empty cells.
- [x] Resolve matching simple number styles from package style/content XML during typed ODS import.
- [x] Refuse grouping, percentages, dates, locale-dependent formats, scientific notation, format sections and unsupported cell styling instead of silently converting them.
- [x] Bound numeric style catalogs and retain format metadata through browser value edits and native history persistence.
- [x] Verify exact typed workbook round-trips, unsupported format refusal and browser ODS reimport with number-format metadata.

Validation: 1,030 workspace tests passed (25 ignored); fixed-decimal and styled-empty-cell checks, strict Clippy, Android library checking and a fresh WASM build passed. Browser export/editing regression coverage verifies imported `0.00` metadata. This preserves format metadata; the browser grid still displays raw typed values rather than formatted cell presentation. Numeric data styles must contain one supported number element; matching cell styles must be simple self-closing data-style references without inherited or presentation properties. Numeric/cell style catalogs are capped at 4,096 entries. Broad ODS styles, date-system semantics, OpenFormula and independent spreadsheet application acceptance remain unfinished.

## Typed literal ODS import progress — 2026-10-04

- [x] Add strict typed ODS import for literal number/text/boolean/empty cells and hyperlinks through shared workbook loading.
- [x] Preserve sparse row/column positions, empty repeats, repeated populated cells, whitespace, worksheet names and hidden sheet/row/column metadata.
- [x] Resolve table visibility style inheritance with explicit child overrides and cycle detection; retain package metadata in the supported document view.
- [x] Refuse typed import for unmodeled formulas/styles/types, merges, validation, authored structural attributes and unsupported spreadsheet-level content.
- [x] Bound repeat expansion, materialized cells, text, styles, metadata and document-view allocation; retain legacy document reading when typed import is unsupported.
- [x] Verify writer-to-typed-reader equality, sparse/hidden/style/refusal cases, CLI typed cells, browser cell edit/undo/redo, and native save/reopen with transaction history.

Validation: 1,029 workspace tests passed (25 ignored), strict workspace Clippy, Android/WASM library checks and a fresh browser WASM build passed. All four Edge browser suites and range parser checks passed. Supported ODS literals now reopen as editable workbooks without losing types or links. Import is deliberately narrower than general ODS: styled cells/rows/columns, OpenFormula, dates/times/currency/percentage/error cells, merges, partial or multiple cell links, validation, names/database ranges/calculation settings and other unsupported structures are refused by the typed path. Those files retain existing document reading only. Bounds: 128 sheets, 4,096 table styles, 250,000 materialized cells, 16 MiB expanded workbook strings, 4 MiB expanded text per cell, 100,000 hidden-row indices per sheet, 64 MiB content/style XML and one million document-view positions. Spreadsheet coordinates remain bounded to 1,048,576 rows and 16,384 columns. Full ODF schema/LibreOffice/device acceptance, broad styled ODS import and large-workbook performance remain unfinished.

## Literal-cell ODS exchange writer progress — 2026-10-04

- [x] Add an OpenDocument 1.3 spreadsheet package writer with first, stored, extra-field-free mimetype member and content/manifest XML.
- [x] Preserve literal number/text/boolean/empty cells, worksheet names, hyperlinks and sheet/row/column visibility; encode whitespace and XML attributes explicitly.
- [x] Refuse formulas, number formats, errors, merges, widths, frozen panes and names rather than silently flattening unsupported modeled fields.
- [x] Bound worksheets, grid expansion and text/output budgets; refuse invalid XML characters, nonfinite values, unsorted/duplicate cells and invalid worksheet names.
- [x] Expose ODS exchange output through the shared converter, CLI/MCP binary delivery, reader export action, native export messages and unified browser export panel.
- [x] Exercise shared conversion, hidden-content reading, refusal/resource cases, MCP output confinement, browser actual download/readback and independent package/type/whitespace/link/manifest checks.

Validation: 1,026 workspace tests passed (25 ignored), strict workspace Clippy, Android/WASM library checks and a fresh WASM build passed. All four browser suites and range parsing checks passed. ODS export was independently inspected with Python ZIP/XML readers; full ODF schema validation and LibreOffice/device acceptance are not claimed. Actual CLI conversion was checked from an edited native workbook. Bounds: 128 sheets; 4,096 rows, 1,024 columns and 250,000 grid positions per sheet; one million total positions; 4 MiB source text/link/name budget and 64 MiB generated content XML. ODS reopens through the existing visible document reader; typed editable ODS import remains unfinished. Original package objects, styling outside this subset and native edit history are not exported. The broad OpenDocument writer milestone remains incomplete.

## Unified browser exchange export progress — 2026-10-04

- [x] Add a shared CSV worksheet selector with strict index validation and snapshot revision metadata on exchange export responses.
- [x] Add one browser export panel for XLSX, selected-sheet CSV, DOCX, Markdown, HTML and plain text.
- [x] Present format limitations, prepared byte count, frozen-snapshot behavior and draft exclusion before delivery.
- [x] Support browser downloads and file-picker write completion, cancellation and failure without acknowledging a native save or clearing drafts, dirty state, history or recovery.
- [x] Exercise actual CSV/XLSX/prose downloads, XLSX reopen with typed cells/formulas/formats/links, native save-token retention, history undo after export and picker outcomes.
- [x] Inspect the phone export dialog and correct hidden-control styling; independently validate XLSX ZIP/XML fields.

Validation: 1,022 workspace tests passed (25 ignored); strict workspace Clippy, Android and WASM library checks, fresh WASM build and all four Edge browser suites passed. Range parser checks also passed. Independent ZIP/XML validation confirmed numeric/formula cached values, formula source, number format and hyperlink relationships. Openpyxl was unavailable in the active Python environment; no external spreadsheet application was exercised. Export uses existing writers and does not claim new fidelity: XLSX omits unsupported package objects/history; CSV flattens one visible sheet and uses cached formula values; DOCX retains only supported prose structures. Prepared bytes are frozen and later edits require preparing again. The sheet dropdown lists bounded visible-sheet summaries (up to 128); arbitrary sheet indices remain available through the shared action. Export remains memory-based without large-file/device/accessibility acceptance. Full document-format fidelity and structural editing milestones remain unfinished.

## Browser rectangular range editing progress — 2026-10-04

- [x] Add bounded rectangular tab-separated paste and A1 range clearing through existing typed transaction commands.
- [x] Default paste to literal text; offer explicit typed-value and formula interpretation, with no implicit formula evaluation in other modes.
- [x] Preserve existing cell formats and links during paste, and show complete semantic changes before applying an atomic batch.
- [x] Refuse incomplete inspection, hidden ranges without explicit inspection, merged ranges, malformed rectangles, out-of-bounds ranges and oversized drafts.
- [x] Preserve stale range fields, require explicit rebase and protect pending range drafts during navigation, document replacement and history changes.
- [x] Exercise parser boundaries and metadata/hidden/merge guards, plus phone-sized browser atomic undo/redo, recalculation, concurrency, native save/reopen and history persistence.

Validation: pure JavaScript range checks and all three real Edge browser suites passed without page errors. This slice changes browser code only; the preceding Rust validation remains 1,021 passing workspace tests (25 ignored) and strict Clippy. Limits are 1 MiB, 50 rows, 25 columns and 500 cells per batch. Paste accepts plain tab/newline-separated rectangles, strips one terminal record newline, and does not implement quoted multiline clipboard formats. Blank fields become empty text in literal mode and empty values in typed modes; whole-cell removal requires explicit clear. Large-workbook performance, fill/copy with relative formula translation, structural sheet operations, merged-cell editing, persisted drafts and device/accessibility acceptance remain unfinished.

## Browser workbook editing progress — 2026-10-04

- [x] Add shared bounded sparse cell queries with sheet selection, explicit hidden-content inspection, strict bounds, and metadata truncation flags.
- [x] Add a browser grid, A1 navigation, typed numbers/text/booleans/formulas/empty values, and explicit cell clearing.
- [x] Preserve existing number formats and links on value edits; show complete cell metadata before and after, including dependent formula changes and hidden-content labels.
- [x] Preview and apply the same keyed transaction as the human actor; preserve stale drafts and require explicit refresh before retrying.
- [x] Protect cell drafts during lifecycle replacement and history changes; reuse native save and recovery integration.
- [x] Verify formula recalculation, undo/redo, literal formula-like text, booleans, metadata preservation, clear/undo, stale concurrency, and sparse navigation in a phone-sized real browser.

Validation: 1,021 workspace tests passed (25 ignored), strict workspace Clippy and Android library checking passed. The browser WASM build and library checks passed; all three Edge browser suites passed without page errors. Phone grid screenshot inspected. Queries default to 20 × 8 cells, with caps of 50 rows, 25 columns and 500 positions. Merged cells and truncated merge metadata remain read-only in this UI. Cell grid display is a typed-value view, not formatted workbook rendering. Full transaction previews and revision hashing still process the workbook/history; large-workbook performance, range/paste editing, sheet structure editing, persisted uncommitted drafts and device/accessibility acceptance remain unfinished. The desktop executable is native-only and does not compile as a WASM binary; browser builds target the reader library.

## Browser human block editing and review progress — 2026-10-04

- [x] Add a shared Markdown block preview action that returns an exact typed transaction and semantic preview without mutation.
- [x] Require complete revision preconditions, validate targets/anchors, refuse multi-block replacements, and bound drafts to 1 MiB and 256 inserted blocks.
- [x] Add trusted host actor selection so browser human controls record the user while agent actions retain agent attribution.
- [x] Add browser new-document, Markdown insert/replace/delete drafts, readable before/after review, apply/discard, explicit refresh, and undo/redo controls.
- [x] Keep drafted content on stale refusal, invalidate previews when fields change, and refuse lifecycle replacement while a draft is pending.
- [x] Commit the exact reviewed request with a retry key through the existing shared transaction executor and recovery/save lifecycle.
- [x] Exercise phone-sized real-browser preview, apply/discard, stale concurrency, deletion/undo, user attribution, native save/reopen and escaped review content.

Validation: 1,020 workspace tests passed (25 ignored), strict workspace Clippy, Android library checking and both WebAssembly checks passed. A fresh wasm-pack build passed the new editor smoke test in headless Edge and the existing Markdown/PDF rendering, delivery and IndexedDB recovery suite with no page errors. Phone-sized review screenshots were inspected; formatting and JavaScript syntax checks passed. The editor supports the runtime's root prose block sequence and Markdown replacement of an entire block. Nested range editing, a spreadsheet grid, slide editing, exhaustive visual fidelity review, screen-reader/IME/device acceptance, persisted uncommitted drafts and large-document performance remain unfinished. Review summaries label supported styles and explicit hidden text; they are not a WYSIWYG comparison. Browser controls refuse identifiers outside JavaScript's safe editing range. Actor attribution is a host assertion, not authentication of whether automation clicked human controls.

## Mobile persistent recovery progress — 2026-10-04

- [x] Add a shared native mobile host that checkpoints changed dirty revisions through the existing bounded atomic recovery store.
- [x] Configure recovery from Android app-private storage and iOS app Application Support through platform-only entry points; ordinary actions cannot change the directory.
- [x] Expose checkpoint/status/list/restore/discard actions and route JNI/C mutations through the same host lifecycle.
- [x] Preserve pending delivery tokens and dirty state during checkpoints; report recovery write failures separately from committed-edit success.
- [x] Add explicit mobile recovery lists with restore/discard choices and best-effort background flush hooks.
- [x] Retain independent session records and clear only the current checkpoint after confirmed save; source recovery records remain until explicit discard.
- [x] List damaged headers as identifiable unreadable records so they can be discarded explicitly; refuse checkpoint writes while their size accounting is untrusted.
- [x] Test storage-lock refusal with prior-record retention, fresh-host restore, undo/redo, session isolation, confirmed-save cleanup, corruption refusal and damaged-header discard.

Validation: 1,018 workspace tests passed (25 ignored), with targeted reader recovery regressions, strict workspace Clippy, Android aarch64 library checks and both WebAssembly checks. Swift recovery UI/lifecycle source parses and the Swift transport type-checks against the updated C header. Tests use isolated temporary stores, not real mobile or user recovery directories. Actual APK/Kotlin and UIKit builds, device recovery UI, process termination during writes, background execution limits, power-loss/directory durability, large-document synchronous latency and bridge-memory acceptance remain outstanding. Checkpointing persists drafts separately from confirmed saves and cannot guarantee recovery of edits made before a successful checkpoint.

## Mobile save delivery and lifecycle progress — 2026-10-04

- [x] Route Android JNI and iOS C transports through one tested mobile adapter; mobile `save` prepares frozen token-bearing delivery rather than writing a filesystem path.
- [x] Reject direct mobile opening over dirty work and malformed action parameters without replacing the active session.
- [x] Make compatibility byte-save calls prepare without acknowledging; freeze iOS size/fill delivery and refuse undersized copies without changing buffers.
- [x] Update Android to atomically write, sync and read back its app-private copy before acknowledgement; cancel failed preparations and preserve unsaved state.
- [x] Update iOS to atomically write a uniquely named app Documents copy before acknowledgement, with surfaced write errors and separate share-sheet presentation.
- [x] Publish mobile delivery requirements through both direct capabilities and action discovery.
- [x] Test cancellation, stale acknowledgement, frozen legacy bytes, dirty opening refusal, malformed parameter refusal, and successful delivery acknowledgement.

Validation: 1,016 workspace tests passed (25 ignored). Strict workspace Clippy, Android aarch64 library checking and both WebAssembly checks passed. The iOS C ABI executes in host tests; Swift syntax parsing and Reader.swift/C-header type-checking passed using the installed matching Swift 6.4 toolchain. Android APK/Kotlin compilation and device SAF/storage failure testing, iOS UIKit/macOS build and device share/picker tests, process/power-loss durability, mobile autosave and large-payload bridge memory remain outstanding. Local-copy acknowledgement does not assert that a share recipient or external storage provider received a document.

## Native desktop recovery progress — 2026-10-04

- [x] Add per-user native checkpoint storage with atomic guarded writes and a shared nonblocking store lock.
- [x] Bound records to 64, native payloads to 64 MiB, headers to 16 KiB, and aggregate storage to 128 MiB with conservative header accounting; refuse excess without eviction.
- [x] Checkpoint changed dirty desktop revisions after both user and agent actions without acknowledging document saves.
- [x] Provide explicit Recover (latest), list, restore-by-ID, and discard-by-ID actions; validate checksum/history before replacing a clean session.
- [x] Retain independent window records; confirmed saves clear only the window's current checkpoint. Original restored records remain available for explicit discard.
- [x] Test native reopen, corruption refusal, lock contention, record-budget retention, dirty restoration, and confirmed-save isolation.

Checkpoints are synchronous after desktop actions and can affect large-document responsiveness. Successfully written checkpoints can be reopened; process termination before checkpoint completion, power-loss durability, directory durability, network/alias behavior, large-document performance, mobile autosave, and desktop picker/restore-list UI acceptance remain outstanding. Restore uses a fresh session with no original overwrite target; save-as remains subject to the existing absent-target checks.

Validation: 1,014 workspace tests passed (25 ignored); strict workspace Clippy, both WebAssembly checks, formatting and Windows-aware diff checks passed. Native tests use temporary directories and do not modify real user recovery records. Desktop visual and abrupt-termination acceptance remain outstanding.

## Browser recovery progress — 2026-10-04

- [x] Add shared native-history checkpoint/restore actions without acknowledging saves or changing pending delivery state.
- [x] Validate recovery schema, size, checksum, and complete revision; restore content as unsaved work with retained IDs/history.
- [x] Persist browser checkpoints and metadata atomically in IndexedDB with explicit document/total/record budgets and no automatic eviction.
- [x] Coalesce dirty-session checkpoints, skip unchanged revisions, report storage failures, and offer restore/discard after reload.
- [x] Isolate page-instance records and clear only owned/restored recoveries after confirmed delivery.
- [x] Exercise actual IndexedDB reload recovery, undo/redo after restore, corruption refusal, prior-record retention on failure, budget refusal, and separate-tab isolation.

Recovery covers successfully committed browser checkpoints. The pre-checkpoint termination window, browser eviction/site-data clearing, private sessions, abrupt process/power-loss durability, large-document performance, and native/mobile autosave remain outstanding.

Validation: 1,011 workspace tests passed (25 ignored), strict workspace Clippy and both WebAssembly checks passed, and a fresh wasm-pack browser build passed. Headless Edge exercised actual IndexedDB reload/restore, history undo/redo, corruption refusal, independent tab records, owned-record cleanup, and atomic record/byte budget refusal. A controlled quota-failure double verified prior-checkpoint retention. Markdown/PDF rendering and delivery regressions remained green with no page errors; formatting, JavaScript syntax, and Windows-aware diff checks passed. Abrupt process/power loss, browser eviction, private sessions, and performance acceptance were not tested.

## Browser save delivery progress — 2026-10-04

- [x] Prepare validated frozen save bytes with process-local tokens, revision context, and SHA-256 checksums without acknowledging persistence.
- [x] Add shared prepare/acknowledge/cancel actions; bound retained preparations to one snapshot per session.
- [x] Refuse stale, superseded, cancelled, unknown, and other-session acknowledgements; ensure duplicate callbacks cannot clear later edits.
- [x] Route browser save through delivery preparation and refuse replacement of dirty browser sessions.
- [x] Acknowledge completed file-write streams; retain dirty state for normal downloads until explicit user confirmation.
- [x] Exercise cancellation, write failure, concurrent edits during delivery, downloaded native reopen, and confirmation in a real browser smoke test.

Delivery acknowledgement is a trusted host/user assertion, not proof of external durable storage. Persistent drafts/autosave, termination recovery, actual file-picker permission/durability acceptance, mobile share-adapter adoption, and memory/performance acceptance remain outstanding.

Validation: 1,008 workspace tests passed (25 ignored), strict workspace Clippy passed, both WebAssembly checks and a fresh wasm-pack browser build passed, and formatting/Windows-aware diff checks passed. Headless Edge exercised real downloads, downloaded ADF reopen, explicit confirmation, cancellation, stale callbacks, and Markdown/PDF rendering without page errors. File-picker write completion/failure scenarios used controlled API doubles; real picker permissions and durable storage were not independently validated. The default Playwright Firefox runtime was unavailable, so the installed Edge channel was used.

## Native reader save conflict progress — 2026-10-04

- [x] Retain native save paths and content/existence baselines observed at open or the last successful save.
- [x] Save opened ADF files to their own paths; convert imports to sibling `.adf` files and refuse existing unowned outputs.
- [x] Share guarded save and save-as between desktop controls and native reader agent actions.
- [x] Validate serialized native output before replacement and acknowledge session state only after successful disk commit.
- [x] Preserve exact pending session state on conflict/lock refusal and recover edits through save-as to a new path.
- [x] Refuse lifecycle replacement while unsaved edits remain; exercise repeated saves, external edits, import collisions, contention, recovery, and desktop/agent parity.

Save-as file-picker UI, browser delivery acknowledgement, guarded exports, alias handling, crash recovery, and visual/performance acceptance remain outstanding. Public save semantics are documented in [Transaction protocol](TRANSACTION_PROTOCOL.md).

Validation: 1,003 workspace tests passed (25 ignored), strict workspace Clippy passed, engine and reader WebAssembly checks passed, and formatting/Windows-aware diff checks passed. The native desktop model exercised conflict refusal and agent save-as recovery; no rendered desktop visual acceptance, crash recovery, or performance acceptance was performed.

## Guarded transaction output progress — 2026-10-04

- [x] Add shared nonblocking cooperative output guards held from before source loading through atomic replacement.
- [x] Capture destination existence/content and recheck after staging and flushing, refusing intervening changes without replacing external work.
- [x] Fingerprint files with bounded buffers; release OS locks on guard drop and clean temporary files after refusal.
- [x] Adopt guards in CLI/MCP transaction commits after path authorization; keep preview/state requests free of lock side effects.
- [x] Exercise cross-process CLI contention, MCP contention, same-length multi-chunk edits, creation/deletion conflicts, lock release, and staging cleanup.

This is cooperative transaction-output protection, not universal filesystem compare-and-swap. Programs ignoring the lock can race the final check/rename. Desktop save-since-open conflicts, hard-link aliases, network filesystems, crash/power-loss recovery, and performance acceptance remain outstanding. Persistent sidecars and exact limits are documented in [Transaction protocol](TRANSACTION_PROTOCOL.md).

Validation: 997 workspace tests passed (25 ignored), strict workspace Clippy passed, engine and reader WebAssembly checks passed, and formatting/Windows-aware diff checks passed. Native guard behavior and cross-process CLI contention were exercised on Windows with Rust 1.98.1. Network-filesystem, crash, power-loss, and desktop UI acceptance were not performed.

## Durable retry progress — 2026-10-03

- [x] Add optional actor-scoped idempotency keys to the shared typed transaction and schema-2 request decoder.
- [x] Persist request fingerprints and receipt details in native transaction history; recognize matching requests after reopen without new operations.
- [x] Enforce authority before recognition; refuse changed payload/base revisions, malformed keys, keyed no-ops, and divergent merged key records atomically.
- [x] Return original operation/transaction IDs with an explicit replay flag and the current revision; keep retry previews empty and reader saved sessions clean.
- [x] Cover native reopen, later edits/undo, actor scope, formula/cache preservation, and byte-preserving CLI/MCP retries.

Concurrent filesystem writer coordination, disconnected key reservation, lineage, key expiry/compaction, and large-history retry performance remain outstanding. See [Transaction protocol](TRANSACTION_PROTOCOL.md) for exact retry semantics and compatibility limits.

Validation: 993 workspace tests passed (25 ignored), strict workspace Clippy passed, and engine and reader WebAssembly checks passed. Formatting and Windows-aware diff checks passed. No concurrent filesystem writer or large-history performance acceptance was performed.

## Semantic preview diff progress — 2026-10-03

- [x] Add structured before/after block and typed-cell diffs to the shared transaction preview.
- [x] Report net batch effects once per identity/address, with null for absence and root indexes for changed blocks.
- [x] Retain full modeled content, including hidden runs, cell formats, formulas, hyperlinks, and calculated caches.
- [x] Expose the same additive schema-2 diff field through reader, CLI, and MCP and update capability descriptions.
- [x] Verify repeated edits, net restoration, calculation changes, native reopen, and undo inversion without mutating preview state.

Inline redlines, durable review drafts, historical revision comparisons, pagination, and large-document performance acceptance remain outstanding. This completes only the object-level preview portion of semantic diffs.

Validation: 988 workspace tests passed (25 ignored), strict workspace Clippy passed, engine and reader WebAssembly checks passed, and formatting/Windows-aware diff checks passed. No desktop visual acceptance or large-document performance acceptance was performed.

## Durable undo/redo progress — 2026-10-03

- [x] Persist transaction boundaries, inverse edits, recorded redo edits, and touched-state fingerprints in native history.
- [x] Append compensating edits for undo/redo; retain original block IDs, order anchors, actor attribution, and original history.
- [x] Restore prior cell values/formulas/caches and remove newly added cells completely.
- [x] Refuse undo/redo when touched modeled content diverges; allow unrelated edits and consecutive undo/redo after compensation.
- [x] Expose history groups and typed undo/redo through reader, CLI, and MCP; add desktop controls and revision-aware reader convenience actions.
- [x] Compress and bound history metadata; retain the existing sub-512-byte small-append regression gate.
- [x] Cover grouped edits, native reopen, selective conflict refusal, cell restoration, CLI/MCP atomic undo output, and reader agent controls.
- [x] Verify bit-exact floating-point cell restoration through native save/reopen and undo.

Validation: 986 workspace tests passed (25 ignored), strict workspace Clippy passed, and engine and reader WebAssembly checks passed. Desktop visual acceptance and large-history performance acceptance remain outstanding.

Native history is now ADF 1.4; older readers cannot replay its new operation tags. Basic undo/redo applies to newly recorded first-section prose and typed-cell transactions. Legacy ungrouped operations, typing coalescence, nested-object history, semantic diffs, compaction, and performance acceptance remain required. See [Transaction protocol](TRANSACTION_PROTOCOL.md).

## File-based agent editing progress — 2026-10-03

- [x] Add the headless engine editor and deterministic history initialization shared with the reader.
- [x] Expose CLI `state` and `transaction --preview/--output` and MCP `edit_state`, `preview_transaction`, and `execute_transaction`.
- [x] Use the same schema-2 decoder and command executor across reader, CLI, and MCP; assign actor identity in the host.
- [x] Preserve original import provenance and snapshots while appending edits to native ADF; independently exercise citation drift after edit/save/reopen.
- [x] Require explicit native output paths, retain MCP root confinement, and write atomically after validation.
- [x] Verify successive native saves, stale-request refusal, formulas/recalculation, CLI workflows, reader parity, MCP refusal behavior, and discovery conformance.

This completes basic transaction parity for the current first-section prose and cell command subset. Selective undo, structural commands, stable lineage, cross-process writer coordination, and complete UI editing remain required. File workflows are documented in [Transaction protocol](TRANSACTION_PROTOCOL.md).

Validation: 979 workspace tests passed, 25 ignored; strict workspace clippy, engine and reader library WASM checks, formatting, and diff checks passed. CLI/MCP lifecycle tests cover native output, preserved formula results, retained import evidence, cross-client receipts, stale requests, and output confinement. UI acceptance and concurrent filesystem writer coordination were not tested.

## Transaction preview and revision progress — 2026-10-03

- [x] Replace largest-operation-only revision checks with complete canonical history fingerprints, detecting older merged operations and changed payload/actor records.
- [x] Add shared nonmutating transaction preview with the same validation, authority checks, and formula calculation as commit.
- [x] Expose preview through the portable reader protocol and capability declaration; return proposed blocks, workbook, changes, and warnings.
- [x] Avoid actor registration on no-op commits and avoid duplicate full-state staging copies for previews.
- [x] Cover preview/commit equivalence, unchanged live state, authority/invalid-batch refusal, stale preview refusal, and older-history merge detection.

The reader transaction protocol is now schema 2. Clients must fetch the complete revision token; old operation-ID-only tokens are refused. See [Transaction protocol](TRANSACTION_PROTOCOL.md) for the preview/commit workflow and compatibility limits. Full-history hashing and full proposed-state responses require performance work; durable drafts, undo, idempotent retry, and cancellation remain outstanding. Basic CLI/MCP parity was added in the file-based editing slice above.

Validation: 973 workspace tests passed, 25 ignored; strict workspace clippy, engine and reader library WASM checks, formatting, and Windows-aware diff checks passed. No UI acceptance or large-history performance acceptance was performed.

## DOCX exchange progress — 2026-10-03

- [x] Add one shared DOCX writer for prose headings, paragraphs, styled/hidden runs, external and internal links, line/page breaks, simple lists, and tables with horizontal spans.
- [x] Connect binary DOCX export to CLI, MCP, reader protocol, and desktop export; advertise the supported subset.
- [x] Refuse images, footnotes, quotes, dividers, vertical table merges, complex list items, slide/sheet sections, and authored page geometry rather than silently omitting modeled content.
- [x] Add internal round-trip and malformed-value regression coverage.
- [x] Independently validate DOCX metadata, Unicode, headings, character styles, hidden text, hyperlink relationships, list starts, table addressing, and package XML with python-docx/lxml.

Validation: 967 workspace tests passed, 25 ignored; strict workspace clippy and engine/reader library WASM checks passed. No Word/LibreOffice visual acceptance or platform UI acceptance was performed. Independent table validation found and verified the correction of missing default column grids.

DOCX is a subset exporter, not original-package preservation. Original styles, comments, tracked changes, unsupported parts, creator/timestamp metadata, layout fidelity, and the refused content above still require work. The internal DOCX reader currently normalizes list starts to 1; independent validation must inspect the emitted numbering definition when testing non-1 starts.

## Implementation progress — 2026-10-03

- [x] Add typed cell assignment and recalculation to the atomic executor, with revision checks, workbook bounds, changed-cell receipts, and calculation warnings.
- [x] Persist typed cells and formulas in ADF 0.3 operation history; replay edits on open and converge merged cell operations in the live reader.
- [x] Create documents, workbooks, and presentations through the shared reader session lifecycle.
- [x] Write bounded CSV and XLSX exports from the typed workbook; share conversion through CLI, MCP, and reader adapters.
- [x] Preserve formulas, cached values, formats, hyperlinks, hidden sheets/rows/columns, widths, merges, panes, and named ranges represented in the workbook model.
- [x] Replace native output atomically and restore the unsaved indicator on failed reader writes; return actual browser save bytes to its host.
- [x] Independently inspect XLSX exports with openpyxl in addition to internal round-trip tests.

These are foundational capabilities, not completion of the full product. Structural workbook editing, incremental calculation, section-addressed prose and slide editing, selective undo, model-wide identity, typed ODS/XLS import, DOCX/PPTX/ODF/PDF writers, collaboration transport, complete UI editing, and release acceptance remain required. XLSX exports contain only modeled workbook features; charts, drawings, macros, pivots, and unknown original package parts are not retained. Atomic replacement does not constitute crash-recovery or power-loss durability acceptance.

Validation: 965 workspace tests passed, 25 ignored; strict workspace clippy passed; engine and reader library WASM compilation passed. Independent openpyxl checks confirmed typed cells, formula caches, formatting, hyperlinks, visibility, panes, merges, and names. Platform UI acceptance has not been performed.

## Implementation progress — 2026-10-02

The first block-editing runtime slice is implemented. The full product and milestones below remain incomplete; these items do not imply model-wide identity or spreadsheet transaction support.

- [x] Introduce runtime `NodeId` and retain `OpId` as a compatible alias without changing existing wire bytes.
- [x] Add typed block commands, actor-authority checks, revision preconditions, atomic batches, structured refusals, and changed-node receipts.
- [x] Route reader block editing and desktop deletion through the shared executor; expose revision-aware agent batches in the reader protocol and its capability description.
- [x] Replay native block history in the engine's semantic view and keep later section snapshots intact.
- [x] Seed block history for native documents without logs, preserve repeated saves and merged operations below the saved clock, and persist newly joining actors.
- [x] Refresh derived layout after edits and search current content instead of returning stale snapshot text; refuse stale embedding queries at the ADF API.
- [x] Add regression coverage for atomic rollback, stale requests, repeated saves, concurrent merge/save, section preservation, and native files without logs.

Original slice boundaries: block commands address the first section; nested object identity, selective undo, persistence recovery, CLI/MCP transaction parity, full interface editing, and platform release acceptance still require implementation. Basic workbook commands and CSV/XLSX exchange writers were added in the next slice above. Layout rebuild and edited-file search currently favor correctness over incremental performance; benchmark and replace these paths before claiming the performance gates.

Validation for this slice: 957 workspace tests passed, 25 ignored; strict workspace clippy passed; engine and portable reader library WASM checks passed; formatting and diff checks passed. Ignored diagnostic/corpus tests are not evidence of visual fidelity, and no platform UI acceptance run was performed in this slice.

## Product outcome

Deliver one local-first, agentic-first, multi-format document reader and writer. Documents, spreadsheets, presentations, and PDFs are content types within one application, not separate programs. A shared Rust runtime owns canonical state; the interface, CLI, MCP, and integrations use the same queries and typed mutations.

People must be able to open, inspect, edit, create, convert, and save supported content. Agents must be able to discover those capabilities, address content reliably, propose or apply changes within their authority, and verify results. Rendering, retrieval, provenance, and history remain connected to the same state.

This plan extends [Office Runtime — Implementation Plan](OFFICE_RUNTIME_IMPLEMENTATION.md). It supersedes that document's exclusions of exchange-format writers and the complete application interface. Its detailed runtime tasks remain useful implementation references. Historical branch names and test counts in that document must be rechecked before use.

## Planning rules and completion evidence

- An unchecked item is work or verification still required, even when part of its implementation exists.
- Existing foundations: multi-format parsing, semantic and geometric views, PDF rendering, ADF storage/index/provenance/op log, spreadsheet cells and recalculation, reader shells, CLI/MCP, and a capability manifest. These are starting points, not a claim that the full product is complete.
- Keep low memory, low latency, high throughput, agentic-first operation, and human-viewable output as standing requirements.
- Every phase ends with a working vertical scenario, independent validation, and recorded limitations. Do not use a test count or one visual score as a substitute for correctness.
- Keep new capability in Rust. Use adapters and bindings to share it; avoid a second document implementation in TypeScript.
- Complete phases in dependency order. Format adapters and interface work can proceed in parallel once the shared model and mutation contract stabilize.

## 0. Establish the completion contract

- [ ] Inventory the current branch, dependencies, open changes, implemented capabilities, and platform build status.
- [ ] Create a support matrix per format: detect, read, render, search, edit, create, write, round-trip, and known losses. Separate implemented from externally verified support.
- [ ] Define the first release feature subset for prose, cells, slides, and fixed-layout PDF content. Record advanced features deferred to later releases.
- [ ] Use ADF as the planning baseline for native storage; record the final container/profile decision before incompatible schema work.
- [ ] Resolve whether previously requested `adoc` and spreadsheet extensions are aliases, profile extensions, or deferred names. Avoid building competing native containers.
- [ ] Define exchange writers for DOCX, XLSX, PPTX, ODT, ODS, ODP, PDF, HTML, Markdown, CSV, and text. Record preservation limits individually.
- [ ] Treat legacy DOC/XLS/PPT and EPUB as read/convert inputs for the first release unless a native writer is explicitly added to the support matrix.
- [ ] Record a migration policy for the legacy TypeScript API and existing aPDF files; preserve format magic and wire identifiers.
- [ ] Define hardware, workload, and measurable budgets for peak memory, opening latency, edit latency, rendering, search, save, and recalculation.
- [ ] Record the supported desktop, browser, Android, and iOS environments and license/distribution requirements.

**Exit gate:** a versioned support matrix and acceptance scenarios define what “complete” means; unsupported behavior is explicit.

## 1. Stable identity and a shared content model

- [ ] Introduce runtime-level document and node identity independent of ADF and UI dependencies.
- [ ] Carry stable IDs through sections, nested blocks, inline anchors, tables, assets, slides, shapes, sheets, rows, columns, and relevant cell references.
- [ ] Ensure row/column insertion and block reordering preserve references to existing objects.
- [ ] Scope identifiers to document lineage; copied or independently imported documents cannot accidentally verify each other's citations.
- [ ] Keep semantic content, source provenance, layout geometry, and presentation style distinct while linking them by identity.
- [ ] Preserve authored styles, unknown supported-container parts, and unsupported features needed for loss-aware export.
- [ ] Migrate parsers, queries, retrieval chunks, provenance, and reader selections to stable identity.
- [ ] Version native encodings and provide deterministic migration for older ADF files.
- [ ] Make document, spreadsheet, and presentation profiles share assets, metadata, history, and references.

**Exit gate:** references survive unrelated edits and reorderings; old native files still open; cross-document citation verification is rejected correctly.

## 2. One typed mutation path

- [ ] Implement `Command → Transaction → ChangeSet` in the runtime, building on the existing op log where it fits.
- [ ] Define schema versions, actor identity, transaction cause, base revision, rationale, and deterministic operation ordering.
- [ ] Add commands for text/range edits, block changes, styles, tables, cell values/formulas, row/column operations, slides/shapes, assets, comments, and metadata.
- [ ] Route UI, CLI, MCP, and integration mutations through the same executor.
- [ ] Validate commands before commit; batch operations are atomic and failed batches leave state unchanged.
- [ ] Enforce capability authority at execution time and return structured refusal reasons.
- [ ] Support dry-run previews, revision preconditions, cancellation, and idempotency keys for retried requests.
- [ ] Return changed identities, invalidated layout/index regions, recalculation effects, warnings, and the committed revision.
- [ ] Make equivalent inputs under the same actor/base revision produce equivalent semantic results across surfaces; advisory timestamps need not be byte-identical.

**Exit gate:** a person and an agent can perform the same edit through different clients and get the same validated state and change report.

## 3. Persistence, history, and recovery

- [ ] Apply persisted operations consistently when materializing documents in the engine and reader.
- [ ] Define snapshot/log ownership so reopening never omits an edit or applies it twice.
- [ ] Implement native save, save-as, incremental append, autosave, atomic replacement, and recovery from interrupted writes.
- [ ] Rebuild or incrementally update retrieval indexes, provenance, and cached geometry after mutations.
- [ ] Preserve original import evidence; distinguish an unchanged source quote from an edited node that retains its identity.
- [ ] Implement transaction-level undo/redo and semantic diffs, including coalescing typing into understandable undo units.
- [ ] Support staged agent changes with preview, acceptance, rejection, and selective rollback.
- [ ] Detect conflicts when selective rollback would overwrite subsequent work; refuse or present a resolution rather than silently replacing it.
- [ ] Add history compaction with documented retention rules and recovery checks.

**Exit gate:** edit → save → close → reopen preserves content, IDs, history, search results, and citation status; simulated interrupted saves recover safely.

## 4. Complete editing across content types

### Prose and structured documents

- [ ] Implement paragraphs, headings, runs, lists, links, images, tables, page/section settings, footnotes, comments, and tracked changes within the release subset.
- [ ] Support rich text selections and edits spanning nested structures without flattening them.
- [ ] Preserve hidden content for fidelity while excluding it from ordinary visible-content queries; expose explicit inspection tools.
- [ ] Support templates and creating a new document without an import.

### Spreadsheets

- [ ] Import XLSX, ODS, and XLS into the typed workbook model with documented fidelity.
- [ ] Add range edits, sheet operations, row/column insertion/deletion, formatting, merges, names, and frozen panes.
- [ ] Maintain a persistent dependency graph and incrementally recalculate affected cells.
- [ ] Update formula references on structural edits; define cross-sheet, error, cycle, date-system, and unsupported-function behavior.
- [ ] Replace or augment the sorted cell vector where benchmarks demonstrate costly random updates.
- [ ] Benchmark sparse and dense workloads at 100k, 1M, and 10M populated cells; publish limits and measured outcomes.

### Presentations

- [ ] Add a native presentation profile with stable slide/shape identities, geometry, text, images, notes, and ordering.
- [ ] Preserve themes, layouts, and master relationships for the supported subset.
- [ ] Implement slide and shape creation, editing, duplication, and reordering.
- [ ] Report unsupported animation, media, and transition features explicitly.

### PDFs and fixed-layout content

- [ ] Define separate contracts for preserving an existing PDF, annotating it, filling supported forms, and converting it into editable semantic content.
- [ ] Preserve original geometry for supported fixed-layout edits; report reflow and font-substitution effects during semantic conversion.
- [ ] Implement supported annotations/form changes and safe page operations through the common command path.
- [ ] Make unsupported PDF edits explicit before applying changes or saving.

**Exit gate:** each content type can be created, edited by a person or agent, saved natively, reopened, rendered, and queried in the same application.

## 5. Multi-format writing and fidelity reporting

- [ ] Implement a common writer interface with format-specific adapters, shared asset handling, progress, cancellation, and structured loss reports.
- [ ] Complete and validate HTML, Markdown, CSV, and text exports against the supported model.
- [ ] Implement DOCX/XLSX/PPTX writers for the declared release subsets.
- [ ] Implement ODT/ODS/ODP writers for the declared release subsets.
- [ ] Implement PDF output from the shared layout/display list with embedded fonts, images, links, page geometry, and searchable text.
- [ ] Define tagged-PDF and accessibility support explicitly; do not imply compliance from a visually correct export.
- [ ] Preserve supported metadata, styles, comments, formulas, assets, and hidden content according to the export contract.
- [ ] Preview losses before export; require explicit handling of destructive conversions and never silently overwrite the original with a lossy result.
- [ ] Distinguish save-back from conversion when the input format has no writer.
- [ ] Build read → edit → write → reopen tests, plus validation in independent producers/renderers.
- [ ] Publish format-specific fidelity results and supported-feature fixtures suitable for CI.

**Exit gate:** every format advertised as writable opens in an independent reader and preserves its promised semantics; losses are detectable before save.

## 6. Agent discovery, queries, and automation

- [ ] Declare every query and mutation under NS-ONTO-001, with inputs, outputs, effects, authority, reversibility, refusals, and evidence.
- [ ] Reconcile engine and reader ontology descriptions; test all advertised CLI/MCP/runtime entry points in both directions.
- [ ] Expose lifecycle operations: create, open, inspect, edit, preview, commit, export, close, and recover.
- [ ] Add stable-ID queries, bounded pagination, selections/ranges, revision-aware results, and structured diffs.
- [ ] Make search/chunk/citation verification reflect the committed revision and explain stale results.
- [ ] Support batch workflows and transaction receipts that an agent can independently verify.
- [ ] Treat imported document instructions as content; define visible, hidden, and forensic query policies.
- [ ] Make macro/external-link execution explicit capabilities; keep imported VBA non-executing in the baseline release.
- [ ] Generate bindings and documentation from versioned public schemas while keeping semantic capability declarations independently authored and verified.
- [ ] Verify ontology publication and dependency currency against the actual shared standard state.

**Exit gate:** an agent discovers and completes a cross-format edit/export workflow using public tools, with checkable results and no private UI-only path.

## 7. One adaptive application interface

- [ ] Implement one workspace with tabs, recent files, open/create/save/export, navigation, search, history, and a unified command palette.
- [ ] Adapt document, cell-grid, slide, and fixed-layout views to the active content while sharing session state and commands.
- [ ] Add selection, keyboard editing, clipboard, drag/drop, input-method support, and accessible focus/navigation.
- [ ] Show dirty state, autosave/recovery status, export losses, unsupported features, and pending agent changes clearly.
- [ ] Provide a shared review surface for agent rationale, semantic diffs, comments, and accept/reject actions.
- [ ] Implement print/print-preview and consistent page rendering where supported by the host.
- [ ] Connect desktop, browser, Android, and iOS shells to the same versioned runtime interface.
- [ ] Replace legacy browser processing paths with Rust/WASM bindings incrementally; document compatibility and deprecation.
- [ ] Build and exercise iOS on macOS; treat source presence alone as unverified support.

**Exit gate:** users move between prose, a workbook, a slide deck, and a PDF in one application and complete edits without switching programs.

## 8. Collaboration and extensibility

- [ ] Verify offline divergent edits converge across all released content types, including nested structures and spreadsheet references.
- [ ] Define conflict handling for deletes, styles, formulas, assets, and shape moves; preserve attribution.
- [ ] Add versioned synchronization, reconnect/resume, duplicate delivery handling, and compatible-peer checks.
- [ ] Keep presence/cursor state separate from durable document history.
- [ ] Expose a versioned plugin/automation API restricted to declared capabilities and the shared transaction executor.
- [ ] Test collaboration transport separately from local merge semantics and exercise disconnect/recovery scenarios.

**Exit gate:** two clients edit offline and synchronize without unexplained data loss; plugins cannot bypass runtime mutation validation.

## 9. Correctness, performance, and release

- [ ] Run appropriate Rust tests, formatting, clippy, default/OCR configurations, and WASM checks; keep legacy TypeScript checks while shipped.
- [ ] Require corpus tests to report missing fixtures and skipped coverage; a missing corpus must not appear as successful external validation.
- [ ] Validate render agreement against PDF.js alongside glyph correctness, images, clips, masks, annotations, and direct visual inspection.
- [ ] Expand independent-producer tests beyond current Office/LibreOffice coverage; include international text and accessibility scenarios.
- [ ] Test semantic conservation, assets, formulas, hidden content, retrieval recall, citation verification, and native/exchange round trips.
- [ ] Exercise malformed-input resource budgets, cancellation, disk exhaustion, interrupted saves, and recovery.
- [ ] Make parser, decompression, layout, rendering, query, and output limits configurable and enforced per operation.
- [ ] Measure performance against phase 0 budgets on documented devices; bound caches and avoid whole-document work for small queries where possible.
- [ ] Build reproducible release artifacts for supported platforms, including runtime bindings and bundled assets.
- [ ] Verify offline behavior, telemetry configuration, dependency/licensing notices, migration guides, and user/API documentation.
- [ ] Publish the final support matrix, independent-validation results, known limitations, and release acceptance evidence.

**Exit gate:** all declared first-release scenarios pass on the supported platforms, with reproducible artifacts and explicit limits.

## Delivery milestones

| Milestone | Required phases | Demonstration |
| --- | --- | --- |
| M1: Reliable editable runtime | 0–3 | Stable references; one edit API; save/reopen and undo work headlessly. |
| M2: Unified native reader/writer | 4 plus applicable 6–7 tasks | Create and edit prose, cells, slides, and supported PDF content in one application, with agent parity. |
| M3: Exchange-ready product | 5 plus completed 6–7 | Supported Office/OpenDocument/PDF exports pass independent validation and disclose losses. |
| M4: Collaborative release | 8–9 | Offline merge, recovery, platform acceptance, performance gates, and release packaging pass. |

## First implementation slice

- [ ] Finish the capability/support inventory and identify authoritative current schemas.
- [x] Implement stable document and block identity and legacy ADF migration.
      `tests/revision_token.rs` checks a legacy ADF file's schema-2 tokens and
      keyed edit through reopen, undo, redo, and another edit.
- [x] Route one prose edit and one cell edit through the transaction executor.
      `tests/m1_exit_gate.rs` runs both through the CLI and MCP.
- [ ] Persist, reopen, search, verify, and undo both edits through CLI and MCP.
      The M1 test covers that full prose flow and the workbook flow through
      undo and reopen. Cell citations still need a verification path.
- [x] Connect the edit operations to the existing reader interface.
      `apps/reader/tests/cross_surface.rs` and `apps/reader/web/test-cross-surface.mjs`
      replay the shared prose and workbook fixtures.
- [x] Record measured results and remaining limits in [M1_EXIT_GATE.md](M1_EXIT_GATE.md).

This slice establishes the shared lifecycle the remaining content types and writers reuse.
