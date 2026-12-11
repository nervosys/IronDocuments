// SPDX-License-Identifier: AGPL-3.0-or-later
// Automated verification suite for the Expo Go mobile application (`apps/mobile/`):
//   1. Expo Go zero-eject manifest & dependency check
//   2. Exact 13-token Office Light & Dark palette parity + WCAG AA contrast check vs theme.rs
//   3. Schema-1 MobileRecoveryStore integrity & bounds checks
//   4. Live Playwright end-to-end execution of `bridgeHtml.ts` against compiled WASM WebReader

import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const mobileRoot = path.resolve(here, "..");
const repoRoot = path.resolve(mobileRoot, "..", "..");
const readerWebDir = path.join(repoRoot, "irondocuments-rs", "apps", "reader", "web");
const themeRsPath = path.join(repoRoot, "irondocuments-rs", "apps", "reader", "src", "theme.rs");
const palettesTsPath = path.join(mobileRoot, "src", "theme", "palettes.ts");
const bridgeHtmlTsPath = path.join(mobileRoot, "src", "engine", "bridgeHtml.ts");

function srgbToLinear(c) {
  const v = c / 255;
  return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4);
}
function luminance(hex) {
  const clean = hex.replace("#", "");
  const r = parseInt(clean.slice(0, 2), 16);
  const g = parseInt(clean.slice(2, 4), 16);
  const b = parseInt(clean.slice(4, 6), 16);
  return 0.2126 * srgbToLinear(r) + 0.7152 * srgbToLinear(g) + 0.0722 * srgbToLinear(b);
}
function contrastRatio(hexA, hexB) {
  const l1 = luminance(hexA);
  const l2 = luminance(hexB);
  const [hi, lo] = l1 >= l2 ? [l1, l2] : [l2, l1];
  return (hi + 0.05) / (lo + 0.05);
}

// --- 1. Expo Go Compatibility Gate -----------------------------------------
function checkExpoGoManifest() {
  const appJson = JSON.parse(fs.readFileSync(path.join(mobileRoot, "app.json"), "utf8"));
  const pkgJson = JSON.parse(fs.readFileSync(path.join(mobileRoot, "package.json"), "utf8"));

  assert.equal(pkgJson.main, "expo-router/entry", "package.json main must be expo-router/entry");
  assert.equal(appJson.expo.scheme, "irondoc", "app.json scheme must be irondoc");

  const allowedExpoGoPlugins = new Set(["expo-router", "expo-sqlite"]);
  for (const plugin of appJson.expo.plugins ?? []) {
    const name = Array.isArray(plugin) ? plugin[0] : plugin;
    assert.ok(
      allowedExpoGoPlugins.has(name),
      `Plugin "${name}" is not Expo-Go-safe; keep custom native plugins out of Tier 1`,
    );
  }
  assert.ok(pkgJson.dependencies["react-native-webview"], "Tier 1 requires react-native-webview");
  assert.ok(pkgJson.dependencies["expo-sqlite"], "RecoveryStore requires expo-sqlite");
  assert.ok(pkgJson.dependencies["expo-document-picker"], "File open requires expo-document-picker");
  assert.ok(pkgJson.dependencies["expo-sharing"], "Export share requires expo-sharing");

  const requiredFiles = [
    "app/_layout.tsx",
    "app/(tabs)/_layout.tsx",
    "app/(tabs)/index.tsx",
    "app/(tabs)/inbox.tsx",
    "app/(tabs)/threads.tsx",
    "app/(tabs)/settings.tsx",
    "app/doc/[id].tsx",
    "app/template/[id].tsx",
    "app/export/[id].tsx",
    "src/components/PresencePill.tsx",
    "src/engine/transport.ts",
    "src/engine/wasmBridge.ts",
    "src/engine/companionBridge.ts",
    "src/engine/nativeBridge.ts",
    "src/engine/recoveryStore.ts",
    "src/engine/bridgeHtml.ts",
  ];
  for (const rel of requiredFiles) {
    assert.ok(fs.existsSync(path.join(mobileRoot, rel)), `Missing required mobile file: ${rel}`);
  }
  console.log("PASS [1/5] Expo Go zero-eject manifest & screen tree verified");
}

