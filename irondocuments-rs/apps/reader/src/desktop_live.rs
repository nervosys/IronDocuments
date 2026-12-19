// SPDX-License-Identifier: AGPL-3.0-or-later
//! Inline typing uses the page renderer and the normal edit transaction path.
use std::ops::Range;
use std::{collections::HashMap, sync::Arc};

use dewey::paint::Painter;
use dewey::prelude::*;
use irondoc_reader::glyphs::FontSet;
use irondocuments::doc::{PageSize, Section, SemanticDoc};
use irondocuments::engine::{DisplayList, RenderOp};
use irondocuments::typeset::{EditRegion, typeset};

use super::{
    Activity, App, Msg, Session, Tab, canvas,
    desktop_edit::{Draft, InlineCaret, InlineTarget},
};

pub(super) struct LivePage {
    pub area: Rect,
    number: usize,
    pub zoom: f32,
    pub zoom_mode: canvas::ZoomMode,
    pub list: DisplayList,
    pub textures: Arc<Vec<canvas::Texture>>,
    pub fonts: Arc<FontSet>,
    regions: Vec<EditRegion>,
    page_size: PageSize,
    count: usize,
    preview: Option<(String, Option<InlinePreview>)>,
}

struct InlinePreview {
    replaced: Range<usize>,
    ops: Vec<RenderOp>,
    shifted_tail: Option<Vec<RenderOp>>,
    growth: f64,
    region: EditRegion,
}

impl LivePage {
    /// Reuse the accepted page placement for edits confined to this page.
    /// Wrapping can also move the text below the block on the final page.
    fn preview_edit(&self, draft: &Draft) -> Option<InlinePreview> {
        let target = draft.inline?;
        if draft.inline_text().len() > 16 * 1024 {
            return None;
        }
        let occupied = match self
            .regions
            .iter()
            .find(|region| matches_target(region, target))
        {
            Some(region) if region.starts_block && region.ends_block => Some(region),
            None if target.block.is_none() && self.list.ops.is_empty() => None,
            _ => return None,
        };
        let document = SemanticDoc {
            sections: vec![Section {
                blocks: vec![draft.edited_block()?],
                page_size: Some(self.page_size),
                ..Section::default()
            }],
            ..SemanticDoc::default()
        };
        let mut preview = typeset(&document);
        if preview.display.len() != 1 {
            return None;
        }
        let mut region = preview.edit_regions.pop()?.pop()?;
        let (replace, shift, growth) = match occupied {
            Some(previous) => {
                let height = |region: &EditRegion| region.bounds[3] - region.bounds[1];
                let growth = height(&region) - height(previous);
                if growth.abs() > 0.001
                    && (self.number != self.count || growth > previous.page_remaining)
                {
                    return None;
                }
                (
                    previous.display_ops.clone(),
                    previous.bounds[3] - region.bounds[3],
                    growth,
                )
            }
            None => (0..0, 0.0, 0.0),
        };
        region.section = target.section;
        region.block = target.block.unwrap_or(0);
        let mut ops = preview.display.pop()?.ops;
        for op in &mut ops {
            shift_text_op(op, shift)?;
        }
        for bounds in std::iter::once(&mut region.bounds)
            .chain(region.lines.iter_mut().map(|line| &mut line.bounds))
        {
            bounds[1] += shift;
            bounds[3] += shift;
        }
        let shifted_tail = if growth.abs() > 0.001 {
            let mut tail = self.list.ops[replace.end..].to_vec();
            for op in &mut tail {
                shift_text_op(op, -growth)?;
            }
            Some(tail)
        } else {
            None
        };
        Some(InlinePreview {
            replaced: replace,
            ops,
            shifted_tail,
            growth,
            region,
        })
    }
}

fn matches_target(region: &EditRegion, target: InlineTarget) -> bool {
    region.section == target.section && Some(region.block) == target.block
}

fn shift_text_op(op: &mut RenderOp, shift: f64) -> Option<()> {
    match op {
        RenderOp::Text { y, .. } => *y += shift,
        RenderOp::Stroke { subpaths, .. } => {
            for point in subpaths.iter_mut().flatten() {
                point[1] += shift;
            }
        }
        _ => return None,
    }
    Some(())
}

