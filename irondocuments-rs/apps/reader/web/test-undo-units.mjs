// SPDX-License-Identifier: AGPL-3.0-or-later
// Typing through the block editor's apply path shares one undo unit: one Undo
// click reverts every apply, and one Redo click restores the last one.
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
await new Promise((resolve) => server.listen(8140, "127.0.0.1", resolve));
let browser;
try {
  browser = await chromium.launch({ channel: process.env.IRON_BROWSER_CHANNEL || "msedge" });
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2 });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  await page.goto("http://127.0.0.1:8140/web/index.html");
  await page.waitForFunction(() => window.apdf !== undefined);
  await page.setInputFiles("#file", { name: "typing.md", mimeType: "text/markdown", buffer: Buffer.from("# Report\n\nOriginal paragraph.\n") });
  await page.waitForFunction(() => window.apdf.act("get_blocks").blocks?.length === 2);
  const text = () => page.evaluate(() => window.apdf.act("export", { to: "text" }).content);
  const target = await page.evaluate(() => JSON.stringify(window.apdf.act("get_blocks").blocks.find((block) => block.text === "Original paragraph.").id));

  // Four applies of one block, each through the draft preview and apply path.
  // Applying resets the operation to insert, so the replace is selected again each time.
  await page.click("#editBlocks");
  const typed = ["Typed one", "Typed two", "Typed three", "Typed four"];
  for (const words of typed) {
    await page.selectOption("#editOperation", "replace");
    await page.selectOption("#editTarget", target);
    await page.fill("#editMarkdown", words);
    await page.click("#previewDraft");
    await page.click("#applyDraft");
    await page.waitForFunction((words) => window.apdf.act("export", { to: "text" }).content.includes(words), words);
  }

  // The four applies are one undo unit: every edit names the same unit.
  const edits = await page.evaluate(() => window.apdf.act("get_blocks").history.filter((item) => item.action.action === "edit"));
  const typedEdits = edits.slice(-typed.length);
  assert.equal(typedEdits.length, typed.length);
  assert.ok(typedEdits.every((item) => item.unit && JSON.stringify(item.unit) === JSON.stringify(typedEdits[0].unit)), "one unit for the run");
  assert.match(await text(), /Typed four/);

  // One Undo click reverts the whole unit to the imported paragraph.
  await page.click("#undoEdit");
  const afterUndo = await text();
  assert.match(afterUndo, /Original paragraph\./);
  assert.equal(afterUndo.includes("Typed"), false, "no intermediate text remains");
  assert.match(await page.locator("#status").textContent(), /Undid a transaction/);

  // One Redo click restores the last typed text.
  await page.click("#redoEdit");
  const afterRedo = await text();
  assert.match(afterRedo, /Typed four/);
  assert.equal(afterRedo.includes("Original paragraph."), false);

  // The head of the unit answers the read-only conflict query: nothing else touched it.
  const head = typedEdits[typedEdits.length - 1].id;
  const report = await page.evaluate((head) => window.apdf.act("history_conflicts", { transaction: head }), head);
  assert.equal(report.undoable, true, JSON.stringify(report));
  assert.deepEqual(report.conflicts, []);

  assert.deepEqual(errors, []);
  console.log("OK: four typed applies share one undo unit; one Undo reverts it and one Redo restores it.");
} finally {
  if (browser) await browser.close();
  await new Promise((resolve) => server.close(resolve));
}
