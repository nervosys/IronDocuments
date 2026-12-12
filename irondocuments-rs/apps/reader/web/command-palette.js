// SPDX-License-Identifier: AGPL-3.0-or-later
// Unified Command Palette (Ctrl/Cmd+K) & Adaptive Slide/PDF View Panels
// sharing the single WebReader session with full ARIA keyboard semantics.

export class CommandPalette {
  constructor({ dialogEl, inputEl, listEl, countEl, closeBtn, getCommands, announce }) {
    this.dialogEl = dialogEl;
    this.inputEl = inputEl;
    this.listEl = listEl;
    this.countEl = countEl;
    this.closeBtn = closeBtn;
    this.getCommands = getCommands;
    this.announce = announce;
    this.triggerEl = null;
    this.filtered = [];
    this.selected = 0;

    this.closeBtn?.addEventListener("click", () => this.close());
    this.dialogEl?.addEventListener("close", () => {
      this.inputEl?.setAttribute("aria-expanded", "false");
      if (this.triggerEl && typeof this.triggerEl.focus === "function") {
        this.triggerEl.focus();
      }
      this.triggerEl = null;
    });
    this.inputEl?.addEventListener("input", () => {
      this.selected = 0;
      this.render();
    });
    this.inputEl?.addEventListener("keydown", (event) => this._onKeyDown(event));
    this.dialogEl?.addEventListener("click", (event) => {
      if (event.target === this.dialogEl) this.close();
    });
  }

  open(trigger = document.activeElement) {
    if (!this.dialogEl) return;
    this.triggerEl = trigger;
    this.selected = 0;
    if (this.inputEl) this.inputEl.value = "";
    this.render();
    if (!this.dialogEl.open) this.dialogEl.showModal();
    this.inputEl?.setAttribute("aria-expanded", "true");
    this.inputEl?.focus();
    this.announce?.(`Command palette opened, ${this.filtered.length} commands available.`);
  }

  close() {
    if (this.dialogEl?.open) this.dialogEl.close();
  }

  filter(query) {
    const words = String(query || "").trim().toLowerCase().split(/\s+/).filter(Boolean);
    const all = this.getCommands();
    if (!words.length) return all;
    return all.filter((cmd) => {
      const hay = `${cmd.label} ${cmd.group || ""} ${cmd.keywords || ""} ${cmd.shortcut || ""}`.toLowerCase();
      return words.every((w) => hay.includes(w));
    });
  }

  render() {
    if (!this.listEl) return;
    this.filtered = this.filter(this.inputEl?.value || "");
    if (this.selected >= this.filtered.length) this.selected = Math.max(0, this.filtered.length - 1);
    this.listEl.replaceChildren();

    if (this.countEl) {
      this.countEl.textContent = this.filtered.length
        ? `${this.filtered.length} command${this.filtered.length === 1 ? "" : "s"}`
        : "No matching commands";
    }

    if (!this.filtered.length) {
      this.inputEl?.removeAttribute("aria-activedescendant");
      const empty = document.createElement("li");
      empty.className = "paletteEmpty";
      empty.textContent = "No commands match that filter. Try “new”, “print”, “tab”, “export”, or “contrast”.";
      this.listEl.append(empty);
      return;
    }

    this.filtered.forEach((cmd, index) => {
      const li = document.createElement("li");
      li.id = `palette-opt-${index}`;
      li.className = `paletteItem${index === this.selected ? " active" : ""}`;
      li.setAttribute("role", "option");
      li.setAttribute("aria-selected", String(index === this.selected));
      if (cmd.disabled) li.setAttribute("aria-disabled", "true");

      const left = document.createElement("div");
      left.className = "paletteItemMain";
      const label = document.createElement("span");
      label.className = "paletteLabel";
      label.textContent = cmd.label;
      left.append(label);
      if (cmd.detail) {
        const detail = document.createElement("span");
        detail.className = "paletteDetail";
        detail.textContent = cmd.detail;
        left.append(detail);
      }

      const right = document.createElement("div");
      right.className = "paletteItemMeta";
      if (cmd.group) {
        const group = document.createElement("span");
        group.className = "paletteGroupPill";
        group.textContent = cmd.group;
        right.append(group);
      }
      if (cmd.shortcut) {
        const kbd = document.createElement("kbd");
        kbd.textContent = cmd.shortcut;
        right.append(kbd);
      }

      li.append(left, right);
      li.addEventListener("mouseenter", () => {
        this.selected = index;
        this._syncActive();
      });
      li.addEventListener("click", () => this.runAt(index));
      this.listEl.append(li);
    });
    this._syncActive();
  }

  _syncActive() {
    const items = this.listEl.querySelectorAll("li[role='option']");
    items.forEach((el, idx) => {
      const isSelected = idx === this.selected;
      el.classList.toggle("active", isSelected);
      el.setAttribute("aria-selected", String(isSelected));
      if (isSelected) {
        this.inputEl?.setAttribute("aria-activedescendant", el.id);
        el.scrollIntoView?.({ block: "nearest" });
      }
    });
  }

