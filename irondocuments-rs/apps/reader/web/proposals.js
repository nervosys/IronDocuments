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
    const group = document.createElement("div");
    group.className = "editActions proposalControls";
    const accept = document.createElement("button");
    accept.type = "button";
    accept.className = "btn-accept";
    accept.textContent = `Accept proposal ${label}`;
    accept.disabled = proposal.state !== "pending";
    accept.onclick = () => this.resolve("accept_proposal", proposal);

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
    return group;
  }

  resolve(action, proposal, reason = "") {
    const params = { proposal: proposal.id };
    if (action === "reject_proposal") params.reason = reason;
    const result = this.act(action, params);
    if (result.error) {
      this.status.textContent = result.error;
      this.refresh();
      return;
    }
    this.status.textContent = action === "accept_proposal"
      ? "Accepted proposal. The document now includes its change."
      : "Rejected proposal. The document is unchanged.";
    this.render();
    this.refresh();
    this.onChange();
  }
}
