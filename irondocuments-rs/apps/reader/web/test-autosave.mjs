// SPDX-License-Identifier: AGPL-3.0-or-later
// Browser autosave, end to end: a mocked File System Access handle stands in
// for the disk, so failures and lost permission can be injected exactly. Run
// from apps/reader: IRON_BROWSER_CHANNEL=msedge node web/test-autosave.mjs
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
await new Promise((resolve) => server.listen(8142, "127.0.0.1", resolve));
const url = "http://127.0.0.1:8142/web/index.html";

// Installed in every page before its scripts run. `window.__disk` is the file
// behind the handle: bytes appear only when a write closes successfully.
function installDisk() {
  const disk = {
    bytes: null, attempts: 0, writes: 0, closed: 0, aborted: 0,
    failWrites: 0, permission: "granted", requestResult: "granted", requestCalls: 0,
  };
  window.__disk = disk;
  window.__handleFor = (name) => ({
    name,
    async queryPermission() { return disk.permission; },
    async requestPermission() {
      disk.requestCalls += 1;
      if (disk.requestResult === "granted") disk.permission = "granted";
      return disk.requestResult;
    },
    async getFile() { return new File([disk.bytes ?? new Uint8Array()], name, { type: "application/octet-stream" }); },
    async createWritable() {
      disk.attempts += 1;
      if (disk.permission !== "granted") throw new DOMException("write access was removed", "NotAllowedError");
      let staged = null;
      return {
        async write(bytes) {
          disk.writes += 1;
          if (disk.failWrites > 0) { disk.failWrites -= 1; throw new Error("simulated disk failure"); }
          staged = new Uint8Array(bytes);
        },
        async close() {
          if (staged === null) throw new Error("nothing was written");
          disk.bytes = staged;
          disk.closed += 1;
        },
        async abort() { disk.aborted += 1; },
      };
    },
  });
  window.showSaveFilePicker = async () => window.__handleFor(window.__pickName || "notes.adf");
}