  _onKeyDown(event) {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      if (this.filtered.length) {
        this.selected = (this.selected + 1) % this.filtered.length;
        this._syncActive();
      }
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      if (this.filtered.length) {
        this.selected = (this.selected - 1 + this.filtered.length) % this.filtered.length;
        this._syncActive();
      }
    } else if (event.key === "Home") {
      event.preventDefault();
      if (this.filtered.length) {
        this.selected = 0;
        this._syncActive();
      }
    } else if (event.key === "End") {
      event.preventDefault();
      if (this.filtered.length) {
        this.selected = this.filtered.length - 1;
        this._syncActive();
      }
    } else if (event.key === "Enter") {
      event.preventDefault();
      this.runAt(this.selected);
    } else if (event.key === "Escape") {
      event.preventDefault();
      this.close();
    }
  }

  runAt(index) {
    const cmd = this.filtered[index];
    if (!cmd) return;
    if (cmd.disabled) {
      this.announce?.(cmd.disabledReason || `${cmd.label} is not available for the current document.`);
      return;
    }
    this.triggerEl = null; // Command itself may move focus intentionally.
    this.close();
    cmd.run();
  }
}

export class SlideDeckPanel {
  constructor({ panelEl, listEl, titleInput, notesInput, addBtn, dupBtn, saveBtn, closeBtn, actUser, render, status, onClose }) {
    this.panelEl = panelEl;
    this.listEl = listEl;
    this.titleInput = titleInput;
    this.notesInput = notesInput;
    this.addBtn = addBtn;
    this.dupBtn = dupBtn;
    this.saveBtn = saveBtn;
    this.closeBtn = closeBtn;
    this.actUser = actUser;
    this.render = render;
    this.status = status;
    this.onClose = onClose;
    this.slides = [];
    this.selectedId = null;

    this.addBtn?.addEventListener("click", () => this.addSlide());
    this.dupBtn?.addEventListener("click", () => this.duplicateSlide());
    this.saveBtn?.addEventListener("click", () => this.saveSlideMetadata());
    this.closeBtn?.addEventListener("click", () => this.close());
  }

  open() {
    if (!this.panelEl) return;
    this.panelEl.hidden = false;
    this.refresh();
  }

  close() {
    if (!this.panelEl) return;
    this.panelEl.hidden = true;
    this.onClose?.();
  }

  reset() {
    this.slides = [];
    this.selectedId = null;
    if (this.panelEl) this.panelEl.hidden = true;
  }

  refresh() {
    if (!this.panelEl || this.panelEl.hidden) return;
    const res = this.actUser("get_slides");
    this.slides = Array.isArray(res.slides) ? res.slides : [];
    if (!this.slides.length) {
      this.listEl.replaceChildren();
      const note = document.createElement("p");
      note.className = "editorLead";
      note.textContent = "This document has no slides. Create or open a presentation deck.";
      this.listEl.append(note);
      if (this.titleInput) this.titleInput.value = "";
      if (this.notesInput) this.notesInput.value = "";
      return;
    }
    if (this.selectedId === null || !this.slides.some((s) => s.id === this.selectedId)) {
      const currentPage = res.page || 1;
      const match = this.slides.find((s) => s.page === currentPage) || this.slides[0];
      this.selectedId = match.id;
    }
    this.listEl.replaceChildren();
    for (const slide of this.slides) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = `slideItemBtn${slide.id === this.selectedId ? " active" : ""}`;
      btn.setAttribute("aria-pressed", String(slide.id === this.selectedId));
      btn.textContent = `${slide.page}. ${slide.title || `Slide ${slide.page}`}`;
      btn.onclick = () => {
        this.selectedId = slide.id;
        this.actUser("goto_page", { page: slide.page });
        this.render();
        this.refresh();
      };
      this.listEl.append(btn);
    }
    const active = this.slides.find((s) => s.id === this.selectedId) || this.slides[0];
    if (this.titleInput) this.titleInput.value = active.title || "";
    if (this.notesInput) this.notesInput.value = active.notes || "";
  }

  addSlide() {
    const rev = this.actUser("get_revision");
    const nextNum = this.slides.length + 1;
    const res = this.actUser("execute_transaction", {
      base_revision: rev.revision ?? null,
      commands: [{ command: "add_slide", title: `Slide ${nextNum}` }],
    });
    if (res.error) { this.status.textContent = res.error; return; }
    this.status.textContent = `Added Slide ${nextNum}.`;
    this.render();
    this.refresh();
  }

  duplicateSlide() {
    if (this.selectedId === null) return;
    const rev = this.actUser("get_revision");
    const res = this.actUser("execute_transaction", {
      base_revision: rev.revision ?? null,
      commands: [{ command: "duplicate_slide", id: this.selectedId }],
    });
    if (res.error) { this.status.textContent = res.error; return; }
    this.status.textContent = "Duplicated slide.";
    this.render();
    this.refresh();
  }

  saveSlideMetadata() {
    if (this.selectedId === null) return;
    const rev = this.actUser("get_revision");
    const title = this.titleInput?.value ?? "";
    const notes = this.notesInput?.value ?? "";
    const res = this.actUser("execute_transaction", {
      base_revision: rev.revision ?? null,
      commands: [
        { command: "set_slide_title", id: this.selectedId, title },
        { command: "set_slide_notes", id: this.selectedId, notes },
      ],
    });
    if (res.error) { this.status.textContent = res.error; return; }
    this.status.textContent = "Updated slide title and speaker notes.";
    this.render();
    this.refresh();
  }
}

