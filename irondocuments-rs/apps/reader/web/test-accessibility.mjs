// SPDX-License-Identifier: AGPL-3.0-or-later
// End-to-end automated accessibility suite verifying IronDocuments Web Reader
// for blind, low-vision, high-contrast, color-blind, and keyboard-only users:
//   - Semantic landmarks & zero unlabeled interactive controls
//   - Tab order (#openFile -> #skipToContent -> workspace jump)
//   - Always-live Canvas screen-reader text mirror (Markdown + PDF)
//   - Reflowable semantic Readable Text View (headings, lists, tables, 0px overflow at 320px + 175%)
//   - Live computed WCAG AAA (>= 7.0:1) contrast ratios in hc-light & hc-dark
//   - OS prefers-contrast: more & prefers-reduced-motion: reduce emulation
//   - Dynamic text scaling (100% -> 175%) & WCAG 1.4.12 text spacing
//   - Dialog focus management, Escape restoration, Read Aloud hook, and non-color status labels
import { chromium } from "playwright";
import http from "node:http";
import path from "node:path";
import assert from "node:assert/strict";
import { requestPath, sendFile } from "../../../serve-static.cjs";

const ROOT = path.resolve(".");
const MIME = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm", ".json": "application/json" };
const PORT = 8151;
const INDEX_URL = `http://127.0.0.1:${PORT}/web/index.html`;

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
  const context = await browser.newContext({ viewport: { width: 1280, height: 840 }, colorScheme: "light" });
  const page = await context.newPage();
  page.on("pageerror", (e) => errors.push(String(e)));
  page.on("console", (m) => { if (m.type() === "error") errors.push("console: " + m.text()); });

  await page.goto(INDEX_URL, { waitUntil: "load" });
  await page.waitForFunction(() => window.apdf !== undefined, { timeout: 30000 });

  // 1. Landmarks, live announcers, and zero unlabeled visible controls.
  const audit = await page.evaluate(() => {
    const hasToolbar = Boolean(document.querySelector('header#toolbar[role="toolbar"][aria-label]'));
    const hasMain = Boolean(document.querySelector('main#stage[aria-label]'));
    const hasFooter = Boolean(document.querySelector('footer#footerBar[role="contentinfo"]'));
    const hasPolite = Boolean(document.querySelector('#srAnnouncePolite[aria-live="polite"]'));
    const hasAssertive = Boolean(document.querySelector('#srAnnounceAssertive[aria-live="assertive"]'));

    const unlabeled = [];
    for (const el of document.querySelectorAll("button, input:not([type=hidden]), select, textarea")) {
      const style = getComputedStyle(el);
      if (el.hidden || style.display === "none" || style.visibility === "hidden") continue;
      const aria = (el.getAttribute("aria-label") || "").trim();
      const labelledBy = el.getAttribute("aria-labelledby");
      const text = (el.textContent || "").trim();
      const wrappedLabel = el.closest("label")?.textContent?.trim() || "";
      const explicitLabel = el.id ? document.querySelector(`label[for="${el.id}"]`)?.textContent?.trim() || "" : "";
      if (!aria && !labelledBy && !text && !wrappedLabel && !explicitLabel) {
        unlabeled.push(el.outerHTML.slice(0, 80));
      }
    }
    return { hasToolbar, hasMain, hasFooter, hasPolite, hasAssertive, unlabeled };
  });
  assert.equal(audit.hasToolbar, true, "missing header[role=toolbar]");
  assert.equal(audit.hasMain, true, "missing main#stage");
  assert.equal(audit.hasFooter, true, "missing footer[role=contentinfo]");
  assert.equal(audit.hasPolite, true, "missing polite announcer");
  assert.equal(audit.hasAssertive, true, "missing assertive announcer");
  assert.deepEqual(audit.unlabeled, [], `unlabeled interactive controls: ${audit.unlabeled.join(", ")}`);

  // 2. First Tab hits #openFile (preserving keyboard contract); second Tab hits #skipToContent.
  await page.keyboard.press("Tab");
  assert.equal(await page.evaluate(() => document.activeElement.id), "openFile");
  await page.keyboard.press("Tab");
  assert.equal(await page.evaluate(() => document.activeElement.id), "skipToContent");
  await page.keyboard.press("Enter");
  const afterSkip = await page.evaluate(() => document.activeElement.id);
  assert.ok(["heroOpenBtn", "stage", "readableArticle"].includes(afterSkip), `unexpected skip target: ${afterSkip}`);

  // 3. Open rich Markdown with headings, lists, and a table -> verify screen-reader canvas mirror.
  const md = [
    "# Accessibility Verification Report",
    "",
    "IronDocuments keeps every paragraph readable for blind and low-vision readers.",
    "",
    "- Keyboard navigation works across every view",
    "- High Contrast AAA exceeds 7:1 contrast",
    "",
    "| Metric | Result |",
    "| --- | --- |",
    "| Contrast | 21:1 |",
    "| Reflow | 0px overflow |",
    "",
  ].join("\n");
  await page.setInputFiles("#file", {
    name: "audit.md",
    mimeType: "text/markdown",
    buffer: Buffer.from(md),
  });
  await page.waitForFunction(() => window.apdf.act("get_blocks").blocks?.length > 0);

  const mirrorInfo = await page.evaluate(() => ({
    canvasLabel: document.getElementById("page").getAttribute("aria-label") || "",
    mirrorText: document.getElementById("pageA11yMirror").textContent || "",
  }));
  assert.match(mirrorInfo.canvasLabel, /Page 1 of \d+/);
  assert.match(mirrorInfo.canvasLabel, /Alt\+R/);
  assert.match(mirrorInfo.mirrorText, /Accessibility Verification Report/);
  assert.match(mirrorInfo.mirrorText, /blind and low-vision readers/);

  // 4. Toggle Reflowable Readable Text View via Alt+R -> verify real semantic headings, list, table.
  await page.keyboard.press("Alt+r");
  await page.locator("#readableView").waitFor({ state: "visible" });
  const readableStats = await page.evaluate(() => {
    const article = document.getElementById("readableArticle");
    return {
      h1: article.querySelectorAll("h1").length,
      lists: article.querySelectorAll("ul li").length,
      thCols: article.querySelectorAll('table th[scope="col"]').length,
      text: article.textContent || "",
      pressed: document.getElementById("readableToggle").getAttribute("aria-pressed"),
      canvasHidden: document.getElementById("page").getAttribute("aria-hidden"),
    };
  });
  assert.equal(readableStats.pressed, "true");
  assert.equal(readableStats.canvasHidden, "true");
  assert.ok(readableStats.h1 >= 1, "Readable View must render semantic <h1>");
  assert.ok(readableStats.lists >= 2, "Readable View must render semantic <ul><li>");
  assert.ok(readableStats.thCols >= 2, "Readable View must render semantic <th scope=col>");
  assert.match(readableStats.text, /21:1/);

  // 5. Open Vision & Accessibility Dialog via Alt+A, test High Contrast AAA Light & Dark computed contrast >= 7.0:1.
  await page.locator("#a11yOpen").focus();
  await page.keyboard.press("Alt+a");
  await page.locator("#a11yDialog").waitFor({ state: "visible" });

  async function measureContrast(themeValue) {
    await page.selectOption("#a11yTheme", themeValue);
    return page.evaluate(() => {
      function parseRgb(str) {
        const m = str.match(/rgba?\((\d+),\s*(\d+),\s*(\d+)/);
        if (!m) return [0, 0, 0];
        return [Number(m[1]), Number(m[2]), Number(m[3])];
      }
      function relLum([r, g, b]) {
        const lin = [r, g, b].map((c) => {
          const s = c / 255;
          return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
        });
        return 0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2];
      }
      function ratio(fg, bg) {
        const l1 = relLum(parseRgb(fg));
        const l2 = relLum(parseRgb(bg));
        return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
      }
      const article = getComputedStyle(document.getElementById("readableArticle"));
      const openBtn = getComputedStyle(document.getElementById("openFile"));
      const subtleBtn = getComputedStyle(document.getElementById("a11yOpen"));
      const statusEl = getComputedStyle(document.getElementById("status"));
      const footer = getComputedStyle(document.getElementById("footerBar"));
      const meta = getComputedStyle(document.querySelector(".readableMeta"));
      return {
        articleText: ratio(article.color, article.backgroundColor),
        primaryBtn: ratio(openBtn.color, openBtn.backgroundColor),
        subtleBtn: ratio(subtleBtn.color, subtleBtn.backgroundColor),
        statusText: ratio(statusEl.color, footer.backgroundColor),
        mutedMeta: ratio(meta.color, article.backgroundColor),
      };
    });
  }

  for (const mode of ["hc-light", "hc-dark"]) {
    const ratios = await measureContrast(mode);
    for (const [pair, val] of Object.entries(ratios)) {
      assert.ok(val >= 7.0, `${mode} ${pair} contrast ${val.toFixed(2)}:1 is below WCAG AAA 7.0:1`);
    }
  }

  // 6. Scale text to 175% + Enhanced WCAG 1.4.12 spacing + Reduced Motion -> verify zero horizontal overflow at 320px!
  await page.selectOption("#a11yScale", "175");
  await page.selectOption("#a11ySpacing", "wide");
  await page.check("#a11yReduceMotion");
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !document.getElementById("a11yDialog").open);
  assert.equal(await page.evaluate(() => document.activeElement.id), "a11yOpen", "Escape must restore focus to trigger button");

  await page.setViewportSize({ width: 320, height: 640 });
  const reflowCheck = await page.evaluate(() => {
    const article = document.getElementById("readableArticle");
    const style = getComputedStyle(article);
    const fontSize = parseFloat(style.fontSize);
    const lineHeight = parseFloat(style.lineHeight);
    return {
      fontSize,
      lineRatio: lineHeight / fontSize,
      docOverflow: document.documentElement.scrollWidth - document.documentElement.clientWidth,
      transitionMs: parseFloat(getComputedStyle(document.getElementById("openFile")).transitionDuration) * 1000,
    };
  });
  assert.ok(reflowCheck.fontSize >= 24, `expected scaled readable font >= 24px at 175%, got ${reflowCheck.fontSize}`);
  assert.ok(reflowCheck.lineRatio >= 1.6, `expected WCAG 1.4.12 line-height >= 1.6, got ${reflowCheck.lineRatio}`);
  assert.ok(reflowCheck.docOverflow <= 1, `horizontal overflow at 320px/175%: ${reflowCheck.docOverflow}px`);
  assert.ok(reflowCheck.transitionMs <= 1, `reduced motion failed: ${reflowCheck.transitionMs}ms`);

  // 7. Reset settings and verify OS prefers-contrast: more + prefers-reduced-motion: reduce auto-apply!
  await page.setViewportSize({ width: 1280, height: 840 });
  await page.click("#a11yOpen");
  await page.click("#a11yReset");
  await page.click("#a11yClose");
  await page.emulateMedia({ colorScheme: "dark", contrast: "more", reducedMotion: "reduce" });
  const osAuto = await page.evaluate(() => ({
    bg: getComputedStyle(document.getElementById("toolbar")).backgroundColor,
    fg: getComputedStyle(document.getElementById("toolbar")).color,
    transitionMs: parseFloat(getComputedStyle(document.getElementById("openFile")).transitionDuration) * 1000,
  }));
  assert.equal(osAuto.bg, "rgb(0, 0, 0)", "prefers-contrast: more + dark must switch to pure #000000 surface");
  assert.equal(osAuto.fg, "rgb(255, 255, 255)", "prefers-contrast: more + dark must switch to pure #ffffff text");
  assert.ok(osAuto.transitionMs <= 1, "prefers-reduced-motion: reduce must disable transitions");
  await page.emulateMedia({ colorScheme: "light", contrast: "no-preference", reducedMotion: "no-preference" });

  // 8. Verify non-color dirty status & pending proposal aria-label announcement!
  await page.evaluate(() => {
    const state = window.apdf.act("get_blocks");
    window.apdf.act("propose_transaction", {
      base_revision: state.revision,
      rationale: "Accessibility verification proposal",
      commands: [{ command: "insert_block", after: state.blocks[0].id, block: { block: "paragraph", content: [{ inline: "run", text: "Proposed accessible summary." }] } }],
    });
  });
  await page.click("#editBlocks");
  await page.locator("#proposalList li").first().waitFor({ state: "visible" });
  const statusLabels = await page.evaluate(() => ({
    saveLabel: document.getElementById("save").getAttribute("aria-label") || "",
    editBlocksLabel: document.getElementById("editBlocks").getAttribute("aria-label") || "",
  }));
  assert.match(statusLabels.saveLabel, /unsaved changes/i);
  assert.match(statusLabels.editBlocksLabel, /1 pending agent proposal/);

  // 9. Verify fixed-layout PDF export -> reopen populates screen-reader mirror even with rasterized glyph masks!
  const pdfMirror = await page.evaluate(() => {
    const exported = window.apdf.act("export", { to: "pdf" });
    if (exported.error) throw new Error(exported.error);
    const snap = window.apdf.act("prepare_save");
    window.apdf.act("acknowledge_save", { token: snap.token });
    const reopened = window.apdf.act("open_bytes", { bytes: exported.bytes });
    if (reopened.error) throw new Error(reopened.error);
    window.apdf.render();
    return document.getElementById("pageA11yMirror").textContent || "";
  });
  assert.match(pdfMirror, /Accessibility Verification Report/, "PDF page mirror must expose readable text for screen readers");

  assert.deepEqual(errors, [], `unexpected page errors: ${errors.join("; ")}`);
  console.log("OK: Vision-impaired & WCAG AAA accessibility suite passed (landmarks, skip-link, canvas mirror, PDF mirror, Readable View, AAA >= 7:1 contrast, 320px/175% reflow, OS contrast/motion, non-color labels).");
} finally {
  await browser.close();
  server.close();
}
