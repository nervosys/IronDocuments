// SPDX-License-Identifier: AGPL-3.0-or-later
// Every prose section, not only the first, is listed, edited, undone, saved
// and reopened through the same edit panel. A section empty at import is read
// only, and says why.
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
await new Promise((resolve) => server.listen(8143, "127.0.0.1", resolve));

const threeSections = "<!doctype html><html><body>" +
  "<section><p>Alpha paragraph.</p></section>" +
  "<section><p>Bravo paragraph.</p></section>" +
  "<section><p>Charlie paragraph.</p></section>" +
  "</body></html>";
// The middle section is empty at import, so it has no blocks in the history.
const emptyMiddle = "<!doctype html><html><body>" +
  "<section><p>Alpha paragraph.</p></section>" +
  "<section></section>" +
  "<section><p>Charlie paragraph.</p></section>" +
  "</body></html>";
const READ_ONLY_REASON = "that section has no blocks in this document's history and cannot take edits";

let browser;
try {
  browser = await chromium.launch({ channel: process.env.IRON_BROWSER_CHANNEL || "msedge" });
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2 });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  await page.goto("http://127.0.0.1:8143/web/index.html");
  await page.waitForFunction(() => window.apdf !== undefined);

  const sectionTexts = () => page.evaluate(() => window.apdf.act("get_blocks").sections.map((section) => section.blocks.map((block) => block.text)));
  const exported = () => page.evaluate(() => window.apdf.act("export", { to: "text" }).content);
  const openPanel = async () => {
    if (await page.locator("#blockEditor").isHidden()) await page.click("#editBlocks");
  };
  const previewAndApply = async () => {
    await page.click("#previewDraft");
    assert.ok((await page.locator("#editReview article").count()) >= 1, "preview lists the proposed change");
    await page.click("#applyDraft");
  };

  await page.setInputFiles("#file", { name: "sections.html", mimeType: "text/html", buffer: Buffer.from(threeSections) });
  await page.waitForFunction(() => window.apdf.act("get_blocks").sections?.length === 3);
  assert.deepEqual(await sectionTexts(), [["Alpha paragraph."], ["Bravo paragraph."], ["Charlie paragraph."]]);
  assert.equal(await page.evaluate(() => window.apdf.act("get_blocks").sections.every((section) => section.editable)), true);

  // The panel lists each section in order, under its own labelled region.
  await openPanel();
  const regions = page.locator("#blockList section[aria-labelledby]");
  assert.equal(await regions.count(), 3);
  assert.deepEqual(await page.locator("#blockList h3").allTextContents(), ["Section 1 of 3", "Section 2 of 3", "Section 3 of 3"]);
  assert.equal(await page.locator("#blockList p").count(), 0, "no read-only note on an editable section");

  // Select a block in section 3 from the list, then replace it.
  await regions.nth(2).locator("button", { hasText: "Charlie paragraph." }).click();
  assert.match(await page.locator("#editCurrent").textContent(), /Charlie paragraph/);
  assert.equal(await regions.nth(2).locator("button").first().getAttribute("aria-pressed"), "true");
  await page.selectOption("#editOperation", "replace");
  assert.match(await page.locator("#editTargetLabel").textContent(), /Target block/);
  await page.fill("#editMarkdown", "Charlie revised");
  await previewAndApply();
  assert.match(await exported(), /Charlie revised/);
  assert.deepEqual((await sectionTexts())[2], ["Charlie revised"]);
  assert.deepEqual((await sectionTexts())[1], ["Bravo paragraph."], "the other sections are untouched");

  // Undo restores section 3; redo applies it again.
  await page.click("#undoEdit");
  assert.match(await exported(), /Charlie paragraph/);
  assert.equal((await exported()).includes("Charlie revised"), false);
  await page.click("#redoEdit");
  assert.match(await exported(), /Charlie revised/);

  // Insert at the beginning of section 2, chosen by section rather than anchor.
  await openPanel();
  await page.selectOption("#editOperation", "insert");
  const startOfTwo = page.locator("#editTarget option", { hasText: "Beginning of section 2" });
  assert.equal(await startOfTwo.count(), 1);
  await page.selectOption("#editTarget", await startOfTwo.getAttribute("value"));
  await page.fill("#editMarkdown", "Opening of two.");
  await previewAndApply();
  assert.deepEqual((await sectionTexts())[1], ["Opening of two.", "Bravo paragraph."]);

  // Insert after an anchor in section 3 by picking that block: the anchor decides.
  await page.selectOption("#editOperation", "insert");
  await page.locator("#blockList section").nth(2).locator("button", { hasText: "Charlie revised" }).click();
  await page.fill("#editMarkdown", "Closing of three.");
  await previewAndApply();
  assert.deepEqual((await sectionTexts())[2], ["Charlie revised", "Closing of three."]);

  // Delete a block in section 2 from the list.
  await openPanel();
  await page.selectOption("#editOperation", "delete");
  await page.locator("#blockList section").nth(1).locator("button", { hasText: "Bravo paragraph." }).click();
  await previewAndApply();
  assert.deepEqual((await sectionTexts())[1], ["Opening of two."]);
  await page.click("#undoEdit");
  assert.deepEqual((await sectionTexts())[1], ["Opening of two.", "Bravo paragraph."]);

  // Keyboard: a block button is focusable and Enter selects it.
  await openPanel();
  await page.selectOption("#editOperation", "replace");
  await regions.nth(0).locator("button").first().focus();
  await page.keyboard.press("Enter");
  assert.match(await page.locator("#status").textContent(), /Selected block 1 in section 1/);
  assert.equal(await regions.nth(0).locator("button").first().getAttribute("aria-pressed"), "true");

  // Save, then reopen the saved native copy: every section comes back.
  const downloadEvent = page.waitForEvent("download");
  await page.evaluate(() => { window.showSaveFilePicker = undefined; });
  await page.click("#save");
  const download = await downloadEvent;
  const bytes = fs.readFileSync(await download.path());
  await page.click("#confirmSave");
  const expected = await sectionTexts();
  const reopened = await page.evaluate((bytes) => window.apdf.act("open_bytes", { bytes }), Array.from(bytes));
  assert.equal(reopened.format, "adf");
  assert.deepEqual(await sectionTexts(), expected);
  assert.match(await exported(), /Closing of three\./);
  assert.match(await exported(), /Opening of two\./);
  assert.equal(await page.evaluate(() => window.apdf.act("get_blocks").sections.every((section) => section.editable)), true);

  // A section that was empty at import is shown read only, with the core's reason.
  await page.setInputFiles("#file", { name: "gap.html", mimeType: "text/html", buffer: Buffer.from(emptyMiddle) });
  await page.waitForFunction(() => window.apdf.act("get_blocks").sections?.length === 3);
  await openPanel();
  assert.equal(await regions.count(), 3);
  assert.match(await regions.nth(1).locator("h3").textContent(), /read-only/);
  assert.equal(await regions.nth(1).locator("p").textContent(), `Read-only: ${READ_ONLY_REASON}`);
  assert.equal(await regions.nth(1).locator("button").count(), 0);
  assert.equal(await page.locator("#editTarget option", { hasText: "Beginning of section 2" }).count(), 0);
  assert.equal(await page.locator("#editTarget option", { hasText: "Beginning of section 3" }).count(), 1);
  // Its neighbours still take edits.
  await page.selectOption("#editOperation", "insert");
  await page.selectOption("#editTarget", await page.locator("#editTarget option", { hasText: "Beginning of section 3" }).getAttribute("value"));
  await page.fill("#editMarkdown", "Opening of three.");
  await previewAndApply();
  assert.deepEqual(await sectionTexts(), [["Alpha paragraph."], [], ["Opening of three.", "Charlie paragraph."]]);

  fs.mkdirSync(path.join(root, "web/.qa"), { recursive: true });
  await regions.nth(1).scrollIntoViewIfNeeded();
  await page.screenshot({ path: path.join(root, "web/.qa/sections-phone.png") });
  assert.deepEqual(errors, []);
  console.log("OK: every prose section lists, edits, undoes, saves and reopens; empty-at-import sections are read only.");
} finally {
  if (browser) await browser.close();
  await new Promise((resolve) => server.close(resolve));
}
