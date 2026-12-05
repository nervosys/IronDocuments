// SPDX-License-Identifier: AGPL-3.0-or-later
//! Retained window controls for the period in which the page is being edited.

use dewey::core::{Color, Position, Rect, Size, TextStyle};
use dewey::event::HitMap;
use dewey::ontology::UiNode;
use dewey::paint::{ImageData, Painter};
use dewey::runtime::Frame;

use super::{App, Msg, Pane, chrome};

type Paint = Box<dyn Fn(&mut dyn Painter)>;

#[derive(Default)]
struct ChromePaint(Vec<Paint>);

impl ChromePaint {
    fn draw(&self, painter: &mut dyn Painter) {
        for paint in &self.0 {
            paint(painter);
        }
    }
}

struct ChromePainter<'a> {
    metrics: &'a dyn Painter,
    paint: ChromePaint,
}

struct ChromeLayer {
    paint: ChromePaint,
    nodes: Vec<UiNode>,
    buttons: Vec<(Rect, Msg)>,
}

impl ChromeLayer {
    fn record<T>(frame: &mut Frame<'_>, draw: impl FnOnce(&mut Frame<'_>) -> T) -> (T, Self) {
        let area = frame.area;
        let mut painter = ChromePainter {
            metrics: frame.painter(),
            paint: ChromePaint::default(),
        };
        let mut hits = HitMap::new();
        let mut frame = Frame::new(area, &mut hits, &mut painter);
        let result = draw(&mut frame);
        let nodes = frame.take_nodes();
        (
            result,
            Self {
                paint: painter.paint,
                nodes,
                buttons: Vec::new(),
            },
        )
    }

    fn draw(&self, app: &App, frame: &mut Frame<'_>) {
        self.paint.draw(frame.painter());
        for node in &self.nodes {
            // Dewey's native Button registers its bounds at z-order 1.
            if node.widget_type == "Button"
                && let (Some(id), Some(bounds)) = (&node.agent_id, node.bounds)
            {
                frame.register_hitbox(
                    id,
                    Rect::new(bounds.x, bounds.y, bounds.width, bounds.height),
                    1,
                );
            }
            frame.register_widget(node.clone());
        }
        app.buttons
            .borrow_mut()
            .extend(self.buttons.iter().cloned());
    }
}

pub(super) struct WindowChrome {
    owner: String,
    window: Rect,
    page: Option<Rect>,
    pointer: Option<Position>,
    base: ChromeLayer,
    overlays: ChromeLayer,
    tips: Vec<(Rect, String)>,
}

impl WindowChrome {
    fn pointer_matches(&self, pointer: Option<Position>) -> bool {
        let on_page = |position: Option<Position>| {
            position.is_none_or(|point| self.page.is_some_and(|page| page.contains(point)))
        };
        self.pointer == pointer || (on_page(self.pointer) && on_page(pointer))
    }

    fn draw(&self, app: &App, frame: &mut Frame<'_>, busy: bool) {
        self.base.draw(app, frame);
        if let Some(page) = self.page {
            if busy {
                app.draw_pending_inline_page(frame, Some(page));
            } else {
                app.view_page(page, frame);
            }
        }
        self.overlays.draw(app, frame);
        app.tips.borrow_mut().clone_from(&self.tips);
    }
}

