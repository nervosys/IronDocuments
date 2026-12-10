// SPDX-License-Identifier: AGPL-3.0-or-later
//! A bounded viewport over the workbook's sparse cells.
use super::{App, BODY_TEXT, Msg};
use dewey::prelude::*;
use irondocuments::cell_style::{self, BorderStyle, HAlign, Underline, VAlign};
use irondocuments::sheet::{self, Sheet, Value};

const ROW_LIMIT: u32 = 1_048_576;
const COLUMN_LIMIT: u32 = 16_384;
const ROW_HEIGHT: f32 = 26.0;
const ROW_HEADER: f32 = 52.0;
const COLUMN_WIDTH: f32 = 108.0;

/// Pixels for one point of row height and one character of column width: the
/// default row (15 pt) and column (8.43 characters) draw at the grid's sizes.
const POINT: f32 = ROW_HEIGHT / 15.0;
const CHARACTER: f32 = COLUMN_WIDTH / 8.43;

/// How tall a row draws; nothing when it is hidden.
fn row_pixels(sheet: &Sheet, row: u32) -> f32 {
    if sheet.hidden_rows.contains(&row) {
        return 0.0;
    }
    sheet
        .row_heights
        .get(row as usize)
        .filter(|height| **height > 0.0)
        .map_or(ROW_HEIGHT, |&height| (height as f32 * POINT).max(8.0))
}

fn column_pixels(sheet: &Sheet, column: u32) -> f32 {
    if sheet.hidden_columns.contains(&column) {
        return 0.0;
    }
    sheet
        .column_widths
        .get(column as usize)
        .filter(|width| **width > 0.0)
        .map_or(COLUMN_WIDTH, |&width| (width as f32 * CHARACTER).max(12.0))
}

/// The rows or columns from `start` that reach into `space` pixels, each with
/// its size. The last one may be cut off. A size of zero is a hidden one.
fn window_from(start: u32, space: f32, limit: u32, size: impl Fn(u32) -> f32) -> Vec<(u32, f32)> {
    let mut shown = Vec::new();
    let mut used = 0.0;
    let mut index = start;
    while index < limit && used < space {
        let length = size(index);
        if length > 0.0 {
            shown.push((index, length));
            used += length;
        }
        index += 1;
    }
    shown
}

/// The first row or column of a window of `space` pixels that shows all of
/// `index`, moved no further from `start` than it must be.
fn follow(start: u32, index: u32, space: f32, size: impl Fn(u32) -> f32) -> u32 {
    if index <= start {
        return index;
    }
    let (mut first, mut used) = (index, size(index));
    while first > start {
        let length = size(first - 1);
        if used + length > space {
            break;
        }
        used += length;
        first -= 1;
    }
    first
}

fn step_visible(index: u32, delta: i32, limit: u32, hidden: &[u32]) -> u32 {
    let candidate = index.saturating_add_signed(delta).min(limit - 1);
    let direction = if delta >= 0 { 1 } else { -1 };
    let next = std::iter::successors(Some(candidate), |value| {
        value.checked_add_signed(direction).filter(|&i| i < limit)
    });
    next.into_iter()
        .find(|i| !hidden.contains(i))
        .unwrap_or(index)
}

fn anchor(sheet: &Sheet, row: u32, column: u32) -> (u32, u32) {
    sheet
        .merges
        .iter()
        .find(|range| range.contains(row, column))
        .map_or((row, column), |range| (range.first_row, range.first_column))
}

impl App {
    pub(super) fn active_cell(&self) -> Option<(usize, u32, u32)> {
        let tab = self.tabs.active()?;
        let book = tab.session()?.workbook()?;
        let index = book
            .sheets
            .get(tab.worksheet)
            .filter(|sheet| !sheet.hidden)
            .map(|_| tab.worksheet)
            .or_else(|| book.sheets.iter().position(|sheet| !sheet.hidden))?;
        let sheet = &book.sheets[index];
        let row = step_visible(tab.cell.0, 0, ROW_LIMIT, &sheet.hidden_rows);
        let column = step_visible(tab.cell.1, 0, COLUMN_LIMIT, &sheet.hidden_columns);
        let (row, column) = anchor(sheet, row, column);
        Some((index, row, column))
    }

    pub(super) fn select_sheet(&mut self, index: usize) {
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        if tab
            .session()
            .and_then(|session| session.workbook())
            .and_then(|book| book.sheets.get(index))
            .is_some_and(|sheet| !sheet.hidden)
        {
            tab.worksheet = index;
            tab.cell = (0, 0);
            tab.extent = None;
            tab.origin.set((0, 0));
            tab.scrolled = false;
        }
    }

