// Headless in-browser validation of the WebGL2 renderer.
// Serves the repo, renders demos/sample.pdf in a real browser (Firefox, then
// Chromium/SwiftShader — Brave's engine — as fallback), reads back GL pixels,
// and asserts content was drawn. Run: node irondocuments-rs/render/test-render.mjs
//
// Environment:
//   IRON_BROWSER_CHANNEL=msedge  launch Chromium through an installed channel
//                                (e.g. msedge, chrome) instead of Playwright's bundle
//   SKIP_FF=1                    do not try Firefox
// A browser whose executable is not installed is reported as SKIPPED, never as
// a pass. Exit codes: 0 = a browser rendered and every assertion held,
// 1 = a browser ran and the renderer failed, 2 = no browser could run at all.
import { firefox, chromium } from "playwright";
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const MIME = {
  ".js": "text/javascript", ".mjs": "text/javascript", ".wasm": "application/wasm",
  ".html": "text/html", ".pdf": "application/pdf", ".json": "application/json",
};

// A reflowable document, served from memory. It has no geometry of its own, so
// rendering it exercises the typesetter end to end: parse -> semantic model ->
// typeset -> display list -> WebGL. Markdown keeps the fixture a plain string,
// so no binary is committed to make this run.
const MARKDOWN_FIXTURE = `# Quarterly Report

Revenue grew by **12%** across all *regions* this quarter, and the pipeline for
next quarter looks materially stronger than it did three months ago.

## Highlights

- Hiring is on plan
- Churn is down
  - Enterprise churn down 3pp

| Region | Growth |
| --- | --- |
| EMEA | 8% |
| APAC | 17% |

> Best quarter on record.
`;
const FIXTURE_PATH = "/__fixture__/report.md";

const server = http.createServer((req, res) => {
  const rel = decodeURIComponent(req.url.split("?")[0]);
  if (rel === FIXTURE_PATH) {
    res.writeHead(200, { "Content-Type": "text/markdown" });
    res.end(MARKDOWN_FIXTURE);
    return;
  }
  const file = path.join(ROOT, rel);
  fs.readFile(file, (err, data) => {
    if (err) { res.writeHead(404); res.end("not found"); return; }
    res.writeHead(200, { "Content-Type": MIME[path.extname(file)] || "application/octet-stream" });
    res.end(data);
  });
});
await new Promise((r) => server.listen(0, r));
const url = `http://localhost:${server.address().port}/irondocuments-rs/render/harness.html`;

async function run(launch, name, opts) {
  const browser = await launch(opts);
  try {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (e) => errors.push(String(e)));
    page.on("console", (m) => { if (m.type() === "error") errors.push("console: " + m.text()); });
    await page.goto(url, { waitUntil: "load" });
    await page.waitForFunction("window.__ready === true", { timeout: 20000 });
    const res = await page.evaluate(() => window.runDemo(1, 1.5));
    // Page 6 carries a raster figure — validates the image-texture path.
    const img = await page.evaluate(() => window.runDemo(6, 1.5));
    // A reflowable document, which only has pixels because the typesetter gave
    // it some.
    const typeset = await page.evaluate(
      (src) => window.runDemo(1, 1.5, src),
      FIXTURE_PATH,
    );
    await page.screenshot({ path: path.join(ROOT, `irondocuments-rs/render/out-${name}.png`) });
    return { name, res, img, typeset, errors };
  } finally {
    await browser.close();
  }
}

// Each browser is either skipped (with the reason printed) or attempted. A
// skipped browser contributes nothing to the verdict.
const chromiumChannel = process.env.IRON_BROWSER_CHANNEL || undefined;
const targets = [
  {
    name: "firefox",
    launch: firefox,
    opts: { timeout: 60000, firefoxUserPrefs: { "webgl.force-enabled": true, "webgl.disabled": false } },
    skip: process.env.SKIP_FF === "1" ? "(SKIP_FF=1)"
      : fs.existsSync(firefox.executablePath()) ? null : "(executable not installed)",
  },
  {
    name: "chromium",
    launch: chromium,
    // `timeout` matters: a chromium that cannot reach a GL backend hangs in
    // `launch()` rather than failing, which stalls the whole run instead of
    // falling through to the next browser.
    opts: {
      channel: chromiumChannel,
      timeout: 60000,
      args: ["--use-gl=angle", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"],
    },
    skip: chromiumChannel ? null
      : fs.existsSync(chromium.executablePath()) ? null
      : "(executable not installed; set IRON_BROWSER_CHANNEL=msedge to use an installed browser)",
  },
];

let out = null;
let attempted = 0;
for (const t of targets) {
  if (t.skip) {
    console.log(`SKIPPED: ${t.name} ${t.skip}`);
    continue;
  }
  attempted++;
  try {
    out = await run(t.launch.launch.bind(t.launch), t.name, t.opts);
    if (out.res && out.res.nonwhite > 0) break;
    console.log(`[${t.name}] rendered nothing / errors:`, out.errors);
  } catch (e) {
    console.log(`[${t.name}] failed: ${e.message}`);
  }
}
server.close();

if (attempted === 0) {
  console.log("NOT RUN: no browser was available, so nothing was verified.");
  process.exit(2);
}

// Report the two surfaces separately. They fail independently — text goes to
// the 2D overlay and vectors/images to WebGL — so a combined total can stay
// healthy while one of them draws nothing at all.
const surfaces = (r) => `${r?.vector ?? 0} vector + ${r?.glyphs ?? 0} glyph px`;

if (out && out.res && out.res.nonwhite > 0) {
  console.log(`OK [${out.name}] pdf page1: ${out.res.ops} ops -> ${out.res.width}x${out.res.height}, ${surfaces(out.res)}`);
  // The image texture, measured where the picture is: the GL surface must draw
  // something inside the image rectangles, and about as much as Canvas2D does.
  const img = out.img ?? {};
  const imgOk = img.vector > 1000 && img.imageRects > 0 && img.imageGl > 0
    && Math.abs(img.imageGl - img.imageRef) <= 0.05 * img.imageRef;
  console.log(`   pdf page6 (image): ${img.ops} ops, ${surfaces(img)}; ${img.imageRects} image rect(s): GL ${img.imageGl} px vs Canvas2D ${img.imageRef} px -> image texture ${imgOk ? "DREW" : "NOT DRAWN"}`);

  // A typeset page is text, so glyphs are the thing that must be non-zero;
  // checking the total would let it pass on vector rulings alone.
  const typesetOk = out.typeset && out.typeset.glyphs > 0 && out.typeset.ops > 0;
  console.log(`   typeset markdown: ${out.typeset?.ops} ops -> ${out.typeset?.width}x${out.typeset?.height}, ${surfaces(out.typeset)} -> ${typesetOk ? "DREW" : "NOTHING"}`);
  if (out.errors?.length) console.log("   pageerrors:", out.errors);

  if (!typesetOk) {
    console.log("FAIL: a typeset document rendered nothing.");
    process.exit(1);
  }
  if (!imgOk) {
    console.log("FAIL: a page image was not drawn within 5% of the Canvas2D reference.");
    process.exit(1);
  }
  process.exit(0);
} else {
  console.log("FAIL: renderer produced no content.", out?.errors ?? "");
  process.exit(1);
}
