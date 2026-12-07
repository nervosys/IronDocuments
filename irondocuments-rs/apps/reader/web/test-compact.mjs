// SPDX-License-Identifier: AGPL-3.0-or-later
// "Compact history…": confirm, then a create-only download of a compacted copy.
// The open document keeps its full history; the copy opens with the same
// content and a shorter history.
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
await new Promise((resolve) => server.listen(8155, "127.0.0.1", resolve));
let browser;
try {
  browser = await chromium.launch({ channel: process.env.IRON_BROWSER_CHANNEL || "msedge" });
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, acceptDownloads: true });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  let downloads = 0;
  page.on("download", () => { downloads += 1; });
  await page.goto("http://127.0.0.1:8155/web/index.html");
  await page.waitForFunction(() => window.apdf !== undefined);
  await page.setInputFiles("#file", { name: "compact.md", mimeType: "text/markdown", buffer: Buffer.from("# Report\n\nOriginal paragraph.\n") });
  await page.waitForFunction(() => window.apdf.act("get_blocks").blocks?.length === 2);

  const text = () => page.evaluate(() => window.apdf.act("export", { to: "text" }).content);
  const revision = () => page.evaluate(() => JSON.stringify(window.apdf.act("get_revision").revision));
  const paragraph = await page.evaluate(() => JSON.stringify(window.apdf.act("get_blocks").blocks.find((block) => block.text === "Original paragraph.").id));
  const edit = (words) => page.evaluate(([target, words]) => window.apdf.act("replace_block", { target: JSON.parse(target), markdown: words }), [paragraph, words]);

  // Cancelling the confirm writes nothing and changes nothing.
  for (let index = 0; index < 3; index += 1) await edit(`Edit ${index}.`);
  const beforeCancel = await revision();
  page.once("dialog", (dialog) => dialog.dismiss());
  await page.click("#compactHistory");
  assert.match(await page.locator("#status").textContent(), /Compaction cancelled/);
  assert.equal(downloads, 0, "a cancelled compaction writes nothing");
  assert.equal(await revision(), beforeCancel);

  // Accepting with no more than the kept transactions reports that nothing needed compacting.
  page.once("dialog", (dialog) => dialog.accept());
  await page.click("#compactHistory");
  assert.match(await page.locator("#status").textContent(), /Nothing to compact/);
  assert.equal(downloads, 0, "nothing to compact writes nothing");

  // More than the default 50 kept transactions: accepting writes one copy.
  for (let index = 3; index < 60; index += 1) await edit(`Edit ${index}.`);
  const before = { text: await text(), revision: await revision(), history: await page.evaluate(() => window.apdf.act("get_blocks").history.length) };
  assert.ok(before.history > 50, `the history holds ${before.history} entries`);

  const [download] = await Promise.all([
    page.waitForEvent("download"),
    (async () => {
      page.once("dialog", (dialog) => dialog.accept());
      await page.click("#compactHistory");
    })(),
  ]);
  assert.equal(download.suggestedFilename(), "document.compacted.adf");
  assert.match(await page.locator("#status").textContent(), /Compacted copy ready/);

  // The open document is unchanged: same text, same revision, same history.
  assert.equal(await text(), before.text);
  assert.equal(await revision(), before.revision);
  assert.equal(await page.evaluate(() => window.apdf.act("get_blocks").history.length), before.history);

  // The copy is a real ADF file. A second page opens it with the same content and a shorter history.
  const copyPath = await download.path();
  const copy = fs.readFileSync(copyPath);
  const second = await context.newPage();
  second.on("pageerror", (error) => errors.push(String(error)));
  await second.goto("http://127.0.0.1:8155/web/index.html");
  await second.waitForFunction(() => window.apdf !== undefined);
  const opened = await second.evaluate((bytes) => window.apdf.act("open_bytes", { bytes, name: "document.compacted.adf" }), Array.from(copy));
  assert.equal(opened.error, undefined, JSON.stringify(opened));
  const copyText = await second.evaluate(() => window.apdf.act("export", { to: "text" }).content);
  assert.equal(copyText, before.text, "the copy says what the document says");
  const copyHistory = await second.evaluate(() => window.apdf.act("get_blocks").history.length);
  assert.ok(copyHistory < before.history, `the copy's history (${copyHistory}) is shorter than ${before.history}`);
  await second.close();

  assert.deepEqual(errors, []);
  console.log(`OK: cancel writes nothing; accept writes one create-only copy of ${copy.length} bytes; the open document keeps ${before.history} history entries and the copy keeps ${copyHistory}.`);
} finally {
  if (browser) await browser.close();
  await new Promise((resolve) => server.close(resolve));
}
