// SPDX-License-Identifier: AGPL-3.0-or-later
// Drives the web shell in a real browser at a phone viewport: opens a
// document, renders it, searches, edits and saves — the whole loop.
import { chromium, firefox } from "playwright";
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";

const ROOT = path.resolve(".");
const MIME = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm", ".json": "application/json" };

const server = http.createServer((req, res) => {
  if (req.url === "/favicon.ico") { res.writeHead(204); res.end(); return; }
  const file = path.join(ROOT, decodeURIComponent(req.url.split("?")[0]));
  fs.readFile(file, (err, data) => {
    if (err) { res.writeHead(404); res.end("not found"); return; }
    res.writeHead(200, { "Content-Type": MIME[path.extname(file)] ?? "application/octet-stream" });
    res.end(data);
  });
});
await new Promise((r) => server.listen(8137, r));

const browser = process.env.IRON_BROWSER_CHANNEL
  ? await chromium.launch({ channel: process.env.IRON_BROWSER_CHANNEL, timeout: 60000 })
  : await firefox.launch({ timeout: 60000 });
const errors = [];
try {
  // iPhone-ish viewport with a device pixel ratio, so the DPR path is exercised.
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 3, hasTouch: true, colorScheme: "light" });
  const page = await context.newPage();
  page.on("pageerror", (e) => errors.push(String(e)));
  page.on("console", (m) => { if (m.type() === "error") errors.push("console: " + m.text()); });

  await page.goto("http://localhost:8137/web/index.html", { waitUntil: "load" });
  await page.waitForFunction("window.apdf !== undefined", { timeout: 30000 });

  const markdown = "# Quarterly Report\n\nRevenue grew by **12%** across EMEA.\n\n- Hiring on plan\n- Churn down\n";
  // The fallback file picker is operable through the keyboard as well as touch.
  await page.evaluate(() => {
    Object.defineProperty(window, "showOpenFilePicker", { configurable: true, value: undefined });
    const input = document.getElementById("file");
    input.dataset.opens = "0";
    input.addEventListener("click", (event) => {
      event.preventDefault();
      input.dataset.opens = String(Number(input.dataset.opens) + 1);
    }, { once: true });
  });
  await page.keyboard.press("Tab");
  assert.equal(await page.evaluate(() => document.activeElement.id), "openFile");
  await page.keyboard.press("Space");
  assert.equal(await page.locator("#file").getAttribute("data-opens"), "1");
  await page.setInputFiles("#file", { name: "report.md", mimeType: "text/markdown", buffer: Buffer.from(markdown) });
  await page.waitForFunction(() => window.apdf.act("get_blocks").blocks?.length > 0);

  const theme = () => page.evaluate(() => {
    const root = getComputedStyle(document.documentElement);
    return { scheme: root.colorScheme, canvas: getComputedStyle(document.getElementById("stage")).backgroundColor,
      ink: root.getPropertyValue("--text").trim(), accent: root.getPropertyValue("--accent").trim() };
  });
  const shots = process.env.IRON_THEME_SHOTS;
  assert.deepEqual(await theme(), { scheme: "light", canvas: "rgb(228, 231, 236)", ink: "#1a1f28", accent: "#2563eb" });
  if (shots) await page.screenshot({ path: path.join(shots, "reader-office-light.png") });
  await page.emulateMedia({ colorScheme: "dark" });
  assert.deepEqual(await theme(), { scheme: "dark", canvas: "rgb(16, 18, 22)", ink: "#e6e9ef", accent: "#7aaeff" });
  if (shots) await page.screenshot({ path: path.join(shots, "reader-office-dark.png") });
  await page.emulateMedia({ colorScheme: "light" });
  const search = page.getByRole("textbox", { name: "Search document" });
  await search.fill("revenue");
  await search.press("Enter");
  assert.match(await page.getByRole("region", { name: "Search results" }).innerText(), /Revenue grew/);
  await search.press("Escape");
  assert.equal(await page.locator("#results").isHidden(), true);
  assert.equal(await page.evaluate(() => document.activeElement.id), "query");

  const result = await page.evaluate(() => {
    const painted = JSON.parse(window.__lastOps ?? "null");
    return {
      status: document.getElementById("status").textContent,
      position: document.getElementById("position").textContent,
      caps: window.apdf.capabilities().actions.length,
      blocks: window.apdf.act("get_blocks").blocks.length,
      hits: window.apdf.act("search", { query: "revenue emea" }).hits.length,
      inserted: !!window.apdf.act("insert_block", { markdown: "## Added by an agent" }).inserted,
      exported: window.apdf.act("export", { to: "markdown" }).content.includes("Added by an agent"),
      canvasPx: (() => {
        const c = document.getElementById("page");
        const ctx = c.getContext("2d");
        const d = ctx.getImageData(0, 0, c.width, c.height).data;
        let painted = 0;
        for (let i = 3; i < d.length; i += 4) if (d[i] > 8) painted++;
        return painted;
      })(),
    };
  });
  console.log(JSON.stringify(result, null, 1));

  // Download initiation is not delivery. A fallback save stays dirty until
  // explicit confirmation; cancellation and a stale confirmation retain edits.
  await page.evaluate(() => { window.showSaveFilePicker = undefined; });
  const firstDownload = page.waitForEvent("download");
  await page.click("#save");
  await firstDownload;
  assert.equal(await page.evaluate(() => window.apdf.isDirty()), true);
  assert.equal(await page.locator("#confirmSave").isVisible(), true);
  await page.click("#cancelSave");
  assert.equal(await page.evaluate(() => window.apdf.isDirty()), true);
  const staleDownload = page.waitForEvent("download");
  await page.click("#save");
  await staleDownload;
  await page.evaluate(() => window.apdf.act("insert_block", { markdown: "Newer than the download." }));
  await page.click("#confirmSave");
  assert.match(await page.locator("#status").textContent(), /changed after preparing/);
  assert.equal(await page.evaluate(() => window.apdf.isDirty()), true);
  await page.click("#cancelSave");
  const confirmedDownload = page.waitForEvent("download");
  await page.click("#save");
  const confirmed = await confirmedDownload;
  const downloaded = fs.readFileSync(await confirmed.path());
  assert.ok(downloaded.length > 128);
  await page.click("#confirmSave");
  assert.equal(await page.evaluate(() => window.apdf.isDirty()), false);
  const reopened = await page.evaluate((bytes) => window.apdf.act("open_bytes", { bytes }), Array.from(downloaded));
  assert.equal(reopened.format, "adf");
  assert.equal(await page.evaluate(() => window.apdf.act("search", { query: "Newer than the download" }).hits.length), 1);

  // Exercise the API host's completion boundary with controlled picker/write
  // doubles. These test the host protocol, not real filesystem permissions.
  await page.evaluate(() => {
    window.apdf.act("insert_block", { markdown: "Pending picker save." });
    window.showSaveFilePicker = async () => { throw new DOMException("cancelled", "AbortError"); };
  });
  await page.click("#save");
  await page.waitForFunction(() => !document.getElementById("save").disabled);
  assert.equal(await page.evaluate(() => window.apdf.isDirty()), true);
  assert.match(await page.locator("#status").textContent(), /Save cancelled/);
  await page.evaluate(() => {
    window.showSaveFilePicker = async () => ({ createWritable: async () => ({
      write: async () => { throw new Error("simulated disk failure"); },
      abort: async () => {}, close: async () => {},
    }) });
  });
  await page.click("#save");
  await page.waitForFunction(() => !document.getElementById("save").disabled);
  assert.equal(await page.evaluate(() => window.apdf.isDirty()), true);
  assert.match(await page.locator("#status").textContent(), /simulated disk failure/);
  await page.evaluate(() => {
    window.showSaveFilePicker = async () => ({ createWritable: async () => ({
      write: async (bytes) => { window.__deliveredByteCount = bytes.length; },
      close: async () => { window.apdf.act("insert_block", { markdown: "Changed while writing." }); },
      abort: async () => {},
    }) });
  });
  await page.click("#save");
  await page.waitForFunction(() => !document.getElementById("save").disabled);
  assert.equal(await page.evaluate(() => window.apdf.isDirty()), true);
  assert.match(await page.locator("#status").textContent(), /File written;.*changed after preparing/);
  await page.evaluate(() => {
    window.showSaveFilePicker = async () => ({ createWritable: async () => ({
      write: async (bytes) => { window.__deliveredByteCount = bytes.length; },
      close: async () => {}, abort: async () => {},
    }) });
  });
  await page.click("#save");
  await page.waitForFunction(() => !document.getElementById("save").disabled);
  assert.equal(await page.evaluate(() => window.apdf.isDirty()), false);
  assert.ok(await page.evaluate(() => window.__deliveredByteCount > 128));
  console.log("OK: browser save cancellation, stale snapshots, download confirmation and write completion.");

  await page.evaluate(() => window.apdf.act("insert_block", { markdown: "Survives browser reload." }));
  const beforeRecovery = await page.evaluate(() => window.apdf.act("get_blocks"));
  const checkpoint = await page.evaluate(() => window.apdf.flushRecovery());
  assert.equal(checkpoint.ok, true);
  page.once("dialog", (dialog) => dialog.accept());
  await page.reload();
  await page.waitForFunction(() => window.apdf !== undefined);
  await page.locator("#restoreRecovery").waitFor({ state: "visible" });
  await page.selectOption("#recoveryEntries", checkpoint.id);

  // Corruption must be rejected without deleting the stored candidate.
  await page.evaluate(async (id) => {
    const { RecoveryStore } = await import("./recovery.js");
    const store = new RecoveryStore();
    const record = await store.get(id);
    window.__originalRecovery = record;
    const bytes = record.bytes.slice();
    bytes[bytes.length - 1] ^= 1;
    await store.put({ ...record, bytes });
  }, checkpoint.id);
  await page.click("#restoreRecovery");
  await page.waitForFunction(() => document.getElementById("recoveryStatus").textContent.includes("checksum"));
  assert.ok((await page.evaluate(() => window.apdf.refreshRecovery())).some((entry) => entry.id === checkpoint.id));
  await page.evaluate(async () => {
    const { RecoveryStore } = await import("./recovery.js");
    await new RecoveryStore().put(window.__originalRecovery);
  });
  await page.click("#restoreRecovery");
  await page.waitForFunction(() => window.apdf.isDirty());
  const recovered = await page.evaluate(() => window.apdf.act("get_blocks"));
  assert.deepEqual(recovered.revision, beforeRecovery.revision);
  assert.deepEqual(recovered.blocks, beforeRecovery.blocks);
  const originalEdit = recovered.history.filter((entry) => entry.action.action === "edit").at(-1).id;
  await page.evaluate(({ revision, transaction }) => window.apdf.act("undo", { base_revision: revision, transaction }),
    { revision: recovered.revision, transaction: originalEdit });
  assert.equal(await page.evaluate(() => window.apdf.act("search", { query: "Survives browser reload" }).hits.length), 0);
  const undoneRevision = await page.evaluate(() => window.apdf.act("get_blocks").revision);
  await page.evaluate(({ revision, transaction }) => window.apdf.act("redo", { base_revision: revision, transaction }),
    { revision: undoneRevision, transaction: originalEdit });
  const persisted = await page.evaluate(() => window.apdf.flushRecovery());
  assert.equal(persisted.ok, true);

  // A storage failure preserves both the last successful checkpoint and memory.
  const failure = await page.evaluate(async () => {
    const { RecoveryStore } = await import("./recovery.js");
    window.__recoveryPut = RecoveryStore.prototype.put;
    RecoveryStore.prototype.put = async () => { throw new DOMException("simulated quota failure", "QuotaExceededError"); };
    window.apdf.act("insert_block", { markdown: "After quota failure." });
    return window.apdf.flushRecovery();
  });
  assert.equal(failure.ok, false);
  assert.equal(await page.evaluate(() => window.apdf.isDirty()), true);
  const stillStored = (await page.evaluate(() => window.apdf.refreshRecovery())).find((entry) => entry.id === persisted.id);
  assert.deepEqual(stillStored.revision, persisted.revision);
  await page.evaluate(async () => {
    const { RecoveryStore } = await import("./recovery.js");
    RecoveryStore.prototype.put = window.__recoveryPut;
    await window.apdf.flushRecovery();
  });

  const secondTab = await page.context().newPage();
  await secondTab.goto("http://localhost:8137/web/index.html");
  await secondTab.waitForFunction(() => window.apdf !== undefined);
  await secondTab.evaluate(() => {
    window.apdf.act("open_bytes", { bytes: Array.from(new TextEncoder().encode("Another tab.")) });
    window.apdf.act("insert_block", { markdown: "Independent pending work." });
  });
  const otherCheckpoint = await secondTab.evaluate(() => window.apdf.flushRecovery());
  assert.equal(otherCheckpoint.ok, true);
  assert.notEqual(otherCheckpoint.id, persisted.id);
  await secondTab.close();
  await page.evaluate(() => {
    const delivery = window.apdf.act("prepare_save");
    window.apdf.act("acknowledge_save", { token: delivery.token });
  });
  await page.evaluate(() => window.apdf.flushRecovery());
  const remaining = await page.evaluate(() => window.apdf.refreshRecovery());
  assert.ok(remaining.some((entry) => entry.id === otherCheckpoint.id));
  assert.ok(!remaining.some((entry) => entry.id === persisted.id || entry.id === checkpoint.id));
  await page.selectOption("#recoveryEntries", otherCheckpoint.id);
  await page.click("#discardRecovery");
  await page.waitForFunction(() => document.getElementById("restoreRecovery").hidden);
  assert.equal(await page.evaluate(() => window.apdf.isDirty()), false);
  console.log("OK: IndexedDB reload recovery, history undo/redo, corruption refusal, storage failure and tab isolation.");
  const bounds = await page.evaluate(async () => {
    const { RecoveryStore } = await import("./recovery.js");
    const store = new RecoveryStore(indexedDB, { maxDocument: 8, maxTotal: 4, maxRecords: 1 });
    const record = { id: "bounds-test", schema: 1, title: "Limit fixture", updatedAt: Date.now(), bytes: new Uint8Array([1, 2, 3]), revision: null };
    await store.put(record);
    let refused = 0;
    for (const candidate of [ { ...record, id: "second-record" }, { ...record, bytes: new Uint8Array(5) }, { ...record, bytes: new Uint8Array(9) } ]) {
      try { await store.put(candidate); } catch { refused++; }
    }
    const retained = Array.from((await store.get(record.id)).bytes);
    const count = (await store.list()).length;
    await store.remove(record.id);
    return { refused, retained, count };
  });
  assert.deepEqual(bounds, { refused: 3, retained: [1, 2, 3], count: 1 });

  // A PDF exercises the path Markdown never touches: text drawn from the
  // document's own glyphs, which reach the browser as image masks in the
  // recording. A host that cannot draw those renders a page of empty
  // rectangles -- ink on the canvas is what distinguishes the two.
  const pdfPath = ["../../../demos/sample.pdf", "../../demos/sample.pdf", "demos/sample.pdf"]
    .map((candidate) => path.resolve(candidate))
    .find((candidate) => fs.existsSync(candidate)) ?? "";
  let pdf = null;
  if (pdfPath) {
    await page.setInputFiles("#file", pdfPath);
    await page.waitForTimeout(1500);
    pdf = await page.evaluate(() => {
      const canvas = document.getElementById("page");
      const ctx = canvas.getContext("2d");
      const data = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
      let ink = 0;
      // Dark pixels only: the page itself is painted white, so counting
      // anything opaque would pass on a blank sheet.
      for (let i = 0; i < data.length; i += 4) {
        if (data[i + 3] > 8 && data[i] < 128 && data[i + 1] < 128 && data[i + 2] < 128) ink++;
      }
      const ops = JSON.parse(window.__lastOps ?? "[]");
      return {
        status: document.getElementById("status").textContent,
        glyphOps: ops.filter((op) => op.op === "image").length,
        masksInlined: ops.filter((op) => op.op === "image" && op.pixels).length,
        framesDrawn: ops.filter((op) => op.op === "image" && !op.key).length,
        ink,
      };
    });
    console.log(JSON.stringify(pdf, null, 1));
  } else {
    console.log("skipping the PDF case: demos/sample.pdf not present");
  }

  // Paging deep into a document is where the two mask caches can fall out of
  // step: the sender stops inlining pixels for masks it believes the host
  // holds, and a host that has dropped them draws empty boxes. The page count
  // here is chosen to be past the point where a document's masks accumulate.
  let deep = null;
  if (pdfPath) {
    for (let i = 0; i < 11; i++) {
      await page.click("#next");
      await page.waitForTimeout(120);
    }
    await page.waitForTimeout(1500);
    deep = await page.evaluate(() => {
      const canvas = document.getElementById("page");
      const ctx = canvas.getContext("2d");
      const data = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
      let ink = 0;
      for (let i = 0; i < data.length; i += 4) {
        if (data[i + 3] > 8 && data[i] < 128 && data[i + 1] < 128 && data[i + 2] < 128) ink++;
      }
      const ops = JSON.parse(window.__lastOps ?? "[]");
      return { page: document.getElementById("position").textContent, glyphOps: ops.filter((o) => o.op === "image").length, ink };
    });
    console.log(JSON.stringify(deep, null, 1));
  }

  console.log("pageerrors:", errors);

  const pdfOk =
    pdf === null ||
    // Thousands of glyphs, each an image op, and enough dark pixels that they
    // were actually rasterised rather than outlined.
    (pdf.glyphOps > 500 && pdf.ink > 5000 && pdf.framesDrawn === 0);
  if (pdf && !pdfOk) console.log("FAIL: the PDF page did not render its glyphs");

  // Glyph ops with no ink behind them means the host was sent keys for masks
  // it does not hold -- text that silently disappears the further you read.
  const deepOk = deep === null || deep.glyphOps === 0 || deep.ink > 1000;
  if (!deepOk) console.log("FAIL: a page reached by paging drew glyphs but no ink");

  const ok =
    deepOk &&
    result.canvasPx > 1000 &&
    result.hits === 1 &&
    result.exported &&
    errors.length === 0 &&
    pdfOk;
  console.log(ok ? "OK: the web shell rendered Markdown and a PDF's own glyphs." : "FAIL");
  process.exitCode = ok ? 0 : 1;
} finally {
  await browser.close();
  server.close();
}
