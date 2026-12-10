// SPDX-License-Identifier: AGPL-3.0-or-later
// Self-contained local WebView host HTML for Tier 1 Expo Go WASM execution.
// Strict Content-Security-Policy blocks all remote network requests (`connect-src 'none'`).
// Communicates solely over `window.ReactNativeWebView.postMessage` (or `window.postMessage`
// in browser/Playwright harnesses).

export function buildWasmBridgeHtml(wasmJsUrl = "./irondoc_reader.js"): string {
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta http-equiv="Content-Security-Policy" content="default-src 'self' 'unsafe-inline' 'wasm-unsafe-eval' blob: data:; connect-src 'self' blob: data:;" />
<title>IronDocuments Local WASM Engine</title>
</head>
<body>
<script type="module">
import init, { WebReader } from ${JSON.stringify(wasmJsUrl)};

function emit(payload) {
  const serialized = JSON.stringify(payload);
  if (window.ReactNativeWebView && typeof window.ReactNativeWebView.postMessage === "function") {
    window.ReactNativeWebView.postMessage(serialized);
  } else {
    window.dispatchEvent(new CustomEvent("irondoc-bridge-response", { detail: payload }));
    if (window.parent && window.parent !== window) {
      window.parent.postMessage(serialized, "*");
    }
  }
}

let reader = null;

async function boot() {
  try {
    await init();
    reader = new WebReader();
    emit({ type: "ready", capabilities: JSON.parse(reader.capabilities()) });
  } catch (err) {
    emit({ type: "fatal", error: String(err && err.message ? err.message : err) });
  }
}

async function handleRequest(msg) {
  const { id, method, params = {} } = msg;
  if (!reader) {
    emit({ id, error: "WASM engine is still initializing" });
    return;
  }
  try {
    switch (method) {
      case "capabilities":
        emit({ id, result: JSON.parse(reader.capabilities()) });
        return;
      case "page_count":
        emit({ id, result: reader.page_count() });
        return;
      case "is_dirty":
        emit({ id, result: reader.is_dirty() });
        return;
      case "set_device_pixel_ratio":
        reader.set_device_pixel_ratio(Number(params.ratio || 1));
        emit({ id, result: true });
        return;
      case "render_page": {
        const raw = reader.render_page(
          Number(params.width || 390),
          Number(params.height || 640),
          Number(params.zoom || 1),
        );
        emit({ id, result: JSON.parse(raw) });
        return;
      }
      case "open": {
        const bytes = new Uint8Array(params.bytes || []);
        const raw = reader.open(bytes);
        emit({ id, result: JSON.parse(raw) });
        return;
      }
      case "execute": {
        const raw = reader.execute(String(params.action || ""), JSON.stringify(params.args || {}));
        emit({ id, result: JSON.parse(raw) });
        return;
      }
      case "execute_user": {
        const raw = reader.execute_user(String(params.action || ""), JSON.stringify(params.args || {}));
        emit({ id, result: JSON.parse(raw) });
        return;
      }
      default:
        emit({ id, error: "unknown bridge method: " + method });
    }
  } catch (err) {
    emit({ id, error: String(err && err.message ? err.message : err) });
  }
}

window.__irondocDispatch = function (raw) {
  const msg = typeof raw === "string" ? JSON.parse(raw) : raw;
  handleRequest(msg);
};

window.addEventListener("message", (event) => {
  try {
    const msg = typeof event.data === "string" ? JSON.parse(event.data) : event.data;
    if (msg && msg.id && msg.method) handleRequest(msg);
  } catch {
    // Ignore unrelated window messages.
  }
});

boot();
</script>
</body>
</html>`;
}
