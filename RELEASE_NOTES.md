# IronDocuments v2.0.0 Release Notes

**Release Date:** December 16, 2026
**License:** AGPL-3.0-or-later / Commercial (see [LICENSE](LICENSE))

IronDocuments 2.0.0 is a major release of the multi-format Rust document engine (`irondocuments` / `irondoc`), desktop/browser/mobile readers, MCP server, and TypeScript package.

## Installation

```bash
npm install irondocuments@2.0.0
cargo install irondocuments --version 2.0.0 --locked
```

## Highlights

### Multi-Device Merge & Anchored Comment Threads (ADF 1.21)
- Merge two copies of the same document via `irondoc merge`, MCP `merge_documents`, or the Rust library, surfacing structured conflicts with actor attribution while never mutating inputs.
- Per-device replica identities let edits from separate devices merge cleanly (`IRONDOC_STATE_DIR` / `IRONDOC_REPLICA` overrides available).
- Attach comment threads with replies, `@mentions`, citations, and proposal links to blocks, child nodes, cell ranges, PDF regions, or documents without invalidating content revisions.

### Item-Level List & Table Editing (ADF 1.22, 1.23)
- Direct transaction commands for nested content: `edit_table_cell`, `insert_table_row`, `delete_table_row`, `edit_list_item`, `insert_list_item`, `delete_list_item`, `edit_nested_block`, `edit_inline_run`, `set_block_style`, and `set_table_attributes`.
- Lazy promotion gives list items, table rows, and table cells stable `NodeId`s so concurrent edits to different items or cells merge cleanly and citations survive row/item inserts above them.

### Live Sync Relay & Agent Governance
- `irondoc serve <FILE>` runs a local-network sync relay with optional `--token` authentication, lineage verification, and ephemeral in-memory presence/cancel signals.
- Selective hunk acceptance for multi-command agent proposals, stale proposal re-preview (`repreview_stale_proposal`), transaction rationales, workspace roles (`irondoc policy`), visibility policies (`visible` / `hidden` / `forensic`), static macro/link inspection (`irondoc macros`, `irondoc links`), versioned plugin automation (`irondoc automate`), and per-call `ResourceLimits`.

### Export, Templates, Spreadsheets & Workspace
- Pure-Rust export to **PDF 1.7**, **ODT**, and **ODP** with pre-flight export loss previews (`preview_export`).
- Seven built-in agentic templates (`irondoc templates` / `irondoc new --template`).
- Structural spreadsheet editing (`structural_edit`), incremental formula recalculation, and 1904 date system support.
- Unified multi-tab browser workspace (`Ctrl/Cmd+K` command palette, `Ctrl/Cmd+P` print preview, edit timeline, WCAG AAA high-contrast themes, Readable view, Read Aloud) and non-blocking Android opening/rendering.

### Breaking Changes
- Public Rust enums (`adf::oplog::Change`, `command::Command`) and structs (`command::Transaction`, `command::ChangeSet`, `history::Entry`, `history::Item`, `proposal::Acceptance`, `sheet::Workbook`, `adf::oplog::CompactionRecord`) gained variants/fields.
- `sheet::Sheet::cells` is now `CellStore` instead of `Vec<Cell>`.
- Documents using comments, list-item edits, or table-cell edits are stamped ADF 1.21, 1.22, or 1.23 respectively (earlier builds refuse unknown tags).
- Device-scoped actors replace fixed actors 1 and 2; merges with reused operation IDs are refused.

### Privacy & Telemetry
- Opt-out usage telemetry is enabled by default for the CLI, MCP server, desktop reader, and Node TypeScript library (never containing document content, file names, paths, or error text). Disable with `IRONDOCUMENTS_NO_TELEMETRY=1`, `IRONDOCUMENTS_OFFLINE=1`, `DO_NOT_TRACK=1`, or `CI=1`.

For the complete itemized changelog (including v1.x history), see [CHANGELOG.md](CHANGELOG.md#200---2026-12-16).
