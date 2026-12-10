// SPDX-License-Identifier: AGPL-3.0-or-later
// The review queue: changes agents proposed, shown as the same block changes a
// draft shows. Nothing here changes the document until a person accepts. A
// stale proposal, whose base is no longer the current revision, cannot be
// accepted; the proposer has to propose again.
import { appendDiff } from "./editor.js";

const STATE_TEXT = {
  pending: "Pending review",
  stale: "Stale: the document changed after this was proposed, so it cannot be accepted",
  accepted: "Accepted",
  rejected: "Rejected",
  withdrawn: "Withdrawn by its proposer",
};

function describeCommand(cmd, index) {
  const num = index + 1;
  if (!cmd || typeof cmd !== "object") return `Change ${num}`;
  const kind = cmd.command || "edit";
  if (cmd.target && typeof cmd.target === "object") {
    return `${num}. ${kind.replaceAll("_", " ")} (${cmd.target.counter}:${cmd.target.actor})`;
  }
  if (typeof cmd.row === "number" && typeof cmd.column === "number") {
    return `${num}. ${kind.replaceAll("_", " ")} (S${(cmd.sheet ?? 0) + 1} R${cmd.row + 1}C${cmd.column + 1})`;
  }
  return `${num}. ${kind.replaceAll("_", " ")}`;
}

export class ProposalQueue {
  constructor({ act, render, status, onChange = () => {}, onCountChange = () => {} }) {
    this.act = act; this.render = render; this.status = status; this.onChange = onChange; this.onCountChange = onCountChange;
    this.list = document.getElementById("proposalList");
    this.empty = document.getElementById("proposalEmpty");
  }

  refresh() {
    const result = this.act("list_proposals");
    if (result.error) { this.status.textContent = result.error; this.onCountChange(0); return; }
    const proposals = result.proposals || [];
    const pending = proposals.filter((p) => p.state === "pending").length;
    this.onCountChange(pending);
    this.empty.hidden = proposals.length > 0;
    this.list.replaceChildren(...proposals.map((proposal) => this.item(proposal)));
  }

  item(proposal) {
    const label = `${proposal.id.counter}:${proposal.id.actor}`;
    const li = document.createElement("li");
    li.className = `proposalCard state-${proposal.state}`;
    const header = document.createElement("div");
    header.className = "proposalHeader";
    const heading = document.createElement("h4");
    heading.textContent = `${proposal.proposer_name}${proposal.proposer_is_agent ? " (agent)" : ""}, proposal ${label}`;
    const state = document.createElement("p");
    state.className = `proposalState state-${proposal.state}`;
    state.textContent = STATE_TEXT[proposal.state] || proposal.state;
    header.append(heading, state);
    const rationale = document.createElement("p");
    rationale.className = "proposalRationale";
    rationale.textContent = proposal.rationale ? `Rationale: ${proposal.rationale}` : "No rationale given.";
    li.append(header, rationale);
    if (proposal.state === "rejected" && proposal.reason) {
      const reason = document.createElement("p");
      reason.className = "proposalRejection";
      reason.textContent = `Rejected because: ${proposal.reason}`;
      li.append(reason);
    }
    if (proposal.state === "pending" || proposal.state === "stale") {
      li.append(this.changes(proposal));
      li.append(this.controls(proposal, label));
    }
    return li;
  }

  // The changes the stored commands make to the current document.
  changes(proposal) {
    const section = document.createElement("div");
    section.className = "proposalChanges";
    const result = this.act("preview_proposal", { proposal: proposal.id });
    if (result.error) {
      const note = document.createElement("p"); note.textContent = result.error; section.append(note);
      return section;
    }
    const note = document.createElement("p");
    note.className = "proposalChangesNote";
    note.textContent = proposal.state === "stale"
      ? "Changes this would make to the current document. They were not previewed against it, so they are not applied."
      : "Changes this would make to the document:";
    section.append(note);
    const review = document.createElement("div");
    review.className = "diffList";
    appendDiff(review, result.preview.diff);
    section.append(review);
    return section;
  }

