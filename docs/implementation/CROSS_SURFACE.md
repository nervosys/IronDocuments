# Cross-surface equivalence

The same starting file, the same actor (the agent, id 2), the same base revision
and the same command lists are applied through five surfaces:

- the library `Editor` API (`irondocuments::editing`),
- the CLI (`irondoc transaction`),
- MCP (`execute_transaction` over `irondoc mcp`),
- the reader's action layer, native (`irondoc_reader::actions::execute`),
- the reader's action layer, browser (`window.apdf.act`, the WASM build).

## How it is tested

- **Scenario.** `tests/cross_surface/scenario.json` is data, not code. It has two
  lanes. `prose` starts from `sectioned.html` (three sections) and runs six steps.
  `workbook` starts from `start.xlsx` (a 21-row ledger with one formula) and runs
  eight steps. Placeholders stand for values a surface learns as it runs:
  `$start` and `$chain` for the base revision, `$node:s.b` for a block's node id,
  `$tx:step` for a transaction id. `replay_of` resends an earlier step's exact
  request, which is how the idempotent retry is made.
- **Canonical result.** Per step: status, `replayed`, transaction id, operations,
  `changed_nodes`, `changed_cells`, `warnings`, the complete revision token (schema 3) after the step, the refusal text,
  and `log_after`, which is every operation in the log as its id, author and kind.
  The harness also checks each step against the live token: a receipt's revision must be the live one, and a refused or replayed step must leave it unchanged.
  Per lane: the starting view and the final view (the complete revision token, sections as id and text,
  and the workbook JSON). `tests/support/scenario.rs` defines this once, and it is
  compiled into both test crates with `#[path]`.
- **Library, CLI and MCP** are compared with each other and with
  `tests/cross_surface/golden.json` (`tests/cross_surface.rs`).
- **Reader, native** runs in-process through `actions::execute` and is compared with
  the same golden file (`apps/reader/tests/cross_surface.rs`).
- **Browser** runs in Edge through Playwright against the built WASM, calls
  `window.apdf.act` for each step, and is compared with the golden file
  (`apps/reader/web/test-cross-surface.mjs`). The page cannot read the operation
  log, so `log_after` is not compared there. Everything else is.
- **Golden file.** Regenerate with `IRON_UPDATE_GOLDEN=1 cargo test --test
  cross_surface`. That run also writes `start.xlsx`, and it writes the golden file
  only after every surface has agreed with the library.

Why the starting files are committed under `tests/cross_surface/`. The repository's
`.gitignore` ignores `irondocuments-rs/tests/fixtures/` as a whole, so nothing
placed there would reach CI. The Office-made workbooks in that directory are
local-only for the same reason: Office stamps an author name into every file. The
starting workbook here is written by the library's own xlsx writer, which stamps
no author.

**Web.** The web surface runs the WASM build of the same reader action layer. Its
equivalence is covered by the reader crate test (the same Rust code, native) and by
the browser check above, which drives the built WASM. The existing Playwright suites
cover the UI.

## Result

Every canonical field agrees across the library, the CLI, MCP, the reader (native)
and the browser, for every command below, including the complete revision token
after every step. There are no open divergences. D1 (the raw revision token) is
closed by revision schema 3.

