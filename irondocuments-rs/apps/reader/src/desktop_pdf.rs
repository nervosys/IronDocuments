// SPDX-License-Identifier: AGPL-3.0-or-later
//! Drawing and pointer tools for the persistent ADF overlay on a PDF canvas.

use super::{Activity, App, Msg, Pane, Session};
use dewey::prelude::*;
use irondocuments::{command::Command, id::NodeId, pdf_overlay::Annotation};
use std::cell::Cell;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(super) enum Tool {
    Highlight,
    Note,
}

#[derive(Copy, Clone)]
pub(super) struct Canvas {
    pub page: usize,
    paper: Rect,
    pub visible: Rect,
}

impl Canvas {
    fn anchor(self, position: Position) -> [f64; 2] {
        [
            ((position.x - self.paper.x) / self.paper.width).clamp(0.0, 1.0) as f64,
            ((self.paper.bottom() - position.y) / self.paper.height).clamp(0.0, 1.0) as f64,
        ]
    }

    fn position(self, [x, y]: [f64; 2]) -> Position {
        Position::new(
            self.paper.x + x as f32 * self.paper.width,
            self.paper.bottom() - y as f32 * self.paper.height,
        )
    }

    fn rectangle(self, [left, bottom, right, top]: [f64; 4]) -> Rect {
        let start = self.position([left, top]);
        let end = self.position([right, bottom]);
        Rect::new(start.x, start.y, end.x - start.x, end.y - start.y)
    }
}

fn bounds([x, y]: [f64; 2], [other_x, other_y]: [f64; 2]) -> [f64; 4] {
    [
        x.min(other_x),
        y.min(other_y),
        x.max(other_x),
        y.max(other_y),
    ]
}

#[derive(Default)]
pub(super) struct Overlay {
    pub tool: Option<Tool>,
    pub canvas: Cell<Option<Canvas>>,
    pub drag: Option<(usize, [f64; 2])>,
    selected: Option<NodeId>,
}

impl App {
    pub(super) fn set_pdf_tool(&mut self, tool: Option<Tool>) {
        self.pdf_overlay.drag = None;
        self.pdf_overlay.selected = None;
        if self.session().is_none_or(|session| !session.is_pdf()) {
            self.status = "Open a PDF to annotate it.".into();
            return;
        }
        self.pane = Pane::Page;
        self.pdf_overlay.tool = tool.filter(|&tool| Some(tool) != self.pdf_overlay.tool);
        self.status = match self.pdf_overlay.tool {
            Some(Tool::Highlight) => "Drag across the page to highlight an area.",
            Some(Tool::Note) => "Click on the page to place a note.",
            None => "PDF annotation tool closed.",
        }
        .into();
    }

    pub(super) fn start_pdf_annotation(&mut self, position: Position) {
        let Some(canvas) = self
            .pdf_overlay
            .canvas
            .get()
            .filter(|canvas| canvas.visible.contains(position))
        else {
            return;
        };
        match self.pdf_overlay.tool {
            Some(Tool::Highlight) => {
                self.pdf_overlay.drag = Some((canvas.page, canvas.anchor(position)))
            }
            Some(Tool::Note) => {
                self.pdf_overlay.tool = None;
                self.begin_pdf_note(None, canvas.page, canvas.anchor(position), String::new());
            }
            None => {}
        }
    }

    pub(super) fn finish_pdf_highlight(&mut self, position: Position) {
        let Some((page, start)) = self.pdf_overlay.drag.take() else {
            return;
        };
        let Some(canvas) = self
            .pdf_overlay
            .canvas
            .get()
            .filter(|canvas| canvas.page == page)
        else {
            return;
        };
        let bounds = bounds(start, canvas.anchor(position));
        let rect = canvas.rectangle(bounds);
        if rect.width < 3.0 || rect.height < 3.0 {
            return;
        }
        self.pdf_overlay.tool = None;
        self.apply_pdf_annotation(
            Command::SetPdfAnnotation {
                id: None,
                annotation: Annotation::Highlight { page, bounds },
            },
            "PDF highlight added. Save as ADF to keep it.",
        );
    }

    pub(super) fn select_pdf_annotation(&mut self, id: NodeId) {
        let annotation = self
            .session()
            .and_then(|session| session.log().pdf_annotation(id).flatten())
            .cloned();
        let Some(annotation) = annotation else { return };
        self.pdf_overlay.selected = Some(id);
        if let Annotation::Note { page, anchor, text } = annotation {
            self.begin_pdf_note(Some(id), page, anchor, text);
        }
    }

    pub(super) fn remove_pdf_annotation(&mut self) {
        if let Some(id) = self.pdf_overlay.selected.take() {
            self.apply_pdf_annotation(
                Command::RemovePdfAnnotation { id },
                "PDF annotation removed.",
            );
        }
    }