    /// Show the next or previous visible worksheet, as Ctrl+PageDown does.
    pub(super) fn step_sheet(&mut self, by: i32) {
        let Some((index, _, _)) = self.active_cell() else {
            return;
        };
        let Some(book) = self.session().and_then(|session| session.workbook()) else {
            return;
        };
        let mut shown = (0..book.sheets.len()).filter(|&i| !book.sheets[i].hidden);
        let next = if by > 0 {
            shown.find(|&i| i > index)
        } else {
            shown.take_while(|&i| i < index).last()
        };
        if let Some(next) = next {
            self.select_sheet(next);
        }
    }

    /// Move the sheet on screen past its visible neighbour, and stay on it.
    pub(super) fn move_active_sheet(&mut self, label: &str, by: i32) {
        let Some((index, _, _)) = self.active_cell() else {
            self.status = "Open a visible worksheet first.".into();
            return;
        };
        let Some(book) = self.session().and_then(|session| session.workbook()) else {
            return;
        };
        let mut shown = (0..book.sheets.len()).filter(|&i| !book.sheets[i].hidden);
        let to = if by > 0 {
            shown.find(|&i| i > index)
        } else {
            shown.take_while(|&i| i < index).last()
        };
        let Some(to) = to else {
            self.status = format!(
                "This is already the {} sheet.",
                if by > 0 { "last" } else { "first" }
            );
            return;
        };
        self.spreadsheet_write(
            label,
            serde_json::json!({"command": "move_sheet", "sheet": index, "to": to}),
        );
        if let Some(tab) = self.tabs.active_mut() {
            tab.worksheet = to;
        }
    }

    /// Scroll the grid and leave the selection where it is.
    pub(super) fn scroll_grid(&mut self, down: i32, right: i32) {
        let Some((index, _, _)) = self.active_cell() else {
            return;
        };
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let Some(book) = tab.session().and_then(|session| session.workbook()) else {
            return;
        };
        let sheet = &book.sheets[index];
        let (row, column) = tab.origin.get();
        let origin = (
            step_visible(row, down, ROW_LIMIT, &sheet.hidden_rows),
            step_visible(column, right, COLUMN_LIMIT, &sheet.hidden_columns),
        );
        if let Some(tab) = self.tabs.active_mut() {
            tab.origin.set(origin);
            tab.scrolled = true;
        }
    }

    pub(super) fn select_cell(&mut self, row: u32, column: u32) {
        if let Some(tab) = self.tabs.active_mut() {
            tab.cell = (row, column);
            tab.extent = None;
            tab.scrolled = false;
        }
    }

    /// The selected block of cells, corners ordered, on the active sheet.
    pub(super) fn selection_range(&self) -> Option<(usize, irondocuments::sheet::Range)> {
        let (index, row, column) = self.active_cell()?;
        let (far_row, far_column) = self.tabs.active()?.extent.unwrap_or((row, column));
        Some((
            index,
            irondocuments::sheet::Range {
                first_row: row.min(far_row),
                first_column: column.min(far_column),
                last_row: row.max(far_row),
                last_column: column.max(far_column),
            },
        ))
    }

    /// Grow or shrink the selection from its anchor, as Shift+arrow does.
    pub(super) fn extend_cell(&mut self, down: i32, right: i32) {
        let Some((index, row, column)) = self.active_cell() else {
            return;
        };
        let Some(book) = self.session().and_then(|session| session.workbook()) else {
            return;
        };
        let sheet = &book.sheets[index];
        let (far_row, far_column) = self
            .tabs
            .active()
            .and_then(|tab| tab.extent)
            .unwrap_or((row, column));
        let far_row = step_visible(far_row, down, ROW_LIMIT, &sheet.hidden_rows);
        let far_column = step_visible(far_column, right, COLUMN_LIMIT, &sheet.hidden_columns);
        if let Some(tab) = self.tabs.active_mut() {
            tab.extent = ((far_row, far_column) != (row, column)).then_some((far_row, far_column));
            tab.scrolled = false;
        }
    }

