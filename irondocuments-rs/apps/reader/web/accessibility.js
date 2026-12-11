// SPDX-License-Identifier: AGPL-3.0-or-later
// Vision-impaired & screen-reader accessibility controller for IronDocuments Web Reader.
// Provides WCAG 2.2 AAA high-contrast themes, OS forced-colors / prefers-contrast sync,
// dynamic UI text scaling (100%–175%), WCAG 1.4.12 text spacing, reflowable semantic
// Readable Text View (solving canvas opacity for blind/low-vision users), always-live
// screen-reader page mirror, Web Speech API Read Aloud, and focus-restoring modal dialog.

const STORAGE_KEY = "irondocuments.a11y.v1";

const DEFAULT_PREFS = Object.freeze({
  theme: "auto",        // "auto" | "light" | "dark" | "hc-light" | "hc-dark"
  textScale: "100",     // "100" | "125" | "150" | "175"
  spacing: "normal",    // "normal" | "wide"
  font: "sans",         // "sans" | "readable" | "serif" | "mono"
  reducedMotion: "auto",// "auto" | "on"
  readableMode: false,  // semantic reflowable view instead of fixed canvas
  readingGuide: false,  // high-contrast horizontal line tracker in readable mode
  speechRate: "1",      // "0.75" | "1" | "1.25" | "1.5" | "2"
});

function loadPrefs() {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return { ...DEFAULT_PREFS };
    const parsed = JSON.parse(raw);
    return { ...DEFAULT_PREFS, ...(parsed && typeof parsed === "object" ? parsed : {}) };
  } catch {
    return { ...DEFAULT_PREFS };
  }
}

function savePrefs(prefs) {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(prefs));
  } catch {
    // Private browsing or blocked storage; keep in memory.
  }
}

/** Group canvas text draw ops into clean reading-order lines. */
export function extractOpsText(ops) {
  if (!Array.isArray(ops) || ops.length === 0) return "";
  const lines = new Map();
  for (const op of ops) {
    if (op?.op !== "text" || typeof op.text !== "string") continue;
    const text = op.text.trim();
    if (!text) continue;
    const bucket = Math.round((Number(op.y) || 0) / 8);
    let row = lines.get(bucket);
    if (!row) {
      row = [];
      lines.set(bucket, row);
    }
    row.push({ x: Number(op.x) || 0, text });
  }
  const ordered = [...lines.entries()]
    .sort((a, b) => a[0] - b[0])
    .map(([, items]) =>
      items
        .sort((a, b) => a.x - b.x)
        .map((item) => item.text)
        .join(" ")
        .replace(/\s+/g, " ")
        .trim(),
    )
    .filter(Boolean);
  return ordered.join("\n");
}

