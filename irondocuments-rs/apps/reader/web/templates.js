// SPDX-License-Identifier: AGPL-3.0-or-later
// Agentic Template Gallery & parameterized template instantiation dialog.

const KIND_META = {
  document: { badge: "DOC", label: "Document", tone: "doc" },
  spreadsheet: { badge: "SHEET", label: "Spreadsheet", tone: "sheet" },
  presentation: { badge: "DECK", label: "Presentation", tone: "deck" },
  notebook: { badge: "NOTE", label: "Notebook", tone: "note" },
};

export class TemplateGallery {
  constructor({ act, actUser, status, onCreated }) {
    this.act = act;
    this.actUser = actUser;
    this.status = status;
    this.onCreated = onCreated;
    this.templates = [];
    this.filter = "all";
    this.selected = null;

    this.welcome = document.getElementById("welcomeGallery");
    this.grid = document.getElementById("templateGrid");
    this.filters = document.getElementById("templateFilters");
    this.dialog = document.getElementById("templateDialog");
    this.dialogTitle = document.getElementById("templateDialogTitle");
    this.dialogMeta = document.getElementById("templateDialogMeta");
    this.dialogGuidance = document.getElementById("templateDialogGuidance");
    this.dialogForm = document.getElementById("templateParamFields");
    this.dialogError = document.getElementById("templateDialogError");
    this.createBtn = document.getElementById("templateCreate");
    this.closeBtn = document.getElementById("templateClose");
    this.openBtn = document.getElementById("templatesOpen");

    if (this.openBtn) {
      this.openBtn.onclick = () => this.openPicker();
    }
    if (this.closeBtn) {
      this.closeBtn.onclick = () => this.closeDialog();
    }
    if (this.createBtn) {
      this.createBtn.onclick = () => this.submit();
    }
    if (this.filters) {
      this.filters.addEventListener("click", (event) => {
        const btn = event.target.closest("button[data-kind]");
        if (!btn) return;
        this.filter = btn.dataset.kind;
        for (const chip of this.filters.querySelectorAll("button[data-kind]")) {
          chip.setAttribute("aria-pressed", String(chip.dataset.kind === this.filter));
        }
        this.renderCards(this.grid);
      });
    }

    this.load();
  }

  load() {
    const res = this.act("list_templates");
    if (!res.error && Array.isArray(res.templates)) {
      this.templates = res.templates;
      this.renderCards(this.grid);
    }
  }

  setWelcomeVisible(visible) {
    if (this.welcome) this.welcome.hidden = !visible;
  }

  openPicker() {
    if (!this.templates.length) this.load();
    if (this.templates.length) {
      this.openDialog(this.templates[0]);
    }
  }

  renderCards(container) {
    if (!container) return;
    const list = this.filter === "all"
      ? this.templates
      : this.templates.filter((t) => t.kind === this.filter);

    const nodes = list.map((spec) => {
      const meta = KIND_META[spec.kind] || { badge: "ADF", label: spec.kind, tone: "doc" };
      const card = document.createElement("article");
      card.className = "templateCard";
      card.dataset.templateId = spec.id;

      const head = document.createElement("div");
      head.className = "templateCardHead";

      const badge = document.createElement("span");
      badge.className = `kindBadge kind-${meta.tone}`;
      badge.textContent = meta.badge;

      const cat = document.createElement("span");
      cat.className = "templateCategory";
      cat.textContent = spec.category;

      head.append(badge, cat);

      const title = document.createElement("h3");
      title.textContent = spec.title;

      const summary = document.createElement("p");
      summary.className = "templateSummary";
      summary.textContent = spec.summary;

      const foot = document.createElement("div");
      foot.className = "templateCardFoot";

      const paramInfo = document.createElement("span");
      paramInfo.className = "templateParamCount";
      paramInfo.textContent = `${spec.params.length} parameters`;

      const useBtn = document.createElement("button");
      useBtn.type = "button";
      useBtn.className = "btn-subtle";
      useBtn.textContent = "Configure";
      useBtn.onclick = () => this.openDialog(spec);

      foot.append(paramInfo, useBtn);
      card.append(head, title, summary, foot);
      return card;
    });
    container.replaceChildren(...nodes);
  }

  openDialog(spec) {
    this.selected = spec;
    const meta = KIND_META[spec.kind] || { badge: "ADF", label: spec.kind, tone: "doc" };

    // Populate quick template switcher inside dialog header if needed.
    this.dialogTitle.textContent = spec.title;
    this.dialogMeta.replaceChildren();

    const selector = document.createElement("select");
    selector.id = "templateSwitch";
    selector.setAttribute("aria-label", "Choose template");
    for (const item of this.templates) {
      const opt = document.createElement("option");
      opt.value = item.id;
      opt.textContent = `${item.title} (${(KIND_META[item.kind] || { label: item.kind }).label})`;
      if (item.id === spec.id) opt.selected = true;
      selector.append(opt);
    }
    selector.onchange = () => {
      const next = this.templates.find((t) => t.id === selector.value);
      if (next) this.openDialog(next);
    };

    const badge = document.createElement("span");
    badge.className = `kindBadge kind-${meta.tone}`;
    badge.textContent = meta.badge;

    const desc = document.createElement("p");
    desc.className = "dialogSubtitle";
    desc.textContent = spec.summary;

    const switchRow = document.createElement("div");
    switchRow.className = "templateSwitchRow";
    switchRow.append(badge, selector);

    this.dialogMeta.append(switchRow, desc);
    this.dialogGuidance.textContent = spec.agent_guidance;
    this.dialogError.textContent = "";
    this.dialogError.hidden = true;

    const fields = spec.params.map((param) => {
      const label = document.createElement("label");
      label.className = "fieldLabel";
      const titleRow = document.createElement("span");
      titleRow.className = "fieldTitle";
      titleRow.textContent = param.label + (param.required ? " *" : "");

      let input;
      if (param.kind === "enum" && Array.isArray(param.options) && param.options.length) {
        input = document.createElement("select");
        for (const option of param.options) {
          const opt = document.createElement("option");
          opt.value = option;
          opt.textContent = option;
          if (option === param.default) opt.selected = true;
          input.append(opt);
        }
      } else {
        input = document.createElement("input");
        input.type = param.kind === "number" ? "number" : param.kind === "date" ? "date" : "text";
        if (param.kind === "number") input.step = "any";
        input.value = param.default ?? "";
      }
      input.name = param.name;
      input.dataset.paramName = param.name;
      if (param.required) input.required = true;

      const hint = document.createElement("small");
      hint.className = "fieldHint";
      hint.textContent = param.description;

      label.append(titleRow, input, hint);
      return label;
    });
    this.dialogForm.replaceChildren(...fields);

    if (!this.dialog.open) this.dialog.showModal();
  }

  closeDialog() {
    if (this.dialog?.open) this.dialog.close();
  }

  submit() {
    if (!this.selected) return;
    const params = {};
    for (const control of this.dialogForm.querySelectorAll("[data-param-name]")) {
      const value = control.value.trim();
      if (value !== "") params[control.dataset.paramName] = value;
    }
    const result = this.actUser("create_from_template", {
      template_id: this.selected.id,
      params,
    });
    if (result.error) {
      this.dialogError.textContent = result.error;
      this.dialogError.hidden = false;
      return;
    }
    this.closeDialog();
    const slotCount = Array.isArray(result.slots) ? result.slots.length : 0;
    this.status.textContent = `Created “${result.title || this.selected.title}” from template (${slotCount} addressable slot${slotCount === 1 ? "" : "s"}).`;
    this.onCreated?.(result);
  }
}