    pub(super) fn move_cell(&mut self, down: i32, right: i32) {
        let Some((index, row, column)) = self.active_cell() else {
            return;
        };
        let Some(book) = self.session().and_then(|session| session.workbook()) else {
            return;
        };
        let sheet = &book.sheets[index];
        let merge = sheet
            .merges
            .iter()
            .find(|range| range.contains(row, column));
        let row = if down > 0 {
            merge.map_or(row, |range| range.last_row)
        } else {
            row
        };
        let column = if right > 0 {
            merge.map_or(column, |range| range.last_column)
        } else {
            column
        };
        let row = step_visible(row, down, ROW_LIMIT, &sheet.hidden_rows);
        let column = step_visible(column, right, COLUMN_LIMIT, &sheet.hidden_columns);
        self.select_cell(row, column);
    }

    pub(super) fn view_sheet(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let Some(book) = self.session().and_then(|session| session.workbook()) else {
            return;
        };
        let Some((index, selected_row, selected_column)) = self.active_cell() else {
            Label::new("This workbook has no visible worksheets.")
                .fg(palette.text_muted)
                .render(area, frame);
            return;
        };
        let sheet = &book.sheets[index];
        let range = self.selection_range().map(|(_, range)| range);
        let title = sheet::a1(selected_row, selected_column);
        let input = sheet
            .cell(selected_row, selected_column)
            .map_or_else(String::new, |cell| {
                cell.formula.as_ref().map_or_else(
                    || cell.value.to_text(),
                    |formula| format!("={}", formula.trim_start_matches('=')),
                )
            });
        let header = Rect::new(area.x, area.y, area.width, 32.0);
        self.button(
            &title,
            "active_cell",
            Msg::EditCell(None),
            Rect::new(header.x, header.y, 74.0, 27.0),
            frame,
        );
        self.button(
            "Edit cell",
            "edit_cell",
            Msg::EditCell(None),
            Rect::new(header.right() - 82.0, header.y, 82.0, 27.0),
            frame,
        );
        let tools_width = if header.width >= 370.0 {
            self.button(
                "Calculator",
                "worksheet_calculator",
                Msg::FormulaCalculator,
                Rect::new(header.right() - 246.0, header.y, 92.0, 27.0),
                frame,
            );
            self.button(
                "Code",
                "worksheet_commands",
                Msg::WorkbookCommands,
                Rect::new(header.right() - 146.0, header.y, 56.0, 27.0),
                frame,
            );
            164.0
        } else {
            0.0
        };
        let input_area = Rect::new(
            header.x + 82.0,
            header.y,
            (header.width - 172.0 - tools_width).max(0.0),
            27.0,
        );
        frame.painter().fill_rect(input_area, palette.raised, 5.0);
        frame
            .painter()
            .stroke_rect(input_area, palette.border, 1.0, 5.0);
        if input_area.width >= 36.0 {
            let mut fx_style = Style::new()
                .fg(palette.text_muted)
                .text_size(12.0)
                .resolved_text();
            fx_style.italic = true;
            frame.painter().text(
                Position::new(input_area.x + 8.0, input_area.y + 6.0),
                "fx",
                &fx_style,
            );
            frame.painter().line(
                Position::new(input_area.x + 28.0, input_area.y + 4.0),
                Position::new(input_area.x + 28.0, input_area.bottom() - 4.0),
                palette.border,
                1.0,
            );
            let value_area = Rect::new(
                input_area.x + 30.0,
                input_area.y,
                (input_area.width - 32.0).max(0.0),
                input_area.height,
            );
            frame.painter().push_clip(value_area);
            Label::new(&input)
                .fg(palette.text)
                .text_size(BODY_TEXT)
                .render(
                    Rect::new(
                        value_area.x + 4.0,
                        value_area.y + 4.0,
                        (value_area.width - 8.0).max(0.0),
                        (value_area.height - 6.0).max(0.0),
                    ),
                    frame,
                );
            frame.painter().pop_clip();
        }
        // The formula bar edits the cell it shows.
        self.buttons
            .borrow_mut()
            .push((input_area, Msg::EditCell(None)));

        let grid = Rect::new(
            area.x,
            area.y + 38.0,
            area.width.max(0.0),
            (area.height - 74.0).max(0.0),
        );
        let across = (grid.width - ROW_HEADER).max(1.0);
        let down = (grid.height - ROW_HEIGHT).max(1.0);
        let tall = |row| row_pixels(sheet, row);
        let wide = |column| column_pixels(sheet, column);
        let (mut first_row, mut first_column) = (0, 0);
        if let Some(tab) = self.tabs.active() {
            (first_row, first_column) = tab.origin.get();
            if !tab.scrolled {
                // The far corner of a selection is the end being moved.
                let (row, column) = tab.extent.unwrap_or((selected_row, selected_column));
                first_row = follow(first_row, row, down, tall);
                first_column = follow(first_column, column, across, wide);
                tab.origin.set((first_row, first_column));
            }
        }
        let rows = window_from(first_row, down, ROW_LIMIT, tall);
        let columns = window_from(first_column, across, COLUMN_LIMIT, wide);
        frame.register_widget(
            UiNode::new("Workbook", SemanticRole::Display)
                .with_id("worksheet_grid")
                .with_bounds(grid.into())
                .with_property("sheet", serde_json::json!(index))
                .with_property("active_cell", serde_json::json!(title)),
        );
        frame.painter().push_clip(grid);
        self.sheet_label(
            "",
            Rect::new(grid.x, grid.y, ROW_HEADER, ROW_HEIGHT),
            palette.panel,
            palette.text,
            frame,
        );
        let mut x = grid.x + ROW_HEADER;
        for &(column, column_width) in &columns {
            let col_active = column == selected_column
                || range.is_some_and(|r| (r.first_column..=r.last_column).contains(&column));
            let (bg, fg) = if col_active {
                (palette.selection, palette.accent_ink)
            } else {
                (palette.panel, palette.text_muted)
            };
            self.sheet_header(
                &sheet::column_name(column),
                Rect::new(x, grid.y, column_width, ROW_HEIGHT),
                bg,
                fg,
                HAlign::Center,
                frame,
            );
            x += column_width;
        }
        let mut y = grid.y + ROW_HEIGHT;
        // Borders and the cursor go on after every fill: a cell painted later
        // would otherwise cover the right and bottom edges of its neighbour.
        let mut borders = Vec::new();
        let mut cursor = None;
        let mut selection_bounds: Option<Rect> = None;
        for &(row, row_height) in &rows {
            let row_active = row == selected_row
                || range.is_some_and(|r| (r.first_row..=r.last_row).contains(&row));
            let (row_bg, row_fg) = if row_active {
                (palette.selection, palette.accent_ink)
            } else {
                (palette.panel, palette.text_muted)
            };
            self.sheet_header(
                &(row + 1).to_string(),
                Rect::new(grid.x, y, ROW_HEADER, row_height),
                row_bg,
                row_fg,
                HAlign::Right,
                frame,
            );
            let mut x = grid.x + ROW_HEADER;
            for &(column, column_width) in &columns {
                let rect = Rect::new(x, y, column_width, row_height);
                x += column_width;
                let cell_anchor = anchor(sheet, row, column);
                let selected = cell_anchor == (selected_row, selected_column)
                    || range.is_some_and(|range| range.contains(row, column));
                let held = sheet.cell(row, column);
                let label = held.map_or_else(String::new, |cell| {
                    irondocuments::calc::display_text_in(
                        &cell.value,
                        cell.number_format.as_deref(),
                        book.date_1904,
                    )
                });
                // With no stated alignment, numbers sit right, truths and errors
                // centred, and text left, as a spreadsheet has it.
                let natural = match held.map(|cell| &cell.value) {
                    Some(Value::Number(_)) => HAlign::Right,
                    Some(Value::Bool(_) | Value::Error(_)) => HAlign::Center,
                    _ => HAlign::Left,
                };
                let look = book
                    .effective_style(index, cell_anchor.0, cell_anchor.1)
                    .unwrap_or_default();
                let fill = solid_fill(&look).map(|[r, g, b]| rgb(r, g, b));
                // A selected cell keeps its own fill showing through the tint.
                let background = match (fill, selected) {
                    (None, false) => palette.surface,
                    (None, true) => palette.selection,
                    (Some(fill), false) => fill,
                    (Some(fill), true) => mix(fill, palette.selection),
                };
                let text_colour =
                    rgb_of(&look.font.color).map_or(palette.text, |[r, g, b]| rgb(r, g, b));
                self.sheet_cell(&label, rect, background, text_colour, &look, natural, frame);
                if selected {
                    selection_bounds = Some(match selection_bounds {
                        None => rect,
                        Some(acc) => {
                            let left = acc.x.min(rect.x);
                            let top = acc.y.min(rect.y);
                            let right = acc.right().max(rect.right());
                            let bottom = acc.bottom().max(rect.bottom());
                            Rect::new(left, top, right - left, bottom - top)
                        }
                    });
                }
                if selected && cell_anchor == (row, column) {
                    cursor = Some(rect);
                }
                borders.push((look, rect));
                if let Some(hit) = rect.intersection(&grid) {
                    self.buttons
                        .borrow_mut()
                        .push((hit, Msg::SelectCell(row, column)));
                }
            }
            y += row_height;
        }
        for (look, rect) in &borders {
            draw_borders(look, *rect, frame);
        }
        if let Some(outline) = selection_bounds.or(cursor) {
            frame
                .painter()
                .stroke_rect(outline, palette.accent, 2.0, 0.0);
            frame.painter().fill_circle(
                Position::new(outline.right() - 1.0, outline.bottom() - 1.0),
                3.0,
                palette.accent,
            );
        }
        frame.painter().pop_clip();

        let y = area.bottom() - 28.0;
        let mut x = area.x;
        // The strip starts late enough to show the active sheet.
        let fit = ((area.width / 121.0).floor() as usize).max(1);
        let shown: Vec<_> = book
            .sheets
            .iter()
            .enumerate()
            .filter(|(_, sheet)| !sheet.hidden)
            .collect();
        let active = shown.iter().position(|&(i, _)| i == index).unwrap_or(0);
        for &(i, sheet) in shown.iter().skip((active + 1).saturating_sub(fit)) {
            let width = (area.right() - x).min(118.0);
            if width < 44.0 {
                break;
            }
            let label = super::fit_title(frame.painter(), &sheet.name, width - 10.0);
            let background = if i == index {
                palette.selection
            } else {
                palette.surface
            };
            let rect = Rect::new(x, y, width, 26.0);
            self.sheet_label(&label, rect, background, palette.text, frame);
            self.buttons.borrow_mut().push((rect, Msg::SelectSheet(i)));
            x += width + 3.0;
        }
        // Surface workbook import fidelity notes when present and space allows.
        if !book.import_notes.is_empty() {
            let count = book.import_notes.len();
            let note_text = if count == 1 {
                format!("1 import note: {}", book.import_notes[0])
            } else {
                format!("{count} import notes: {}", book.import_notes[0])
            };
            let room = area.right() - x - 8.0;
            if room >= 120.0 {
                let badge = super::fit_title(frame.painter(), &note_text, room - 12.0);
                let style = Style::new()
                    .fg(palette.warn)
                    .text_size(11.5)
                    .resolved_text();
                let w = (frame.painter().measure_text(&badge, &style).width + 14.0).min(room);
                let rect = Rect::new(area.right() - w, y, w, 26.0);
                frame.painter().fill_rect(rect, palette.surface, 4.0);
                frame.painter().stroke_rect(rect, palette.warn, 1.0, 4.0);
                frame
                    .painter()
                    .text(Position::new(rect.x + 7.0, rect.y + 6.0), &badge, &style);
            }
        }
    }