export class PdfInspectorPanel {
  constructor({ panelEl, listEl, noteInput, proposeNoteBtn, proposeHighlightBtn, securityOutEl, inspectBtn, closeBtn, act, actUser, render, status, onClose }) {
    this.panelEl = panelEl;
    this.listEl = listEl;
    this.noteInput = noteInput;
    this.proposeNoteBtn = proposeNoteBtn;
    this.proposeHighlightBtn = proposeHighlightBtn;
    this.securityOutEl = securityOutEl;
    this.inspectBtn = inspectBtn;
    this.closeBtn = closeBtn;
    this.act = act;
    this.actUser = actUser;
    this.render = render;
    this.status = status;
    this.onClose = onClose;

    this.proposeNoteBtn?.addEventListener("click", () => this.proposeAnnotation("note"));
    this.proposeHighlightBtn?.addEventListener("click", () => this.proposeAnnotation("highlight"));
    this.inspectBtn?.addEventListener("click", () => this.runSecurityAudit());
    this.closeBtn?.addEventListener("click", () => this.close());
  }

  open() {
    if (!this.panelEl) return;
    this.panelEl.hidden = false;
    this.refresh();
  }

  close() {
    if (!this.panelEl) return;
    this.panelEl.hidden = true;
    this.onClose?.();
  }

  reset() {
    if (this.panelEl) this.panelEl.hidden = true;
    if (this.securityOutEl) this.securityOutEl.textContent = "";
  }

  refresh() {
    if (!this.panelEl || this.panelEl.hidden) return;
    const res = this.actUser("get_pdf_annotations");
    this.listEl.replaceChildren();
    if (res.error) {
      const p = document.createElement("p");
      p.className = "editorLead";
      p.textContent = res.error;
      this.listEl.append(p);
      return;
    }
    const items = Array.isArray(res.pdf_annotations) ? res.pdf_annotations : [];
    if (!items.length) {
      const p = document.createElement("p");
      p.className = "editorLead";
      p.textContent = `PDF has ${res.pdf_pages ?? 1} page(s) and 0 overlay annotations. Propose a highlight or note below.`;
      this.listEl.append(p);
      return;
    }
    for (const ann of items) {
      const li = document.createElement("li");
      li.className = "pdfAnnotItem";
      const page = ann.annotation?.page ?? ann.page ?? 1;
      const kind = ann.annotation?.kind ?? ann.kind ?? "annotation";
      const text = ann.annotation?.text ?? ann.text ?? "";
      li.textContent = `Page ${page} · ${kind}${text ? `: ${text}` : ""}`;
      this.listEl.append(li);
    }
  }

  proposeAnnotation(kind) {
    const info = this.actUser("get_pdf_annotations");
    if (info.error) { this.status.textContent = info.error; return; }
    const page = 1;
    const text = (this.noteInput?.value || "").trim() || "Reviewer annotation";
    const annotation = kind === "note"
      ? { kind: "note", page, anchor: [0.15, 0.78], text }
      : { kind: "highlight", page, bounds: [0.1, 0.72, 0.85, 0.78] };
    const proposed = this.act("propose_transaction", {
      base_revision: info.revision ?? null,
      rationale: kind === "note" ? `PDF note: ${text}` : "PDF page highlight",
      commands: [{ command: "set_pdf_annotation", annotation }],
    });
    if (proposed.error) { this.status.textContent = proposed.error; return; }
    const proposalId = proposed.proposal?.id || proposed.proposal;
    const accepted = this.actUser("accept_proposal", { proposal: proposalId });
    if (accepted.error) {
      this.status.textContent = `Proposed PDF ${kind} (open Review queue to accept).`;
    } else {
      this.status.textContent = `Added PDF ${kind} on page ${page}.`;
      if (this.noteInput) this.noteInput.value = "";
    }
    this.render();
    this.refresh();
  }

  runSecurityAudit() {
    const macros = this.actUser("inspect_macros");
    const links = this.actUser("inspect_links");
    const lines = [
      `Macros: ${macros.error ? macros.error : `${macros.macro_count ?? 0} found (policy: ${macros.execution_policy || "never_execute"})`}`,
      `Links: ${links.error ? links.error : `${links.total ?? 0} total, ${links.external_count ?? 0} external (policy: ${links.fetch_policy || "never_auto_fetch"})`}`,
    ];
    if (this.securityOutEl) this.securityOutEl.textContent = lines.join("\n");
    this.status.textContent = "Completed static macro & external-link inspection (zero code executed, zero URLs fetched).";
  }
}
