<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
# Search hits and stable node ids

Question: how can a `search` hit carry the stable node id of the block it matches?

## 1. Where hits are built

| Site | Fields | Notes |
|---|---|---|
| `src/agent_ops.rs:33-40` (ADF branch of `search`) | section, block (`chunk.blocks[0]`), kind "body", text | CLI, MCP, via `agent_ops::search` |
| `src/agent_ops.rs:99-104` (`scan_semantic`) | section, block, kind (title/body/notes/footnote), text | non-ADF formats; no log, so no ids |
| `apps/reader/src/session.rs:55-62` (`Hit` struct) | section, block, page, text, score | reader's type |
| `apps/reader/src/session.rs:392-400` (`search` fast path) | from `AdfDoc::search` chunks | used only when `!dirty && log.is_empty()` |
| `apps/reader/src/session.rs:442-448` (`scan`) | section, block, page 1, text | scans `materialized()` |
| `apps/reader/src/session.rs:~420` (`search_similar`) | from embeddings | not read in full |
| `apps/reader/src/actions.rs:597-609` (`hits_to_json`) | section, block, page, text, score | adds nothing node-like |
| `src/mcp.rs:357-364`, `src/main.rs:1134-1158` | pass-through / print `[section:block]` | no construction |

The reader's `search` action is `actions.rs:258-261`, which calls `session.search` and `hits_to_json`.

## 2. ADF hits: import or current position?

The `RetrievalChunk` fields (`src/adf/index.rs:34-44`) are section, blocks, page, text, and are
built in two places:
- `src/adf/write.rs:198-216` (`index_section`) indexes section blocks by their position in the
  snapshot at import time. Sheets go through `index_sheet` (`write.rs:173-191`) with row numbers.
- `src/adf/read.rs:347-377` (`AdfDoc::search`): if `index_matches_content()` (`read.rs:408-431`)
  is false, it writes a fresh index from `to_semantic()` and searches that. So a stale index is
  never returned.

Conclusion: for section 0 of a Document-profile ADF, a hit's block is the CURRENT position. Either the
snapshot equals the current content (so positions coincide), or the index is rebuilt from current
blocks. The reader's `scan` (`session.rs:431`) also uses current positions via `materialized()`.
Not verified: the test files `tests/search_recall.rs` and `tests/editing.rs` were not read in full
for an explicit position assertion.

## 3. Reader: where current blocks and ids come from

`apps/reader/src/session.rs:234-236`: `blocks()` returns `self.log.materialize_with_ids(OpId::ROOT)`.
`OpId` is an alias for `NodeId` (`src/adf/oplog.rs:50`, `src/id.rs:9-12`, fields `counter`, `actor`).
`materialized()` (`session.rs:835-841`) uses `log.materialize(ROOT)`, which is the same order. So
`blocks()[i].0` is the id of the block at hit position `i` for section 0.

## 4. Minimal design

- Add `"node": {"counter", "actor"}` or `null` to the hit JSON only. No change to chunk bytes or
  `encode_chunks`/`decode_chunks` (`index.rs:47-71`).
- In `agent_ops::search` (ADF branch), for `section == 0` only, build
  `live = adf.oplog()?.materialize_with_ids(NodeId::ROOT)` and take `live[block]`, accepting it only if
  its text (trimmed) equals the hit text. Otherwise null.
- In the reader, add `node: Option<NodeId>` to `Hit` (`session.rs:55`), compute it from one
  `self.blocks()` call per search, same check, and emit it in `hits_to_json` (`actions.rs:597`).
- Never use `original_nodes` (`agent_ops.rs:201`) for search hits: it gives import-time identities,
  which are wrong once a block is inserted above.
- Return null when: section is not 0; the format is not ADF or the profile is a spreadsheet
  (`materialized()` then comes from the workbook, `session.rs:837-839`); the log is unreadable; the
  text check fails; or the index is for a snapshot the log no longer matches.

Unknown: whether ids from `load_log` for non-ADF formats survive reopen, so they stay null.
Caveat: `original_nodes` only checks provenance rows that exist (`agent_ops.rs:219-226`); a block
with no row is not checked, so `verify` would trust it.
