// SPDX-License-Identifier: AGPL-3.0-or-later
// Exercises the Agentic Template Gallery, parameterized instantiation across
// prose/spreadsheet/deck templates, theme switching, and structured export
// loss-preview cards in a real browser.
import { chromium } from "playwright";
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { requestPath, sendFile } from "../../../serve-static.cjs";

const ROOT = path.resolve(".");
const MIME = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm", ".json": "application/json" };
const PORT = 8149;
const INDEX_URL = `http://127.0.0.1:${PORT}/web/index.html`;
const SHOT_DIR = process.env.IRON_UI_SHOTS || "";

const server = http.createServer((req, res) => {
  if (req.url === "/favicon.ico") { res.writeHead(204); res.end(); return; }
  const pathname = requestPath(req, res);
  if (pathname === null) return;
  return sendFile(ROOT, pathname, MIME, res);
});
await new Promise((r) => server.listen(PORT, "127.0.0.1", r));

const browser = await chromium.launch({ channel: process.env.IRON_BROWSER_CHANNEL || "msedge", timeout: 60000 });
const errors = [];
try {
  if (SHOT_DIR) fs.mkdirSync(SHOT_DIR, { recursive: true });
  const context = await browser.newContext({ viewport: { width: 1360, height: 860 }, deviceScaleFactor: 2, colorScheme: "light" });
  const page = await context.newPage();
  page.on("pageerror", (e) => errors.push(String(e)));
  page.on("console", (m) => { if (m.type() === "error") errors.push("console: " + m.text()); });

  await page.goto(INDEX_URL, { waitUntil: "load" });
  await page.waitForFunction(() => window.apdf !== undefined, { timeout: 30000 });

  // 1. Welcome Hero & Agentic Template Gallery renders all 7 curated templates.
  await page.locator("#welcomeGallery").waitFor({ state: "visible" });
  assert.equal(await page.locator("#templateGrid .templateCard").count(), 7);
  if (SHOT_DIR) await page.screenshot({ path: path.join(SHOT_DIR, "01-welcome-gallery-light.png") });

  // 2. Manual dark theme toggle works cleanly without mutating OS preference.
  await page.click("#themeToggle");
  assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), "dark");
  if (SHOT_DIR) await page.screenshot({ path: path.join(SHOT_DIR, "02-welcome-gallery-dark.png") });
  await page.click("#themeToggle");
  assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), "light");

  // 3. Category filter chips narrow cards accurately.
  await page.click('#templateFilters button[data-kind="spreadsheet"]');
  assert.equal(await page.locator("#templateGrid .templateCard").count(), 2);
  await page.click('#templateFilters button[data-kind="all"]');
  assert.equal(await page.locator("#templateGrid .templateCard").count(), 7);

  // 4. Configure and instantiate the Executive Brief template.
  await page.click('.templateCard[data-template-id="exec_brief"] button');
  await page.locator("#templateDialog").waitFor({ state: "visible" });
  await page.fill('#templateParamFields input[name="title"]', "Q3 AI Platform Strategy");
  await page.selectOption('#templateParamFields select[name="audience"]', "Board");
  if (SHOT_DIR) await page.screenshot({ path: path.join(SHOT_DIR, "03-template-dialog.png") });
  await page.click("#templateCreate");

  await page.waitForFunction(() => document.getElementById("welcomeGallery").hidden);
  assert.match(await page.locator("#status").textContent(), /Q3 AI Platform Strategy/);
  const blocks = await page.evaluate(() => window.apdf.act("get_blocks"));
  assert.ok(blocks.blocks.length >= 10);
  if (SHOT_DIR) await page.screenshot({ path: path.join(SHOT_DIR, "04-rendered-brief.png") });

  // 5. Stage an agent proposal and verify the Block Editor + Proposal Queue + badge.
  const proposal = await page.evaluate(() => {
    const state = window.apdf.act("get_blocks");
    return window.apdf.act("propose_transaction", {
      base_revision: state.revision,
      rationale: "Add executive risk summary backed by verified metrics",
      commands: [{ command: "insert_block", after: state.blocks[0].id, block: { block: "paragraph", content: [{ inline: "run", text: "Key takeaway: latency dropped 42% after chunked storage rollout." }] } }],
    });
  });
  assert.ok(!proposal.error, JSON.stringify(proposal));
  await page.click("#editBlocks");
  await page.locator("#proposalList li").first().waitFor({ state: "visible" });
  assert.equal(await page.locator("#proposalBadge").textContent(), "1");
  if (SHOT_DIR) await page.screenshot({ path: path.join(SHOT_DIR, "05-editor-and-proposals.png") });

  // 6. Creating another document while dirty is refused cleanly in the modal,
  //    then succeeds once changes are saved/acknowledged.
  await page.click("#templatesOpen");
  await page.locator("#templateDialog").waitFor({ state: "visible" });
  await page.selectOption("#templateSwitch", "budget_model");
  await page.fill('#templateParamFields input[name="headcount"]', "15");
  await page.click("#templateCreate");
  await page.locator("#templateDialogError").waitFor({ state: "visible" });
  assert.match(await page.locator("#templateDialogError").textContent(), /save the current changes/);

  await page.evaluate(() => {
    const snap = window.apdf.act("prepare_save");
    window.apdf.act("acknowledge_save", { token: snap.token });
  });
  await page.click("#templateCreate");
  await page.locator("#cellEditor").waitFor({ state: "visible" });
  assert.equal(await page.locator("#proposalBadge").isHidden(), true);
  const b5 = await page.evaluate(() => window.apdf.act("get_cell_region", { sheet: 0, row: 4, column: 1, rows: 1, columns: 1 }));
  assert.equal(b5.cells[0].value.value, 480000);
  if (SHOT_DIR) await page.screenshot({ path: path.join(SHOT_DIR, "06-budget-spreadsheet.png") });

  // 7. Export dialog live loss-preview shows structured warning/info badges for CSV and blocking for DOCX.
  await page.click("#exportOpen");
  await page.locator("#exportDialog").waitFor({ state: "visible" });
  await page.selectOption("#exportFormat", "csv");
  await page.locator("#exportLosses .loss-warning").first().waitFor({ state: "visible" });
  const csvLosses = await page.locator("#exportLosses li").allTextContents();
  assert.ok(csvLosses.some((t) => t.includes("formula cell")));
  if (SHOT_DIR) await page.screenshot({ path: path.join(SHOT_DIR, "07-export-loss-preview.png") });
  await page.click("#exportClose");

  // 8. Pitch Deck template instantiates 5 slides and previews PPTX export as deliverable.
  const deck = await page.evaluate(() => window.apdf.act("create_from_template", { template_id: "pitch_deck" }));
  assert.ok(!deck.error, JSON.stringify(deck));
  assert.equal(deck.slots.length, 5);
  const pptxPreview = await page.evaluate(() => window.apdf.act("preview_export", { to: "pptx" }));
  assert.equal(pptxPreview.deliverable, true);

  assert.deepEqual(errors, []);
  console.log("OK: Agentic Template Gallery, theme toggle, proposal queue badge, live formulas, and structured export loss preview passed.");
} finally {
  await browser.close();
  server.close();
}
