// SPDX-License-Identifier: AGPL-3.0-or-later
// Human drafts use the runtime's canonical preview request and exact commit path.
function inlineText(value) {
  if (value.inline === "break") return "\n";
  if (value.inline === "image") return `[Image: ${value.alt || "embedded content"}]`;
  if (value.inline === "footnote_ref") return `[Footnote ${value.index + 1}]`;
  if (value.inline === "link") return `${value.runs.map(inlineText).join("")} (${value.href})`;
  const labels = [];
  const style = value.style || {};
  for (const key of ["bold", "italic", "underline", "strikethrough", "code", "superscript", "subscript"]) {
    if (style[key]) labels.push(key);
  }
  if (style.font) labels.push(`font: ${style.font}`);
  if (style.size) labels.push(`${style.size} pt`);
  const color = (rgb) => `#${rgb.map((channel) => Math.round(Math.max(0, Math.min(1, channel)) * 255).toString(16).padStart(2, "0")).join("")}`;
  if (style.color) labels.push(`color: ${color(style.color)}`);
  if (style.background) labels.push(`background: ${color(style.background)}`);
  return `${style.hidden ? "[Hidden text] " : ""}${value.text || ""}${labels.length ? ` [${labels.join(", ")}]` : ""}`;
}

// Shown before a compaction. The copy is a new file; the open document keeps its history.
export const COMPACT_CONFIRM = "Write a compacted copy of this document's history? The copy keeps the newest 50 transactions and the current content. Undo and redo of older edits, and revision tokens from before the compaction, will not work in the copy. This document keeps its full history.";

// The compacted bytes as a downloadable file.
export function compactionCopy(result) {
  return new Blob([new Uint8Array(result.bytes)], { type: "application/octet-stream" });
}

export function compactionSummary(report) {
  return `Compacted copy ready: ${report.transactions_dropped} transactions folded into the snapshot, ${report.transactions_kept} kept, ${report.bytes_before} to ${report.bytes_after} bytes. The open document is unchanged.`;
}

export function describeBlock(block) {
  if (!block) return "(Absent)";
  switch (block.block) {
    case "paragraph": return block.content.map(inlineText).join("") +
      (block.align && block.align !== "left" ? ` [${block.align} aligned]` : "") +
      (block.indent ? ` [indent: ${block.indent} pt]` : "");
    case "heading": return `Heading ${block.level}: ${block.content.map(inlineText).join("")}`;
    case "list": return block.items.map((item, index) => `${block.ordered ? `${(block.start || 1) + index}.` : "•"} ${item.checked == null ? "" : item.checked ? "[checked] " : "[unchecked] "}${item.blocks.map(describeBlock).join("\n")}`).join("\n");
    case "table": return [block.caption || "Table", ...block.rows.map((row) => row.cells.map((cell) => `${cell.blocks.map(describeBlock).join("\n")}${cell.col_span > 1 || cell.row_span > 1 ? ` [span ${cell.row_span} × ${cell.col_span}]` : ""}`).join(" | "))].join("\n");
    case "quote": return `Quote:\n${block.blocks.map(describeBlock).join("\n")}`;
    case "code": return `Code${block.language ? ` (${block.language})` : ""}:\n${block.text}`;
    case "figure": return `Image: ${block.caption || block.image?.alt || "embedded content"}`;
    case "divider": return "Horizontal rule";
    case "page_break": return "Page break";
    default: return "Content with an unsupported review presentation";
  }
}

// One article per changed block: its kind, then what it was and what it is.
// Drafts and proposed changes in the review queue both show their changes this way.
export function appendDiff(review, diff) {
  for (const change of diff) {
    const entry = document.createElement("article");
    const title = document.createElement("h3");
    title.textContent = `${change.before == null ? "Insert" : change.after == null ? "Delete" : "Replace"} block`;
    entry.append(title);
    for (const [label, block] of [["Before", change.before], ["After", change.after]]) {
      const heading = document.createElement("strong"); heading.textContent = label;
      const content = document.createElement("pre"); content.textContent = describeBlock(block);
      entry.append(heading, content);
    }
    review.append(entry);
  }
}

