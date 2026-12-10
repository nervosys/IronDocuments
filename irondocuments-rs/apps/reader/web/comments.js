// SPDX-License-Identifier: AGPL-3.0-or-later
// Anchored comment threads: block, cell-range, PDF region, or document-level
// discussions stored in the append-only ADF log (minor 21) without invalidating
// schema-3 content revisions.

function formatAnchor(anchor) {
  if (!anchor || typeof anchor !== "object") return "Document";
  switch (anchor.anchor_kind) {
    case "block": {
      const id = anchor.node ? `${anchor.node.counter}:${anchor.node.actor}` : "?";
      if (Array.isArray(anchor.char_range) && anchor.char_range.length === 2) {
        return `Block ${id} [${anchor.char_range[0]}..${anchor.char_range[1]}]`;
      }
      return `Block ${id}`;
    }
    case "cell_range": {
      const r = anchor.range;
      if (r && typeof r === "object") {
        return `Sheet ${(anchor.sheet ?? 0) + 1} · R${(r.first_row ?? 0) + 1}C${(r.first_column ?? 0) + 1}:R${(r.last_row ?? 0) + 1}C${(r.last_column ?? 0) + 1}`;
      }
      return `Sheet ${(anchor.sheet ?? 0) + 1} · ${r || "A1"}`;
    }
    case "pdf_region":
      return `PDF page ${anchor.page ?? 1}`;
    default:
      return "Document";
  }
}

function appendRichBody(container, text) {
  const re = /(@[A-Za-z0-9][A-Za-z0-9._-]{0,63})/g;
  let last = 0;
  let match;
  while ((match = re.exec(text)) !== null) {
    if (match.index > last) {
      container.append(document.createTextNode(text.slice(last, match.index)));
    }
    const chip = document.createElement("span");
    chip.className = "mentionChip";
    chip.textContent = match[1];
    container.append(chip);
    last = match.index + match[0].length;
  }
  if (last < text.length) {
    container.append(document.createTextNode(text.slice(last)));
  }
}

export class CommentPanel {
  constructor({ act, status, getSelectedNode = () => null, onChange = () => {} }) {
    this.act = act;
    this.status = status;
    this.getSelectedNode = getSelectedNode;
    this.onChange = onChange;

    this.list = document.getElementById("commentList");
    this.empty = document.getElementById("commentEmpty");
    this.count = document.getElementById("commentCount");
    this.filter = document.getElementById("commentFilter");
    this.anchorMode = document.getElementById("commentAnchorMode");
    this.bodyInput = document.getElementById("commentBody");
    this.postBtn = document.getElementById("commentPost");

    this.filter?.addEventListener("change", () => this.refresh());
    this.postBtn?.addEventListener("click", () => this.post());
  }

  reset() {
    if (this.bodyInput) this.bodyInput.value = "";
    if (this.list) this.list.replaceChildren();
    if (this.empty) this.empty.hidden = false;
    if (this.count) this.count.textContent = "0";
  }

  refresh() {
    if (!this.list) return;
    const statusFilter = this.filter?.value || "all";
    const params = statusFilter === "all" ? {} : { status: statusFilter };
    const result = this.act("list_comments", params);
    if (result.error) {
      this.list.replaceChildren();
      if (this.empty) this.empty.hidden = false;
      if (this.count) this.count.textContent = "0";
      return;
    }
    const threads = result.comments || [];
    if (this.count) this.count.textContent = String(threads.length);
    if (this.empty) this.empty.hidden = threads.length > 0;
    this.list.replaceChildren(...threads.map((thread) => this.renderThread(thread)));
  }

  post() {
    const body = (this.bodyInput?.value || "").trim();
    if (!body) {
      this.status.textContent = "Write a comment before posting.";
      return;
    }
    let anchor = { anchor_kind: "document" };
    if (this.anchorMode?.value === "block") {
      const node = this.getSelectedNode();
      if (node) {
        anchor = { anchor_kind: "block", node };
      }
    }
    const result = this.act("add_comment", { anchor, body });
    if (result.error) {
      this.status.textContent = result.error;
      return;
    }
    this.bodyInput.value = "";
    this.status.textContent = "Comment thread posted.";
    this.refresh();
    this.onChange();
  }

