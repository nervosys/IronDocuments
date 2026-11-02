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

export class BlockEditor {
  constructor({ act, render, status, hasOtherDraft = () => false, onHistory = () => {} }) {
    this.act = act; this.render = render; this.status = status;
    this.panel = document.getElementById("blockEditor");
    this.operation = document.getElementById("editOperation");
    this.target = document.getElementById("editTarget");
    this.markdown = document.getElementById("editMarkdown");
    this.current = document.getElementById("editCurrent");
    this.review = document.getElementById("editReview");
    this.apply = document.getElementById("applyDraft");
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
    if (state.blocks.some((block) => !safeId(block.id)) ||
        (state.revision && (!safeId(state.revision.head) || state.revision.head.counter > Number.MAX_SAFE_INTEGER - 257))) {
      this.state = null; this.invalidate();
      this.say("This document uses identifiers beyond this browser's editing range."); return;
    }
    this.state = state; this.invalidate(); this.populate();
  }
  populate() {
    const selected = this.target.value;
    const options = (this.state?.blocks || []).map((block) => {
      const option = document.createElement("option");
      option.value = JSON.stringify(block.id);
      option.textContent = `${block.index + 1}. ${block.text.slice(0, 100) || "Non-text block"}`;
      return option;
    });
    if (this.operation.value === "insert") {
      const first = document.createElement("option"); first.value = "null"; first.textContent = "Beginning of document";
      options.unshift(first);
    }
    if (selected && selected !== "null" && !options.some((option) => option.value === selected)) {
      const missing = document.createElement("option"); missing.value = selected; missing.textContent = "Selected block no longer exists";
      options.push(missing);
    }
    this.target.replaceChildren(...options);
    if (options.some((option) => option.value === selected)) this.target.value = selected;
    document.getElementById("editTargetLabel").firstChild.textContent = this.operation.value === "insert" ? "Insert after " : "Target block ";
    this.markdown.disabled = this.operation.value === "delete";
    this.showCurrent();
  }
  showCurrent() {
    const block = this.state?.blocks.find((block) => JSON.stringify(block.id) === this.target.value);
    this.current.textContent = block?.text || "";
  }
  preview() {
    this.invalidate();
    if (!this.state) { this.say("Open a document before drafting an edit."); return; }
    const params = { operation: this.operation.value, base_revision: this.state.revision,
      markdown: this.markdown.value, idempotency_key: `draft-${crypto.randomUUID()}` };
    const id = JSON.parse(this.target.value || "null");
    params[this.operation.value === "insert" ? "after" : "target"] = id;
    const result = this.act("preview_block_edit", params);
    if (result.error) { this.say(result.error); return; }
    this.pending = result.request;
    this.review.hidden = false;
    if (this.operation.value === "replace") {
      const note = document.createElement("p");
      note.textContent = "This replaces the entire block, including its formatting and embedded content. Compare both sides before applying.";
      this.review.append(note);
    }
    for (const change of result.preview.diff) {
      const entry = document.createElement("article");
      const title = document.createElement("h3");
      title.textContent = `${change.before == null ? "Insert" : change.after == null ? "Delete" : "Replace"} block`;
      entry.append(title);
      for (const [label, block] of [["Before", change.before], ["After", change.after]]) {
        const heading = document.createElement("strong"); heading.textContent = label;
        const content = document.createElement("pre"); content.textContent = describeBlock(block);
        entry.append(heading, content);
      }
      this.review.append(entry);
    }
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