pub(super) struct InlineExit(pub Option<Box<Msg>>);

pub(super) struct InlinePageMove {
    page: usize,
    column: Option<f32>,
    down: bool,
}

pub(super) struct InlineRow {
    pub target: InlineTarget,
    pub area: Rect,
    points: Vec<(f32, usize)>,
    buffered: bool,
}

impl InlineRow {
    fn edge(&self, end: bool) -> Option<(f32, usize)> {
        if end {
            self.points.last().copied()
        } else {
            self.points.first().copied()
        }
    }

    fn edge_caret(&self, end: bool) -> Option<InlineCaret> {
        let (_, offset) = self.edge(end)?;
        Some(InlineCaret {
            offset,
            prefer_earlier: end,
            buffered: self.buffered,
        })
    }
}

fn caret_point(
    rows: &[InlineRow],
    target: InlineTarget,
    caret: InlineCaret,
) -> Option<(usize, f32)> {
    let mut nearest = None;
    for (index, row) in rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.target == target)
    {
        for &(x, offset) in &row.points {
            let distance = caret.offset.abs_diff(offset);
            if nearest.is_none_or(|(best, _, _)| {
                distance < best || (distance == best && !caret.prefer_earlier)
            }) {
                nearest = Some((distance, index, x));
            }
        }
    }
    nearest.map(|(_, index, x)| (index, x))
}

fn caret_on_row(rows: &[InlineRow], row: &InlineRow, column: f32) -> Option<InlineCaret> {
    let &(x, offset) = row
        .points
        .iter()
        .min_by(|(a, _), (b, _)| (column - a).abs().total_cmp(&(column - b).abs()))?;
    let prefer_earlier = rows
        .iter()
        .filter(|other| other.target == row.target)
        .flat_map(|other| other.points.iter().map(move |point| (other, point)))
        .find(|(_, point)| point.1 == offset)
        .is_some_and(|(first, &(first_x, _))| std::ptr::eq(first, row) && first_x == x);
    Some(InlineCaret {
        offset,
        prefer_earlier,
        buffered: row.buffered,
    })
}

/// Keep glyph measurements across page reflows when the run and size stay
/// the same. Exclude long code lines so their invisible tail takes no space.
#[derive(Default)]
pub(super) struct InlineMetrics {
    widths: HashMap<(String, u32), Vec<(usize, f32)>>,
}

impl InlineMetrics {
    #[allow(clippy::too_many_arguments)]
    fn add_run(
        &mut self,
        painter: &dyn Painter,
        text: &str,
        style: &dewey::core::TextStyle,
        origin: f32,
        right: f32,
        offset: usize,
        points: &mut Vec<(f32, usize)>,
    ) {
        let measure = |limit| {
            let mut widths = vec![(0, 0.0)];
            for (at, ch) in text.char_indices() {
                let end = at + ch.len_utf8();
                let width = painter.measure_text(&text[..end], style).width;
                widths.push((end, width));
                if width > limit {
                    break;
                }
            }
            widths
        };
        let visible;
        let widths = if text.len() <= 512 {
            let key = (text.to_owned(), style.font_size.to_bits());
            if self.widths.len() >= 256 && !self.widths.contains_key(&key) {
                self.widths.clear();
            }
            self.widths
                .entry(key)
                .or_insert_with(|| measure(f32::INFINITY))
        } else {
            visible = measure(right - origin);
            &visible
        };
        points.extend(
            widths
                .iter()
                .map(|&(byte, width)| (origin + width, offset + byte)),
        );
    }
}

