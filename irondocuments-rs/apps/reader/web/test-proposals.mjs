// SPDX-License-Identifier: AGPL-3.0-or-later
// The review queue in the browser. An agent proposes through the action
// protocol; the person sees each proposal with its changes, rejects one with a
// reason, sees a stale one refused, accepts one, undoes it, and reopens the
// saved copy with every resolution intact.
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
await new Promise((resolve) => server.listen(8144, "127.0.0.1", resolve));

const document = "<!doctype html><html><body>" +
  "<section><p>Alpha paragraph.</p><p>Bravo paragraph.</p></section>" +
  "</body></html>";

let browser;
try {
  browser = await chromium.launch({ channel: process.env.IRON_BROWSER_CHANNEL || "msedge" });
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2 });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  await page.goto("http://127.0.0.1:8144/web/index.html");
  await page.waitForFunction(() => window.apdf !== undefined);

  const sectionTexts = () => page.evaluate(() => window.apdf.act("get_blocks").sections.map((section) => section.blocks.map((block) => block.text)));
  const exported = () => page.evaluate(() => window.apdf.act("export", { to: "text" }).content);
  const revision = () => page.evaluate(() => JSON.stringify(window.apdf.act("get_revision").revision));
  const queue = () => page.evaluate(() => window.apdf.act("list_proposals").proposals);
  const openPanel = async () => {
    if (await page.locator("#blockEditor").isHidden()) await page.click("#editBlocks");
  };
  // An agent turns Markdown into the exact typed batch the editor previews, then
  // proposes it. The request is not applied by this call.
  const agentProposes = (markdown, rationale) => page.evaluate(({ markdown, rationale }) => {
    const state = window.apdf.act("get_blocks");
    const draft = window.apdf.act("preview_block_edit", { operation: "insert", base_revision: state.revision, markdown, after: null });
    if (draft.error) return draft;
    const request = { ...draft.request };
    delete request.idempotency_key;
    return window.apdf.act("propose_transaction", { ...request, rationale });
  }, { markdown, rationale });
  // An agent edit that moves the revision on, with no proposal involved.
  const agentEdits = (markdown) => page.evaluate((markdown) => {
    const state = window.apdf.act("get_blocks");
    const draft = window.apdf.act("preview_block_edit", { operation: "insert", base_revision: state.revision, markdown, after: null });
    const request = { ...draft.request };
    delete request.idempotency_key;
    return window.apdf.act("execute_transaction", request);
  }, markdown);

  await page.setInputFiles("#file", { name: "proposals.html", mimeType: "text/html", buffer: Buffer.from(document) });
  await page.waitForFunction(() => window.apdf.act("get_blocks").sections?.length === 1);
  const original = await sectionTexts();
  assert.deepEqual(original, [["Alpha paragraph.", "Bravo paragraph."]]);
  const startRevision = await revision();

  // 1. An agent proposes. Nothing changes; the queue holds the proposal.
  const first = await agentProposes("Proposed summary.", "Adds a summary.");
  assert.ok(first.proposal, JSON.stringify(first));
  assert.deepEqual(await sectionTexts(), original, "proposing changes no content");
  assert.equal(await revision(), startRevision, "proposing changes no revision");
  const listed = await queue();
  assert.equal(listed.length, 1);
  assert.equal(listed[0].state, "pending");
  assert.equal(listed[0].proposer_is_agent, true);

  // 2. The person sees it, with the changes it would make.
  await openPanel();
  await page.click("#refreshDraft");
  const items = page.locator("#proposalList > li");
  assert.equal(await items.count(), 1);
  assert.match(await items.first().textContent(), /Adds a summary\./);
  assert.match(await items.first().textContent(), /Pending review/);
  assert.match(await page.locator("#proposalList article").first().textContent(), /Insert block/);
  assert.match(await page.locator("#proposalList article pre").last().textContent(), /Proposed summary\./);
  assert.equal(await page.locator("#proposalEmpty").isHidden(), true);

  // 3. A rejection needs a reason. Given one, the proposal is rejected and the document is unchanged.
  await page.locator("#proposalList button", { hasText: "Reject proposal" }).click();
  assert.match(await page.locator("#status").textContent(), /needs a reason/);
  await page.locator("#proposalList input").fill("Duplicates the abstract.");
  await page.locator("#proposalList button", { hasText: "Reject proposal" }).click();
  assert.match(await page.locator("#status").textContent(), /Rejected proposal/);
  assert.match(await page.locator("#proposalList > li").first().textContent(), /Rejected because: Duplicates the abstract\./);
  assert.equal(await page.locator("#proposalList button", { hasText: "Accept proposal" }).count(), 0);
  assert.deepEqual(await sectionTexts(), original);
  assert.equal(await revision(), startRevision);

  // 4. The document moves on under a second proposal. It is shown as stale,
  //    and its accept control is disabled.
  const second = await agentProposes("Stale summary.", "Second try.");
  assert.ok(second.proposal, JSON.stringify(second));
  const moved = await agentEdits("Interloper.");
  assert.ok(moved.receipt, JSON.stringify(moved));
  await page.click("#refreshDraft");
  const stale = page.locator("#proposalList > li", { hasText: "Second try." });
  assert.match(await stale.textContent(), /Stale:/);
  assert.equal(await stale.locator("button", { hasText: "Accept proposal" }).isDisabled(), true);
  assert.match(await stale.textContent(), /not applied/);

  // 5. A third proposal, made against the current revision, is accepted. The
  //    accepted change is applied as one transaction.
  const third = await agentProposes("Accepted summary.", "Third time.");
  assert.ok(third.proposal, JSON.stringify(third));
  await page.click("#refreshDraft");
  const pending = page.locator("#proposalList > li", { hasText: "Third time." });
  await pending.locator("button", { hasText: "Accept proposal" }).click();
  assert.match(await page.locator("#status").textContent(), /Accepted proposal/);
  assert.match((await sectionTexts())[0].join("|"), /Accepted summary\./);
  assert.match(await exported(), /Accepted summary\./);
  assert.match(await page.locator("#proposalList > li", { hasText: "Third time." }).textContent(), /Accepted/);

  // 6. Undo reverses the accepted change like any transaction. The queue entry stays accepted.
  await page.click("#undoEdit");
  assert.equal((await sectionTexts())[0].join("|").includes("Accepted summary."), false);
  assert.match(await page.locator("#proposalList > li", { hasText: "Third time." }).textContent(), /Accepted/);

  // 7. Save, reopen the saved copy: every resolution is still there.
  const downloadEvent = page.waitForEvent("download");
  await page.evaluate(() => { window.showSaveFilePicker = undefined; });
  await page.click("#save");
  const download = await downloadEvent;
  const bytes = fs.readFileSync(await download.path());
  await page.click("#confirmSave");
  const reopened = await page.evaluate((bytes) => window.apdf.act("open_bytes", { bytes }), Array.from(bytes));
  assert.equal(reopened.format, "adf");
  const states = (await queue()).map((proposal) => proposal.state);
  assert.deepEqual(states, ["rejected", "stale", "accepted"]);
  const reason = (await queue())[0].reason;
  assert.equal(reason, "Duplicates the abstract.");
  // The agent's interloping edit was never undone, so it stays at the top.
  assert.deepEqual(await sectionTexts(), [["Interloper.", "Alpha paragraph.", "Bravo paragraph."]]);

  fs.mkdirSync(path.join(root, "web/.qa"), { recursive: true });
  await openPanel();
  await page.click("#refreshDraft");
  await page.locator("#proposalQueue").scrollIntoViewIfNeeded();
  await page.screenshot({ path: path.join(root, "web/.qa/proposals-phone.png") });
  assert.deepEqual(errors, []);
  console.log("OK: an agent proposes; a person rejects with a reason, sees a stale proposal refused, accepts, undoes; the queue survives save and reopen.");
} finally {
  if (browser) await browser.close();
  await new Promise((resolve) => server.close(resolve));
}
