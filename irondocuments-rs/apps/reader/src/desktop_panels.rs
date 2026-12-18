// SPDX-License-Identifier: AGPL-3.0-or-later

//! The right-hand panels beyond the inspector: the review queue of agent
//! proposals and the undo timeline. Both read what the session already holds
//! and decide through the same actions an agent or the CLI uses.

use dewey::prelude::*;
use irondocuments::command::Command;
use irondocuments::id::NodeId;
use irondocuments::proposal::State;

use super::{App, BODY_TEXT, Msg, canvas, outcome};

/// Which panel the right-hand side shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SidePanel {
    #[default]
    Details,
    Proposals,
    History,
    Agent,
    Slides,
}

impl SidePanel {
    pub(super) const ALL: [(SidePanel, &'static str, &'static str); 5] = [
        (SidePanel::Details, "Details", "panel_details"),
        (SidePanel::Proposals, "Review", "panel_proposals"),
        (SidePanel::History, "History", "panel_history"),
        (SidePanel::Agent, "Agent", "panel_agent"),
        (SidePanel::Slides, "Slides", "panel_slides"),
    ];
}

const ROW: f32 = 74.0;

impl App {
    /// Accept or reject one named proposal, as the person.
    pub(super) fn decide_one(&mut self, id: NodeId, accept: bool) {
        let proposal = serde_json::to_value(id).unwrap_or_default();
        let (action, params, done) = if accept {
            (
                "accept_proposal",
                serde_json::json!({"proposal": proposal}),
                "accepted",
            )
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
        // The Slides tab belongs to a deck, so any other document has four.
        let deck = self
            .session()
            .is_some_and(|session| !session.slides().is_empty());
        let tabs: Vec<_> = SidePanel::ALL
            .iter()
            .filter(|(panel, _, _)| deck || *panel != SidePanel::Slides)
            .collect();
        let width = area.width / tabs.len() as f32;
        for (i, (panel, label, id)) in tabs.into_iter().enumerate() {
            let rect = Rect::new(area.x + width * i as f32, area.y, width - 4.0, 26.0);
            let background = if *panel == self.side_panel {
                palette.selection
            } else {
                palette.panel
            };
            self.chip(
                label,
                id,
                Msg::SidePanel(*panel),
                rect,
                background,
                palette.text,
                frame,
            );
            if *panel == self.side_panel {
                frame.painter().fill_rect(
                    Rect::new(rect.x + 2.0, rect.bottom() - 2.0, rect.width - 4.0, 2.0),
                    palette.accent,
                    1.0,
                );
            }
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
            self.panel_note(
                "No proposals. Agents propose edits here; you accept or reject them.",
                area,
                frame,
            );
            return;
        }
        let list = Rect::new(area.x, area.y, area.width, (area.height - 30.0).max(0.0));
        let mut y = list.y;
        let first = self.side_scroll.min(proposals.len() - 1);
        let mut shown = 0;
        for proposal in proposals.iter().rev().skip(first) {
            let open = self.selected_proposal == Some(proposal.id);
            let lines = if open {
                self.proposal_diff(session, proposal.id, &proposal.commands)
            } else {
                Vec::new()
            };
            let height = ROW + lines.len() as f32 * 16.0;
            if y + height > list.bottom() && shown > 0 {
                break;
            }
            shown += 1;
            let state = match proposal.state {
                State::Pending => "waiting for review",
                State::Stale => "stale: the document moved on",
                State::Accepted => "accepted",
                State::Rejected => "rejected",
                State::Withdrawn => "withdrawn",
            };
            let who = if proposal.proposer_is_agent {
                "Agent"
            } else {
                "Person"
            };
            let accent_bar = match proposal.state {
                State::Pending => palette.warn,
                State::Accepted => palette.success,
                State::Rejected => palette.danger,
                State::Stale | State::Withdrawn => palette.disabled,
            };
            let card_rect = Rect::new(area.x, y, area.width, (height - 6.0).max(40.0));
            frame.painter().fill_rect(card_rect, palette.surface, 6.0);
            frame
                .painter()
                .stroke_rect(card_rect, palette.border, 1.0, 6.0);
            frame.painter().fill_rect(
                Rect::new(
                    card_rect.x,
                    card_rect.y + 3.0,
                    3.0,
                    (card_rect.height - 6.0).max(4.0),
                ),
                accent_bar,
                1.5,
            );
            // The heading is the control that opens and closes the preview.
            let head = Rect::new(area.x + 6.0, y + 2.0, (area.width - 10.0).max(0.0), 36.0);
            self.chip(
                "",
                "proposal_row",
                Msg::SelectProposal(proposal.id),
                head,
                palette.surface,
                palette.text,
                frame,
            );
            Label::new(format!("{who} {}: {state}", proposal.proposer_name))
                .fg(palette.text)
                .text_size(BODY_TEXT)
                .render(
                    Rect::new(area.x + 8.0, y + 2.0, (area.width - 12.0).max(0.0), 18.0),
                    frame,
                );
            let note = if proposal.rationale.is_empty() {
                format!("{} command(s)", proposal.commands.len())
            } else {
                format!(
                    "{} ({} command(s))",
                    proposal.rationale,
                    proposal.commands.len()
                )
            };
            let note = super::fit_title(frame.painter(), &note, (area.width - 14.0).max(0.0));
            Label::new(note)
                .fg(palette.text_muted)
                .text_size(12.0)
                .render(
                    Rect::new(area.x + 8.0, y + 21.0, (area.width - 12.0).max(0.0), 16.0),
                    frame,
                );
            let mut line_y = y + 40.0;
            for line in &lines {
                let line = super::fit_title(frame.painter(), line, (area.width - 14.0).max(0.0));
                Label::new(line).fg(palette.text).text_size(12.0).render(
                    Rect::new(area.x + 10.0, line_y, (area.width - 14.0).max(0.0), 16.0),
                    frame,
                );
                line_y += 16.0;
            }
            // A stale proposal cannot be applied, but it can be cleared away.
            if matches!(proposal.state, State::Pending | State::Stale) {
                let half = ((area.width - 20.0) / 2.0).max(0.0);
                if proposal.state == State::Pending {
                    let accept_rect = Rect::new(area.x + 6.0, line_y, half, 24.0);
                    self.chip(
                        "Accept",
                        "proposal_accept",
                        Msg::Decide(proposal.id, true),
                        accept_rect,
                        palette.raised,
                        palette.success,
                        frame,
                    );
                    frame
                        .painter()
                        .stroke_rect(accept_rect, palette.success, 1.0, 6.0);
                }
                let reject_rect = Rect::new(area.x + 14.0 + half, line_y, half, 24.0);
                self.chip(
                    "Reject",
                    "proposal_reject",
                    Msg::Decide(proposal.id, false),
                    reject_rect,
                    palette.raised,
                    palette.danger,
                    frame,
                );
                frame
                    .painter()
                    .stroke_rect(reject_rect, palette.danger, 1.0, 6.0);
            }
            y += height;
        }
        self.view_panel_scroll(
            Rect::new(area.x, area.bottom() - 26.0, area.width, 26.0),
            first,
            proposals.len(),
            shown,
            frame,
        );
    }

    /// One line per change a proposal would make. The stored preview itemizes
    /// blocks, cells and looks; every other command is named from the request,
    /// first, so that deleting a sheet or a slide is never shown as nothing.
    fn proposal_diff(
        &self,
        session: &super::Session,
        id: NodeId,
        commands: &[Command],
    ) -> Vec<String> {
        use irondocuments::command::SemanticChange as C;
        let mut lines: Vec<String> = commands
            .iter()
            .filter_map(|command| describe(session, command))
            .collect();
        match session.preview_proposal(id) {
            Err(_) => lines.push("The preview is not available.".into()),
            Ok(preview) => lines.extend(preview.diff.iter().map(|change| match change {
                C::PdfAnnotation { before, after, .. } => {
                    use irondocuments::pdf_overlay::Annotation;
                    let (verb, item) = match (before, after) {
                        (Some(_), Some(item)) => ("Update", item),
                        (None, Some(item)) => ("Add", item),
                        (Some(item), None) => ("Remove", item),
                        (None, None) => return "No PDF annotation change".into(),
                    };
                    match item {
                        Annotation::Highlight { page, .. } => {
                            format!("{verb} highlight on page {page}")
                        }
                        Annotation::Note { page, text, .. } => {
                            format!("{verb} note on page {page} · {text}")
                        }
                    }
                }
                C::Block { before, after, .. } => {
                    let text = |block: &Option<Box<irondocuments::doc::Block>>| {
                        block.as_ref().map_or("(none)".to_string(), |b| {
                            texts(&serde_json::to_value(b).unwrap_or_default())
                        })
                    };
                    format!("Block: {} -> {}", text(before), text(after))
                }
                C::Cell {
                    row,
                    column,
                    before,
                    after,
                    ..
                } => {
                    let show = |cell: &Option<irondocuments::sheet::Cell>| {
                        cell.as_ref().map_or("(empty)".to_string(), |c| {
                            c.formula.as_ref().map_or_else(
                                || texts(&serde_json::to_value(&c.value).unwrap_or_default()),
                                |f| format!("={f}"),
                            )
                        })
                    };
                    format!(
                        "{}: {} -> {}",
                        irondocuments::sheet::a1(*row, *column),
                        show(before),
                        show(after)
                    )
                }
                C::Style { .. } => "Cell look changes".to_string(),
            })),
        }
        if lines.len() > 8 {
            let more = lines.len() - 8;
            lines.truncate(8);
            lines.push(format!("and {more} more change(s)"));
        }
        if lines.is_empty() {
            lines.push("No visible change.".into());
        }
        lines
    }

    /// Move the side panel's list by `by` rows, stopping at its two ends.
    pub(super) fn scroll_side_panel(&mut self, by: isize) {
        let rows = self.session().map_or(0, |session| match self.side_panel {
            SidePanel::Proposals => session.proposals().len(),
            SidePanel::History => irondocuments::history::items(session.log()).len(),
            SidePanel::Slides => session.slides().len(),
            SidePanel::Agent => crate::actions::ACTIONS.len(),
            SidePanel::Details => 0,
        });
        self.side_scroll = self
            .side_scroll
            .saturating_add_signed(by)
            .min(rows.saturating_sub(1));
    }

    /// Up and Down for a list taller than its panel.
    fn view_panel_scroll(
        &self,
        area: Rect,
        first: usize,
        total: usize,
        shown: usize,
        frame: &mut Frame<'_>,
    ) {
        if first == 0 && first + shown >= total {
            return;
        }
        let palette = self.palette();
        let half = (area.width - 8.0) / 2.0;
        self.chip(
            "Up",
            "panel_up",
            Msg::SideScroll(-1),
            Rect::new(area.x, area.y, half, 24.0),
            palette.surface,
            palette.text,
            frame,
        );
        self.chip(
            "Down",
            "panel_down",
            Msg::SideScroll(1),
            Rect::new(area.x + half + 8.0, area.y, half, 24.0),
            palette.surface,
            palette.text,
            frame,
        );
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
        let list = Rect::new(area.x, area.y, area.width, (area.height - 30.0).max(0.0));
        let first = self.side_scroll.min(items.len() - 1);
        let mut y = list.y;
        let mut shown = 0;
        for item in items.iter().rev().skip(first) {
            if y + 40.0 > list.bottom() && shown > 0 {
                break;
            }
            shown += 1;
            let what = match item.action {
                irondocuments::history::Action::Edit => "Edit",
                irondocuments::history::Action::Undo { .. } => "Undo",
                irondocuments::history::Action::Redo { .. } => "Redo",
            };
            let colour = if item.active {
                palette.text
            } else {
                palette.disabled
            };
            let who = if item.actor == irondoc_reader::session::person() {
                "you"
            } else if irondocuments::replica::is_person(item.actor) {
                "a person"
            } else {
                "agent"
            };
            Label::new(format!("{what} by {who}"))
                .fg(colour)
                .text_size(BODY_TEXT)
                .render(Rect::new(area.x, y, area.width, 18.0), frame);
            // An edit that later edits build on cannot be undone on its own,
            // so say so before the person tries.
            let blockers =
                if item.active && matches!(item.action, irondocuments::history::Action::Edit) {
                    irondocuments::history::report(session.log(), session.workbook(), item.id)
                        .map_or(0, |report| report.conflicts.len())
                } else {
                    0
                };
            let state = match (item.active, blockers) {
                (false, _) => "undone".to_string(),
                (true, 0) => "applied".to_string(),
                (true, 1) => "applied; 1 later edit overlaps".to_string(),
                (true, n) => format!("applied; {n} later edits overlap"),
            };
            let state = super::fit_title(frame.painter(), &state, area.width);
            Label::new(state)
                .fg(if blockers > 0 {
                    palette.warn
                } else {
                    palette.text_muted
                })
                .text_size(12.0)
                .render(Rect::new(area.x, y + 18.0, area.width, 16.0), frame);
            frame.painter().line(
                Position::new(area.x, y + 38.0),
                Position::new(area.right(), y + 38.0),
                palette.border,
                0.5,
            );
            y += 40.0;
        }
        self.view_panel_scroll(
            Rect::new(area.x, area.bottom() - 26.0, area.width, 26.0),
            first,
            items.len(),
            shown,
            frame,
        );
    }

    /// The slides in order. A click shows that slide.
    pub(super) fn view_slides(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let Some(session) = self.session() else {
            self.panel_note("Open a presentation to see its slides.", area, frame);
            return;
        };
        let slides = session.slides();
        if slides.is_empty() {
            self.panel_note("This document is not a presentation.", area, frame);
            return;
        }
        const NOTES_HEIGHT: f32 = 120.0;
        const THUMB: f32 = 80.0;
        const ROW: f32 = THUMB * 0.5625 + 12.0;
        let list = Rect::new(
            area.x,
            area.y,
            area.width,
            (area.height - 30.0 - NOTES_HEIGHT).max(0.0),
        );
        let first = self.side_scroll.min(slides.len() - 1);
        let mut y = list.y;
        let mut shown = 0;
        for slide in slides.iter().skip(first) {
            if y + ROW > list.bottom() && shown > 0 {
                break;
            }
            shown += 1;
            let current = slide.page == session.page();
            let background = if current {
                palette.selection
            } else {
                palette.panel
            };
            let row = Rect::new(area.x, y, area.width, ROW - 4.0);
            self.chip(
                "",
                "slide_row",
                Msg::GoToSlide(slide.page),
                row,
                background,
                palette.text,
                frame,
            );
            if let Ok(page) = session.display_list_of(slide.page) {
                // The slide itself, small. Images draw as outlines at this size.
                let transform = canvas::Transform::fit(
                    &page,
                    Rect::new(area.x + 4.0, y + 4.0, THUMB, THUMB * 0.5625),
                    1.0,
                );
                canvas::paint_page(frame.painter(), &page, transform, &[], session.fonts());
            }
            let text_x = area.x + THUMB + 12.0;
            let text_width = (area.width - THUMB - 16.0).max(0.0);
            let title = slide
                .title
                .clone()
                .unwrap_or_else(|| "Untitled slide".into());
            let title = super::fit_title(
                frame.painter(),
                &format!("{}  {title}", slide.page),
                text_width,
            );
            Label::new(title)
                .fg(palette.text)
                .text_size(BODY_TEXT)
                .render(Rect::new(text_x, y + 6.0, text_width, 18.0), frame);
            let note = if slide.notes.is_empty() {
                "no speaker notes".to_string()
            } else {
                "has speaker notes".to_string()
            };
            Label::new(note)
                .fg(palette.text_muted)
                .text_size(12.0)
                .render(Rect::new(text_x, y + 26.0, text_width, 16.0), frame);
            y += ROW;
        }
        self.view_panel_scroll(
            Rect::new(area.x, area.bottom() - 26.0, area.width, 26.0),
            first,
            slides.len(),
            shown,
            frame,
        );

        // The notes of the slide on screen, edited in place as one undo step.
        let current = slides
            .iter()
            .find(|slide| slide.page == session.page())
            .unwrap_or(&slides[0]);
        let top = area.bottom() - 30.0 - NOTES_HEIGHT + 6.0;
        Label::new("Speaker notes")
            .fg(palette.text_muted)
            .text_size(12.0)
            .render(Rect::new(area.x + 6.0, top, area.width - 12.0, 16.0), frame);
        let mut line_y = top + 18.0;
        if current.notes.trim().is_empty() {
            Label::new("none")
                .fg(palette.text_muted)
                .text_size(BODY_TEXT)
                .render(
                    Rect::new(area.x + 6.0, line_y, area.width - 12.0, 18.0),
                    frame,
                );
        }
        for line in current.notes.lines().take(3) {
            let line = super::fit_title(frame.painter(), line, area.width - 12.0);
            Label::new(line)
                .fg(palette.text)
                .text_size(BODY_TEXT)
                .render(
                    Rect::new(area.x + 6.0, line_y, area.width - 12.0, 18.0),
                    frame,
                );
            line_y += 18.0;
        }
        let half = (area.width - 6.0) / 2.0;
        let buttons = area.bottom() - 30.0 - 28.0;
        self.chip(
            "Edit title",
            "slide_title",
            Msg::EditSlide(false),
            Rect::new(area.x, buttons, half, 26.0),
            palette.panel,
            palette.text,
            frame,
        );
        self.chip(
            "Edit notes",
            "slide_notes",
            Msg::EditSlide(true),
            Rect::new(area.x + half + 6.0, buttons, half, 26.0),
            palette.panel,
            palette.text,
            frame,
        );
    }

    /// What agents can do here and what they have done: the action count from
    /// the dispatcher, the proposals waiting, and the last agent edit.
    pub(super) fn view_agent(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let mut waiting = 0usize;
        let mut rows = vec![
            ("Agent actions", crate::actions::ACTIONS.len().to_string()),
            (
                "Ribbon buttons",
                crate::ribbon::all_buttons().count().to_string(),
            ),
            (
                "Planned, not built",
                crate::ontology::PLANNED.len().to_string(),
            ),
        ];
        match self.session() {
            Some(session) => {
                waiting = session
                    .proposals()
                    .iter()
                    .filter(|p| p.state == State::Pending)
                    .count();
                rows.push(("Proposals waiting", waiting.to_string()));
                let last = irondocuments::history::items(session.log())
                    .into_iter()
                    .rev()
                    .find(|item| !irondocuments::replica::is_person(item.actor));
                rows.push((
                    "Last agent edit",
                    last.map_or("none".to_string(), |item| {
                        if item.active {
                            "applied".into()
                        } else {
                            "undone".into()
                        }
                    }),
                ));
            }
            None => rows.push(("Document", "none open".to_string())),
        }
        // Who last changed the selected cell or block.
        if let Some(session) = self.session() {
            rows.extend(self.attribution_rows(session));
        }

        // Sleek summary card framing agent status and one-click review jump.
        let extra_review_btn = if waiting > 0 { 32.0 } else { 0.0 };
        let summary_h =
            (rows.len() as f32 * 22.0 + 16.0 + extra_review_btn).min(area.height * 0.58);
        let summary_card = Rect::new(area.x, area.y, area.width, summary_h);
        let accent_bar = if waiting > 0 {
            palette.warn
        } else {
            palette.accent
        };
        frame
            .painter()
            .fill_rect(summary_card, palette.surface, 8.0);
        frame
            .painter()
            .stroke_rect(summary_card, palette.border, 1.0, 8.0);
        frame.painter().fill_rect(
            Rect::new(
                summary_card.x,
                summary_card.y + 4.0,
                3.0,
                (summary_card.height - 8.0).max(4.0),
            ),
            accent_bar,
            1.5,
        );

        let mut y = summary_card.y + 8.0;
        for (name, value) in rows {
            if y + 20.0 > summary_card.bottom() - extra_review_btn {
                break;
            }
            Label::new(name)
                .fg(palette.text_muted)
                .text_size(12.0)
                .render(
                    Rect::new(
                        summary_card.x + 10.0,
                        y + 2.0,
                        (summary_card.width - 84.0).max(0.0),
                        16.0,
                    ),
                    frame,
                );
            let value_color = if name == "Proposals waiting" && waiting > 0 {
                palette.warn
            } else {
                palette.text
            };
            Label::new(value)
                .fg(value_color)
                .text_size(BODY_TEXT)
                .render(Rect::new(summary_card.right() - 72.0, y, 64.0, 18.0), frame);
            y += 22.0;
        }
        if waiting > 0 && summary_card.height >= 44.0 {
            let review_btn = Rect::new(
                summary_card.x + 10.0,
                summary_card.bottom() - 30.0,
                (summary_card.width - 20.0).max(0.0),
                24.0,
            );
            let label = format!("Review {waiting} pending →");
            self.chip(
                &label,
                "agent_review_pending",
                Msg::SidePanel(SidePanel::Proposals),
                review_btn,
                palette.selection,
                palette.text,
                frame,
            );
            frame
                .painter()
                .stroke_rect(review_btn, palette.accent, 1.0, 6.0);
        }

        // The names an agent can call, framed in a clean secondary card.
        y = summary_card.bottom() + 10.0;
        Label::new("Callable agent actions")
            .fg(palette.text_muted)
            .text_size(12.0)
            .render(Rect::new(area.x + 2.0, y, area.width - 4.0, 16.0), frame);
        y += 20.0;
        let list_bottom = area.bottom() - 30.0;
        let list_card_h = (list_bottom - y).max(0.0);
        if list_card_h >= 24.0 {
            let list_card = Rect::new(area.x, y, area.width, list_card_h);
            frame.painter().fill_rect(list_card, palette.surface, 8.0);
            frame
                .painter()
                .stroke_rect(list_card, palette.border, 1.0, 8.0);
            y += 6.0;
        }
        let actions = crate::actions::ACTIONS;
        let first = self.side_scroll.min(actions.len() - 1);
        let mut shown = 0;
        for action in actions.iter().skip(first) {
            if y + 18.0 > list_bottom - 4.0 && shown > 0 {
                break;
            }
            shown += 1;
            Label::new(*action).fg(palette.text).text_size(12.0).render(
                Rect::new(area.x + 10.0, y, (area.width - 18.0).max(0.0), 16.0),
                frame,
            );
            y += 18.0;
        }
        self.view_panel_scroll(
            Rect::new(area.x, area.bottom() - 26.0, area.width, 26.0),
            first,
            actions.len(),
            shown,
            frame,
        );
    }

    fn panel_note(&self, text: &str, area: Rect, frame: &mut Frame<'_>) {
        Label::new(text)
            .fg(self.palette().text_muted)
            .text_size(BODY_TEXT)
            .render(Rect::new(area.x, area.y, area.width, 60.0), frame);
    }
}

/// A command the preview does not itemize, in words. `None` for the block, cell
/// and look commands, which the preview shows change by change.
fn describe(session: &super::Session, command: &Command) -> Option<String> {
    let sheet = |index: &u32| {
        session
            .workbook()
            .and_then(|book| book.sheets.get(*index as usize))
            .map_or_else(
                || format!("sheet {}", index + 1),
                |sheet| sheet.name.clone(),
            )
    };
    let slide = |id: &u32| {
        session
            .slides()
            .iter()
            .find(|slide| slide.id == *id)
            .map_or_else(
                || "a slide".to_string(),
                |slide| match &slide.title {
                    Some(title) => format!("slide {} ({title})", slide.page),
                    None => format!("slide {}", slide.page),
                },
            )
    };
    let range = |range: &irondocuments::sheet::Range| {
        format!(
            "{}:{}",
            irondocuments::sheet::a1(range.first_row, range.first_column),
            irondocuments::sheet::a1(range.last_row, range.last_column),
        )
    };
    Some(match command {
        Command::EditNotebook { edit } => {
            use irondocuments::notebook::NotebookEdit::*;
            match edit {
                AddSection { title, .. } => format!("Add notebook section {title}"),
                AddPage { title, .. } => format!("Add note page {title}"),
                RemoveSection { id } => format!("Remove notebook section {id}"),
                RemovePage { id } => format!("Remove note page {id}"),
                RenameSection { title, .. } => format!("Rename notebook section to {title}"),
                RenamePage { title, .. } => format!("Rename note page to {title}"),
                ToggleTag { tag, .. } => format!("Toggle note tag {tag}"),
            }
        }
        Command::SetNoteTask { checked, .. } => {
            if *checked {
                "Complete task".into()
            } else {
                "Reopen task".into()
            }
        }
        Command::InsertBlock { .. }
        | Command::ReplaceBlock { .. }
        | Command::DeleteBlock { .. }
        | Command::SetPdfAnnotation { .. }
        | Command::RemovePdfAnnotation { .. }
        | Command::SetCell { .. }
        | Command::ClearCell { .. }
        | Command::SetStyle { .. } => return None,
        Command::Recalculate => "Recalculate the workbook".into(),
        Command::PlaceFrame {
            x,
            y,
            width,
            height,
            ..
        } => {
            format!("Place a slide frame at {x}, {y}, sized {width} by {height} points")
        }
        Command::EditTableCell { row, column, .. } => {
            format!("Edit table cell ({}, {})", row + 1, column + 1)
        }
        Command::InsertTableRow { at, .. } => format!("Insert table row at {}", at + 1),
        Command::DeleteTableRow { row, .. } => format!("Delete table row {}", row + 1),
        Command::EditListItem { item, .. } => format!("Edit list item {}", item + 1),
        Command::InsertListItem { at, .. } => format!("Insert list item at {}", at + 1),
        Command::DeleteListItem { item, .. } => format!("Delete list item {}", item + 1),
        Command::EditNestedBlock { index, .. } => format!("Edit nested block {}", index + 1),
        Command::EditInlineRun { index, .. } => format!("Edit inline text run {}", index + 1),
        Command::SetBlockStyle { .. } => "Update block style".into(),
        Command::SetTableAttributes { .. } => "Update table caption and layout".into(),
        Command::RestoreBlock { .. } => "Restore a deleted block".into(),
        Command::StructuralEdit {
            sheet: index, edit, ..
        } => {
            let edit = serde_json::to_value(edit).unwrap_or_default();
            let verb = if edit["delete"] == true {
                "Delete"
            } else {
                "Insert"
            };
            let axis = edit["axis"].as_str().unwrap_or("row");
            let at = edit["at"].as_u64().unwrap_or(0) as u32;
            let first = if axis == "row" {
                (at + 1).to_string()
            } else {
                irondocuments::sheet::column_name(at)
            };
            format!(
                "{verb} {} {axis}(s) at {first} on {}",
                edit["count"],
                sheet(index)
            )
        }
        Command::MergeCells {
            sheet: index,
            range: cells,
            discard,
        } => format!(
            "Merge {} on {}{}",
            range(cells),
            sheet(index),
            if *discard {
                ", discarding the other values"
            } else {
                ""
            },
        ),
        Command::UnmergeCells {
            sheet: index,
            range: cells,
            ..
        } => format!("Unmerge {} on {}", range(cells), sheet(index)),
        Command::AddSheet { name, .. } => format!("Add sheet {name}"),
        Command::RemoveSheet { sheet: index, .. } => {
            format!("Delete sheet {} and its cells", sheet(index))
        }
        Command::RenameSheet {
            sheet: index, name, ..
        } => format!("Rename sheet {} to {name}", sheet(index)),
        Command::MoveSheet { sheet: index, to } => {
            format!("Move sheet {} to position {}", sheet(index), to + 1)
        }
        Command::SetSheetHidden {
            sheet: index,
            hidden,
        } => {
            format!(
                "{} sheet {}",
                if *hidden { "Hide" } else { "Show" },
                sheet(index)
            )
        }
        Command::Resize {
            sheet: index,
            axis,
            at,
            sizes,
        } => {
            let (what, first) = match axis {
                irondocuments::sheet_edit::Axis::Row => ("row height(s)", (at + 1).to_string()),
                irondocuments::sheet_edit::Axis::Column => {
                    ("column width(s)", irondocuments::sheet::column_name(*at))
                }
            };
            format!(
                "Set {} {what} from {first} on {}",
                sizes.len(),
                sheet(index)
            )
        }
        Command::AddSlide { title, .. } => match title {
            Some(title) => format!("Add a slide titled {title}"),
            None => "Add a slide".into(),
        },
        Command::RemoveSlide { id } => format!("Delete {}", slide(id)),
        Command::DuplicateSlide { id } => format!("Duplicate {}", slide(id)),
        Command::MoveSlide { id, to } => format!("Move {} to position {}", slide(id), to + 1),
        Command::SetSlideTitle { id, title } => {
            format!(
                "Retitle {} to {}",
                slide(id),
                title.as_deref().unwrap_or("nothing")
            )
        }
        Command::SetSlideNotes { id, .. } => format!("Change the speaker notes of {}", slide(id)),
        Command::Undo { .. } => "Undo an earlier edit".into(),
        Command::Redo { .. } => "Redo an undone edit".into(),
    })
}

/// Every string a block or value holds, joined, for a one-line preview.
fn texts(value: &serde_json::Value) -> String {
    fn walk(value: &serde_json::Value, out: &mut Vec<String>) {
        match value {
            serde_json::Value::String(text) if !text.is_empty() => out.push(text.clone()),
            serde_json::Value::Number(number) => out.push(number.to_string()),
            serde_json::Value::Bool(flag) => out.push(flag.to_string()),
            serde_json::Value::Array(items) => items.iter().for_each(|v| walk(v, out)),
            serde_json::Value::Object(map) => map
                .iter()
                .filter(|(key, _)| {
                    !matches!(key.as_str(), "type" | "block" | "style" | "id" | "language")
                })
                .for_each(|(_, v)| walk(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(value, &mut out);
    if out.is_empty() {
        "(empty)".into()
    } else {
        out.join(" ")
    }
}