  controls(proposal, label) {
    const wrapper = document.createElement("div");
    wrapper.className = "proposalControlWrap";
    const cmds = Array.isArray(proposal.commands) ? proposal.commands : [];
    const checkboxes = [];

    if (proposal.state === "pending" && cmds.length > 1) {
      const fieldset = document.createElement("fieldset");
      fieldset.className = "hunkSelector";
      const legend = document.createElement("legend");
      legend.textContent = `Select changes to accept (${cmds.length} commands)`;
      fieldset.append(legend);
      cmds.forEach((cmd, idx) => {
        const row = document.createElement("label");
        row.className = "hunkItem";
        const box = document.createElement("input");
        box.type = "checkbox";
        box.checked = true;
        box.dataset.hunkIndex = String(idx);
        box.setAttribute("aria-label", `Include change ${idx + 1} of proposal ${label}`);
        const text = document.createElement("span");
        text.textContent = describeCommand(cmd, idx);
        row.append(box, text);
        fieldset.append(row);
        checkboxes.push(box);
      });
      wrapper.append(fieldset);
    }

    const group = document.createElement("div");
    group.className = "editActions proposalControls";
    const accept = document.createElement("button");
    accept.type = "button";
    accept.className = "btn-accept";
    accept.textContent = `Accept proposal ${label}`;
    accept.disabled = proposal.state !== "pending";
    const selectedIndices = () => checkboxes
      .filter((box) => box.checked)
      .map((box) => Number(box.dataset.hunkIndex));
    for (const box of checkboxes) {
      box.addEventListener("change", () => {
        if (proposal.state === "pending") {
          accept.disabled = selectedIndices().length === 0;
        }
      });
    }
    accept.onclick = () => {
      const picked = checkboxes.length > 1 ? selectedIndices() : null;
      const subset = picked && picked.length < cmds.length ? picked : null;
      this.resolve("accept_proposal", proposal, "", subset);
    };

    const reasonLabel = document.createElement("label");
    reasonLabel.className = "rejectReasonLabel";
    reasonLabel.textContent = "Reason for rejecting ";
    const reason = document.createElement("input");
    reason.type = "text";
    reason.placeholder = "Explain why…";
    reason.setAttribute("aria-label", `Reason for rejecting proposal ${label}`);
    reasonLabel.append(reason);
    const reject = document.createElement("button");
    reject.type = "button";
    reject.className = "btn-reject";
    reject.textContent = `Reject proposal ${label}`;
    reject.onclick = () => this.resolve("reject_proposal", proposal, reason.value);

    group.append(accept, reasonLabel, reject);
    wrapper.append(group);

    // Explicit human-assisted rebase for stale proposals (never silent).
    if (proposal.state === "stale") {
      const rebaseBox = document.createElement("div");
      rebaseBox.className = "rebaseBox";
      const repreviewBtn = document.createElement("button");
      repreviewBtn.type = "button";
      repreviewBtn.className = "btn-repreview";
      repreviewBtn.textContent = `Re-preview ${label} against current revision`;
      const resultSlot = document.createElement("div");
      resultSlot.className = "rebaseResult";
      resultSlot.hidden = true;

      repreviewBtn.onclick = () => {
        const res = this.act("repreview_stale_proposal", { proposal: proposal.id });
        resultSlot.replaceChildren();
        resultSlot.hidden = false;
        if (res.error) {
          const err = document.createElement("p");
          err.className = "proposalRejection";
          err.textContent = res.error;
          resultSlot.append(err);
          return;
        }
        const check = res.rebase;
        const badge = document.createElement("p");
        badge.className = check.disjoint ? "rebaseBadge disjoint" : "rebaseBadge overlap";
        badge.textContent = check.disjoint
          ? "Intervening edits touched disjoint targets. Review the fresh diff below before accepting."
          : `Overlapping intervening edits detected (${(check.conflicting_transactions || []).length} transaction(s)). Review carefully before accepting.`;
        resultSlot.append(badge);

        if (check.refusal) {
          const ref = document.createElement("p");
          ref.className = "proposalRejection";
          ref.textContent = `Cannot apply against current revision: ${check.refusal}`;
          resultSlot.append(ref);
          return;
        }
        if (check.preview?.diff) {
          const diffWrap = document.createElement("div");
          diffWrap.className = "diffList";
          appendDiff(diffWrap, check.preview.diff);
          resultSlot.append(diffWrap);
        }
        const acceptRebased = document.createElement("button");
        acceptRebased.type = "button";
        acceptRebased.className = "btn-accept btn-accept-rebased";
        acceptRebased.textContent = `Accept re-previewed ${label}`;
        acceptRebased.onclick = () =>
          this.resolve("accept_proposal", proposal, "", null, check.current_revision);
        resultSlot.append(acceptRebased);
      };

      rebaseBox.append(repreviewBtn, resultSlot);
      wrapper.append(rebaseBox);
    }

    return wrapper;
  }

  resolve(action, proposal, reason = "", selectedCommands = null, rebasedRevision = undefined) {
    const params = { proposal: proposal.id };
    if (action === "reject_proposal") params.reason = reason;
    if (action === "accept_proposal" && Array.isArray(selectedCommands)) {
      params.selected_commands = selectedCommands;
    }
    if (action === "accept_proposal" && rebasedRevision !== undefined) {
      params.rebased_revision = rebasedRevision;
    }
    const result = this.act(action, params);
    if (result.error) {
      this.status.textContent = result.error;
      this.refresh();
      return;
    }
    if (action === "accept_proposal" && rebasedRevision !== undefined) {
      this.status.textContent = "Accepted re-previewed stale proposal against current revision.";
    } else if (action === "accept_proposal" && Array.isArray(selectedCommands)) {
      const total = proposal.commands?.length || selectedCommands.length;
      this.status.textContent = `Accepted ${selectedCommands.length} of ${total} proposed change(s).`;
    } else {
      this.status.textContent = action === "accept_proposal"
        ? "Accepted proposal. The document now includes its change."
        : "Rejected proposal. The document is unchanged.";
    }
    this.render();
    this.refresh();
    this.onChange();
  }
}
