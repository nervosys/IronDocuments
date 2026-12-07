// SPDX-License-Identifier: AGPL-3.0-or-later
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
await new Promise((resolve) => server.listen(8139, "127.0.0.1", resolve));
let browser;
try {
  browser = await chromium.launch({ channel: process.env.IRON_BROWSER_CHANNEL || "msedge" });
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2 });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  await page.goto("http://127.0.0.1:8139/web/index.html");
  await page.waitForFunction(() => window.apdf !== undefined);
  await page.setInputFiles("#file", { name: "review.md", mimeType: "text/markdown", buffer: Buffer.from("# Report\n\nOriginal paragraph.\n") });
  await page.waitForFunction(() => window.apdf.act("get_blocks").blocks?.length === 2);
  const revision = () => page.evaluate(() => window.apdf.act("get_revision").revision);
  const text = () => page.evaluate(() => window.apdf.act("export", { to: "text" }).content);
  await page.click("#editBlocks");
  await page.fill("#editMarkdown", "## Human heading\n\nHuman paragraph");
  const before = await revision();
  await page.click("#previewDraft");
  assert.equal(await page.locator("#editReview article").count(), 2);
  assert.deepEqual(await revision(), before);
  assert.equal(await page.evaluate(() => window.apdf.isDirty()), false);
  assert.equal((await text()).includes("Human paragraph"), false);
  const refused = await page.evaluate(() => window.apdf.act("create", { kind: "document" }));
  assert.match(refused.error, /discard.*draft/);
  await page.click("#applyDraft");
  assert.match(await text(), /Human paragraph/);
  assert.equal(await page.evaluate(() => window.apdf.act("get_blocks").blocks.find((block) => block.text === "Human heading").by_agent), false);
  await page.click("#undoEdit");
  assert.equal((await text()).includes("Human heading"), false);
  await page.click("#redoEdit");
  assert.match(await text(), /Human heading/);

  // Editing fields invalidates previews. External edits preserve the draft and
  // make commit refuse the captured revision rather than silently rebasing.
  await page.selectOption("#editOperation", "replace");
  const target = await page.evaluate(() => JSON.stringify(window.apdf.act("get_blocks").blocks.find((block) => block.text === "Human paragraph").id));
  await page.selectOption("#editTarget", target);
  await page.fill("#editMarkdown", "**Replacement paragraph**");
  await page.click("#previewDraft");
  assert.match(await page.locator("#editReview").textContent(), /entire block/);
  fs.mkdirSync(path.join(root, "web/.qa"), { recursive: true });
  await page.locator("#editReview").scrollIntoViewIfNeeded();
  await page.screenshot({ path: path.join(root, "web/.qa/block-review-phone.png") });
  await page.evaluate(() => window.apdf.act("insert_block", { markdown: "Concurrent agent edit" }));
  await page.click("#applyDraft");
  assert.match(await page.locator("#status").textContent(), /revision/);
  assert.equal(await page.locator("#editMarkdown").inputValue(), "**Replacement paragraph**");
  assert.equal((await text()).includes("Replacement paragraph"), false);
  await page.click("#refreshDraft");
  await page.click("#previewDraft");
  await page.click("#applyDraft");
  assert.match(await text(), /Replacement paragraph/);
  assert.match(await text(), /Concurrent agent edit/);

  await page.selectOption("#editOperation", "replace");
  await page.selectOption("#editTarget", target);
  await page.fill("#editMarkdown", "First\n\nSecond");
  const unchanged = await revision();
  await page.click("#previewDraft");
  assert.match(await page.locator("#status").textContent(), /exactly one/);
  assert.equal(await page.locator("#applyDraft").isDisabled(), true);
  assert.deepEqual(await revision(), unchanged);
  await page.click("#discardDraft");
  assert.deepEqual(await revision(), unchanged);

  // Review text cannot create executable HTML; edits to draft fields must
  // invalidate an earlier preview before apply is available again.
  await page.fill("#editMarkdown", "Literal <img src=x onerror=window.__unsafe=1> & text");
  await page.click("#previewDraft");
  assert.equal(await page.locator("#editReview img").count(), 0);
  assert.equal(await page.evaluate(() => window.__unsafe), undefined);
  await page.fill("#editMarkdown", "Changed after preview");
  assert.equal(await page.locator("#applyDraft").isDisabled(), true);
  await page.click("#discardDraft");

  // Delete/undo and confirmed download reopen preserve the same native history.
  await page.selectOption("#editOperation", "delete");
  await page.selectOption("#editTarget", target);
  await page.click("#previewDraft");
  await page.click("#applyDraft");
  assert.equal((await text()).includes("Replacement paragraph"), false);
  await page.click("#undoEdit");
  assert.match(await text(), /Replacement paragraph/);
  const downloadEvent = page.waitForEvent("download");
  await page.evaluate(() => { window.showSaveFilePicker = undefined; });
  await page.click("#save");
  const download = await downloadEvent;
  const bytes = fs.readFileSync(await download.path());
  await page.click("#confirmSave");
  const reopened = await page.evaluate((bytes) => window.apdf.act("open_bytes", { bytes }), Array.from(bytes));
  assert.equal(reopened.format, "adf");
  assert.match(await text(), /Replacement paragraph/);
  assert.equal(await page.evaluate(() => window.apdf.act("get_blocks").blocks.find((block) => block.text === "Replacement paragraph").by_agent), false);

  await page.click("#newDocument");
  await page.waitForFunction(() => !document.getElementById("blockEditor").hidden);
  assert.equal(await page.evaluate(() => window.apdf.act("get_blocks").blocks.length), 0);
  // Exercise review summary treatment of explicit hidden content and styles.
  const hidden = await page.evaluate(async () => {
    const { describeBlock } = await import("./editor.js");
    return describeBlock({ block: "paragraph", content: [{ inline: "run", text: "Hidden evidence", style: { hidden: true, bold: true } }] });
  });
  assert.match(hidden, /Hidden text.*Hidden evidence.*bold/);
  fs.mkdirSync(path.join(root, "web/.qa"), { recursive: true });
  await page.screenshot({ path: path.join(root, "web/.qa/block-editor-phone.png") });
  assert.deepEqual(errors, []);
  console.log("OK: human drafts, preview/apply/discard, stale revision refusal, undo/redo, attribution and native reopen.");
} finally {
  if (browser) await browser.close();
  await new Promise((resolve) => server.close(resolve));
}
