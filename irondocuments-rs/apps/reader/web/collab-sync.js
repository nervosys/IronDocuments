// SPDX-License-Identifier: AGPL-3.0-or-later
// Live adf-sync/v1 WebSocket client, ephemeral presence display, remote
// CancelToken agent kill-switch, and WorkspacePolicy role inspector for Web Reader.

export class LiveSyncBar {
  constructor({ act, status }) {
    this.act = act;
    this.status = status;
    this.ws = null;
    this.presence = new Map();

    this.urlInput = document.getElementById("syncRelayUrl");
    this.tokenInput = document.getElementById("syncRelayToken");
    this.connectBtn = document.getElementById("syncConnect");
    this.stateBadge = document.getElementById("syncStateBadge");
    this.presenceList = document.getElementById("presenceList");
    this.agentBar = document.getElementById("agentWorkingBar");
    this.agentTaskText = document.getElementById("agentWorkingTask");
    this.agentCancelBtn = document.getElementById("agentCancelBtn");
    this.policyRole = document.getElementById("policyRoleSelect");
    this.policyAction = document.getElementById("policyActionSelect");
    this.policyCheckBtn = document.getElementById("policyCheckBtn");
    this.policyVerdict = document.getElementById("policyVerdict");

    this.activeCancelToken = null;

    this.connectBtn?.addEventListener("click", () => {
      if (this.ws) this.disconnect();
      else this.connect();
    });
    this.agentCancelBtn?.addEventListener("click", () => this.cancelActiveAgent());
    this.policyCheckBtn?.addEventListener("click", () => this.checkPolicy());
  }

  connect() {
    const base = (this.urlInput?.value || "").trim();
    if (!base) {
      this.status.textContent = "Enter a relay WebSocket URL (e.g. ws://127.0.0.1:4180/adf-sync).";
      return;
    }
    let endpoint = base;
    const token = (this.tokenInput?.value || "").trim();
    if (token) {
      const sep = endpoint.includes("?") ? "&" : "?";
      endpoint = `${endpoint}${sep}token=${encodeURIComponent(token)}`;
    }
    try {
      const ws = new WebSocket(endpoint);
      this.ws = ws;
      this.setBadge("connecting", "Connecting…");
      ws.onopen = () => {
        this.setBadge("connected", "Connected");
        if (this.connectBtn) this.connectBtn.textContent = "Disconnect";
      };
      ws.onmessage = (event) => {
        try {
          const msg = JSON.parse(String(event.data));
          this.handleMessage(msg);
        } catch {
          // Ignore malformed relay frames.
        }
      };
      ws.onerror = () => {
        this.setBadge("offline", "Connection failed");
      };
      ws.onclose = () => {
        this.ws = null;
        this.presence.clear();
        this.renderPresence();
        this.setBadge("offline", "Offline");
        if (this.connectBtn) this.connectBtn.textContent = "Connect relay";
      };
    } catch (err) {
      this.status.textContent = `Could not connect: ${err.message}`;
    }
  }

  disconnect() {
    this.ws?.close();
    this.ws = null;
    this.presence.clear();
    this.renderPresence();
    this.setBadge("offline", "Offline");
    if (this.connectBtn) this.connectBtn.textContent = "Connect relay";
  }

  handleMessage(msg) {
    if (msg.type === "welcome" && Array.isArray(msg.presence)) {
      this.presence.clear();
      for (const frame of msg.presence) {
        this.presence.set(frame.actor_id, frame);
      }
      this.renderPresence();
      return;
    }
    if (msg.type === "presence_frame" && typeof msg.actor_id === "number") {
      this.presence.set(msg.actor_id, msg);
      this.renderPresence();
      return;
    }
    if (msg.type === "task_cancelled") {
      for (const frame of this.presence.values()) {
        if (frame.cancel_token_id === msg.cancel_token_id) {
          frame.status = "idle";
          frame.task = null;
          frame.cancel_token_id = null;
        }
      }
      this.renderPresence();
      this.status.textContent = `Cancelled agent task ${msg.cancel_token_id}.`;
    }
  }

  cancelActiveAgent() {
    if (!this.activeCancelToken || !this.ws || this.ws.readyState !== WebSocket.OPEN) return;
    this.ws.send(JSON.stringify({
      type: "cancel_agent_task",
      cancel_token_id: this.activeCancelToken,
    }));
    this.status.textContent = `Requested cancellation for ${this.activeCancelToken}.`;
  }

  renderPresence() {
    if (!this.presenceList) return;
    const frames = Array.from(this.presence.values());
    const chips = frames.map((f) => {
      const span = document.createElement("span");
      span.className = f.is_agent ? "presenceChip agent" : "presenceChip human";
      span.textContent = `${f.actor_name}${f.is_agent ? " (agent)" : ""} · ${f.status}`;
      return span;
    });
    this.presenceList.replaceChildren(...chips);

    const working = frames.find((f) => f.is_agent && f.status === "working" && f.cancel_token_id);
    if (working && this.agentBar && this.agentTaskText) {
      this.activeCancelToken = working.cancel_token_id;
      this.agentTaskText.textContent = `${working.actor_name}: ${working.task || "Working…"}`;
      this.agentBar.hidden = false;
    } else if (this.agentBar) {
      this.activeCancelToken = null;
      this.agentBar.hidden = true;
    }
  }

  setBadge(kind, label) {
    if (!this.stateBadge) return;
    this.stateBadge.className = `statusPill sync-${kind}`;
    this.stateBadge.textContent = label;
  }

  checkPolicy() {
    const role = this.policyRole?.value || "drafting_agent";
    const action = this.policyAction?.value || "propose_transaction";
    const res = this.act("evaluate_policy", { role, action });
    if (!this.policyVerdict) return;
    if (res.error) {
      this.policyVerdict.textContent = res.error;
      this.policyVerdict.dataset.allowed = "false";
      return;
    }
    const d = res.decision;
    this.policyVerdict.dataset.allowed = String(Boolean(d?.allowed));
    this.policyVerdict.textContent = d?.allowed
      ? `ALLOWED (${d.role}): ${d.reason}`
      : `DENIED (${d.role}): ${d.reason}`;
  }
}
