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
  `changed_nodes`, `changed_cells`, `warnings`, the revision head, the refusal text,
  and `log_after`, which is every operation in the log as its id, author and kind.
  Per lane: the starting view and the final view (heads, sections as id and text,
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
and the browser, for every command below. The only divergence is the raw revision
token, which is not canonical and is described under D1.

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

"Same" means the receipt fields, the revision head, the operation log's shape and
the materialized content are equal to the library's. "Log not read" means the
browser does not compare `log_after`; the native reader test does.

## Divergences

**D1. The raw revision token differs on every surface. Open.**
The token is a SHA-256 of the encoded operation log. Each surface stamps the wall
clock on the operations it writes (CLI and MCP read `SystemTime` per call, the
native reader calls `now_millis`), so one edit leaves different bytes on each
surface and on each run. Two further effects follow. A transaction entry stores
`before` and `after` digests of the timestamped log, and an idempotency record
stores a fingerprint of the request (actor, base revision and commands), so the
base token's clock dependence reaches the fingerprint too. On
WASM the reader's clock is zero (`apps/reader/src/lib.rs`), so the browser differs
further still.

Measured in one run, the first four bytes of the token after the first step were
`db35dfad` (library), `ad462365` (CLI) and `70930354` (MCP). The token differs at
every applied step on every pair of surfaces. What agrees: the revision head (the
transaction's own operation id, which is deterministic), the operation log's shape,
and every receipt and content field. A replay appends nothing, so its receipt's revision
equals the revision of the step immediately before it.

Why it is not fixed here. Making the token surface-independent means removing the
timestamps and the digests from the token, or from what the digests cover. That
changes what a revision means and changes the bytes of every stored digest, so it
is a protocol decision (`TRANSACTION_PROTOCOL.md`), not a small fix. Until it is
made, a client must not compare revision tokens across surfaces. It can compare
heads, which is what the golden file records.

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
  fingerprint are computed over the timestamped log. That is D1. The comparison
  was changed to the operation log's shape, which is clock-free and has no
  digests in it.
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
cd apps/reader && IRON_BROWSER_CHANNEL=msedge node web/test-cross-surface.mjs
```