    /// A cell: its fill, then its text in the cell's own weight, decoration,
    /// alignment and wrapping. `natural` is the alignment of a value whose look
    /// states none. Weight and slant are passed on, but the pinned Dewey's
    /// egui painter draws neither bold nor italic.
    #[allow(clippy::too_many_arguments)]
    fn sheet_cell(
        &self,
        text: &str,
        rect: Rect,
        bg: Color,
        fg: Color,
        look: &cell_style::Style,
        natural: HAlign,
        frame: &mut Frame<'_>,
    ) {
        frame.painter().fill_rect(rect, bg, 0.0);
        frame
            .painter()
            .stroke_rect(rect, self.palette().border, 0.5, 0.0);
        if text.is_empty() {
            return;
        }
        frame.painter().push_clip(rect);
        let text_size = if look.font.size > 0 {
            (BODY_TEXT * (look.font.size as f32 / 1100.0)).clamp(9.0, 32.0)
        } else {
            BODY_TEXT
        };
        let line_height = text_size * 1.3;
        let mut style = Style::new().fg(fg).text_size(text_size);
        if look.font.bold {
            style = style.bold();
        }
        let mut style = style.resolved_text();
        style.italic = look.font.italic;
        let indent_px = f32::from(look.align.indent) * 10.0;
        let room = (rect.width - 12.0 - indent_px).max(0.0);
        let mut measure = |line: &str| frame.painter().measure_text(line, &style).width;
        let lines = if look.align.wrap {
            wrap_lines(text, room, &mut measure)
        } else {
            vec![text.to_string()]
        };
        let horizontal = match look.align.horizontal {
            HAlign::General => natural,
            stated => stated,
        };
        let placed: Vec<(f32, f32, String)> = lines
            .into_iter()
            .map(|line| {
                let width = measure(&line);
                let x = match horizontal {
                    HAlign::Right => rect.right() - 6.0 - indent_px - width,
                    HAlign::Center | HAlign::CenterContinuous => {
                        rect.x + (rect.width - width) / 2.0
                    }
                    _ => rect.x + 6.0 + indent_px,
                };
                // Text too wide for its cell starts at the left edge.
                (
                    x.max(rect.x + 6.0),
                    width.min(rect.width - 12.0).max(0.0),
                    line,
                )
            })
            .collect();
        let total_height = (placed.len() as f32) * line_height;
        let mut top = match look.align.vertical {
            VAlign::Top | VAlign::Justify | VAlign::Distributed => rect.y + 4.0,
            VAlign::Center => rect.y + ((rect.height - total_height) / 2.0).max(2.0),
            VAlign::Bottom => {
                if rect.height <= ROW_HEIGHT + 1.0 && placed.len() == 1 {
                    rect.y + 5.0
                } else {
                    (rect.bottom() - total_height - 3.0).max(rect.y + 2.0)
                }
            }
        };
        for (x, width, line) in placed {
            if top >= rect.bottom() {
                break;
            }
            frame.painter().text(Position::new(x, top), &line, &style);
            if look.font.underline != Underline::None {
                let y = top + text_size + 2.0;
                frame
                    .painter()
                    .line(Position::new(x, y), Position::new(x + width, y), fg, 1.0);
            }
            if look.font.strike {
                let y = top + text_size * 0.55;
                frame
                    .painter()
                    .line(Position::new(x, y), Position::new(x + width, y), fg, 1.0);
            }
            top += line_height;
        }
        frame.painter().pop_clip();
    }

