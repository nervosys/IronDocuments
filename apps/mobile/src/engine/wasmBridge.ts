// SPDX-License-Identifier: AGPL-3.0-or-later
// Tier 1 Expo Go transport: routes EngineTransport calls to a local hidden
// WebView running the exact compiled Rust `WebReader` WASM binary.

import { CanvasOp, EngineTransport } from "./transport";

interface PendingCall {
  resolve: (value: unknown) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

export class WasmWebViewTransport implements EngineTransport {
  readonly kind = "wasm-webview" as const;

  private ready = false;
  private seq = 1;
  private sender: ((script: string) => void) | null = null;
  private pending = new Map<string, PendingCall>();
  private queued: Array<() => void> = [];
  private readonly timeoutMs: number;

  constructor(timeoutMs = 15_000) {
    this.timeoutMs = timeoutMs;
  }

  attachSender(injectJavaScript: (script: string) => void): void {
    this.sender = injectJavaScript;
    this.flushQueue();
  }

  detachSender(): void {
    this.sender = null;
    this.ready = false;
  }

  isReady(): boolean {
    return this.ready && this.sender !== null;
  }

  handleMessage(raw: string): void {
    let payload: Record<string, unknown>;
    try {
      payload = JSON.parse(raw) as Record<string, unknown>;
    } catch {
      return;
    }

    if (payload.type === "ready") {
      this.ready = true;
      this.flushQueue();
      return;
    }

    if (payload.type === "fatal") {
      const err = new Error(String(payload.error || "WASM engine failed to initialize"));
      for (const [, call] of this.pending) {
        clearTimeout(call.timer);
        call.reject(err);
      }
      this.pending.clear();
      return;
    }

    const id = typeof payload.id === "string" ? payload.id : null;
    if (!id) return;
    const call = this.pending.get(id);
    if (!call) return;
    this.pending.delete(id);
    clearTimeout(call.timer);

    if (typeof payload.error === "string") {
      call.reject(new Error(payload.error));
    } else {
      call.resolve(payload.result);
    }
  }

  private flushQueue(): void {
    if (!this.ready || !this.sender) return;
    const jobs = this.queued.splice(0, this.queued.length);
    for (const job of jobs) job();
  }

  private call<T>(method: string, params: Record<string, unknown> = {}): Promise<T> {
    const id = `rpc-${this.seq++}`;
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`WASM bridge timed out calling ${method}`));
      }, this.timeoutMs);

      this.pending.set(id, {
        resolve: resolve as (v: unknown) => void,
        reject,
        timer,
      });

      const send = () => {
        if (!this.sender) {
          clearTimeout(timer);
          this.pending.delete(id);
          reject(new Error("WASM WebView is not mounted"));
          return;
        }
        const encoded = JSON.stringify({ id, method, params });
        this.sender(`window.__irondocDispatch(${JSON.stringify(encoded)}); true;`);
      };

      if (this.ready && this.sender) {
        send();
      } else {
        this.queued.push(send);
      }
    });
  }

  execute(
    action: string,
    params: Record<string, unknown> = {},
    asUser = false,
  ): Promise<Record<string, unknown>> {
    return this.call<Record<string, unknown>>(asUser ? "execute_user" : "execute", {
      action,
      args: params,
    });
  }

  openBytes(bytes: Uint8Array, name?: string): Promise<Record<string, unknown>> {
    if (name) {
      return this.execute("open_bytes", { bytes: Array.from(bytes), name }, true);
    }
    return this.call<Record<string, unknown>>("open", { bytes: Array.from(bytes) });
  }

  renderPage(width: number, height: number, zoom: number): Promise<CanvasOp[]> {
    return this.call<CanvasOp[]>("render_page", { width, height, zoom });
  }

  pageCount(): Promise<number> {
    return this.call<number>("page_count");
  }

  isDirty(): Promise<boolean> {
    return this.call<boolean>("is_dirty");
  }

  capabilities(): Promise<Record<string, unknown>> {
    return this.call<Record<string, unknown>>("capabilities");
  }
}