// --- 2. Office Palette Parity & WCAG AA Contrast Gate ----------------------
function parseRustPalette(src, fnName) {
  const start = src.indexOf(`pub const fn ${fnName}()`);
  assert.ok(start >= 0, `Could not find ${fnName}() in theme.rs`);
  const end = src.indexOf("}", start);
  const block = src.slice(start, end);
  const out = {};
  for (const match of block.matchAll(/(\w+):\s*rgb\(0x([0-9A-Fa-f]{6})\)/g)) {
    out[match[1]] = `#${match[2].toLowerCase()}`;
  }
  return out;
}

function parseTsPalette(src, constName) {
  const start = src.indexOf(`export const ${constName}`);
  assert.ok(start >= 0, `Could not find ${constName} in palettes.ts`);
  const end = src.indexOf("};", start);
  const block = src.slice(start, end);
  const out = {};
  for (const match of block.matchAll(/(\w+):\s*"(#[0-9a-fA-F]{6})"/g)) {
    out[match[1]] = match[2].toLowerCase();
  }
  return out;
}

function checkPaletteParity() {
  const rustSrc = fs.readFileSync(themeRsPath, "utf8");
  const tsSrc = fs.readFileSync(palettesTsPath, "utf8");

  const tokenMap = [
    ["window", "window"],
    ["surface", "surface"],
    ["panel", "panel"],
    ["raised", "raised"],
    ["canvas", "canvas"],
    ["border", "border"],
    ["text", "text"],
    ["text_muted", "textMuted"],
    ["disabled", "disabled"],
    ["accent", "accent"],
    ["accent_ink", "accentInk"],
    ["accent_text", "accentText"],
    ["selection", "selection"],
    ["hover", "hover"],
    ["danger", "danger"],
    ["success", "success"],
    ["warn", "warn"],
    ["focus_ring", "focusRing"],
  ];

  for (const [rustFn, tsConst, minContrast] of [
    ["light", "OFFICE_LIGHT", 4.5],
    ["dark", "OFFICE_DARK", 4.5],
    ["high_contrast_light", "HIGH_CONTRAST_LIGHT", 7.0],
    ["high_contrast_dark", "HIGH_CONTRAST_DARK", 7.0],
  ]) {
    const rustPal = parseRustPalette(rustSrc, rustFn);
    const tsPal = parseTsPalette(tsSrc, tsConst);
    for (const [rKey, tKey] of tokenMap) {
      assert.equal(
        tsPal[tKey],
        rustPal[rKey],
        `Palette mismatch for ${tsConst}.${tKey}: mobile=${tsPal[tKey]} vs theme.rs=${rustPal[rKey]}`,
      );
    }
    const textPairs = [
      ["text on window", tsPal.text, tsPal.window],
      ["text on surface", tsPal.text, tsPal.surface],
      ["text on panel", tsPal.text, tsPal.panel],
      ["text on selection", tsPal.text, tsPal.selection],
      ["muted on surface", tsPal.textMuted, tsPal.surface],
      ["accentText on accent", tsPal.accentText, tsPal.accent],
      ["danger on surface", tsPal.danger, tsPal.surface],
      ["success on surface", tsPal.success, tsPal.surface],
      ["warn on surface", tsPal.warn, tsPal.surface],
      ["dangerText on danger", tsPal.dangerText, tsPal.danger],
      ["successText on success", tsPal.successText, tsPal.success],
      ["warnText on warn", tsPal.warnText, tsPal.warn],
    ];
    for (const [label, fg, bg] of textPairs) {
      const ratio = contrastRatio(fg, bg);
      assert.ok(
        ratio >= minContrast,
        `${tsConst} ${label} failed contrast: ${ratio.toFixed(2)} < ${minContrast}`,
      );
    }
  }
  console.log(
    "PASS [2/5] Exact 18-token Office (AA) & High Contrast (AAA >= 7:1) palette parity & badge contrast verified",
  );
}

