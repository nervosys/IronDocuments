// SPDX-License-Identifier: AGPL-3.0-or-later
// Verify selecting, editing, deleting, and commenting on promoted list items
// and table cells by stable child node id in the browser reader.
import { chromium } from "playwright";
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";

const root = path.resolve(".");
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
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const { port } = server.address();
let browser;
try {
  browser = await chromium.launch({ channel: process.env.IRON_BROWSER_CHANNEL || "msedge" });
  const context = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  await page.goto(`http://127.0.0.1:${port}/web/index.html`);
  await page.waitForFunction(() => window.apdf !== undefined);

  const md = "Plan.\n\n| Region | Lead |\n|---|---|\n| north | Ana |\n| south | Bo |\n\n- milk\n- eggs\n";
  await page.setInputFiles("#file", { name: "plan.md", mimeType: "text/markdown", buffer: Buffer.from(md) });
  await page.waitForFunction(() => window.apdf.act("get_blocks").blocks?.length === 3);

  // Unpromoted document has no child buttons yet.
  await page.click("#editBlocks");
  assert.equal(await page.locator("#blockList button[data-child-kind]").count(), 0);

  // Promote the table and list with one edit each.
  const promoted = await page.evaluate(() => {
    const state = window.apdf.act("get_blocks");
    const table = state.blocks[1].id;
    const list = state.blocks[2].id;
    return window.apdf.act("execute_transaction", {
      base_revision: state.revision,
      commands: [
        { command: "edit_table_cell", target: table, row: 1, column: 1, blocks: [{ block: "paragraph", content: [{ inline: "run", text: "Ana Diaz" }] }] },
        { command: "edit_list_item", target: list, item: 0, blocks: [{ block: "paragraph", content: [{ inline: "run", text: "oat milk" }] }] },
      ],
    });
  });
  assert.equal(promoted.error, undefined, JSON.stringify(promoted));

  await page.click("#refreshDraft");
  // 6 table cells + 2 list items = 8 child buttons.
  assert.equal(await page.locator("#blockList button[data-child-kind='table_cell']").count(), 6);
  assert.equal(await page.locator("#blockList button[data-child-kind='list_item']").count(), 2);

  // Click Bo's cell button in the block list; it switches to replace mode and
  // selects Bo's exact cell node id.
  const boBtn = page.locator("#blockList button[data-child-kind='table_cell']", { hasText: "Bo" });
  const boIdRaw = await boBtn.getAttribute("data-id");
  await boBtn.click();
  assert.equal(await page.locator("#editOperation").inputValue(), "replace");
  assert.equal(await page.locator("#editTarget").inputValue(), boIdRaw);
  assert.equal(await page.locator("#editCurrent").textContent(), "Bo");

  // Preview and apply an edit to just that cell.
  await page.fill("#editMarkdown", "Bo Li");
  await page.click("#previewDraft");
  assert.match(await page.locator("#editReview").textContent(), /only the selected table cell/);
  assert.equal(await page.locator("#editReview article").count(), 1);
  await page.click("#applyDraft");

  const text = () => page.evaluate(() => window.apdf.act("export", { to: "text" }).content);
  assert.match(await text(), /Bo Li/);
  assert.match(await text(), /Ana Diaz/);

  // Re-select Bo Li's cell, then insert a row above it as an agent, refresh,
  // and verify Bo Li's cell id stays selected and follows its cell.
  await page.locator("#blockList button[data-child-kind='table_cell']", { hasText: "Bo Li" }).click();
  assert.equal(await page.locator("#editTarget").inputValue(), boIdRaw);
  const inserted = await page.evaluate(() => {
    const state = window.apdf.act("get_blocks");
    return window.apdf.act("execute_transaction", {
      base_revision: state.revision,
      commands: [{
        command: "insert_table_row",
        target: state.blocks[1].id,
        at: 1,
        cells: [
          [{ block: "paragraph", content: [{ inline: "run", text: "east" }] }],
          [{ block: "paragraph", content: [{ inline: "run", text: "Cy" }] }],
        ],
      }],
    });
  });
  assert.equal(inserted.error, undefined, JSON.stringify(inserted));
  await page.click("#refreshDraft");
  assert.equal(await page.locator("#editTarget").inputValue(), boIdRaw);
  assert.equal(await page.locator("#editCurrent").textContent(), "Bo Li");

  // Commenting with anchor=block anchors directly to the selected cell id.
  await page.selectOption("#commentAnchorMode", "block");
  await page.fill("#commentBody", "Confirm Bo Li owns south.");
  await page.click("#commentPost");
  const comments = await page.evaluate(() => window.apdf.act("list_comments").comments);
  assert.equal(comments.length, 1);
  assert.deepEqual(comments[0].anchor, { anchor_kind: "block", node: JSON.parse(boIdRaw) });

  // Selecting and deleting a promoted list item removes only that item.
  const eggsBtn = page.locator("#blockList button[data-child-kind='list_item']", { hasText: "eggs" });
  const eggsIdRaw = await eggsBtn.getAttribute("data-id");
  await eggsBtn.click();
  assert.equal(await page.locator("#editTarget").inputValue(), eggsIdRaw);
  await page.selectOption("#editOperation", "delete");
  await page.selectOption("#editTarget", eggsIdRaw);
  await page.click("#previewDraft");
  assert.equal(await page.locator("#editReview article").count(), 1);
  await page.click("#applyDraft");
  assert.match(await text(), /oat milk/);
  assert.equal((await text()).includes("eggs"), false);

  assert.deepEqual(errors, []);
  console.log("OK: web reader child selection, cell edit, row-insert survival, list delete, and cell-anchored comments.");
} finally {
  if (browser) await browser.close();
  server.closeAllConnections?.();
  await new Promise((resolve) => server.close(resolve));
}
