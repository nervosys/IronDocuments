// Open a visible (headed) Firefox window rendering demos/sample.pdf with the
// IronDocuments WebGL2 renderer, and keep it open. Run:
//   node irondocuments-rs/render/show-firefox.mjs
import { firefox } from "playwright";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { requestPath, sendFile } from "../serve-static.cjs";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const MIME = {
  ".js": "text/javascript", ".mjs": "text/javascript", ".wasm": "application/wasm",
  ".html": "text/html", ".pdf": "application/pdf", ".json": "application/json", ".css": "text/css",
};

const server = http.createServer((req, res) => {
  const pathname = requestPath(req, res);
  if (pathname === null) return;
  return sendFile(ROOT, pathname, MIME, res);
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const url = `http://127.0.0.1:${server.address().port}/irondocuments-rs/render/viewer.html`;

const browser = await firefox.launch({
  headless: false,
  firefoxUserPrefs: { "webgl.force-enabled": true, "webgl.disabled": false },
});
const page = await browser.newPage({ viewport: { width: 1100, height: 1300 } });
page.on("pageerror", (e) => console.log("pageerror:", String(e)));
await page.goto(url, { waitUntil: "load" });
console.log("Firefox window open at", url, "— close the window to exit.");

// Exit when the user closes the browser window.
await new Promise((resolve) => browser.on("disconnected", resolve));
server.close();