let browser;
try {
  browser = await chromium.launch({ channel: process.env.IRON_BROWSER_CHANNEL || "msedge" });
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2 });
  await context.addInitScript(installDisk);
  const errors = [];
  const open = async () => {
    const page = await context.newPage();
    page.on("pageerror", (error) => errors.push(String(error)));
    page.on("console", (message) => { if (message.type() === "error" && !/404/.test(message.text())) errors.push(message.text()); });
    await page.goto(url);
    await page.waitForFunction(() => window.apdf !== undefined);
    return page;
  };
  const autosaveText = (page) => page.locator("#autosaveStatus").textContent();
  const closedCount = (page) => page.evaluate(() => window.__disk.closed);
  const diskBytes = async (page) => Buffer.from(await page.evaluate(() => Array.from(window.__disk.bytes)));

  // --- An import has no target, so nothing is written on its own ------------
  const page = await open();
  await page.setInputFiles("#file", { name: "report.md", mimeType: "text/markdown", buffer: Buffer.from("# Report\n\nOriginal paragraph.\n") });
  await page.waitForFunction(() => window.apdf.act("get_blocks").blocks?.length === 2);
  assert.equal(await page.locator("#autosaveToggle").isDisabled(), true, "an import offers no autosave");
  await page.evaluate(() => window.apdf.act("insert_block", { markdown: "Imported edit." }));
  await page.waitForTimeout(3500);
  assert.equal(await page.evaluate(() => window.__disk.attempts), 0, "an import is never written unasked");
  assert.match(await autosaveText(page), /needs a file/);
  assert.equal(await page.evaluate(() => window.apdf.isDirty()), true);

  // --- Save As chooses the target; autosave is then on by default -----------
  await page.click("#save");
  await page.waitForFunction(() => document.getElementById("status").textContent.startsWith("Saved to"));
  assert.equal(await closedCount(page), 1);
  assert.equal(await page.evaluate(() => window.apdf.isDirty()), false);
  assert.equal(await page.locator("#autosaveToggle").isChecked(), true);
  assert.equal(await page.locator("#autosaveToggle").isDisabled(), false);

  // --- An edit is saved after the debounce, not before ----------------------
  let before = await closedCount(page);
  await page.evaluate(() => window.apdf.act("insert_block", { markdown: "Autosaved paragraph." }));
  await page.waitForTimeout(1000);
  assert.equal(await closedCount(page), before, "no save inside the two second debounce");
  await page.waitForFunction((n) => window.__disk.closed > n, before, { timeout: 10000 });
  assert.equal(await page.evaluate(() => window.apdf.isDirty()), false);
  assert.match(await autosaveText(page), /Saved at/);

  // The file on disk reopens with the autosaved edit.
  const reader = await open();
  await reader.setInputFiles("#file", { name: "notes.adf", mimeType: "application/octet-stream", buffer: await diskBytes(page) });
  await reader.waitForFunction(() => window.apdf.act("search", { query: "Autosaved paragraph" }).hits?.length === 1);

  // --- An open draft holds autosave until it is applied or discarded --------
  await page.click("#editBlocks");
  await page.fill("#editMarkdown", "Half-written draft");
  await page.evaluate(() => window.apdf.act("insert_block", { markdown: "Waiting edit." }));
  const beforeDraft = await closedCount(page);
  await page.waitForFunction(() => document.getElementById("autosaveStatus").textContent.includes("waits until the open draft"), null, { timeout: 8000 });
  await page.waitForTimeout(2500);
  assert.equal(await closedCount(page), beforeDraft, "never saved over an open draft");
  await page.click("#discardDraft");
  await page.waitForFunction((n) => window.__disk.closed > n, beforeDraft, { timeout: 10000 });

  // --- A failed write keeps the old file and the edit; retry succeeds -------
  // The backoff retry runs 5 s after a failure, and the button is hidden while
  // that retry saves. A test that reacts later than 5 s would find Retry gone,
  // so the failure holds until Retry has been clicked and has attempted a write.
  const beforeFailure = await diskBytes(page);
  await page.evaluate(() => { window.__disk.failWrites = Infinity; window.apdf.act("insert_block", { markdown: "Failing edit." }); });
  await page.waitForFunction(() => /Autosave failed: simulated disk failure\. Retrying in 5 s\./.test(document.getElementById("autosaveStatus").textContent), null, { timeout: 10000 });
  assert.equal(await page.evaluate(() => window.apdf.isDirty()), true, "a failed save keeps the edit unsaved");
  assert.ok(await page.evaluate(() => window.__disk.aborted) >= 1, "the failed stream is aborted");
  assert.deepEqual(await diskBytes(page), beforeFailure, "the previous file is untouched");
  await page.locator("#autosaveRetry").waitFor({ state: "visible" });
  const attemptsBeforeRetry = await page.evaluate(() => window.__disk.attempts);
  await page.click("#autosaveRetry");
  await page.waitForFunction((n) => window.__disk.attempts > n, attemptsBeforeRetry, { timeout: 10000 });
  // The disk recovers and Retry is pressed again in the same step, so the write
  // cannot race a timer. The timeout covers the longest backoff (60 s) in case
  // that press lands while an earlier failed attempt is still in flight.
  await page.evaluate(() => { window.__disk.failWrites = 0; document.getElementById("autosaveRetry").click(); });
  await page.waitForFunction(() => window.apdf.isDirty() === false, null, { timeout: 70000 });
  assert.match(await autosaveText(page), /Saved at/);

  // --- Lost write access pauses autosave; it never loops, and restore asks once
  await page.evaluate(() => { window.__disk.permission = "prompt"; window.__disk.requestResult = "denied"; window.apdf.act("insert_block", { markdown: "Edit without access." }); });
  await page.waitForFunction(() => document.getElementById("autosaveStatus").textContent.startsWith("Autosave paused"), null, { timeout: 10000 });
  assert.equal(await page.locator("#autosaveRestore").isVisible(), true);
  const attempts = await page.evaluate(() => window.__disk.attempts);
  await page.waitForTimeout(6500);
  assert.equal(await page.evaluate(() => window.__disk.attempts), attempts, "paused autosave does not retry on its own");
  await page.click("#autosaveRestore");
  await page.waitForFunction(() => document.getElementById("autosaveStatus").textContent.includes("Access was not granted"));
  assert.equal(await page.evaluate(() => window.__disk.requestCalls), 1);
  await page.evaluate(() => { window.__disk.requestResult = "granted"; });
  await page.click("#autosaveRestore");
  await page.waitForFunction(() => window.apdf.isDirty() === false, null, { timeout: 10000 });
  assert.equal(await page.evaluate(() => window.__disk.requestCalls), 2);

  // --- The setting persists, and turning it off stops saves -----------------
  await page.locator("#autosaveToggle").uncheck();
  assert.equal(await page.evaluate(() => localStorage.getItem("irondocuments.autosave")), "off");
  const offCount = await closedCount(page);
  await page.evaluate(() => window.apdf.act("insert_block", { markdown: "Off edit." }));
  await page.waitForTimeout(3500);
  assert.equal(await closedCount(page), offCount, "autosave off writes nothing");
  assert.match(await autosaveText(page), /Autosave is off/);
  await page.locator("#autosaveToggle").check();
  await page.waitForFunction((n) => window.__disk.closed > n, offCount, { timeout: 10000 });
  assert.equal(await page.evaluate(() => localStorage.getItem("irondocuments.autosave")), "on");

  // --- A damaged ADF is refused with its reason, and can be recovered -------
  const whole = await diskBytes(page);
  const damaged = whole.subarray(0, whole.length - 9);
  const damagedPage = await open();
  await damagedPage.setInputFiles("#file", { name: "damaged.adf", mimeType: "application/octet-stream", buffer: damaged });
  await damagedPage.waitForFunction(() => !document.getElementById("recoverPanel").hidden);
  const refusal = await damagedPage.locator("#recoverError").textContent();
  assert.match(refusal, /^Could not open damaged\.adf: \S/);
  console.log(`refusal shown to the user: ${refusal}`);
  await damagedPage.click("#recoverOpen");
  await damagedPage.waitForFunction(() => document.getElementById("recoverReport").textContent.length > 0);
  const report = await damagedPage.locator("#recoverReport").textContent();
  assert.match(report, /Kept \d+ operation\(s\)\. Lost (at least )?\d+\./);
  console.log(`recovery report: ${report}`);
  const downloaded = damagedPage.waitForEvent("download");
  await damagedPage.click("#recoverDownload");
  const recovered = await downloaded;
  assert.equal(recovered.suggestedFilename(), "damaged.recovered.adf");
  const recoveredBytes = fs.readFileSync(await recovered.path());
  // The recovered file reopens, and keeps the earlier autosaved edit.
  const reopened = await open();
  await reopened.setInputFiles("#file", { name: "damaged.recovered.adf", mimeType: "application/octet-stream", buffer: recoveredBytes });
  await reopened.waitForFunction(() => window.apdf.act("search", { query: "Autosaved paragraph" }).hits?.length === 1);
  assert.equal(await reopened.evaluate(() => window.apdf.isDirty()), false);

  // --- Opening an ADF through the picker gives autosave a writable target ---
  const picked = await open();
  await picked.evaluate((bytes) => {
    window.__disk.bytes = new Uint8Array(bytes);
    window.showOpenFilePicker = async () => [window.__handleFor("notes.adf")];
  }, Array.from(whole));
  await picked.getByRole("button", { name: "Open", exact: true }).click();
  await picked.waitForFunction(() => document.getElementById("autosaveToggle").disabled === false);
  assert.equal(await picked.locator("#autosaveToggle").isChecked(), true);
  const pickedBefore = await closedCount(picked);
  await picked.evaluate(() => window.apdf.act("insert_block", { markdown: "Picker edit." }));
  await picked.waitForFunction((n) => window.__disk.closed > n, pickedBefore, { timeout: 10000 });
  assert.equal(await picked.evaluate(() => window.apdf.isDirty()), false);

  // --- A non-ADF file that merely carries an .adf name is an import ---------
  const misnamed = await open();
  await misnamed.evaluate(() => {
    window.__disk.bytes = new TextEncoder().encode("# Not native ADF\n");
    window.showOpenFilePicker = async () => [window.__handleFor("looks-native.adf")];
  });
  await misnamed.getByRole("button", { name: "Open", exact: true }).click();
  await misnamed.waitForFunction(() => window.apdf.act("get_blocks").blocks?.length >= 1);
  assert.equal(await misnamed.locator("#autosaveToggle").isDisabled(), true, "a misnamed import has no target");
  await misnamed.evaluate(() => window.apdf.act("insert_block", { markdown: "Import edit." }));
  await misnamed.waitForTimeout(3000);
  assert.equal(await misnamed.evaluate(() => window.__disk.attempts), 0, "the misnamed import is never written");

  assert.deepEqual(errors, [], `page errors: ${errors.join("; ")}`);
  console.log("OK: autosave debounce, failure and retry, permission loss, draft holding, setting persistence, recovery and picker-opened targets.");
} finally {
  if (browser) await browser.close();
  await new Promise((resolve) => server.close(resolve));
}
