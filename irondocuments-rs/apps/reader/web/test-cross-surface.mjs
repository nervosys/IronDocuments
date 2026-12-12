// SPDX-License-Identifier: AGPL-3.0-or-later
// The web build's share of cross-surface equivalence. The same scenario the
// Rust tests run (tests/cross_surface/scenario.json) is applied through
// `window.apdf.act("execute_transaction", ...)` in the browser, and the receipts,
// complete revision tokens and materialized content are compared with golden.json.
//
// The browser cannot read the operation log, so the per-step `log_after` field
// is not compared here; the Rust reader test compares it. Everything else in the
// golden file is compared. Placeholders are resolved here the same way
// tests/support/scenario.rs resolves them. The same file also checks verify by
// node against tests/cross_surface/verify_golden.json.
import { chromium } from "playwright";
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";

const root = path.resolve(".");
const fixtures = path.resolve(root, "../../tests/cross_surface");
const mime = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm" };
const server = http.createServer((request, response) => {
  if (request.url === "/favicon.ico") { response.writeHead(204); response.end(); return; }
  const file = path.resolve(root, `.${decodeURIComponent(request.url.split("?")[0])}`);
  if (!file.startsWith(root + path.sep)) { response.writeHead(403); response.end(); return; }
  fs.readFile(file, (error, data) => {
    response.writeHead(error ? 404 : 200, { "Content-Type": mime[path.extname(file)] || "application/octet-stream" });
    response.end(error ? "not found" : data);
  });
});
await new Promise((resolve) => server.listen(8147, "127.0.0.1", resolve));

const scenario = JSON.parse(fs.readFileSync(path.join(fixtures, "scenario.json"), "utf8"));
const golden = JSON.parse(fs.readFileSync(path.join(fixtures, "golden.json"), "utf8"));

// Mirrors `resolve` in tests/support/scenario.rs.
function resolve(value, context) {
  if (typeof value === "string") {
    if (value === "$start") return context.startRevision;
    if (value === "$chain") return context.chain;
    if (value.startsWith("$node:")) {
      const [section, block] = value.slice(6).split(".").map(Number);
      return context.nodes[section][block];
    }
    if (value.startsWith("$tx:")) return context.transactions[value.slice(4)];
    return value;
  }
  if (Array.isArray(value)) return value.map((item) => resolve(item, context));
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, resolve(item, context)]));
  }
  return value;
}

// The canonical view, as tests/support/scenario.rs builds it from get_blocks
// and get_workbook.
const viewOf = (page) => page.evaluate(() => {
  const blocks = window.apdf.act("get_blocks");
  const workbook = window.apdf.act("get_workbook");
  return {
    revision: blocks.revision,
    sections: blocks.sections.map((section) => ({
      section: section.section,
      blocks: section.blocks.map((block) => ({ id: block.id, text: block.text })),
    })),
    workbook: workbook.error ? null : workbook.workbook,
  };
});

// The golden file's per-step fields, without the log, which the browser cannot see.
const withoutLog = (step) => {
  const { log_after: _ignored, ...rest } = step;
  return rest;
};

