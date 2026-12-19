// SPDX-License-Identifier: AGPL-3.0-or-later
// Unified multi-document workspace for IronDocuments Web Reader:
//   - Multi-document tabs (each owning an isolated WebReader, Autosave, recovery ID,
//     zoom, and adaptive view state) matching Desktop's list_tabs / switch_tab / close
//     and DIRTY_CLOSE_REFUSAL contract.
//   - Persistent Recent Documents store (bounded localStorage with optional snapshot bytes).
//   - Edit History Timeline modal with actor attribution, conflict check, and undo/redo.

export const DIRTY_CLOSE_REFUSAL =
  "This document has unsaved changes. Save it, or discard the changes, before closing it.";

const RECENTS_KEY = "irondocuments.recents.v1";
const MAX_RECENTS = 12;
const MAX_RECENT_ENTRY_BYTES = 256 * 1024;
const MAX_RECENTS_TOTAL_B64 = 1_500_000;

function bytesToBase64(bytes) {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

function base64ToBytes(b64) {
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) out[i] = binary.charCodeAt(i);
  return out;
}

export function detectDocumentKind(reader, formatHint = "") {
  if (!reader || reader.page_count() === 0) return "empty";
  const fmt = String(formatHint || "").toLowerCase();
  if (fmt === "pdf") return "pdf";
  try {
    const wb = JSON.parse(reader.execute("get_workbook", "{}"));
    if (!wb.error && wb.workbook) return "spreadsheet";
  } catch {}
  try {
    const slides = JSON.parse(reader.execute("get_slides", "{}"));
    if (!slides.error && Array.isArray(slides.slides) && slides.slides.length > 0) {
      return "presentation";
    }
  } catch {}
  try {
    const nb = JSON.parse(reader.execute("get_notebook", "{}"));
    if (!nb.error && nb.notebook) return "notebook";
  } catch {}
  try {
    const pdf = JSON.parse(reader.execute("get_pdf_annotations", "{}"));
    if (!pdf.error && typeof pdf.pdf_pages === "number" && pdf.pdf_pages > 0) {
      return "pdf";
    }
  } catch {}
  if (["xlsx", "xls", "ods", "csv"].includes(fmt)) return "spreadsheet";
  if (["pptx", "odp"].includes(fmt)) return "presentation";
  return "document";
}

export function kindBadgeLabel(kind) {
  switch (kind) {
    case "spreadsheet": return "Sheet";
    case "presentation": return "Slides";
    case "pdf": return "PDF";
    case "notebook": return "Notes";
    case "document": return "Doc";
    default: return "Start";
  }
}

export class RecentsStore {
  constructor(storageKey = RECENTS_KEY) {
    this.storageKey = storageKey;
  }

  list() {
    try {
      const raw = localStorage.getItem(this.storageKey);
      if (!raw) return [];
      const parsed = JSON.parse(raw);
      return Array.isArray(parsed) ? parsed.slice(0, MAX_RECENTS) : [];
    } catch {
      return [];
    }
  }

  record({ title, format = "", kind = "document", bytes = null, fileName = "" }) {
    const cleanTitle = String(title || fileName || "Untitled").trim() || "Untitled";
    const id = `${cleanTitle.toLowerCase()}::${format || kind}`;
    const existing = this.list().filter((item) => item.id !== id);
    let bytesBase64 = null;
    const sizeBytes = bytes ? bytes.length : 0;
    if (bytes && bytes.length > 0 && bytes.length <= MAX_RECENT_ENTRY_BYTES) {
      try {
        bytesBase64 = bytesToBase64(bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes));
      } catch {
        bytesBase64 = null;
      }
    }
    const entry = {
      id,
      title: cleanTitle,
      fileName: fileName || cleanTitle,
      format: String(format || ""),
      kind,
      sizeBytes,
      openedAt: Date.now(),
      bytesBase64,
    };
    const next = [entry, ...existing].slice(0, MAX_RECENTS);
    this._saveBounded(next);
    return entry;
  }

  getBytes(id) {
    const found = this.list().find((item) => item.id === id);
    if (!found || !found.bytesBase64) return null;
    try {
      return { entry: found, bytes: base64ToBytes(found.bytesBase64) };
    } catch {
      return null;
    }
  }

  remove(id) {
    const next = this.list().filter((item) => item.id !== id);
    this._saveBounded(next);
  }

  clear() {
    try { localStorage.removeItem(this.storageKey); } catch {}
  }

  _saveBounded(items) {
    let totalB64 = 0;
    const trimmed = items.map((item) => {
      if (!item.bytesBase64) return item;
      if (totalB64 + item.bytesBase64.length > MAX_RECENTS_TOTAL_B64) {
        return { ...item, bytesBase64: null };
      }
      totalB64 += item.bytesBase64.length;
      return item;
    });
    try {
      localStorage.setItem(this.storageKey, JSON.stringify(trimmed));
    } catch {
      // Storage quota tight: keep metadata without embedded bytes.
      try {
        localStorage.setItem(
          this.storageKey,
          JSON.stringify(trimmed.map((item) => ({ ...item, bytesBase64: null }))),
        );
      } catch {}
    }
  }
}