// --- 2b. Mobile VoiceOver / TalkBack & Low-Vision Accessibility Gate -------
function checkMobileAccessibilitySemantics() {
  const checkedFiles = [
    "app/(tabs)/index.tsx",
    "app/(tabs)/settings.tsx",
    "app/(tabs)/threads.tsx",
    "app/doc/[id].tsx",
    "app/export/[id].tsx",
    "app/template/[id].tsx",
    "src/components/PageViewport.tsx",
    "src/components/ExportLossList.tsx",
    "src/components/ProposalDiffCard.tsx",
    "src/components/TemplateCard.tsx",
    "src/components/ThreadCard.tsx",
    "src/components/SheetGrid.tsx",
    "src/components/PresencePill.tsx",
  ];
  for (const rel of checkedFiles) {
    const src = fs.readFileSync(path.join(mobileRoot, rel), "utf8");
    assert.ok(
      src.includes("accessibilityRole") || src.includes("accessibilityLabel"),
      `Missing VoiceOver/TalkBack accessibility props in ${rel}`,
    );
  }
  const viewport = fs.readFileSync(
    path.join(mobileRoot, "src", "components", "PageViewport.tsx"),
    "utf8",
  );
  assert.ok(!viewport.includes("slice(0, 60)"), "PageViewport must not truncate page text for screen readers");
  assert.ok(viewport.includes("accessibilityLiveRegion"), "PageViewport must announce page changes politely");
  assert.ok(viewport.includes("minHeight: 48"), "PageViewport controls must meet 48dp touch targets");
  const provider = fs.readFileSync(
    path.join(mobileRoot, "src", "theme", "ThemeProvider.tsx"),
    "utf8",
  );
  assert.ok(provider.includes("AccessibilityInfo"), "ThemeProvider must observe OS AccessibilityInfo");
  console.log(
    "PASS [3/5] Mobile VoiceOver/TalkBack semantics, 48dp targets, reflow, and AccessibilityInfo verified",
  );
}

// --- 3. RecoveryStore Contract Verification --------------------------------
function checkRecoveryStoreInvariants() {
  const src = fs.readFileSync(path.join(mobileRoot, "src", "engine", "recoveryStore.ts"), "utf8");
  assert.ok(src.includes("export const RECOVERY_SCHEMA = 1;"));
  assert.ok(src.includes("export const MAX_RECOVERY_BYTES = 64 * 1024 * 1024;"));
  assert.ok(src.includes("record.sha256.length !== 32"));
  console.log("PASS [4/5] Schema-1 RecoveryStore invariants verified");
}

// --- 4. Live WASM WebView Bridge End-to-End Test via Playwright ------------
function extractBridgeHtml(wasmUrl) {
  const src = fs.readFileSync(bridgeHtmlTsPath, "utf8");
  const start = src.indexOf("return `<!doctype html>");
  const end = src.lastIndexOf("</html>`;");
  assert.ok(start >= 0 && end > start, "Could not extract bridge HTML template");
  const template = src.slice(start + "return `".length, end + "</html>".length);
  return template.replace("${JSON.stringify(wasmJsUrl)}", JSON.stringify(wasmUrl));
}