| Command (scenario step) | Library | CLI | MCP | Reader (native) | Browser (WASM) |
|---|---|---|---|---|---|
| `replace_block` (section index 2, block 0) | same | same | same | same | same (log not read) |
| `insert_block` (section index 1, first, keyed `xs-insert`) | same | same | same | same | same (log not read) |
| `delete_block` (section index 0, block 1) | same | same | same | same | same (log not read) |
| `undo` of `delete_block` | same | same | same | same | same (log not read) |
| refused: `replace_block` on an unknown node | same text | same text; envelope D2 | same text; envelope D2 | same text; envelope D2 | same text; envelope D2 |
| idempotent retry of `insert_block` | same: `replayed` true, original transaction and operations, log unchanged | same | same | same | same (log not read) |
| `set_cell` (keyed `xs-set`) | same | same | same | same | same (log not read) |
| `clear_cell` | same | same | same | same | same (log not read) |
| `structural_edit` (insert row 3) | same, including the warning that changed cells are not itemized | same | same | same | same (log not read) |
| `merge_cells` (A40:C40) | same | same | same | same | same (log not read) |
| `undo` of `merge_cells` | same | same | same | same | same (log not read) |
| `recalculate` | same: no operations (cached values were already current) | same | same | same | same (log not read) |
| refused: `set_cell` on sheet 9 | same text | same text; envelope D2 | same text; envelope D2 | same text; envelope D2 | same text; envelope D2 |
| idempotent retry of `set_cell` | same: `replayed` true | same | same | same | same (log not read) |

"Same" means the receipt fields, the complete revision token, the operation log's
shape and the materialized content are equal to the library's. "Log not read" means the
browser does not compare `log_after`; the native reader test does.

## Divergences

**D1. The raw revision token differed on every surface. Closed by schema 3.**
The schema-2 token was a SHA-256 of the timestamped operation log. Each surface
stamps its own wall clock on the operations it writes (CLI and MCP read
`SystemTime` per call, the native reader calls `now_millis`, and the WASM reader's
clock is zero), so one edit left different bytes on each surface. The request
fingerprint in a keyed transaction's retry record also bound the base token, so
it inherited the clock.

Resolution. Revision schema 3 hashes the log's content and causal structure and
leaves out operation timestamps and the clock-inherited request fingerprint (see
`TRANSACTION_PROTOCOL.md`, "Schema 3"). Timestamps are still stored. The golden
file now records the complete token after every step, and the library, CLI, MCP,
reader (native) and browser must all match it. `tests/cross_surface.rs` and
`apps/reader/web/test-cross-surface.mjs` check every step against the live token,
and `tests/m1_exit_gate.rs` checks that the CLI and MCP processes report the same
token for the same flow. Schema-2 tokens are still accepted for the history they
were issued for, for one release.

**D2. Refusal envelope. Classified as envelope, not divergence.**
The refusal text is the core's text on every surface. The CLI wraps it in
`Error: Unsupported: <text>` on stderr with exit status 1. MCP returns the same
text as an MCP tool error (`isError: true`). The reader returns
`{"error": …, "because": …}`. The harness removes the CLI's `Unsupported:` prefix
and nothing else, so a difference in the text itself would still fail the test.

## Found while building the test (not engine divergences)

- A first version compared a clock-free fingerprint, computed by zeroing every
  operation's timestamp. It matched for the first step and then diverged at the
  first keyed insert, because the transaction entries' digests and the retry
  fingerprint are computed over the timestamped log. That was D1. The comparison
  was first changed to the operation log's shape, which hid the divergence. D1 is
  now closed by schema 3, and the harness compares the complete token again.
- The browser check first reused one page for both lanes. A session with unsaved
  edits refuses `open_bytes` ("save the current changes before opening"), and the
  check ignored the refusal, so the workbook lane ran on the prose document. Each
  lane now gets a fresh page, and the open must succeed.
- The `.gitignore` rule for `irondocuments-rs/tests/fixtures/` is noted above. The
  existing tests that read that directory need local files that CI does not have.
  That is outside this change, and it is recorded here so it is not rediscovered.

## Running it

```text
cargo test --test cross_surface            # library, CLI, MCP against golden.json
cargo test -p irondoc-reader --test cross_surface   # reader, native
cargo test --test m1_exit_gate             # CLI and MCP tokens agree across processes
cargo test --test revision_token           # schema 3 invariants and the schema-2 legacy file
cd apps/reader && IRON_BROWSER_CHANNEL=msedge node web/test-cross-surface.mjs
```