export class BlockEditor {
  constructor({ act, render, status, hasOtherDraft = () => false, onHistory = () => {}, onRefresh = () => {} }) {
    this.act = act; this.render = render; this.status = status; this.onRefresh = onRefresh;
    this.panel = document.getElementById("blockEditor");
    this.operation = document.getElementById("editOperation");
    this.target = document.getElementById("editTarget");
    this.markdown = document.getElementById("editMarkdown");
    this.current = document.getElementById("editCurrent");
    this.review = document.getElementById("editReview");
    this.apply = document.getElementById("applyDraft");
    this.list = document.getElementById("blockList");
    this.pending = null; this.state = null;
    document.getElementById("editBlocks").onclick = () => {
      document.getElementById("cellEditor").hidden = true;
      this.panel.hidden = !this.panel.hidden;
      if (!this.panel.hidden && !this.state) this.refresh();
    };
    document.getElementById("refreshDraft").onclick = () => this.refresh();
    document.getElementById("previewDraft").onclick = () => this.preview();
    document.getElementById("discardDraft").onclick = () => { this.reset(false); this.refresh(); this.say("Draft discarded; document unchanged."); };
    this.apply.onclick = () => this.commit();
    this.markdown.oninput = () => this.invalidate();
    this.target.onchange = () => { this.invalidate(); this.showCurrent(); };
    this.operation.onchange = () => { this.invalidate(); this.populate(); };
    for (const name of ["undo", "redo"]) document.getElementById(`${name}Edit`).onclick = () => {
      if (this.hasDraft() || hasOtherDraft()) { this.say("Apply or discard the draft before changing history."); return; }
      const revision = this.act("get_revision");
      if (revision.error) { this.say(revision.error); return; }
      const result = this.act(name, { base_revision: revision.revision });
      this.say(result.error || (name === "undo" ? "Undid a transaction." : "Redid a transaction."));
      if (!result.error) { this.refresh(); this.render(); onHistory(); }
    };
  }