    fn apply_pdf_annotation(&mut self, command: Command, message: &'static str) {
        let apply = move |session: &mut Session| {
            session
                .apply_commands(irondoc_reader::session::person(), vec![command])
                .map(|_| message.to_owned())
                .map_err(|error| error.because)
        };
        if let Some(index) = self.tabs.active_index() {
            if self.backend.is_some() {
                self.submit_tab(index, Activity::Edit, None, move |session, _| {
                    apply(session)
                });
            } else if let Some(session) = self.session_mut() {
                self.status = apply(session).unwrap_or_else(|error| error);
            }
        }
    }

    pub(super) fn view_pdf_toolbar(
        &self,
        area: Rect,
        session: &Session,
        frame: &mut Frame<'_>,
    ) -> f32 {
        if area.width < 172.0 {
            return 0.0;
        }
        let palette = self.palette();
        for (tool, label, id, offset, width) in [
            (Tool::Highlight, "Highlight", "pdf_highlight", 0.0, 88.0),
            (Tool::Note, "Add note", "pdf_note", 96.0, 76.0),
        ] {
            let active = self.pdf_overlay.tool == Some(tool);
            let fill = if active {
                palette.selection
            } else {
                palette.surface
            };
            self.chip(
                label,
                id,
                Msg::PdfTool(Some(tool)),
                Rect::new(area.x + offset, area.y, width, 28.0),
                fill,
                palette.text,
                frame,
            );
        }
        if area.width >= 260.0
            && self.pdf_overlay.selected.is_some_and(|id| {
                session
                    .log()
                    .pdf_annotation(id)
                    .flatten()
                    .is_some_and(|item| item.page() == session.page())
            })
        {
            self.button(
                "Remove",
                "pdf_remove",
                Msg::PdfRemove,
                Rect::new(area.x + 180.0, area.y, 80.0, 28.0),
                frame,
            );
            return 260.0;
        }
        172.0
    }

    pub(super) fn view_pdf_annotations(
        &self,
        session: &Session,
        paper: Rect,
        area: Rect,
        frame: &mut Frame<'_>,
    ) {
        let Some(visible) = paper.intersection(&area) else {
            return;
        };
        let canvas = Canvas {
            page: session.page(),
            paper,
            visible,
        };
        self.pdf_overlay.canvas.set(Some(canvas));
        let mut entries = session.log().pdf_annotations();
        entries.sort_by_key(|entry| matches!(entry.annotation, Annotation::Note { .. }));
        let palette = self.palette();
        let can_select = self.pdf_overlay.tool.is_none();
        for entry in entries
            .into_iter()
            .filter(|entry| entry.annotation.page() == canvas.page)
        {
            let selected = self.pdf_overlay.selected == Some(entry.id);
            let select = Msg::PdfSelect(entry.id);
            match entry.annotation {
                Annotation::Highlight { bounds, .. } => {
                    if let Some(rect) = canvas.rectangle(bounds).intersection(&visible) {
                        paint_highlight(frame, rect, selected);
                        if can_select {
                            self.buttons.borrow_mut().push((rect, select));
                        }
                    }
                }
                Annotation::Note { anchor, text, .. } => {
                    let center = canvas.position(anchor);
                    let x = (center.x - 11.0).clamp(paper.x, (paper.right() - 22.0).max(paper.x));
                    let y = (center.y - 11.0).clamp(paper.y, (paper.bottom() - 22.0).max(paper.y));
                    if let Some(rect) = Rect::new(x, y, 22.0, 22.0).intersection(&visible) {
                        let fill = if selected {
                            palette.selection
                        } else {
                            palette.accent
                        };
                        let ink = if selected {
                            palette.text
                        } else {
                            palette.accent_text
                        };
                        frame.painter().fill_rect(rect, fill, 4.0);
                        Label::new("…")
                            .fg(ink)
                            .render(rect.inner(&Margin::uniform(4.0)), frame);
                        if can_select {
                            frame.register_widget(
                                UiNode::new("PdfNote", SemanticRole::Action)
                                    .with_id(format!(
                                        "pdf_note_{}_{}",
                                        entry.id.counter, entry.id.actor
                                    ))
                                    .with_label("PDF note")
                                    .with_bounds(rect.into())
                                    .with_property("text", serde_json::json!(&text)),
                            );
                            self.buttons.borrow_mut().push((rect, select));
                            self.tips.borrow_mut().push((rect, text));
                        }
                    }
                }
            }
        }
        if let Some((page, start)) = self.pdf_overlay.drag
            && page == canvas.page
            && let Some(pointer) = self.pointer
            && let Some(rect) = canvas
                .rectangle(bounds(start, canvas.anchor(pointer)))
                .intersection(&visible)
        {
            paint_highlight(frame, rect, true);
        }
    }
}

fn paint_highlight(frame: &mut Frame<'_>, rect: Rect, selected: bool) {
    let mut ink = Color::rgb(1.0, 0.76, 0.12);
    ink.a = if selected { 0.50 } else { 0.32 };
    frame.painter().fill_rect(rect, ink, 1.0);
}