    fn sheet_header(
        &self,
        text: &str,
        rect: Rect,
        bg: Color,
        fg: Color,
        align: HAlign,
        frame: &mut Frame<'_>,
    ) {
        frame.painter().fill_rect(rect, bg, 0.0);
        frame
            .painter()
            .stroke_rect(rect, self.palette().border, 0.5, 0.0);
        if text.is_empty() {
            return;
        }
        frame.painter().push_clip(rect);
        let style = Style::new().fg(fg).text_size(12.0).resolved_text();
        let width = frame.painter().measure_text(text, &style).width;
        let x = match align {
            HAlign::Center => rect.x + ((rect.width - width) / 2.0).max(4.0),
            HAlign::Right => (rect.right() - 8.0 - width).max(rect.x + 4.0),
            _ => rect.x + 6.0,
        };
        let y = rect.y + ((rect.height - 14.0) / 2.0).max(2.0);
        frame.painter().text(Position::new(x, y), text, &style);
        frame.painter().pop_clip();
    }

    fn sheet_label(&self, text: &str, rect: Rect, bg: Color, fg: Color, frame: &mut Frame<'_>) {
        frame.painter().fill_rect(rect, bg, 0.0);
        frame
            .painter()
            .stroke_rect(rect, self.palette().border, 0.5, 0.0);
        if !text.is_empty() {
            frame.painter().push_clip(rect);
            let style = Style::new().fg(fg).text_size(BODY_TEXT).resolved_text();
            frame
                .painter()
                .text(Position::new(rect.x + 6.0, rect.y + 5.0), text, &style);
            frame.painter().pop_clip();
        }
    }
}

fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::rgba(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        1.0,
    )
}

/// Standard ECMA-376 §18.8.27 indexed color palette (indices 0..64).
/// Indices 64 and 65 represent system foreground/background (`None`).
const INDEXED_PALETTE: [[u8; 3]; 64] = [
    [0x00, 0x00, 0x00],
    [0xFF, 0xFF, 0xFF],
    [0xFF, 0x00, 0x00],
    [0x00, 0xFF, 0x00],
    [0x00, 0x00, 0xFF],
    [0xFF, 0xFF, 0x00],
    [0xFF, 0x00, 0xFF],
    [0x00, 0xFF, 0xFF],
    [0x00, 0x00, 0x00],
    [0xFF, 0xFF, 0xFF],
    [0xFF, 0x00, 0x00],
    [0x00, 0xFF, 0x00],
    [0x00, 0x00, 0xFF],
    [0xFF, 0xFF, 0x00],
    [0xFF, 0x00, 0xFF],
    [0x00, 0xFF, 0xFF],
    [0x80, 0x00, 0x00],
    [0x00, 0x80, 0x00],
    [0x00, 0x00, 0x80],
    [0x80, 0x80, 0x00],
    [0x80, 0x00, 0x80],
    [0x00, 0x80, 0x80],
    [0xC0, 0xC0, 0xC0],
    [0x80, 0x80, 0x80],
    [0x99, 0x99, 0xFF],
    [0x99, 0x33, 0x66],
    [0xFF, 0xFF, 0xCC],
    [0xCC, 0xFF, 0xFF],
    [0x66, 0x00, 0x66],
    [0xFF, 0x80, 0x80],
    [0x00, 0x66, 0xCC],
    [0xCC, 0xCC, 0xFF],
    [0x00, 0x00, 0x80],
    [0xFF, 0x00, 0xFF],
    [0xFF, 0xFF, 0x00],
    [0x00, 0xFF, 0xFF],
    [0x80, 0x00, 0x80],
    [0x80, 0x00, 0x00],
    [0x00, 0x80, 0x80],
    [0x00, 0x00, 0xFF],
    [0x00, 0xCC, 0xFF],
    [0xCC, 0xFF, 0xFF],
    [0xCC, 0xFF, 0xCC],
    [0xFF, 0xFF, 0x99],
    [0x99, 0xCC, 0xFF],
    [0xFF, 0x99, 0xCC],
    [0xCC, 0x99, 0xFF],
    [0xFF, 0xCC, 0x99],
    [0x33, 0x66, 0xFF],
    [0x33, 0xCC, 0xCC],
    [0x99, 0xCC, 0x00],
    [0xFF, 0xCC, 0x00],
    [0xFF, 0x99, 0x00],
    [0xFF, 0x66, 0x00],
    [0x66, 0x66, 0x99],
    [0x96, 0x96, 0x96],
    [0x00, 0x33, 0x66],
    [0x33, 0x99, 0x66],
    [0x00, 0x33, 0x00],
    [0x33, 0x33, 0x00],
    [0x99, 0x33, 0x00],
    [0x99, 0x33, 0x66],
    [0x33, 0x33, 0x99],
    [0x33, 0x33, 0x33],
];