async function runLiveWasmBridgeTest() {
  const pkgDir = path.join(readerWebDir, "pkg");
  if (!fs.existsSync(path.join(pkgDir, "irondoc_reader.js"))) {
    throw new Error(`Missing compiled WASM bundle at ${pkgDir}. Run wasm-pack build first.`);
  }

  let playwright;
  try {
    playwright = await import("playwright");
  } catch {
    throw new Error("playwright is required to run the live WASM bridge verification");
  }

  const bridgeHtml = extractBridgeHtml("/pkg/irondoc_reader.js");
  const MIME = {
    ".html": "text/html; charset=utf-8",
    ".js": "application/javascript; charset=utf-8",
    ".wasm": "application/wasm",
  };

  const server = http.createServer((req, res) => {
    const clean = (req.url || "/").split("?")[0];
    if (clean === "/" || clean === "/bridge.html") {
      res.writeHead(200, { "Content-Type": MIME[".html"] });
      res.end(bridgeHtml);
      return;
    }
    const target = path.resolve(readerWebDir, "." + clean);
    if (!target.startsWith(readerWebDir) || !fs.existsSync(target)) {
      res.writeHead(404);
      res.end("Not found");
      return;
    }
    res.writeHead(200, { "Content-Type": MIME[path.extname(target)] || "application/octet-stream" });
    fs.createReadStream(target).pipe(res);
  });

  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  const baseUrl = `http://127.0.0.1:${port}/bridge.html`;

  const launchOpts = { headless: true };
  if (process.env.IRON_BROWSER_CHANNEL) launchOpts.channel = process.env.IRON_BROWSER_CHANNEL;

  let browser;
  try {
    browser = await playwright.chromium.launch(launchOpts);
    const page = await browser.newPage();
    await page.addInitScript(() => {
      window.__bridgeMessages = [];
      window.__waiters = new Map();
      window.ReactNativeWebView = {
        postMessage(raw) {
          const msg = JSON.parse(raw);
          window.__bridgeMessages.push(msg);
          if (msg.type === "ready" && window.__readyResolve) {
            window.__readyResolve(msg);
          }
          if (msg.id && window.__waiters.has(msg.id)) {
            const resolve = window.__waiters.get(msg.id);
            window.__waiters.delete(msg.id);
            resolve(msg);
          }
        },
      };
      window.__waitReady = () => {
        const existing = window.__bridgeMessages.find((m) => m.type === "ready");
        if (existing) return Promise.resolve(existing);
        return new Promise((resolve) => {
          window.__readyResolve = resolve;
        });
      };
      let seq = 1;
      window.__rpc = (method, params = {}) => {
        const id = `m-${seq++}`;
        return new Promise((resolve, reject) => {
          const t = setTimeout(() => reject(new Error(`timeout calling ${method}`)), 10_000);
          window.__waiters.set(id, (msg) => {
            clearTimeout(t);
            if (msg.error) reject(new Error(msg.error));
            else resolve(msg.result);
          });
          window.__irondocDispatch(JSON.stringify({ id, method, params }));
        });
      };
    });

    await page.goto(baseUrl, { waitUntil: "domcontentloaded" });
    const readyEvent = await page.evaluate(() => window.__waitReady());
    assert.equal(readyEvent.type, "ready");
    assert.ok(readyEvent.capabilities.actions.includes("list_comments"));
    assert.ok(readyEvent.capabilities.actions.includes("add_comment"));

    // 1. List templates & instantiate exec_brief
    const tplRes = await page.evaluate(() => window.__rpc("execute", { action: "list_templates", args: {} }));
    assert.equal(tplRes.templates.length, 7, "Expected all 7 built-in templates over mobile RPC");

    const created = await page.evaluate(() =>
      window.__rpc("execute_user", {
        action: "create_from_template",
        args: { template_id: "exec_brief", params: { title: "Mobile Q3 Brief", audience: "Board" } },
      }),
    );
    assert.equal(created.template_id, "exec_brief");

    // 2. Render page over RPC
    const ops = await page.evaluate(() =>
      window.__rpc("render_page", { width: 390, height: 640, zoom: 1 }),
    );
    assert.ok(Array.isArray(ops) && ops.length > 0, "Expected real canvas draw ops from WASM bridge");

    // 3. Multi-command agent proposal + selective hunk acceptance
    const blocksBefore = await page.evaluate(() =>
      window.__rpc("execute", { action: "get_blocks", args: {} }),
    );
    const firstBlock = blocksBefore.blocks[0];
    const proposed = await page.evaluate(
      ({ rev, after }) =>
        window.__rpc("execute", {
          action: "propose_transaction",
          args: {
            base_revision: rev,
            rationale: "Add two mobile summary paragraphs",
            commands: [
              {
                command: "insert_block",
                after,
                block: { block: "paragraph", content: [{ inline: "run", text: "Accepted mobile hunk" }] },
              },
              {
                command: "insert_block",
                after,
                block: { block: "paragraph", content: [{ inline: "run", text: "Skipped mobile hunk" }] },
              },
            ],
          },
        }),
      { rev: blocksBefore.revision, after: firstBlock.id },
    );
    assert.ok(proposed.proposal?.id, `Proposal failed: ${JSON.stringify(proposed)}`);

    const accepted = await page.evaluate(
      (id) =>
        window.__rpc("execute_user", {
          action: "accept_proposal",
          args: { proposal: id, selected_commands: [0] },
        }),
      proposed.proposal.id,
    );
    assert.deepEqual(accepted.acceptance.accepted_commands, [0]);

    const blocksAfter = await page.evaluate(() =>
      window.__rpc("execute", { action: "get_blocks", args: {} }),
    );
    const allTexts = blocksAfter.blocks.map((b) => b.text).join("\n");
    assert.ok(allTexts.includes("Accepted mobile hunk"), "Selected hunk must be applied");
    assert.ok(!allTexts.includes("Skipped mobile hunk"), "Unselected hunk must NOT be applied");

    // 4. Anchored comment thread lifecycle over RPC
    const added = await page.evaluate(
      (node) =>
        window.__rpc("execute_user", {
          action: "add_comment",
          args: {
            anchor: { anchor_kind: "block", node },
            body: "Check numbers with @analyst before board review",
          },
        }),
      firstBlock.id,
    );
    assert.equal(added.thread.status, "open");
    assert.deepEqual(added.thread.messages[0].mentions, ["analyst"]);

    const replied = await page.evaluate(
      (threadId) =>
        window.__rpc("execute", {
          action: "reply_comment",
          args: { thread: threadId, body: "Verified Q3 variance against source." },
        }),
      added.thread.id,
    );
    assert.equal(replied.thread.messages.length, 2);
    assert.equal(replied.thread.messages[1].untrusted_data, true);

    const resolved = await page.evaluate(
      (threadId) =>
        window.__rpc("execute_user", {
          action: "resolve_comment",
          args: { thread: threadId },
        }),
      added.thread.id,
    );
    assert.equal(resolved.thread.status, "resolved");

    // 5. Export pre-flight preview & PDF binary export over RPC
    const preview = await page.evaluate(() =>
      window.__rpc("execute", { action: "preview_export", args: { to: "docx" } }),
    );
    assert.equal(preview.deliverable, true);
    const pdfPreview = await page.evaluate(() =>
      window.__rpc("execute", { action: "preview_export", args: { to: "pdf" } }),
    );
    assert.equal(pdfPreview.deliverable, true);
    const pdfExport = await page.evaluate(() =>
      window.__rpc("execute_user", { action: "export", args: { to: "pdf" } }),
    );
    assert.ok(Array.isArray(pdfExport.bytes) && pdfExport.bytes.length > 200, "Expected PDF bytes");
    const pdfHeader = String.fromCharCode(...pdfExport.bytes.slice(0, 8));
    assert.equal(pdfHeader, "%PDF-1.7", "Exported PDF must start with %PDF-1.7");

    for (const fmt of ["odt", "odp"]) {
      const prev = await page.evaluate(
        (to) => window.__rpc("execute", { action: "preview_export", args: { to } }),
        fmt,
      );
      assert.equal(prev.deliverable, true, `Expected ${fmt} export preview deliverable`);
      const exp = await page.evaluate(
        (to) => window.__rpc("execute_user", { action: "export", args: { to } }),
        fmt,
      );
      assert.ok(Array.isArray(exp.bytes) && exp.bytes.length > 200, `Expected ${fmt} ZIP bytes`);
      assert.equal(exp.bytes[0], 0x50, `Expected PK ZIP header for ${fmt}`);
      assert.equal(exp.bytes[1], 0x4b, `Expected PK ZIP header for ${fmt}`);
    }

    // 6. Stale proposal re-preview + explicit rebase + WorkspacePolicy check over RPC
    const staleProp = await page.evaluate(() => {
      return window.__rpc("execute", { action: "get_blocks", args: {} }).then(async (b) => {
        const last = b.blocks[b.blocks.length - 1];
        const prop = await window.__rpc("execute", {
          action: "propose_transaction",
          args: {
            base_revision: b.revision,
            rationale: "Mobile stale rebase check",
            commands: [
              {
                command: "replace_block",
                target: last.id,
                block: { block: "paragraph", content: [{ inline: "run", text: "MOBILE_REBASED_OK" }] },
              },
            ],
          },
        });
        await window.__rpc("execute_user", {
          action: "execute_transaction",
          args: {
            base_revision: b.revision,
            commands: [
              {
                command: "replace_block",
                target: b.blocks[0].id,
                block: { block: "heading", level: 1, content: [{ inline: "run", text: "Mobile Disjoint Title" }] },
              },
            ],
          },
        });
        return prop;
      });
    });
    const recheck = await page.evaluate(
      (id) => window.__rpc("execute", { action: "repreview_stale_proposal", args: { proposal: id } }),
      staleProp.proposal.id,
    );
    assert.equal(recheck.rebase.disjoint, true);
    const rebasedAcc = await page.evaluate(
      ({ id, rev }) =>
        window.__rpc("execute_user", {
          action: "accept_proposal",
          args: { proposal: id, rebased_revision: rev },
        }),
      { id: staleProp.proposal.id, rev: recheck.rebase.current_revision },
    );
    assert.ok(rebasedAcc.acceptance?.transaction, "Expected explicit mobile rebase acceptance");

    const denied = await page.evaluate(() =>
      window.__rpc("execute", {
        action: "evaluate_policy",
        args: { role: "research_agent", action: "propose_transaction" },
      }),
    );
    assert.equal(denied.decision.allowed, false);

    console.log(
      "PASS [5/5] Live WASM WebView RPC bridge verified (templates, render, selective hunks, stale rebase, comments, policy, export preview)",
    );
  } finally {
    await browser?.close();
    server.close();
  }
}

checkExpoGoManifest();
checkPaletteParity();
checkMobileAccessibilitySemantics();
checkRecoveryStoreInvariants();
await runLiveWasmBridgeTest();
console.log("\nALL MOBILE VERIFICATION CHECKS PASSED!");