  say(text) { this.status.textContent = text; }
  // One group per target block, kept while the target stays the same.
  typingGroup(target) {
    const key = JSON.stringify(target);
    if (this.typing?.key !== key) this.typing = { key, group: `typing-${crypto.randomUUID()}` };
    return this.typing.group;
  }
  hasDraft() { return !!this.markdown.value.trim() || !!this.pending || this.operation.value === "delete"; }
  invalidate() { this.pending = null; this.apply.disabled = true; this.review.replaceChildren(); this.review.hidden = true; }
  reset(close = true) {
    this.invalidate(); this.markdown.value = ""; this.operation.value = "insert"; this.state = null;
    this.target.replaceChildren(); this.current.textContent = "";
    if (close) this.panel.hidden = true;
  }
  open() { this.panel.hidden = false; this.refresh(); }
  refresh() {
    const state = this.act("get_blocks");
    if (state.error) { this.say(state.error); return; }
    const safeId = (id) => Number.isSafeInteger(id?.counter) && Number.isSafeInteger(id?.actor);
    const unsafeChildren = (children) => {
      if (!children) return false;
      if (children.kind === "list") return (children.items || []).some((item) => !safeId(item.id));
      if (children.kind === "table") {
        return (children.rows || []).some((row) => !safeId(row.id) || (row.cells || []).some((cell) => !safeId(cell.id)));
      }
      return false;
    };
    // Read-only sections list their blocks without ids, so only ids that are present are checked.
    const unsafe = (state.sections || []).some((section) =>
      section.blocks.some((block) => (block.id && !safeId(block.id)) || unsafeChildren(block.children)),
    );
    if (unsafe || (state.revision && (!safeId(state.revision.head) || state.revision.head.counter > Number.MAX_SAFE_INTEGER - 257))) {
      this.state = null; this.invalidate();
      this.say("This document uses identifiers beyond this browser's editing range."); return;
    }
    this.state = state; this.invalidate(); this.populate();
    this.onRefresh();
  }
  childEntries(section, block) {
    const out = [];
    if (block.children?.kind === "list") {
      for (const item of block.children.items || []) {
        out.push({
          kind: "list_item",
          section: section.section,
          blockIndex: block.index,
          index: item.index,
          id: item.id,
          text: item.text || "",
          label: `${block.index + 1}.${item.index + 1} · ${(item.text || "").slice(0, 90) || "Empty item"}`,
        });
      }
    } else if (block.children?.kind === "table") {
      for (const row of block.children.rows || []) {
        for (const cell of row.cells || []) {
          out.push({
            kind: "table_cell",
            section: section.section,
            blockIndex: block.index,
            row: cell.row,
            column: cell.column,
            id: cell.id,
            text: cell.text || "",
            label: `${block.index + 1} [R${cell.row + 1}C${cell.column + 1}] · ${(cell.text || "").slice(0, 80) || "Empty cell"}`,
          });
        }
      }
    }
    return out;
  }
  findTarget(serialized) {
    if (!serialized || serialized === "null") return null;
    for (const section of this.state?.sections || []) {
      for (const block of section.blocks) {
        if (block.id && JSON.stringify(block.id) === serialized) {
          return { kind: "block", section: section.section, blockIndex: block.index, id: block.id, text: block.text || "" };
        }
        for (const child of this.childEntries(section, block)) {
          if (JSON.stringify(child.id) === serialized) return child;
        }
      }
    }
    return null;
  }
  // Editable sections only: a read-only section has no ids to target.
  populate() {
    const selected = this.target.value;
    const inserting = this.operation.value === "insert";
    const groups = [];
    const all = [];
    for (const section of this.state?.sections || []) {
      if (!section.editable) continue;
      const options = [];
      if (inserting) {
        const start = document.createElement("option");
        start.value = section.section === 0 ? "null" : JSON.stringify({ section: section.section });
        start.textContent = section.section === 0 ? "Beginning of document" : `Beginning of section ${section.section + 1}`;
        options.push(start);
      }
      for (const block of section.blocks) {
        const option = document.createElement("option");
        option.value = JSON.stringify(block.id);
        option.textContent = `${block.index + 1}. ${block.text.slice(0, 100) || "Non-text block"}`;
        options.push(option);
        if (!inserting) {
          for (const child of this.childEntries(section, block)) {
            const childOption = document.createElement("option");
            childOption.value = JSON.stringify(child.id);
            childOption.textContent = child.label;
            options.push(childOption);
          }
        }
      }
      all.push(...options);
      groups.push({ section: section.section, options });
    }
    const children = groups.map(({ section, options }) => {
      const group = document.createElement("optgroup"); group.label = `Section ${section + 1}`;
      group.append(...options);
      return group;
    });
    if (selected && selected !== "null" && !all.some((option) => option.value === selected)) {
      const missing = document.createElement("option"); missing.value = selected; missing.textContent = "Selected block no longer exists";
      children.push(missing);
    }
    if (!children.length && inserting) {
      const first = document.createElement("option"); first.value = "null"; first.textContent = "Beginning of document";
      children.push(first);
    }
    this.target.replaceChildren(...children);
    if (all.some((option) => option.value === selected) || selected === "null") this.target.value = selected;
    document.getElementById("editTargetLabel").firstChild.textContent = inserting ? "Insert after " : "Target block ";
    this.markdown.disabled = this.operation.value === "delete";
    this.renderList();
    this.showCurrent();
  }
  // Every prose section in document order, each under a labelled region. A
  // read-only section says why, in the words the core refused the edit with.
  renderList() {
    const sections = this.state?.sections || [];
    const regions = sections.map((section) => {
      const heading = document.createElement("h3");
      heading.id = `blockSection${section.section}`;
      heading.textContent = `Section ${section.section + 1} of ${sections.length}${section.editable ? "" : " (read-only)"}`;
      const region = document.createElement("section");
      region.setAttribute("aria-labelledby", heading.id);
      region.append(heading);
      if (!section.editable) {
        const note = document.createElement("p"); note.textContent = `Read-only: ${section.reason}`; region.append(note);
      } else if (!section.blocks.length) {
        const note = document.createElement("p"); note.textContent = "No blocks yet. Insert at the beginning of this section."; region.append(note);
      }
      const list = document.createElement("ol");
      for (const block of section.blocks) {
        const item = document.createElement("li");
        const label = `${block.index + 1}. ${block.text.slice(0, 100) || "Non-text block"}`;
        if (block.id) {
          const button = document.createElement("button");
          button.type = "button";
          button.textContent = label;
          button.dataset.id = JSON.stringify(block.id);
          button.onclick = () => this.choose(section.section, block);
          item.append(button);
        } else {
          item.textContent = label;
        }
        const nested = this.childEntries(section, block);
        if (nested.length) {
          const childList = document.createElement("ul");
          childList.className = "childList";
          for (const child of nested) {
            const childItem = document.createElement("li");
            const button = document.createElement("button");
            button.type = "button";
            button.textContent = child.label;
            button.dataset.id = JSON.stringify(child.id);
            button.dataset.childKind = child.kind;
            button.onclick = () => this.chooseChild(section.section, child);
            childItem.append(button);
            childList.append(childItem);
          }
          item.append(childList);
        }
        list.append(item);
      }
      region.append(list);
      return region;
    });
    this.list.replaceChildren(...regions);
  }
  choose(section, block) {
    this.target.value = JSON.stringify(block.id);
    this.invalidate(); this.showCurrent();
    this.say(`Selected block ${block.index + 1} in section ${section + 1}.`);
  }
  chooseChild(section, child) {
    if (this.operation.value === "insert") {
      this.operation.value = "replace";
      this.populate();
    }
    this.target.value = JSON.stringify(child.id);
    this.invalidate(); this.showCurrent();
    const label = child.kind === "list_item"
      ? `list item ${child.index + 1}`
      : `table cell R${child.row + 1}C${child.column + 1}`;
    this.say(`Selected ${label} of block ${child.blockIndex + 1} in section ${section + 1}.`);
  }
  showCurrent() {
    const selected = this.findTarget(this.target.value);
    this.current.textContent = selected?.text || "";
    for (const button of this.list.querySelectorAll("button[data-id]")) {
      button.setAttribute("aria-pressed", String(button.dataset.id === this.target.value));
    }
  }
  preview() {
    this.invalidate();
    if (!this.state) { this.say("Open a document before drafting an edit."); return; }
    const params = { operation: this.operation.value, base_revision: this.state.revision,
      markdown: this.markdown.value, idempotency_key: `draft-${crypto.randomUUID()}` };
    const id = JSON.parse(this.target.value || "null");
    if (this.operation.value === "insert" && id?.section !== undefined) {
      // "Beginning of section N" names a section rather than an anchor block.
      params.after = null; params.section = id.section;
    } else {
      params[this.operation.value === "insert" ? "after" : "target"] = id;
    }
    // Repeated replacements of one block are typing, so they share an undo unit.
    // The engine decides, per apply, whether it joins the unit.
    if (this.operation.value === "replace") params.coalesce = { group: this.typingGroup(id) };
    const result = this.act("preview_block_edit", params);
    if (result.error) { this.say(result.error); return; }
    this.pending = result.request;
    this.review.hidden = false;
    if (this.operation.value === "replace") {
      const chosen = this.findTarget(this.target.value);
      const note = document.createElement("p");
      note.textContent = chosen?.kind === "list_item"
        ? "This replaces only the selected list item, leaving sibling items untouched. Compare both sides before applying."
        : chosen?.kind === "table_cell"
          ? "This replaces only the selected table cell, leaving sibling cells untouched. Compare both sides before applying."
          : "This replaces the entire block, including its formatting and embedded content. Compare both sides before applying.";
      this.review.append(note);
    }
    appendDiff(this.review, result.preview.diff);
    for (const warning of result.preview.receipt.warnings || []) {
      const note = document.createElement("p"); note.textContent = warning; this.review.append(note);
    }
    this.apply.disabled = false;
    this.say(`${result.preview.diff.length} proposed block change(s). Document unchanged.`);
  }
  commit() {
    if (!this.pending) return;
    const result = this.act("execute_transaction", this.pending);
    if (result.error) { this.say(result.error); this.apply.disabled = true; return; }
    this.reset(false); this.refresh(); this.render(); this.say("Applied draft.");
  }
}