/// The RGB a spreadsheet colour resolves to, or `None` for the automatic
/// colour and system palette indices (>= 64).
pub(crate) fn rgb_of(colour: &cell_style::Color) -> Option<[u8; 3]> {
    match colour {
        cell_style::Color::Rgb(rgb) => Some(*rgb),
        cell_style::Color::Theme { rgb, .. } => Some(*rgb),
        cell_style::Color::Indexed(index) => INDEXED_PALETTE.get(*index as usize).copied(),
        cell_style::Color::Auto => None,
    }
}

/// `text` broken at spaces into lines no wider than `room`. A single word wider
/// than that keeps a line of its own. A line break in the text is kept.
fn wrap_lines(text: &str, room: f32, mut measure: impl FnMut(&str) -> f32) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let longer = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            if !line.is_empty() && measure(&longer) > room {
                lines.push(std::mem::replace(&mut line, word.to_string()));
            } else {
                line = longer;
            }
        }
        lines.push(line);
    }
    lines
}

/// The colour of a solid fill, if the look has one.
pub(crate) fn solid_fill(look: &cell_style::Style) -> Option<[u8; 3]> {
    (look.fill.pattern == 1)
        .then(|| rgb_of(&look.fill.fg))
        .flatten()
}

fn draw_borders(look: &cell_style::Style, rect: Rect, frame: &mut Frame<'_>) {
    let edges = [
        (
            &look.border.left,
            Position::new(rect.x, rect.y),
            Position::new(rect.x, rect.bottom()),
        ),
        (
            &look.border.right,
            Position::new(rect.right(), rect.y),
            Position::new(rect.right(), rect.bottom()),
        ),
        (
            &look.border.top,
            Position::new(rect.x, rect.y),
            Position::new(rect.right(), rect.y),
        ),
        (
            &look.border.bottom,
            Position::new(rect.x, rect.bottom()),
            Position::new(rect.right(), rect.bottom()),
        ),
    ];
    for (side, from, to) in edges {
        let width = match side.style {
            BorderStyle::None => continue,
            BorderStyle::Hair | BorderStyle::Thin | BorderStyle::Dotted | BorderStyle::Dashed => {
                1.0
            }
            BorderStyle::Medium | BorderStyle::MediumDashed => 2.0,
            _ => 3.0,
        };
        let [r, g, b] = rgb_of(&side.color).unwrap_or([0, 0, 0]);
        frame.painter().line(from, to, rgb(r, g, b), width);
    }
}