  renderThread(thread) {
    const label = `${thread.id.counter}:${thread.id.actor}`;
    const li = document.createElement("li");
    li.className = `commentCard status-${thread.status}`;
    li.dataset.threadId = label;

    const header = document.createElement("div");
    header.className = "commentHeader";
    const anchorBadge = document.createElement("span");
    anchorBadge.className = "anchorBadge";
    anchorBadge.textContent = formatAnchor(thread.anchor);
    const statusPill = document.createElement("span");
    statusPill.className = `statusPill status-${thread.status}`;
    statusPill.textContent = thread.status;
    header.append(anchorBadge, statusPill);
    li.append(header);

    const messages = document.createElement("div");
    messages.className = "commentMessages";
    for (const msg of thread.messages || []) {
      const row = document.createElement("div");
      row.className = "commentMsg";
      const meta = document.createElement("div");
      meta.className = "commentMeta";
      const author = document.createElement("strong");
      author.textContent = msg.author_name || `actor:${msg.author}`;
      meta.append(author);
      if (msg.is_agent) {
        const badge = document.createElement("span");
        badge.className = "agentTag";
        badge.textContent = "agent";
        meta.append(badge);
      }
      if (msg.untrusted_data) {
        const taint = document.createElement("span");
        taint.className = "taintTag";
        taint.textContent = "untrusted data";
        meta.append(taint);
      }
      if (msg.linked_proposal) {
        const link = document.createElement("span");
        link.className = "proposalRefTag";
        link.textContent = `proposal ${msg.linked_proposal.counter}:${msg.linked_proposal.actor}`;
        meta.append(link);
      }
      const p = document.createElement("p");
      p.className = "commentBody";
      appendRichBody(p, msg.body || "");
      row.append(meta, p);
      if (Array.isArray(msg.citations) && msg.citations.length > 0) {
        const cites = document.createElement("div");
        cites.className = "commentCitations";
        for (const c of msg.citations) {
          const badge = document.createElement("span");
          badge.className = "citeBadge";
          const hash = typeof c.quote_hash === "number" ? ` #${c.quote_hash.toString(16)}` : "";
          badge.textContent = `cite ${c.node.counter}:${c.node.actor}${hash}`;
          cites.append(badge);
        }
        row.append(cites);
      }
      messages.append(row);
    }
    li.append(messages);

    const actions = document.createElement("div");
    actions.className = "commentActions";
    const replyInput = document.createElement("input");
    replyInput.type = "text";
    replyInput.placeholder = "Reply or @mention…";
    replyInput.setAttribute("aria-label", `Reply to thread ${label}`);
    const replyBtn = document.createElement("button");
    replyBtn.type = "button";
    replyBtn.textContent = "Reply";
    replyBtn.onclick = () => {
      const body = replyInput.value.trim();
      if (!body) {
        this.status.textContent = "Write a reply first.";
        return;
      }
      const res = this.act("reply_comment", { thread: thread.id, body });
      if (res.error) {
        this.status.textContent = res.error;
        return;
      }
      replyInput.value = "";
      this.status.textContent = `Replied to thread ${label}.`;
      this.refresh();
      this.onChange();
    };
    const toggleBtn = document.createElement("button");
    toggleBtn.type = "button";
    const isResolved = thread.status === "resolved";
    toggleBtn.textContent = isResolved ? `Reopen ${label}` : `Resolve ${label}`;
    toggleBtn.className = isResolved ? "btn-subtle" : "btn-accept";
    toggleBtn.onclick = () => {
      const action = isResolved ? "reopen_comment" : "resolve_comment";
      const res = this.act(action, { thread: thread.id });
      if (res.error) {
        this.status.textContent = res.error;
        return;
      }
      this.status.textContent = isResolved
        ? `Reopened comment thread ${label}.`
        : `Resolved comment thread ${label}.`;
      this.refresh();
      this.onChange();
    };
    actions.append(replyInput, replyBtn, toggleBtn);
    li.append(actions);
    return li;
  }
}