/** Safely build semantic HTML elements from Markdown/plain text using DOM APIs only. */
function buildSemanticNodesFromMarkdown(doc, text) {
  const frag = doc.createDocumentFragment();
  const rawLines = String(text || "").replace(/\r\n/g, "\n").split("\n");
  let listEl = null;
  let tableRows = [];
  let paraLines = [];

  const flushPara = () => {
    if (paraLines.length === 0) return;
    const p = doc.createElement("p");
    p.textContent = paraLines.join(" ").trim();
    if (p.textContent) frag.appendChild(p);
    paraLines = [];
  };

  const flushList = () => {
    if (!listEl) return;
    frag.appendChild(listEl);
    listEl = null;
  };

  const flushTable = () => {
    if (tableRows.length === 0) return;
    const wrap = doc.createElement("div");
    wrap.className = "readableTableWrap";
    wrap.setAttribute("role", "region");
    wrap.setAttribute("aria-label", "Document table");
    wrap.tabIndex = 0;

    const table = doc.createElement("table");
    table.className = "readableTable";
    const [headRow, ...bodyRows] = tableRows;

    const thead = doc.createElement("thead");
    const trHead = doc.createElement("tr");
    for (const cell of headRow) {
      const th = doc.createElement("th");
      th.scope = "col";
      th.textContent = cell;
      trHead.appendChild(th);
    }
    thead.appendChild(trHead);
    table.appendChild(thead);

    if (bodyRows.length > 0) {
      const tbody = doc.createElement("tbody");
      for (const row of bodyRows) {
        const tr = doc.createElement("tr");
        row.forEach((cell, colIdx) => {
          const el = doc.createElement(colIdx === 0 ? "th" : "td");
          if (colIdx === 0) el.scope = "row";
          el.textContent = cell;
          tr.appendChild(el);
        });
        tbody.appendChild(tr);
      }
      table.appendChild(tbody);
    }
    wrap.appendChild(table);
    frag.appendChild(wrap);
    tableRows = [];
  };

  for (const raw of rawLines) {
    const line = raw.trim();
    if (!line) {
      flushPara();
      flushList();
      flushTable();
      continue;
    }

    // Markdown pipe table row
    if (line.startsWith("|") && line.endsWith("|") && line.length > 2) {
      flushPara();
      flushList();
      const cells = line.slice(1, -1).split("|").map((c) => c.trim());
      if (cells.every((c) => /^:?-{2,}:?$/.test(c))) continue;
      tableRows.push(cells);
      continue;
    } else {
      flushTable();
    }

    const headingMatch = /^(#{1,6})\s+(.+)$/.exec(line);
    if (headingMatch) {
      flushPara();
      flushList();
      const level = Math.min(headingMatch[1].length, 6);
      const h = doc.createElement(`h${level}`);
      h.textContent = headingMatch[2].replace(/\*\*(.+?)\*\*/g, "$1").trim();
      frag.appendChild(h);
      continue;
    }

    const bulletMatch = /^(?:[-*+]|\d+\.)\s+(.+)$/.exec(line);
    if (bulletMatch) {
      flushPara();
      const ordered = /^\d+\./.test(line);
      const tag = ordered ? "ol" : "ul";
      if (!listEl || listEl.tagName.toLowerCase() !== tag) {
        flushList();
        listEl = doc.createElement(tag);
      }
      const li = doc.createElement("li");
      li.textContent = bulletMatch[1].replace(/\*\*(.+?)\*\*/g, "$1").trim();
      listEl.appendChild(li);
      continue;
    }

    if (line.startsWith("> ")) {
      flushPara();
      flushList();
      const bq = doc.createElement("blockquote");
      bq.textContent = line.slice(2).trim();
      frag.appendChild(bq);
      continue;
    }

    flushList();
    paraLines.push(line.replace(/\*\*(.+?)\*\*/g, "$1"));
  }

  flushPara();
  flushList();
  flushTable();
  return frag;
}

export class AccessibilityManager {
  constructor({ act, reader, getReader, status, onToggleView, getPageMeta }) {
    this.act = act;
    this._getReader = typeof getReader === "function" ? getReader : () => reader;
    this.status = status;
    this.onToggleView = onToggleView;
    this.getPageMeta = getPageMeta;
    this.prefs = loadPrefs();
    this.lastTrigger = null;
    this.cachedDocKey = null;
    this.cachedText = "";
    this.cachedMarkdown = "";
    this.speaking = false;
    this.paused = false;
    this._loadingText = false;

    this.polite = document.getElementById("srAnnouncePolite");
    this.assertive = document.getElementById("srAnnounceAssertive");
    this.mirror = document.getElementById("pageA11yMirror");
    this.canvas = document.getElementById("page");
    this.readableView = document.getElementById("readableView");
    this.readableArticle = document.getElementById("readableArticle");
    this.readableToggle = document.getElementById("readableToggle");
    this.readableExit = document.getElementById("readableExit");
    this.readableSpeak = document.getElementById("readableSpeak");
    this.readingGuideBar = document.getElementById("readingGuideBar");
    this.skipToContent = document.getElementById("skipToContent");

    this.dialog = document.getElementById("a11yDialog");
    this.openBtn = document.getElementById("a11yOpen");
    this.closeBtn = document.getElementById("a11yClose");
    this.resetBtn = document.getElementById("a11yReset");
    this.themeSelect = document.getElementById("a11yTheme");
    this.scaleSelect = document.getElementById("a11yScale");
    this.spacingSelect = document.getElementById("a11ySpacing");
    this.fontSelect = document.getElementById("a11yFont");
    this.motionToggle = document.getElementById("a11yReduceMotion");
    this.readableCheck = document.getElementById("a11yReadableMode");
    this.guideCheck = document.getElementById("a11yReadingGuide");
    this.speechRateSelect = document.getElementById("a11ySpeechRate");
    this.speakBtn = document.getElementById("a11ySpeakBtn");
    this.pauseBtn = document.getElementById("a11yPauseBtn");
    this.stopBtn = document.getElementById("a11yStopBtn");
    this.speechStatus = document.getElementById("a11ySpeechStatus");

    this.bindEvents();
    this.applyPreferences({ announce: false });
  }

  get reader() {
    return this._getReader();
  }

  announce(message, assertive = false) {
    const region = assertive ? this.assertive : this.polite;
    if (!region || !message) return;
    region.textContent = "";
    requestAnimationFrame(() => {
      region.textContent = message;
    });
  }

  invalidateCache() {
    this.cachedDocKey = null;
    this.cachedText = "";
    this.cachedMarkdown = "";
  }

  bindEvents() {
    if (this.skipToContent) {
      this.skipToContent.addEventListener("click", () => {
        const target =
          this.prefs.readableMode && this.readableView && !this.readableView.hidden
            ? this.readableArticle
            : !document.getElementById("blockEditor").hidden
              ? document.getElementById("editMarkdown")
              : !document.getElementById("cellEditor").hidden
                ? document.getElementById("cellAddress")
                : !document.getElementById("welcomeGallery").hidden
                  ? document.getElementById("heroOpenBtn")
                  : document.getElementById("stage");
        target?.focus();
        this.announce("Moved to main document workspace.");
      });
    }

    if (this.openBtn) {
      this.openBtn.addEventListener("click", () => this.openDialog(this.openBtn));
    }
    if (this.closeBtn) {
      this.closeBtn.addEventListener("click", () => this.closeDialog());
    }
    if (this.dialog) {
      this.dialog.addEventListener("close", () => {
        this.lastTrigger?.focus();
      });
    }
    if (this.resetBtn) {
      this.resetBtn.addEventListener("click", () => {
        this.prefs = { ...DEFAULT_PREFS };
        this.stopSpeech();
        savePrefs(this.prefs);
        this.applyPreferences({ announce: true, note: "Accessibility settings reset to defaults." });
        this.syncDialogControls();
      });
    }

    if (this.themeSelect) {
      this.themeSelect.addEventListener("change", () => {
        this.prefs.theme = this.themeSelect.value;
        savePrefs(this.prefs);
        this.applyPreferences({ announce: true, note: `Theme set to ${this.themeSelect.selectedOptions[0]?.textContent || this.prefs.theme}.` });
      });
    }
    if (this.scaleSelect) {
      this.scaleSelect.addEventListener("change", () => {
        this.prefs.textScale = this.scaleSelect.value;
        savePrefs(this.prefs);
        this.applyPreferences({ announce: true, note: `Text size set to ${this.prefs.textScale} percent.` });
      });
    }
    if (this.spacingSelect) {
      this.spacingSelect.addEventListener("change", () => {
        this.prefs.spacing = this.spacingSelect.value;
        savePrefs(this.prefs);
        this.applyPreferences({ announce: true, note: this.prefs.spacing === "wide" ? "Enhanced text spacing enabled." : "Standard text spacing enabled." });
      });
    }
    if (this.fontSelect) {
      this.fontSelect.addEventListener("change", () => {
        this.prefs.font = this.fontSelect.value;
        savePrefs(this.prefs);
        this.applyPreferences({ announce: true, note: `Reading font set to ${this.fontSelect.selectedOptions[0]?.textContent || this.prefs.font}.` });
      });
    }
    if (this.motionToggle) {
      this.motionToggle.addEventListener("change", () => {
        this.prefs.reducedMotion = this.motionToggle.checked ? "on" : "auto";
        savePrefs(this.prefs);
        this.applyPreferences({ announce: true, note: this.motionToggle.checked ? "Reduced motion enabled." : "Motion follows system preference." });
      });
    }
    if (this.readableCheck) {
      this.readableCheck.addEventListener("change", () => {
        this.setReadableMode(this.readableCheck.checked);
      });
    }
    if (this.guideCheck) {
      this.guideCheck.addEventListener("change", () => {
        this.prefs.readingGuide = this.guideCheck.checked;
        savePrefs(this.prefs);
        this.applyPreferences({ announce: true, note: this.prefs.readingGuide ? "Reading guide enabled." : "Reading guide disabled." });
      });
    }
    if (this.speechRateSelect) {
      this.speechRateSelect.addEventListener("change", () => {
        this.prefs.speechRate = this.speechRateSelect.value;
        savePrefs(this.prefs);
        this.announce(`Speech rate set to ${this.prefs.speechRate} times.`);
      });
    }

    if (this.readableToggle) {
      this.readableToggle.addEventListener("click", () => this.setReadableMode(!this.prefs.readableMode));
    }
    if (this.readableExit) {
      this.readableExit.addEventListener("click", () => this.setReadableMode(false));
    }
    if (this.readableSpeak) {
      this.readableSpeak.addEventListener("click", () => this.toggleReadAloud());
    }
    if (this.speakBtn) {
      this.speakBtn.addEventListener("click", () => this.startSpeech());
    }
    if (this.pauseBtn) {
      this.pauseBtn.addEventListener("click", () => this.togglePauseSpeech());
    }
    if (this.stopBtn) {
      this.stopBtn.addEventListener("click", () => this.stopSpeech());
    }

    // Track horizontal reading guide bar smoothly when enabled in Readable View.
    if (this.readableView && this.readingGuideBar) {
      this.readableView.addEventListener("pointermove", (e) => {
        if (!this.prefs.readingGuide || this.readableView.hidden) return;
        const rect = this.readableView.getBoundingClientRect();
        const top = Math.max(0, Math.min(rect.height - 36, e.clientY - rect.top - 18));
        this.readingGuideBar.style.top = `${top}px`;
      });
    }

    // Global accessible keyboard shortcuts (Alt+A / Alt+R / Alt+S / Alt+H / Alt+1).
    document.addEventListener("keydown", (event) => {
      if (event.altKey && !event.ctrlKey && !event.metaKey) {
        const key = event.key.toLowerCase();
        if (key === "a") {
          event.preventDefault();
          this.openDialog(document.activeElement);
        } else if (key === "r") {
          event.preventDefault();
          this.setReadableMode(!this.prefs.readableMode);
        } else if (key === "s") {
          event.preventDefault();
          this.toggleReadAloud();
        } else if (key === "h") {
          event.preventDefault();
          const next =
            this.prefs.theme === "hc-dark"
              ? "hc-light"
              : this.prefs.theme === "hc-light"
                ? "auto"
                : "hc-dark";
          this.prefs.theme = next;
          savePrefs(this.prefs);
          this.applyPreferences({
            announce: true,
            note:
              next === "hc-dark"
                ? "High Contrast Dark mode enabled."
                : next === "hc-light"
                  ? "High Contrast Light mode enabled."
                  : "Theme returned to automatic.",
          });
          this.syncDialogControls();
        } else if (key === "1") {
          event.preventDefault();
          this.skipToContent?.click();
        }
      }
    });
  }

  openDialog(trigger = null) {
    if (!this.dialog) return;
    this.lastTrigger = trigger instanceof HTMLElement ? trigger : this.openBtn;
    this.syncDialogControls();
    if (!this.dialog.open) this.dialog.showModal();
    this.themeSelect?.focus();
  }

  closeDialog() {
    if (this.dialog?.open) this.dialog.close();
  }

  syncDialogControls() {
    if (this.themeSelect) this.themeSelect.value = this.prefs.theme;
    if (this.scaleSelect) this.scaleSelect.value = this.prefs.textScale;
    if (this.spacingSelect) this.spacingSelect.value = this.prefs.spacing;
    if (this.fontSelect) this.fontSelect.value = this.prefs.font;
    if (this.motionToggle) this.motionToggle.checked = this.prefs.reducedMotion === "on";
    if (this.readableCheck) this.readableCheck.checked = Boolean(this.prefs.readableMode);
    if (this.guideCheck) this.guideCheck.checked = Boolean(this.prefs.readingGuide);
    if (this.speechRateSelect) this.speechRateSelect.value = this.prefs.speechRate;
  }

  applyPreferences({ announce = false, note = "" } = {}) {
    const root = document.documentElement;
    if (this.prefs.theme === "auto") {
      delete root.dataset.theme;
    } else {
      root.dataset.theme = this.prefs.theme;
    }
    if (this.prefs.textScale && this.prefs.textScale !== "100") {
      root.dataset.textScale = this.prefs.textScale;
    } else {
      delete root.dataset.textScale;
    }
    if (this.prefs.spacing === "wide") {
      root.dataset.spacing = "wide";
    } else {
      delete root.dataset.spacing;
    }
    if (this.prefs.font && this.prefs.font !== "sans") {
      root.dataset.font = this.prefs.font;
    } else {
      delete root.dataset.font;
    }
    if (this.prefs.reducedMotion === "on") {
      root.dataset.reducedMotion = "true";
    } else {
      delete root.dataset.reducedMotion;
    }
    if (this.readableToggle) {
      this.readableToggle.setAttribute("aria-pressed", String(Boolean(this.prefs.readableMode)));
    }
    if (this.readingGuideBar) {
      this.readingGuideBar.hidden = !this.prefs.readingGuide;
    }
    this.syncReadableVisibility();
    if (announce && note) {
      this.announce(note);
      if (this.status) this.status.textContent = note;
    }
  }

  setReadableMode(enabled) {
    this.prefs.readableMode = Boolean(enabled);
    savePrefs(this.prefs);
    this.applyPreferences({
      announce: true,
      note: this.prefs.readableMode
        ? "Readable text view enabled. Navigate using headings, lists, and tables."
        : "Visual page view enabled.",
    });
    this.syncDialogControls();
    if (this.prefs.readableMode) {
      this.renderReadableView();
      this.readableArticle?.focus();
    }
    this.onToggleView?.(this.prefs.readableMode);
  }

  syncReadableVisibility() {
    if (!this.readableView) return;
    const hasDoc = (this.reader?.page_count?.() ?? 0) > 0;
    const editorOpen =
      !document.getElementById("blockEditor").hidden ||
      !document.getElementById("cellEditor").hidden ||
      (document.getElementById("slideDeckPanel") && !document.getElementById("slideDeckPanel").hidden) ||
      (document.getElementById("pdfInspectorPanel") && !document.getElementById("pdfInspectorPanel").hidden) ||
      document.getElementById("results").classList.contains("visible");
    const showReadable = Boolean(this.prefs.readableMode) && hasDoc && !editorOpen;
    this.readableView.hidden = !showReadable;
    if (this.canvas) {
      this.canvas.setAttribute("aria-hidden", showReadable ? "true" : "false");
    }
    if (showReadable) {
      this.renderReadableView();
    }
  }

  ensureDocumentTextLoaded() {
    if (!this.reader || !this.reader.page_count()) {
      this.invalidateCache();
      return { text: "", markdown: "" };
    }
    if (this._loadingText) {
      return { text: this.cachedText, markdown: this.cachedMarkdown };
    }
    this._loadingText = true;
    try {
      const readOnly = (action, params = {}) =>
        JSON.parse(this.reader.execute(action, JSON.stringify(params)));
      const rev = readOnly("get_revision");
      const key = `${this.reader.page_count()}:${JSON.stringify(rev?.revision ?? null)}`;
      if (this.cachedDocKey === key && (this.cachedText || this.cachedMarkdown)) {
        return { text: this.cachedText, markdown: this.cachedMarkdown };
      }
      const md = readOnly("export", { to: "markdown" });
      const txt = readOnly("export", { to: "text" });
      this.cachedMarkdown = typeof md?.content === "string" ? md.content : "";
      this.cachedText = typeof txt?.content === "string" ? txt.content : this.cachedMarkdown;
      this.cachedDocKey = key;
      return { text: this.cachedText, markdown: this.cachedMarkdown };
    } finally {
      this._loadingText = false;
    }
  }

  updatePageMirror({ ops, page, pageCount, title }) {
    if (!this.mirror || !this.canvas) return;
    if (!pageCount) {
      this.mirror.replaceChildren();
      this.canvas.setAttribute("aria-label", "Document page (no document open)");
      this.syncReadableVisibility();
      return;
    }

    let text = extractOpsText(ops);
    if (!text) {
      // Fixed-layout PDFs render glyph bitmap masks rather than text draw ops;
      // populate the live screen-reader mirror from extracted semantic text.
      text = this.ensureDocumentTextLoaded().text;
    }
    const bounded = text.length > 24000 ? `${text.slice(0, 24000)}…` : text;
    const words = bounded ? bounded.split(/\s+/).filter(Boolean).length : 0;
    const pageLabel = `Page ${page} of ${pageCount}${title ? `, ${title}` : ""}, ${words} words. Press Alt+R for Readable Text View.`;
    this.canvas.setAttribute("aria-label", pageLabel);

    this.mirror.replaceChildren();
    const heading = document.createElement("h2");
    heading.textContent = `Page ${page} of ${pageCount}${title ? ` — ${title}` : ""}`;
    this.mirror.appendChild(heading);

    if (bounded) {
      for (const line of bounded.split("\n")) {
        const trimmed = line.trim();
        if (!trimmed) continue;
        const p = document.createElement("p");
        p.textContent = trimmed;
        this.mirror.appendChild(p);
      }
    } else {
      const p = document.createElement("p");
      p.textContent = "This page contains graphic content with no extractable text.";
      this.mirror.appendChild(p);
    }
    this.syncReadableVisibility();
  }

  renderReadableView() {
    if (!this.readableArticle || !this.reader || !this.reader.page_count()) return;
    const meta = this.getPageMeta?.() ?? { page: 1, pageCount: 1, title: "Document" };
    const { markdown, text } = this.ensureDocumentTextLoaded();

    this.readableArticle.replaceChildren();

    const header = document.createElement("header");
    header.className = "readableDocHeader";
    const metaLine = document.createElement("p");
    metaLine.className = "readableMeta";
    metaLine.textContent = `Readable Text View · Page ${meta.page} of ${meta.pageCount}${meta.title ? ` · ${meta.title}` : ""}`;
    header.appendChild(metaLine);
    this.readableArticle.appendChild(header);

    const source = markdown || text;
    if (source && source.trim()) {
      this.readableArticle.appendChild(buildSemanticNodesFromMarkdown(document, source));
    } else {
      const empty = document.createElement("p");
      empty.textContent = "No extractable text found in this document.";
      this.readableArticle.appendChild(empty);
    }
  }

  // --- Read Aloud (Web Speech API) -----------------------------------------

  speechSupported() {
    return typeof window !== "undefined" && "speechSynthesis" in window && typeof SpeechSynthesisUtterance !== "undefined";
  }

  setSpeechStatus(msg) {
    if (this.speechStatus) this.speechStatus.textContent = msg;
    this.announce(msg);
  }

  toggleReadAloud() {
    if (this.speaking) {
      this.stopSpeech();
    } else {
      this.startSpeech();
    }
  }

  startSpeech() {
    if (!this.speechSupported()) {
      this.setSpeechStatus("Read aloud is not supported in this browser.");
      return;
    }
    const { text } = this.ensureDocumentTextLoaded();
    const mirrorText = this.mirror?.textContent?.trim() || "";
    const toSpeak = (text || mirrorText).trim();
    if (!toSpeak) {
      this.setSpeechStatus("No document text available to read aloud.");
      return;
    }
    try {
      window.speechSynthesis.cancel();
      const utterance = new SpeechSynthesisUtterance(toSpeak.slice(0, 12000));
      utterance.rate = Number(this.prefs.speechRate) || 1;
      utterance.onend = () => {
        this.speaking = false;
        this.paused = false;
        this.syncSpeechButtons();
        this.setSpeechStatus("Finished reading aloud.");
      };
      utterance.onerror = () => {
        this.speaking = false;
        this.paused = false;
        this.syncSpeechButtons();
        this.setSpeechStatus("Read aloud stopped.");
      };
      this.speaking = true;
      this.paused = false;
      window.speechSynthesis.speak(utterance);
      this.syncSpeechButtons();
      this.setSpeechStatus(`Reading aloud at ${utterance.rate}x speed.`);
    } catch {
      this.setSpeechStatus("Could not start read aloud.");
    }
  }

  togglePauseSpeech() {
    if (!this.speechSupported() || !this.speaking) return;
    if (this.paused) {
      window.speechSynthesis.resume();
      this.paused = false;
      this.setSpeechStatus("Resumed reading aloud.");
    } else {
      window.speechSynthesis.pause();
      this.paused = true;
      this.setSpeechStatus("Paused reading aloud.");
    }
    this.syncSpeechButtons();
  }

  stopSpeech() {
    if (this.speechSupported()) {
      try {
        window.speechSynthesis.cancel();
      } catch {
        // Ignore cancellation errors in restricted browsers.
      }
    }
    const wasSpeaking = this.speaking;
    this.speaking = false;
    this.paused = false;
    this.syncSpeechButtons();
    if (wasSpeaking) this.setSpeechStatus("Stopped reading aloud.");
  }

  syncSpeechButtons() {
    if (this.speakBtn) this.speakBtn.disabled = this.speaking;
    if (this.pauseBtn) {
      this.pauseBtn.disabled = !this.speaking;
      this.pauseBtn.textContent = this.paused ? "Resume" : "Pause";
    }
    if (this.stopBtn) this.stopBtn.disabled = !this.speaking;
    if (this.readableSpeak) {
      this.readableSpeak.textContent = this.speaking ? "Stop reading" : "Read aloud";
      this.readableSpeak.setAttribute("aria-pressed", String(this.speaking));
    }
  }
}