/// Half of each colour, for a selection over a filled cell.
fn mix(a: Color, b: Color) -> Color {
    Color::rgba((a.r + b.r) / 2.0, (a.g + b.g) / 2.0, (a.b + b.b) / 2.0, 1.0)
}

#[cfg(test)]
mod text_tests {
    use super::wrap_lines;

    #[test]
    fn wrapping_breaks_at_spaces_and_keeps_a_long_word_whole() {
        let wide = |line: &str| line.chars().count() as f32;
        assert_eq!(wrap_lines("one two three", 7.0, wide), ["one two", "three"]);
        assert_eq!(
            wrap_lines("a extraordinarily b", 5.0, wide),
            ["a", "extraordinarily", "b"]
        );
        assert_eq!(wrap_lines("up\ndown", 20.0, wide), ["up", "down"]);
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;

    #[test]
    fn the_window_skips_hidden_rows_and_follows_the_selection_no_further_than_needed() {
        let plain = |_| 10.0;
        let hidden = |i: u32| {
            if i == 1 || i == 2 || i == 7 || i == 8 {
                0.0
            } else {
                10.0
            }
        };
        let shown = |first, space, limit, size: &dyn Fn(u32) -> f32| {
            window_from(first, space, limit, size)
                .into_iter()
                .map(|(i, _)| i)
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(0, 40.0, ROW_LIMIT, &hidden), [0, 3, 4, 5]);
        assert_eq!(
            shown(0, 35.0, ROW_LIMIT, &plain),
            [0, 1, 2, 3],
            "the last may be cut off"
        );
        assert_eq!(
            shown(ROW_LIMIT - 2, 40.0, ROW_LIMIT, &plain),
            [ROW_LIMIT - 2, ROW_LIMIT - 1]
        );
        // Inside the window: nothing moves. One past: one row moves.
        assert_eq!(follow(10, 13, 40.0, plain), 10);
        assert_eq!(follow(10, 14, 40.0, plain), 11);
        assert_eq!(follow(10, 3, 40.0, plain), 3);
        // A far jump puts the selection last.
        assert_eq!(follow(0, 999_999, 200.0, plain), 999_980);
        // Hidden rows take no room.
        assert_eq!(
            shown(follow(0, 9, 30.0, hidden), 30.0, ROW_LIMIT, &hidden),
            [5, 6, 9]
        );
        // A tall row takes the room of several.
        let tall = |i| if i == 12 { 30.0 } else { 10.0 };
        assert_eq!(follow(10, 13, 40.0, tall), 12);
    }

    #[test]
    fn stated_sizes_scale_from_the_default_row_and_column() {
        let mut sheet = Sheet::new("S");
        assert_eq!(
            (row_pixels(&sheet, 0), column_pixels(&sheet, 0)),
            (ROW_HEIGHT, COLUMN_WIDTH)
        );
        sheet.row_heights = vec![30.0, 0.0];
        sheet.column_widths = vec![16.86, 0.0];
        assert!((row_pixels(&sheet, 0) - 2.0 * ROW_HEIGHT).abs() < 0.01);
        assert!((column_pixels(&sheet, 0) - 2.0 * COLUMN_WIDTH).abs() < 0.01);
        assert_eq!(
            (row_pixels(&sheet, 1), column_pixels(&sheet, 1)),
            (ROW_HEIGHT, COLUMN_WIDTH)
        );
        sheet.hidden_rows = vec![0];
        assert_eq!(row_pixels(&sheet, 0), 0.0);
    }
}

#[cfg(test)]
mod look_tests {
    use super::*;

    #[test]
    fn colours_resolve_and_only_a_solid_fill_paints() {
        assert_eq!(rgb_of(&cell_style::Color::Rgb([1, 2, 3])), Some([1, 2, 3]));
        assert_eq!(rgb_of(&cell_style::Color::Auto), None);
        assert_eq!(
            rgb_of(&cell_style::Color::Indexed(5)),
            Some([0xFF, 0xFF, 0x00])
        );
        assert_eq!(rgb_of(&cell_style::Color::Indexed(64)), None);
        let mut look = cell_style::Style::default();
        assert_eq!(solid_fill(&look), None);
        look.fill = cell_style::Fill {
            pattern: 1,
            fg: cell_style::Color::Rgb([255, 255, 0]),
            bg: cell_style::Color::Auto,
        };
        assert_eq!(solid_fill(&look), Some([255, 255, 0]));
        look.fill.pattern = 0;
        assert_eq!(solid_fill(&look), None, "no pattern means no fill");
    }
}