impl App {
    pub(super) fn view_editable_workspace(&self, frame: &mut Frame<'_>) -> bool {
        if self.pane != Pane::Page
            || self.open_menu.is_some()
            || self.command_palette.is_some()
            || self.confirm_close.is_some()
            || (self.draft.is_some() && !self.inline_active())
        {
            return false;
        }
        let Some(tab) = self.tabs.active() else {
            return false;
        };
        let busy = tab.is_busy();
        if self.inline_active()
            && let Some(chrome) = self.window_chrome.borrow().as_ref()
            && chrome.owner == tab.recovery_id()
            && chrome.window == frame.area
            && (busy || chrome.pointer_matches(self.pointer))
        {
            chrome.draw(self, frame, busy);
            return true;
        }

        let Some(session) = tab.session().filter(|session| {
            session.format() != irondocuments::detect::Format::Pdf && session.workbook().is_none()
        }) else {
            return false;
        };
        let shell = chrome::shell(frame.area, self.inspector_open);
        let (_, canvas) = chrome::ribbon_band(shell.content, self.ribbon_expanded());
        let (page, mut base) = ChromeLayer::record(frame, |frame| {
            self.view_window_base(shell, frame);
            if session.is_notebook() {
                self.view_notebook_chrome(session, canvas, frame)
            } else {
                Some(self.view_document_toolbar(canvas, session, frame))
            }
        });
        let base_buttons = self.buttons.borrow().len();
        let ((), mut overlays) = ChromeLayer::record(frame, |frame| {
            self.view_ribbon_controls(shell.content, frame);
            self.view_window_overlays(shell, frame);
        });
        let mut buttons = std::mem::take(&mut *self.buttons.borrow_mut());
        overlays.buttons = buttons.split_off(base_buttons);
        base.buttons = buttons;
        let chrome = WindowChrome {
            owner: tab.recovery_id().to_owned(),
            window: frame.area,
            page,
            pointer: self.pointer,
            base,
            overlays,
            tips: std::mem::take(&mut *self.tips.borrow_mut()),
        };
        chrome.draw(self, frame, false);
        self.window_chrome.replace(Some(chrome));
        true
    }

    pub(super) fn prepare_inline_page(&self) {
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let Some(session) = tab.session() else { return };
        let Some(area) = self
            .window_chrome
            .borrow()
            .as_ref()
            .filter(|chrome| chrome.owner == tab.recovery_id())
            .and_then(|chrome| chrome.page)
        else {
            return;
        };
        if let Ok(list) = session.display_list() {
            let budget = (area.width as f64 * area.height as f64).max(1.0) as usize;
            self.remember_inline_page(session, area, list, session.textures(budget));
        }
    }
}

impl ChromePainter<'_> {
    fn record(&mut self, paint: impl Fn(&mut dyn Painter) + 'static) {
        self.paint.0.push(Box::new(paint));
    }
}

impl Painter for ChromePainter<'_> {
    fn fill_rect(&mut self, rect: Rect, color: Color, radius: f32) {
        self.record(move |painter| painter.fill_rect(rect, color, radius));
    }

    fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
        self.record(move |painter| painter.stroke_rect(rect, color, width, radius));
    }

    fn fill_circle(&mut self, center: Position, radius: f32, color: Color) {
        self.record(move |painter| painter.fill_circle(center, radius, color));
    }

    fn stroke_circle(&mut self, center: Position, radius: f32, color: Color, width: f32) {
        self.record(move |painter| painter.stroke_circle(center, radius, color, width));
    }

    fn line(&mut self, from: Position, to: Position, color: Color, width: f32) {
        self.record(move |painter| painter.line(from, to, color, width));
    }

    fn text(&mut self, position: Position, text: &str, style: &TextStyle) {
        let text = text.to_owned();
        let style = style.clone();
        self.record(move |painter| painter.text(position, &text, &style));
    }

    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        self.metrics.measure_text(text, style)
    }

    fn push_clip(&mut self, rect: Rect) {
        self.record(move |painter| painter.push_clip(rect));
    }

    fn pop_clip(&mut self) {
        self.record(|painter| painter.pop_clip());
    }

    fn fill_path(&mut self, points: &[Position], color: Color) {
        let points = points.to_vec();
        self.record(move |painter| painter.fill_path(&points, color));
    }

    fn stroke_path(&mut self, points: &[Position], color: Color, width: f32) {
        let points = points.to_vec();
        self.record(move |painter| painter.stroke_path(&points, color, width));
    }

    fn draw_image(&mut self, rect: Rect, image: &ImageData<'_>) {
        let pixels = image.pixels.to_vec();
        let (width, height) = (image.width, image.height);
        self.record(move |painter| {
            painter.draw_image(
                rect,
                &ImageData {
                    pixels: &pixels,
                    width,
                    height,
                },
            )
        });
    }
}
