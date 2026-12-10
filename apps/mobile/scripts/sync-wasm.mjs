// SPDX-License-Identifier: AGPL-3.0-or-later
// Copies freshly built wasm-pack output from `irondocuments-rs/apps/reader/web/pkg/`
// into `apps/mobile/assets/wasm/` for Expo Go local WebView bundling.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const mobileRoot = path.resolve(here, "..");
const repoRoot = path.resolve(mobileRoot, "..", "..");
const srcDir = path.join(repoRoot, "irondocuments-rs", "apps", "reader", "web", "pkg");
const destDir = path.join(mobileRoot, "assets", "wasm");

const required = ["irondoc_reader.js", "irondoc_reader_bg.wasm"];

if (!fs.existsSync(srcDir)) {
  console.error(`Missing WASM build at ${srcDir}. Run wasm-pack build first.`);
  process.exit(1);
}

fs.mkdirSync(destDir, { recursive: true });
for (const file of required) {
  const from = path.join(srcDir, file);
  const to = path.join(destDir, file);
  if (!fs.existsSync(from)) {
    console.error(`Missing required WASM artifact: ${from}`);
    process.exit(1);
  }
  fs.copyFileSync(from, to);
  const size = fs.statSync(to).size;
  console.log(`Synced ${file} (${size} bytes) -> ${path.relative(repoRoot, to)}`);
}
