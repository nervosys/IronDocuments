// SPDX-License-Identifier: AGPL-3.0-or-later
// Automated Playwright GUI suite verifying Web Reader collaboration features:
//   1. Selective hunk acceptance checkboxes on multi-command agent proposals
//   2. Anchored comment threads (create, @mention chip, reply, filter, resolve, reopen)
//   3. Visual screenshot capture in light & dark themes

import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".css": "text/css; charset=utf-8",
};

const server = http.createServer((req, res) => {
  const clean = (req.url || "/").split("?")[0];
  const filePath = path.resolve(here, "." + (clean === "/" ? "/index.html" : clean));
  if (!filePath.startsWith(here) || !fs.existsSync(filePath)) {
    res.writeHead(404);
    res.end("Not found");
    return;
  }
  res.writeHead(200, { "Content-Type": MIME[path.extname(filePath)] || "application/octet-stream" });
  fs.createReadStream(filePath).pipe(res);
});

let browser;
try {
  const playwright = await import("playwright");
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();

  const launchOpts = { headless: true };
  if (process.env.IRON_BROWSER_CHANNEL) launchOpts.channel = process.env.IRON_BROWSER_CHANNEL;
  browser = await playwright.chromium.launch(launchOpts);
  const page = await browser.newPage({ viewport: { width: 1360, height: 900 } });

  await page.goto(`http://127.0.0.1:${port}/`, { waitUntil: "networkidle" });
  await page.waitForFunction(() => Boolean(window.apdf));

  // Create a document from template and open block editor
  const created = await page.evaluate(() =>
    window.apdf.act("create_from_template", {
      template_id: "exec_brief",
      params: { title: "Collaboration Review", audience: "Board" },
    }),
  );
  assert.equal(created.template_id, "exec_brief");
  await page.evaluate(() => window.apdf.render());

  await page.click("#editBlocks");
  await page.waitForSelector("#blockEditor:not([hidden])");

  // Stage a 2-command agent proposal
  const proposal = await page.evaluate(() => {
    const blocks = window.apdf.act("get_blocks");
    const first = blocks.blocks[0];
    return window.apdf.act("propose_transaction", {
      base_revision: blocks.revision,
      rationale: "Add two review paragraphs for selective hunk test",
      commands: [
        {
          command: "insert_block",
          after: first.id,
          block: { block: "paragraph", content: [{ inline: "run", text: "KEEP_THIS_HUNK_ALPHA" }] },
        },
        {
          command: "insert_block",
          after: first.id,
          block: { block: "paragraph", content: [{ inline: "run", text: "SKIP_THIS_HUNK_BETA" }] },
        },
      ],
    });
  });
  assert.ok(proposal.proposal?.id, `Proposal failed: ${JSON.stringify(proposal)}`);

  // Refresh draft so proposal queue renders the 2-hunk selector
  await page.click("#refreshDraft");
  await page.waitForSelector(".hunkSelector input[type='checkbox']");
  const boxCount = await page.locator(".hunkSelector input[type='checkbox']").count();
  assert.equal(boxCount, 2, "Expected 2 hunk checkboxes for 2-command proposal");

  // Uncheck the second hunk (index 1) and accept
  await page.locator(".hunkSelector input[type='checkbox'][data-hunk-index='1']").uncheck();
  const label = `${proposal.proposal.id.counter}:${proposal.proposal.id.actor}`;
  await page.getByRole("button", { name: `Accept proposal ${label}` }).click();

  const textsAfter = await page.evaluate(() =>
    window.apdf.act("get_blocks").blocks.map((b) => b.text).join("\n"),
  );
  assert.ok(textsAfter.includes("KEEP_THIS_HUNK_ALPHA"), "Checked hunk must be committed");
  assert.ok(!textsAfter.includes("SKIP_THIS_HUNK_BETA"), "Unchecked hunk must be skipped");

  // Post a block-anchored comment with @mention
  await page.locator("#blockList button").first().click();
  await page.selectOption("#commentAnchorMode", "block");
  await page.fill("#commentBody", "Verify revenue chart with @analyst before publishing.");
  await page.click("#commentPost");

  await page.waitForSelector(".commentCard");
  assert.equal(await page.locator(".mentionChip").first().textContent(), "@analyst");
  assert.equal(await page.locator("#commentCount").textContent(), "1");

  // Reply to thread
  const threadId = await page.locator(".commentCard").first().getAttribute("data-thread-id");
  await page.locator(".commentActions input").first().fill("Double-checked and verified.");
  await page.locator(".commentActions button", { hasText: "Reply" }).first().click();
  await page.waitForFunction(() => document.querySelectorAll(".commentMsg").length === 2);

  // Capture light & dark visual inspection screenshots in .qa (gitignored)
  const qaDir = path.join(here, ".qa");
  fs.mkdirSync(qaDir, { recursive: true });
  await page.locator("#commentSection").scrollIntoViewIfNeeded();
  await page.screenshot({ path: path.join(qaDir, "collab-light.png"), fullPage: false });

  await page.click("#themeToggle");
  await page.screenshot({ path: path.join(qaDir, "collab-dark.png"), fullPage: false });
  await page.click("#themeToggle");

  // Resolve and reopen the thread
  await page.getByRole("button", { name: `Resolve ${threadId}` }).click();
  await page.waitForSelector(".commentCard.status-resolved");

  await page.selectOption("#commentFilter", "open");
  assert.equal(await page.locator(".commentCard").count(), 0);
  await page.selectOption("#commentFilter", "resolved");
  assert.equal(await page.locator(".commentCard").count(), 1);

  await page.getByRole("button", { name: `Reopen ${threadId}` }).click();
  await page.selectOption("#commentFilter", "all");
  await page.waitForSelector(".commentCard.status-open");

  // --- Stale proposal explicit re-preview & human-assisted rebase flow ---
  const staleProposal = await page.evaluate(() => {
    const blocks = window.apdf.act("get_blocks");
    const last = blocks.blocks[blocks.blocks.length - 1];
    return window.apdf.act("propose_transaction", {
      base_revision: blocks.revision,
      rationale: "Polish final paragraph before publication",
      commands: [
        {
          command: "replace_block",
          target: last.id,
          block: { block: "paragraph", content: [{ inline: "run", text: "REBASED_FINAL_PARAGRAPH" }] },
        },
      ],
    });
  });
  assert.ok(staleProposal.proposal?.id, "Failed to create stale-rebase proposal");

  // Make a disjoint human edit to block 0 so the proposal turns stale
  await page.evaluate(() => {
    const blocks = window.apdf.act("get_blocks");
    const first = blocks.blocks[0];
    return window.apdf.act("execute_transaction", {
      base_revision: blocks.revision,
      commands: [
        {
          command: "replace_block",
          target: first.id,
          block: { block: "heading", level: 1, content: [{ inline: "run", text: "Updated Title Before Rebase" }] },
        },
      ],
    });
  });

  await page.click("#refreshDraft");
  const staleLabel = `${staleProposal.proposal.id.counter}:${staleProposal.proposal.id.actor}`;
  // Default Accept button must remain disabled on stale proposals!
  assert.equal(
    await page.getByRole("button", { name: `Accept proposal ${staleLabel}` }).isDisabled(),
    true,
    "Default Accept must stay disabled for stale proposals",
  );
  // Click explicit Re-preview button, check disjoint badge, then Accept re-previewed
  await page.getByRole("button", { name: `Re-preview ${staleLabel} against current revision` }).click();
  await page.waitForSelector(".rebaseBadge.disjoint");
  await page.getByRole("button", { name: `Accept re-previewed ${staleLabel}` }).click();

  const rebasedTexts = await page.evaluate(() =>
    window.apdf.act("get_blocks").blocks.map((b) => b.text).join("\n"),
  );
  assert.ok(rebasedTexts.includes("Updated Title Before Rebase"), "Disjoint human edit preserved");
  assert.ok(rebasedTexts.includes("REBASED_FINAL_PARAGRAPH"), "Explicitly re-previewed proposal applied");

  // --- Governance Policy check inside Live Sync & Governance drawer ---
  await page.click("#liveSyncSection summary");
  await page.selectOption("#policyRoleSelect", "research_agent");
  await page.selectOption("#policyActionSelect", "propose_transaction");
  await page.click("#policyCheckBtn");
  assert.equal(await page.locator("#policyVerdict").getAttribute("data-allowed"), "false");

  await page.selectOption("#policyRoleSelect", "drafting_agent");
  await page.click("#policyCheckBtn");
  assert.equal(await page.locator("#policyVerdict").getAttribute("data-allowed"), "true");

  console.log("PASS test-collab.mjs (selective hunks + stale rebase + anchored comments + policy + light/dark UI)");
} finally {
  await browser?.close();
  server.close();
}
