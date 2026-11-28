// SPDX-License-Identifier: AGPL-3.0-or-later

//! The right-hand panels beyond the inspector: the review queue of agent
//! proposals and the undo timeline. Both read what the session already holds
//! and decide through the same actions an agent or the CLI uses.

use dewey::prelude::*;
use irondocuments::id::NodeId;
use irondocuments::proposal::State;

use super::{App, BODY_TEXT, Msg, outcome};

/// Which panel the right-hand side shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SidePanel {
    #[default]
    Details,
    Proposals,
    History,
}

impl SidePanel {
    pub(super) const ALL: [(SidePanel, &'static str, &'static str); 3] = [
        (SidePanel::Details, "Inspector", "panel_details"),
        (SidePanel::Proposals, "Proposals", "panel_proposals"),
        (SidePanel::History, "History", "panel_history"),
    ];
}

const ROW: f32 = 74.0;

impl App {
    /// Accept or reject one named proposal, as the person.
    pub(super) fn decide_one(&mut self, id: NodeId, accept: bool) {
        let proposal = serde_json::to_value(id).unwrap_or_default();
        let (action, params, done) = if accept {
            ("accept_proposal", serde_json::json!({"proposal": proposal}), "accepted")
        } else {
            (
                "reject_proposal",
                serde_json::json!({"proposal": proposal, "reason": "Rejected in the review panel."}),
                "rejected",
            )
        };
        let result = self.run_for_person(action, &params);
        self.status = outcome(&result, format!("The proposal is {done}."));
    }

    pub(super) fn view_side_tabs(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let width = area.width / 3.0;
        for (i, (panel, label, id)) in SidePanel::ALL.iter().enumerate() {
            let rect = Rect::new(area.x + width * i as f32, area.y, width - 4.0, 26.0);
            let background = if *panel == self.side_panel { palette.selection } else { palette.panel };
            self.chip(label, id, Msg::SidePanel(*panel), rect, background, palette.text, frame);
        }
    }

    pub(super) fn view_proposals(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let Some(session) = self.session() else {
            self.panel_note("Open a document to review proposals.", area, frame);
            return;
        };
        let proposals = session.proposals();
        if proposals.is_empty() {
            self.panel_note("No proposals. Agents propose edits here; you accept or reject them.", area, frame);
            return;
        }
        let mut y = area.y;
        for proposal in proposals.iter().rev() {
            if y + ROW > area.bottom() {
                break;
            }
            let state = match proposal.state {
                State::Pending => "waiting for review",
                State::Stale => "stale: the document moved on",
                State::Accepted => "accepted",
                State::Rejected => "rejected",
                State::Withdrawn => "withdrawn",
            };
            let who = if proposal.proposer_is_agent { "Agent" } else { "Person" };
            Label::new(format!("{who} {}: {state}", proposal.proposer_name))
                .fg(palette.text)
                .text_size(BODY_TEXT)
                .render(Rect::new(area.x, y, area.width, 18.0), frame);
            let note = if proposal.rationale.is_empty() {
                format!("{} command(s)", proposal.commands.len())
            } else {
                format!("{} ({} command(s))", proposal.rationale, proposal.commands.len())
            };
            let note = super::fit_title(frame.painter(), &note, area.width);
            Label::new(note)
                .fg(palette.text_muted)
                .text_size(12.0)
                .render(Rect::new(area.x, y + 20.0, area.width, 16.0), frame);
            if proposal.state == State::Pending {
                let half = (area.width - 8.0) / 2.0;
                self.chip("Accept", "proposal_accept", Msg::Decide(proposal.id, true),
                    Rect::new(area.x, y + 40.0, half, 26.0), palette.surface, palette.text, frame);
                self.chip("Reject", "proposal_reject", Msg::Decide(proposal.id, false),
                    Rect::new(area.x + half + 8.0, y + 40.0, half, 26.0), palette.surface, palette.text, frame);
            }
            y += ROW;
        }
    }

    pub(super) fn view_history(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let Some(session) = self.session() else {
            self.panel_note("Open a document to see its history.", area, frame);
            return;
        };
        let items = irondocuments::history::items(session.log());
        if items.is_empty() {
            self.panel_note("No edits yet.", area, frame);
            return;
        }
        let mut y = area.y;
        for item in items.iter().rev() {
            if y + 40.0 > area.bottom() {
                break;
            }
            let what = match item.action {
                irondocuments::history::Action::Edit => "Edit",
                irondocuments::history::Action::Undo { .. } => "Undo",
                irondocuments::history::Action::Redo { .. } => "Redo",
            };
            let colour = if item.active { palette.text } else { palette.disabled };
            let who = if item.actor == super::ACTOR_USER { "you" } else { "agent" };
            Label::new(format!("{what} by {who}"))
                .fg(colour)
                .text_size(BODY_TEXT)
                .render(Rect::new(area.x, y, area.width, 18.0), frame);
            Label::new(if item.active { "applied" } else { "undone" })
                .fg(palette.text_muted)
                .text_size(12.0)
                .render(Rect::new(area.x, y + 18.0, area.width, 16.0), frame);
            y += 40.0;
        }
    }

    fn panel_note(&self, text: &str, area: Rect, frame: &mut Frame<'_>) {
        Label::new(text)
            .fg(self.palette().text_muted)
            .text_size(BODY_TEXT)
            .render(Rect::new(area.x, area.y, area.width, 60.0), frame);
    }
}