impl App {
    pub(super) fn inline_active(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|draft| draft.inline.is_some())
    }

    pub(super) fn leave_inline(&mut self, next: Option<Box<Msg>>) {
        if !self.inline_active() {
            return;
        }
        self.inline_exit = Some(InlineExit(next));
        self.flush_inline();
    }

    pub(super) fn flush_inline(&mut self) {
        let Some(draft) = self.draft.as_ref().filter(|draft| draft.inline.is_some()) else {
            return;
        };
        let Some(index) = self.tabs.active_index() else {
            return;
        };
        if self.tabs.get(index).is_some_and(Tab::is_busy) || draft.live_error {
            return;
        }
        if !draft.changed() {
            if let Some(InlineExit(next)) = self.inline_exit.take() {
                self.draft = None;
                self.live_page.borrow_mut().take();
                if let Some(next) = next {
                    self.update(*next);
                }
            }
            return;
        }

        let submitted = draft.clone();
        if self.backend.is_some() {
            self.submit_tab(
                index,
                Activity::LiveEdit,
                Some(submitted),
                |session, draft| {
                    draft
                        .expect("a typing batch was submitted")
                        .execute(session)
                },
            );
        } else if let Some(session) = self.session_mut() {
            let report = submitted.execute(session);
            let applied = report.is_ok();
            self.status = report.unwrap_or_else(|error| error);
            self.inline_completed(index, &submitted, applied);
        }
    }

    pub(super) fn inline_completed(&mut self, index: usize, submitted: &Draft, applied: bool) {
        let (Some(draft), Some(session)) = (
            self.draft.as_mut(),
            self.tabs.get(index).and_then(Tab::session),
        ) else {
            return;
        };
        if !applied {
            draft.live_error = true;
            self.inline_exit = None;
            return;
        }
        if !draft.rebase_inline(session, submitted) {
            draft.live_error = true;
            self.inline_exit = None;
            self.status = "The text changed, but its edit location is unavailable.".into();
            return;
        }
        // Keep the latest accepted page visible even if more keys arrived
        // during this batch and the session immediately goes back to the worker.
        let previous = self
            .live_page
            .borrow()
            .as_ref()
            .map(|page| (page.area, Arc::clone(&page.textures)));
        if let Some((area, textures)) = previous
            && let Ok(list) = session.display_list()
        {
            self.remember_inline_page(session, area, list, textures);
        }
        self.flush_inline();
    }

    pub(super) fn cancel_inline(&mut self) {
        if self.draft.as_ref().is_some_and(|draft| draft.live_error) {
            self.draft = None;
            self.inline_exit = None;
            self.live_page.borrow_mut().take();
        } else {
            self.leave_inline(None);
        }
    }

    pub(super) fn remember_inline_page(
        &self,
        session: &Session,
        area: Rect,
        list: DisplayList,
        textures: Arc<Vec<canvas::Texture>>,
    ) {
        let Some(target) = self.draft.as_ref().and_then(|draft| draft.inline) else {
            return;
        };
        self.live_page.replace(Some(LivePage {
            area,
            number: session.page(),
            zoom: session.zoom(),
            zoom_mode: session.zoom_mode(),
            list,
            textures,
            fonts: session.shared_fonts(),
            regions: session.edit_regions().to_vec(),
            page_size: session
                .page_layout()
                .unwrap_or_else(|| session.edit_page_size(target.section)),
            count: session.page_count(),
            preview: None,
        }));
    }

    /// The committed snapshot is replaced on edit completion. Repaints of
    /// the same page only update its viewport and shared image textures.
    pub(super) fn update_inline_view(
        &self,
        session: &Session,
        area: Rect,
        list: std::borrow::Cow<'_, DisplayList>,
        textures: Arc<Vec<canvas::Texture>>,
    ) {
        if let Some(page) = self.live_page.borrow_mut().as_mut().filter(|page| {
            page.number == session.page()
                && page.zoom == session.zoom()
                && page.zoom_mode == session.zoom_mode()
        }) {
            page.area = area;
            page.textures = textures;
            return;
        }
        self.remember_inline_page(session, area, list.into_owned(), textures);
    }

    pub(super) fn draw_pending_inline_page(
        &self,
        frame: &mut Frame<'_>,
        viewport: Option<Rect>,
    ) -> bool {
        let mut page = self.live_page.borrow_mut();
        let Some(page) = page.as_mut() else {
            return false;
        };
        if let Some(viewport) = viewport {
            page.area = viewport;
        }
        if let Some(draft) = self.draft.as_ref().filter(|draft| draft.changed())
            && page
                .preview
                .as_ref()
                .is_none_or(|(text, _)| text != draft.inline_text())
        {
            page.preview = Some((draft.inline_text().to_owned(), page.preview_edit(draft)));
        }
        let transform =
            self.document_transform(&page.list, page.area, page.zoom, page.zoom_mode, frame);
        let dirty = self
            .draft
            .as_ref()
            .filter(|draft| draft.changed())
            .and_then(|draft| draft.inline);
        let preview = page
            .preview
            .as_ref()
            .and_then(|(_, preview)| preview.as_ref());
        if let Some((target, preview)) = dirty.zip(preview) {
            Self::register_page_canvas(page.area, page.number, page.count, &page.list, frame);
            let head = &page.list.ops[..preview.replaced.start];
            let tail = preview
                .shifted_tail
                .as_deref()
                .unwrap_or(&page.list.ops[preview.replaced.end..]);
            canvas::paint_page_ops_in(
                frame.painter(),
                &page.list,
                transform,
                &page.textures,
                &page.fonts,
                page.area,
                head.iter().chain(&preview.ops).chain(tail),
            );
            let mut following = transform;
            let mut placed = false;
            for region in &page.regions {
                if matches_target(region, target) {
                    self.layout_inline_ops(
                        std::slice::from_ref(&preview.region),
                        &preview.ops,
                        transform,
                        page.area,
                        frame,
                        true,
                    );
                    following.origin.y += preview.growth as f32 * transform.scale;
                    placed = true;
                } else {
                    self.layout_inline_rows(
                        std::slice::from_ref(region),
                        &page.list,
                        following,
                        page.area,
                        frame,
                        false,
                    );
                }
            }
            if !placed {
                self.layout_inline_ops(
                    std::slice::from_ref(&preview.region),
                    &preview.ops,
                    transform,
                    page.area,
                    frame,
                    true,
                );
            }
        } else {
            Self::register_page_canvas(page.area, page.number, page.count, &page.list, frame);
            canvas::paint_page_in(
                frame.painter(),
                &page.list,
                transform,
                &page.textures,
                &page.fonts,
                page.area,
            );
            self.layout_inline_rows(
                &page.regions,
                &page.list,
                transform,
                page.area,
                frame,
                false,
            );
        }
        self.buttons
            .borrow_mut()
            .extend(self.inline_rows.borrow().iter().filter_map(|row| {
                row.area
                    .intersection(&page.area)
                    .map(|visible| (visible, Msg::EditInline(row.target)))
            }));
        self.draw_page_marks(
            &page.list,
            transform,
            page.area,
            (page.number, page.count),
            Some(page.page_size),
            frame,
        );
        self.draw_inline_caret(
            &page.list,
            transform,
            page.area,
            frame,
            dirty.zip(preview).is_some(),
        );
        self.draw_page_scrollbar(page.area, frame);
        self.inline_rows_page.set(page.number);
        true
    }

    pub(super) fn layout_inline_rows(
        &self,
        regions: &[EditRegion],
        list: &DisplayList,
        transform: canvas::Transform,
        area: Rect,
        frame: &mut Frame<'_>,
        buffered: bool,
    ) {
        self.layout_inline_ops(regions, &list.ops, transform, area, frame, buffered);
    }

    fn layout_inline_ops(
        &self,
        regions: &[EditRegion],
        ops: &[RenderOp],
        transform: canvas::Transform,
        area: Rect,
        frame: &mut Frame<'_>,
        buffered: bool,
    ) {
        let mut rows = self.inline_rows.borrow_mut();
        let mut metrics = self.inline_metrics.borrow_mut();
        for region in regions {
            let target = if buffered {
                self.draft
                    .as_ref()
                    .and_then(|draft| draft.inline)
                    .expect("a buffered edit has a target")
            } else {
                InlineTarget {
                    section: region.section,
                    block: Some(region.block),
                }
            };
            for line in &region.lines {
                let upper = transform.point(line.bounds[0], line.bounds[3]);
                let lower = transform.point(line.bounds[2], line.bounds[1]);
                let mut points = vec![(upper.x, line.offset)];
                for run in &line.runs {
                    let Some(RenderOp::Text {
                        text,
                        x,
                        y,
                        width,
                        size,
                        ..
                    }) = ops.get(run.display_op)
                    else {
                        continue;
                    };
                    let origin = transform.point(*x, *y);
                    if origin.x > area.right() {
                        continue;
                    }
                    let style = canvas::fit_horizontal_text(
                        frame.painter(),
                        text,
                        *width as f32 * transform.scale,
                        dewey::core::TextStyle {
                            font_size: (*size as f32 * transform.scale).max(1.0),
                            ..Default::default()
                        },
                    );
                    metrics.add_run(
                        frame.painter(),
                        text,
                        &style,
                        origin.x,
                        area.right(),
                        run.offset,
                        &mut points,
                    );
                }
                let left = points.iter().map(|&(x, _)| x).fold(upper.x, f32::min);
                let right = points.iter().map(|&(x, _)| x).fold(lower.x, f32::max);
                let row = Rect::new(
                    left - 2.0,
                    upper.y,
                    (right - left + 4.0).max(4.0),
                    lower.y - upper.y,
                );
                rows.push(InlineRow {
                    target,
                    area: row,
                    points,
                    buffered,
                });
            }
        }
    }

    pub(super) fn inline_caret_at(
        &self,
        target: InlineTarget,
        position: Position,
        within_target: bool,
    ) -> Option<InlineCaret> {
        let rows = self.inline_rows.borrow();
        let row = rows
            .iter()
            .filter(|row| row.target == target && (within_target || row.area.contains(position)))
            .min_by(|a, b| {
                let distance =
                    |row: &InlineRow| (position.y - row.area.y - row.area.height / 2.0).abs();
                distance(a).total_cmp(&distance(b))
            })?;
        caret_on_row(&rows, row, position.x)
    }

    pub(super) fn move_inline_cursor(&mut self, key: KeyCode) -> bool {
        if !matches!(
            key,
            KeyCode::Up
                | KeyCode::Down
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::Home
                | KeyCode::End
        ) {
            return false;
        }
        let Some(draft) = &self.draft else {
            return false;
        };
        let Some(target) = draft.inline else {
            return false;
        };
        let rows = self.inline_rows.borrow();
        let buffered = rows.iter().any(|row| row.target == target && row.buffered);
        let (_, cursor) = if buffered {
            draft.buffered_caret()
        } else {
            draft.base_caret()
        };
        let Some((line, x)) = caret_point(&rows, target, cursor) else {
            return false;
        };
        if matches!(key, KeyCode::Home | KeyCode::End) {
            let caret = rows[line].edge_caret(key == KeyCode::End);
            drop(rows);
            if let (Some(draft), Some(caret)) = (&mut self.draft, caret) {
                draft.move_inline_caret(caret);
            }
            return true;
        }
        let down = matches!(key, KeyCode::Down | KeyCode::Right);
        let vertical = matches!(key, KeyCode::Up | KeyCode::Down);
        if !vertical {
            let (anchor, draft_caret) = draft.buffered_caret();
            if anchor != draft_caret.offset || rows[line].edge(down) != Some((x, cursor.offset)) {
                return false;
            }
        }
        let column = vertical.then(|| draft.line_column.unwrap_or(x));
        let step = if down { 1 } else { -1 };
        let Some(next) = line
            .checked_add_signed(step)
            .and_then(|index| rows.get(index))
        else {
            drop(rows);
            // `inline_rows` holds every line on the current page, so stepping
            // past its first or last entry is the true page boundary.
            let can_turn = |page, count| if down { page < count } else { page > 1 };
            let turn = if let Some(session) = self.session() {
                can_turn(session.page(), session.page_count())
            } else {
                self.live_page
                    .borrow()
                    .as_ref()
                    .is_some_and(|page| can_turn(page.number, page.count))
            };
            if turn {
                self.leave_inline(Some(Box::new(Msg::MoveInlinePage(down, column))));
                return true;
            }
            return vertical;
        };
        let destination = next.target;
        let next_area = next.area;
        let caret = match column {
            Some(column) => caret_on_row(&rows, next, column),
            None => next.edge_caret(!down),
        };
        let Some(caret) = caret else {
            return true;
        };
        drop(rows);
        self.scroll_rect_into_view(next_area);
        if destination == target {
            if let Some(draft) = &mut self.draft {
                draft.move_inline_caret(caret);
                draft.line_column = column;
            }
        } else {
            self.leave_inline(Some(Box::new(Msg::MoveInlineTo(
                destination,
                caret,
                column,
            ))));
        }
        true
    }

    pub(super) fn move_inline_page(&mut self, down: bool, column: Option<f32>) {
        let Some(session) = self.session_mut() else {
            return;
        };
        let moved = if down {
            session.next_page()
        } else {
            session.previous_page()
        };
        if moved {
            let page = session.page();
            self.reset_page_scroll(if down { 0.0 } else { f32::MAX });
            self.inline_page_move = Some(InlinePageMove { page, column, down });
            self.inline_rows_page.set(0);
        }
    }

    pub(super) fn finish_inline_page_move(&mut self) {
        if self
            .inline_page_move
            .as_ref()
            .is_none_or(|step| step.page != self.inline_rows_page.get())
        {
            return;
        }
        let Some(step) = self.inline_page_move.take() else {
            return;
        };
        let destination = {
            let rows = self.inline_rows.borrow();
            let row = if step.down { rows.first() } else { rows.last() };
            row.and_then(|row| {
                let caret = match step.column {
                    Some(column) => caret_on_row(&rows, row, column),
                    None => row.edge_caret(!step.down),
                };
                caret.map(|caret| (row.target, caret))
            })
        };
        if let Some((target, caret)) = destination {
            self.update(Msg::MoveInlineTo(target, caret, step.column));
        } else {
            self.move_inline_page(step.down, step.column);
        }
    }

    pub(super) fn caret_visible(&self) -> bool {
        self.reduced_motion || self.caret_blink_started.elapsed().as_millis() % 1000 < 500
    }

    pub(super) fn draw_inline_caret(
        &self,
        list: &DisplayList,
        transform: canvas::Transform,
        area: Rect,
        frame: &mut Frame<'_>,
        buffered: bool,
    ) {
        let Some(draft) = &self.draft else { return };
        let Some(target) = draft.inline else { return };
        let (anchor, cursor) = if buffered {
            draft.buffered_caret()
        } else {
            draft.base_caret()
        };
        let selection_start = anchor.min(cursor.offset);
        let selection_end = anchor.max(cursor.offset);
        let rows = self.inline_rows.borrow();
        for row in rows.iter().filter(|row| row.target == target) {
            if selection_start < selection_end
                && let (Some(&(left, first)), Some(&(right, last))) =
                    (row.points.first(), row.points.last())
                && selection_start < last
                && selection_end > first
            {
                let left = row
                    .points
                    .iter()
                    .find(|(_, offset)| *offset >= selection_start)
                    .map_or(left, |(x, _)| *x);
                let right = row
                    .points
                    .iter()
                    .rev()
                    .find(|(_, offset)| *offset <= selection_end)
                    .map_or(right, |(x, _)| *x);
                let selection =
                    Rect::new(left, row.area.y, (right - left).max(0.0), row.area.height);
                if let Some(selection) = selection.intersection(&area) {
                    let mut tint = self.palette().accent;
                    tint.a = 0.24;
                    frame.painter().fill_rect(selection, tint, 0.0);
                }
            }
        }
        if !self.caret_visible() {
            return;
        }
        let caret = if let Some((index, x)) = caret_point(&rows, target, cursor) {
            let row = rows[index].area;
            Rect::new(x, row.y, 1.5, row.height)
        } else if target.block.is_none() {
            let size = irondocuments::doc::PageSize::default();
            let origin = transform.point(size.margin_left, list.height - size.margin_top);
            Rect::new(origin.x, origin.y, 1.5, 15.0 * transform.scale)
        } else {
            return;
        };
        if let Some(caret) = area.intersection(&caret) {
            frame.painter().fill_rect(caret, self.palette().accent, 0.0);
        }
    }
}