export class WorkspaceManager {
  constructor({ createReader, createAutosave, newRecoveryId, onChange }) {
    this.createReader = createReader;
    this.createAutosave = createAutosave;
    this.newRecoveryId = newRecoveryId;
    this.onChange = onChange;
    this.seq = 1;
    this.tabs = [];
    this.activeIndex = 0;
    this.addTab({ activate: true, silent: true });
  }

  get activeTab() {
    return this.tabs[this.activeIndex];
  }

  get reader() {
    return this.activeTab.reader;
  }

  addTab({ activate = true, silent = false } = {}) {
    const id = `tab-${this.seq++}`;
    const tab = {
      id,
      reader: this.createReader(),
      title: "",
      fileName: "",
      format: "",
      kind: "empty",
      zoom: 1,
      zoomMode: "fit_width",
      scrollY: 0,
      viewMode: "page",
      recoveryId: this.newRecoveryId(),
      restoredRecoveryId: null,
      lastCheckpointRevision: null,
      target: null,
      pendingDelivery: null,
      autosave: null,
      autosaveStatus: { state: "off" },
    };
    tab.autosave = this.createAutosave(tab);
    this.tabs.push(tab);
    if (activate) this.activeIndex = this.tabs.length - 1;
    if (!silent) this.onChange?.({ reason: "add", tab, index: this.activeIndex });
    return tab;
  }

  syncActiveMetadata({ title, fileName, format } = {}) {
    const tab = this.activeTab;
    if (typeof title === "string") tab.title = title;
    if (typeof fileName === "string") tab.fileName = fileName;
    if (typeof format === "string") tab.format = format;
    tab.kind = detectDocumentKind(tab.reader, tab.format);
    if (tab.kind === "empty") {
      tab.title = "";
      tab.format = "";
      tab.viewMode = "page";
    }
    return tab;
  }

  listTabs() {
    return {
      active: this.activeIndex,
      tabs: this.tabs.map((tab, index) => ({
        index,
        id: tab.id,
        title: tab.title || (tab.kind === "empty" ? "New tab" : "Untitled"),
        format: tab.format,
        kind: tab.kind,
        dirty: tab.reader.is_dirty(),
        pages: tab.reader.page_count(),
        active: index === this.activeIndex,
      })),
    };
  }

  switchTab(index) {
    if (typeof index !== "number" || !Number.isInteger(index) || index < 0 || index >= this.tabs.length) {
      return { error: `tab index ${index} is out of range (0..${this.tabs.length - 1})` };
    }
    if (index === this.activeIndex) {
      return { ok: true, active: this.activeIndex, tab: this.listTabs().tabs[this.activeIndex] };
    }
    this.activeIndex = index;
    const active = this.activeTab;
    this.onChange?.({ reason: "switch", tab: active, index: this.activeIndex });
    return { ok: true, active: this.activeIndex, tab: this.listTabs().tabs[this.activeIndex] };
  }

  closeTab(index = this.activeIndex, { discard = false } = {}) {
    const targetIndex = typeof index === "number" ? index : this.activeIndex;
    if (!Number.isInteger(targetIndex) || targetIndex < 0 || targetIndex >= this.tabs.length) {
      return { error: `tab index ${targetIndex} is out of range` };
    }
    const tab = this.tabs[targetIndex];
    if (tab.reader.is_dirty() && !discard) {
      return { error: DIRTY_CLOSE_REFUSAL };
    }
    tab.autosave?.cancel();
    if (tab.pendingDelivery) {
      try { tab.reader.execute("cancel_save", JSON.stringify({ token: tab.pendingDelivery })); } catch {}
      tab.pendingDelivery = null;
    }
    try { tab.reader.free?.(); } catch {}
    this.tabs.splice(targetIndex, 1);
    if (this.tabs.length === 0) {
      this.addTab({ activate: true, silent: true });
    } else if (this.activeIndex >= this.tabs.length) {
      this.activeIndex = this.tabs.length - 1;
    } else if (targetIndex < this.activeIndex) {
      this.activeIndex -= 1;
    }
    this.onChange?.({ reason: "close", tab: this.activeTab, index: this.activeIndex });
    return { closed: targetIndex, active: this.activeIndex, tabs: this.listTabs().tabs };
  }

  hasAnyDirty() {
    return this.tabs.some((tab) => tab.reader.is_dirty());
  }

  shouldShowTabBar() {
    return this.tabs.length > 1 || this.tabs[0]?.kind !== "empty";
  }
}