let browser;
try {
  browser = await chromium.launch({ channel: process.env.IRON_BROWSER_CHANNEL || "msedge" });
  const errors = [];
  const context = await browser.newContext();
  // The golden steps were made as replica 0 (actors 1 and 2), as the library,
  // CLI and MCP lanes make them under cargo's IRONDOC_REPLICA=0. Pin the page
  // to the same replica before it starts, or it mints its own and every
  // operation id differs.
  await context.addInitScript(() => {
    try { localStorage.setItem("irondoc.replica", "0"); } catch {}
  });
  // A fresh page for each lane: a session with unsaved edits refuses to open
  // another document, so one page cannot run both lanes.
  const freshPage = async () => {
    const page = await context.newPage();
    page.on("pageerror", (error) => errors.push(String(error)));
    await page.goto("http://127.0.0.1:8147/web/index.html");
    await page.waitForFunction(() => window.apdf !== undefined);
    return page;
  };

  for (const lane of ["prose", "workbook"]) {
    const page = await freshPage();
    const spec = scenario[lane];
    const bytes = [...fs.readFileSync(path.join(fixtures, spec.start))];
    const name = path.basename(spec.start);
    const opened = await page.evaluate(({ bytes, name }) => window.apdf.act("open_bytes", { bytes, name }), { bytes, name });
    assert.equal(opened.error, undefined, `${lane}: open_bytes refused: ${opened.error}`);
    const start = await viewOf(page);
    // The start revision is the full token, as get_blocks reports it.
    const startRevision = await page.evaluate(() => window.apdf.act("get_blocks").revision);
    const context = {
      chain: startRevision,
      startRevision,
      nodes: start.sections.map((section) => section.blocks.map((block) => block.id)),
      transactions: {},
    };

    const sent = new Map();
    const steps = [];
    for (const step of spec.steps) {
      const request = step.replay_of !== undefined
        ? sent.get(step.replay_of)
        : resolve(step.request, context);
      sent.set(step.name, request);
      // The token before this step is the chain's; a step that does not apply
      // must leave the live token exactly there.
      const before = context.chain;
      const response = await page.evaluate((req) => window.apdf.act("execute_transaction", req), request);
      const live = await page.evaluate(() => window.apdf.act("get_blocks").revision);
      if (response.error !== undefined) {
        assert.deepEqual(live, before, `${lane}/${step.name}: a refused command changed the revision`);
        steps.push({ step: step.name, status: "refused", because: response.because, revision: live });
        continue;
      }
      const receipt = response.receipt;
      assert.deepEqual(receipt.revision, live, `${lane}/${step.name}: receipt revision is not the live revision`);
      if (receipt.replayed === true) {
        assert.deepEqual(live, before, `${lane}/${step.name}: a replay changed the revision`);
      }
      steps.push({
        step: step.name,
        status: "applied",
        replayed: receipt.replayed,
        transaction: receipt.transaction,
        operations: receipt.operations,
        changed_nodes: receipt.changed_nodes,
        changed_cells: receipt.changed_cells,
        warnings: receipt.warnings,
        revision: live,
      });
      context.chain = receipt.revision;
      context.transactions[step.name] = receipt.transaction;
    }
    const final = await viewOf(page);

    const expected = golden[lane];
    assert.deepEqual(steps, expected.steps.map(withoutLog), `${lane}: browser steps differ from golden.json`);
    assert.deepEqual(start, expected.start, `${lane}: starting view differs from golden.json`);
    assert.deepEqual(final, expected.final, `${lane}: final content differs from golden.json`);
    await page.close();
    console.log(`OK: ${lane} lane matches golden.json (${steps.length} steps).`);
  }

  // Review the same MCP proposal the CLI and desktop reader accept.
  {
    const expected = JSON.parse(fs.readFileSync(path.join(fixtures, "accept_golden.json"), "utf8"));
    const page = await freshPage();
    await page.setInputFiles("#file", path.join(fixtures, "proposed.adf"));
    await page.waitForFunction(() => window.apdf.act("list_proposals").proposals?.length === 1);
    const before = await viewOf(page);
    const refusal = await page.evaluate((proposal) => window.apdf.act("accept_proposal", { proposal }), expected.proposal);
    assert.ok(refusal.error, "The browser's agent entry point must not accept proposals");
    assert.deepEqual(await viewOf(page), before, "A refused review changed the document");
    await page.click("#editBlocks");
    const label = `Accept proposal ${expected.proposal.counter}:${expected.proposal.actor}`;
    await page.getByRole("button", { name: label, exact: true }).click();
    const accepted = await viewOf(page);
    assert.deepEqual(accepted.revision, expected.revision);
    assert.deepEqual(accepted.sections, expected.sections);
    await page.close();
    console.log("OK: browser review matches accept_golden.json.");
  }

  // Verification by node: the same file and cases the Rust tests hold to
  // tests/cross_surface/verify_golden.json. A case that names another file
  // opens it first; verify changes nothing, so a session can answer them all.
  const verifyGolden = JSON.parse(fs.readFileSync(path.join(fixtures, "verify_golden.json"), "utf8"));
  {
    const page = await freshPage();
    let current = null;
    const openFile = async (name) => {
      const bytes = [...fs.readFileSync(path.join(fixtures, name))];
      const opened = await page.evaluate(({ bytes, name }) => window.apdf.act("open_bytes", { bytes, name }), { bytes, name });
      assert.equal(opened.error, undefined, `${name}: open_bytes refused: ${opened.error}`);
      current = name;
    };
    await openFile(verifyGolden.file);
    const hits = await page.evaluate((query) => window.apdf.act("search", { query }), verifyGolden.search.query);
    assert.deepEqual(hits.hits[0].node, verifyGolden.search.node, `search names a different node: ${JSON.stringify(hits)}`);
    for (const c of verifyGolden.cases) {
      if (c.file !== current) await openFile(c.file);
      const answer = await page.evaluate(({ text, node }) => window.apdf.act("verify", { text, node }), { text: c.text, node: c.node });
      if (c.refused !== undefined) {
        assert.notEqual(answer.error, undefined, `${c.name}: browser answered instead of refusing`);
        assert.ok(answer.error.includes(c.refused), `${c.name}: refused with ${answer.error}`);
      } else {
        assert.equal(answer.error, undefined, `${c.name}: browser refused: ${answer.error}`);
        assert.deepEqual(answer, c.verdict, `${c.name}: browser verdict differs from verify_golden.json`);
      }
    }
    await page.close();
    console.log(`OK: browser verify matches verify_golden.json (${verifyGolden.cases.length} cases).`);
  }

  assert.deepEqual(errors, []);
  console.log("OK: the browser's act('execute_transaction') reproduces the cross-surface golden result.");
} finally {
  if (browser) await browser.close();
  await new Promise((resolve) => server.close(resolve));
}
