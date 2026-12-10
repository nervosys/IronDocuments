// SPDX-License-Identifier: AGPL-3.0-or-later
// Tier 1B LAN Companion transport & `adf-sync/v1` WebSocket delta client.
// Connects an Expo Go device on local Wi-Fi to an `irondoc-reader` desktop
// host or self-hosted `adf-sync` relay for multi-device convergence and
// ephemeral collaborator/agent presence.

import { CanvasOp, EngineTransport, SyncFrontier } from "./transport";

export interface PresenceFrame {
  type: "presence_frame";
  doc_id: string;
  actor_id: number;
  actor_name: string;
  is_agent: boolean;
  status: "idle" | "reading" | "working";
  task?: string;
  cancel_token_id?: string;
  ttl_ms: number;
}

export interface CompanionConfig {
  endpointUrl: string;
  pairingToken: string;
  onPresence?: (frame: PresenceFrame) => void;
}

export class CompanionBridgeTransport implements EngineTransport {
  readonly kind = "companion" as const;

  private ws: WebSocket | null = null;
  private connected = false;
  private seq = 1;
  private pending = new Map<string, { resolve: (v: unknown) => void; reject: (e: Error) => void }>();

  constructor(private readonly config: CompanionConfig) {}

  isReady(): boolean {
    return this.connected && this.ws !== null;
  }

  connect(): Promise<void> {
    return new Promise((resolve, reject) => {
      try {
        const url = new URL(this.config.endpointUrl);
        if (this.config.pairingToken) {
          url.searchParams.set("token", this.config.pairingToken);
        }
        const socket = new WebSocket(url.toString());
        this.ws = socket;
        socket.onopen = () => {
          this.connected = true;
          resolve();
        };
        socket.onerror = () => {
          this.connected = false;
          reject(new Error(`Could not connect to companion at ${this.config.endpointUrl}`));
        };
        socket.onclose = () => {
          this.connected = false;
          for (const [, call] of this.pending) {
            call.reject(new Error("Companion connection closed"));
          }
          this.pending.clear();
        };
        socket.onmessage = (event) => {
          this.onMessage(String(event.data));
        };
      } catch (err) {
        reject(err instanceof Error ? err : new Error(String(err)));
      }
    });
  }

  disconnect(): void {
    this.ws?.close();
    this.ws = null;
    this.connected = false;
  }

  sendFrontier(frontier: SyncFrontier): void {
    if (!this.ws || !this.connected) return;
    this.ws.send(JSON.stringify({ type: "adf_sync_frontier", frontier }));
  }

  cancelAgentTask(cancelTokenId: string): void {
    if (!this.ws || !this.connected) return;
    this.ws.send(JSON.stringify({ type: "cancel_agent_task", cancel_token_id: cancelTokenId }));
  }

  private onMessage(raw: string): void {
    let payload: Record<string, unknown>;
    try {
      payload = JSON.parse(raw) as Record<string, unknown>;
    } catch {
      return;
    }
    if (payload.type === "presence_frame" && this.config.onPresence) {
      this.config.onPresence(payload as unknown as PresenceFrame);
      return;
    }
    const id = typeof payload.id === "string" ? payload.id : null;
    if (!id) return;
    const call = this.pending.get(id);
    if (!call) return;
    this.pending.delete(id);
    if (typeof payload.error === "string") {
      call.reject(new Error(payload.error));
    } else {
      call.resolve(payload.result);
    }
  }

  private rpc<T>(method: string, params: Record<string, unknown> = {}): Promise<T> {
    if (!this.ws || !this.connected) {
      return Promise.reject(new Error("Companion bridge is not connected"));
    }
    const id = `sync-${this.seq++}`;
    return new Promise<T>((resolve, reject) => {
      this.pending.set(id, { resolve: resolve as (v: unknown) => void, reject });
      this.ws?.send(JSON.stringify({ id, method, params }));
    });
  }

  execute(
    action: string,
    params: Record<string, unknown> = {},
    asUser = false,
  ): Promise<Record<string, unknown>> {
    return this.rpc<Record<string, unknown>>(asUser ? "execute_user" : "execute", {
      action,
      args: params,
    });
  }

  openBytes(bytes: Uint8Array, name?: string): Promise<Record<string, unknown>> {
    return this.execute("open_bytes", { bytes: Array.from(bytes), name }, true);
  }

  renderPage(width: number, height: number, zoom: number): Promise<CanvasOp[]> {
    return this.rpc<CanvasOp[]>("render_page", { width, height, zoom });
  }

  pageCount(): Promise<number> {
    return this.rpc<number>("page_count");
  }

  isDirty(): Promise<boolean> {
    return this.rpc<boolean>("is_dirty");
  }

  capabilities(): Promise<Record<string, unknown>> {
    return this.rpc<Record<string, unknown>>("capabilities");
  }
}