export class HistoryDrawer {
  constructor({ dialogEl, listEl, emptyEl, summaryEl, closeBtn, undoBtn, redoBtn, actUser, onMutated, announce }) {
    this.dialogEl = dialogEl;
    this.listEl = listEl;
    this.emptyEl = emptyEl;
    this.summaryEl = summaryEl;
    this.closeBtn = closeBtn;
    this.undoBtn = undoBtn;
    this.redoBtn = redoBtn;
    this.actUser = actUser;
    this.onMutated = onMutated;
    this.announce = announce;
    this.triggerEl = null;

    this.closeBtn?.addEventListener("click", () => this.close());
    this.dialogEl?.addEventListener("close", () => {
      if (this.triggerEl && typeof this.triggerEl.focus === "function") {
        this.triggerEl.focus();
      }
      this.triggerEl = null;
    });
    this.undoBtn?.addEventListener("click", () => {
      const rev = this.actUser("get_revision");
      const res = this.actUser("undo", { base_revision: rev.revision ?? null });
      if (res.error) {
        this.summaryEl.textContent = res.error;
        return;
      }
      this.onMutated?.("Undid latest edit.");
      this.refresh();
    });
    this.redoBtn?.addEventListener("click", () => {
      const rev = this.actUser("get_revision");
      const res = this.actUser("redo", { base_revision: rev.revision ?? null });
      if (res.error) {
        this.summaryEl.textContent = res.error;
        return;
      }
      this.onMutated?.("Redid edit.");
      this.refresh();
    });
  }

  open(trigger = document.activeElement) {
    if (!this.dialogEl) return;
    this.triggerEl = trigger;
    this.refresh();
    if (!this.dialogEl.open) this.dialogEl.showModal();
    this.announce?.("Opened edit history timeline.");
  }

  close() {
    if (this.dialogEl?.open) this.dialogEl.close();
  }

  refresh() {
    if (!this.listEl) return;
    let history = [];
    const blocksRes = this.actUser("get_blocks");
    if (!blocksRes.error && Array.isArray(blocksRes.history)) {
      history = blocksRes.history;
    } else {
      const wbRes = this.actUser("get_workbook");
      if (!wbRes.error && Array.isArray(wbRes.history)) {
        history = wbRes.history;
      }
    }
    this.listEl.replaceChildren();
    if (!history.length) {
      if (this.emptyEl) this.emptyEl.hidden = false;
      if (this.summaryEl) this.summaryEl.textContent = "0 recorded edit transactions.";
      return;
    }
    if (this.emptyEl) this.emptyEl.hidden = true;
    if (this.summaryEl) {
      this.summaryEl.textContent = `${history.length} edit transaction${history.length === 1 ? "" : "s"} in the durable ADF log.`;
    }
    const newestFirst = [...history].reverse();
    for (const item of newestFirst) {
      const li = document.createElement("li");
      li.className = "historyItem";
      const txId = item.transaction || item.id || null;
      const actor = item.author || item.actor_name || (item.by_agent ? "Agent" : "User");
      const badge = document.createElement("span");
      badge.className = `statusPill ${item.by_agent ? "pill-agent" : "pill-human"}`;
      badge.textContent = item.by_agent ? `Agent: ${actor}` : `Human: ${actor}`;

      const header = document.createElement("div");
      header.className = "historyHead";
      const title = document.createElement("strong");
      const kind = item.kind || item.summary || "Edit transaction";
      title.textContent = txId ? `#${txId.counter}:${txId.actor} — ${kind}` : kind;
      header.append(title, badge);

      const meta = document.createElement("div");
      meta.className = "historyMeta";
      const parts = [];
      if (typeof item.operations === "number") parts.push(`${item.operations} op(s)`);
      if (item.rationale) parts.push(`Rationale: ${item.rationale}`);
      if (item.undone) parts.push("Undone");
      meta.textContent = parts.join(" · ") || "Committed transaction";

      li.append(header, meta);

      if (txId && !item.undone && item.kind !== "undo" && item.kind !== "redo") {
        const checkBtn = document.createElement("button");
        checkBtn.type = "button";
        checkBtn.className = "btn-subtle historyCheckBtn";
        checkBtn.textContent = "Check selective undo";
        const note = document.createElement("span");
        note.className = "historyConflictNote";
        checkBtn.onclick = () => {
          const check = this.actUser("history_conflicts", { transaction: txId });
          if (check.error) {
            note.textContent = check.error;
          } else if (check.undoable) {
            note.textContent = "Safe to selectively undo (0 later conflicts).";
          } else {
            const c = Array.isArray(check.conflicts) ? check.conflicts.length : 0;
            note.textContent = `Blocked: ${check.reason || `${c} conflicting later edit(s)`}.`;
          }
        };
        const row = document.createElement("div");
        row.className = "historyRowActions";
        row.append(checkBtn, note);
        li.append(row);
      }
      this.listEl.append(li);
    }
  }
}
