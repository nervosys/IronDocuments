// SPDX-License-Identifier: AGPL-3.0-or-later
//! A bounded viewport over the workbook's sparse cells.
use super::{App, BODY_TEXT, Msg};
use dewey::prelude::*;
use irondocuments::cell_style::{self, BorderStyle, Underline};
use irondocuments::sheet::{self, Sheet};

const ROW_LIMIT: u32 = 1_048_576;
const COLUMN_LIMIT: u32 = 16_384;
const ROW_HEIGHT: f32 = 26.0;
const ROW_HEADER: f32 = 52.0;
const COLUMN_WIDTH: f32 = 108.0;

/// Up to `count` shown rows or columns from `start`.
fn window_from(start: u32, count: u32, limit: u32, hidden: &[u32]) -> Vec<u32> {
    (start..limit)
        .filter(|i| !hidden.contains(i))
        .take(count as usize)
        .collect()
}

/// The first row or column of a window of `count` that shows `index`, moved no
/// further from `start` than it must be.
fn follow(start: u32, index: u32, count: u32, hidden: &[u32]) -> u32 {
    if index <= start {
        return index;
    }
    let (mut first, mut shown) = (index, 1);
    while first > start && shown < count {
        first -= 1;
        shown += u32::from(!hidden.contains(&first));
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
        let (far_row, far_column) = self.tabs.active().and_then(|tab| tab.extent).unwrap_or((row, column));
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
        self.sheet_label(&input, input_area, palette.raised, palette.text, frame);
        // The formula bar edits the cell it shows.
        self.buttons.borrow_mut().push((input_area, Msg::EditCell(None)));

        let row_count = ((area.height - 92.0) / ROW_HEIGHT).floor().max(1.0) as u32;
        let column_count = ((area.width - ROW_HEADER) / COLUMN_WIDTH).floor().max(1.0) as u32;
        let (mut first_row, mut first_column) = (0, 0);
        if let Some(tab) = self.tabs.active() {
            (first_row, first_column) = tab.origin.get();
            if !tab.scrolled {
                // The far corner of a selection is the end being moved.
                let (row, column) = tab.extent.unwrap_or((selected_row, selected_column));
                first_row = follow(first_row, row, row_count, &sheet.hidden_rows);
                first_column = follow(first_column, column, column_count, &sheet.hidden_columns);
                tab.origin.set((first_row, first_column));
            }
        }
        let rows = window_from(first_row, row_count, ROW_LIMIT, &sheet.hidden_rows);
        let columns = window_from(first_column, column_count, COLUMN_LIMIT, &sheet.hidden_columns);
        let grid = Rect::new(
            area.x,
            area.y + 38.0,
            area.width.max(0.0),
            (area.height - 74.0).max(0.0),
        );
        let column_width = ((grid.width - ROW_HEADER) / columns.len().max(1) as f32).max(0.0);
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
        for (c, &column) in columns.iter().enumerate() {
            let x = grid.x + ROW_HEADER + c as f32 * column_width;
            self.sheet_label(
                &sheet::column_name(column),
                Rect::new(x, grid.y, column_width, ROW_HEIGHT),
                palette.panel,
                palette.text_muted,
                frame,
            );
        }
        for (r, &row) in rows.iter().enumerate() {
            let y = grid.y + (r + 1) as f32 * ROW_HEIGHT;
            self.sheet_label(
                &(row + 1).to_string(),
                Rect::new(grid.x, y, ROW_HEADER, ROW_HEIGHT),
                palette.panel,
                palette.text_muted,
                frame,
            );
            for (c, &column) in columns.iter().enumerate() {
                let x = grid.x + ROW_HEADER + c as f32 * column_width;
                let rect = Rect::new(x, y, column_width, ROW_HEIGHT);
                let cell_anchor = anchor(sheet, row, column);
                let selected = cell_anchor == (selected_row, selected_column)
                    || range.is_some_and(|range| range.contains(row, column));
                let label = sheet
                    .cell(row, column)
                    .map_or_else(String::new, |cell| cell.value.to_text());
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
                let text_colour = rgb_of(&look.font.color)
                    .map_or(palette.text, |[r, g, b]| rgb(r, g, b));
                self.sheet_cell(&label, rect, background, text_colour, &look, frame);
                draw_borders(&look, rect, frame);
                if selected && cell_anchor == (row, column) {
                    frame.painter().stroke_rect(rect, palette.accent, 1.5, 0.0);
                }
                if let Some(hit) = rect.intersection(&grid) {
                    self.buttons
                        .borrow_mut()
                        .push((hit, Msg::SelectCell(row, column)));
                }
            }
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
    }

    /// A cell: its fill, then its text in the cell's own weight and decoration. Italic is
    /// not drawn: the pinned Dewey has no slanted text.
    fn sheet_cell(
        &self,
        text: &str,
        rect: Rect,
        bg: Color,
        fg: Color,
        look: &cell_style::Style,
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
        let mut style = Style::new().fg(fg).text_size(BODY_TEXT);
        if look.font.bold {
            style = style.bold();
        }
        let style = style.resolved_text();
        let at = Position::new(rect.x + 6.0, rect.y + 5.0);
        frame.painter().text(at, text, &style);
        let width = (text.chars().count() as f32 * BODY_TEXT * 0.55).min(rect.width - 8.0);
        if look.font.underline != Underline::None {
            let y = rect.y + rect.height - 5.0;
            frame.painter().line(Position::new(at.x, y), Position::new(at.x + width, y), fg, 1.0);
        }
        if look.font.strike {
            let y = rect.y + rect.height / 2.0;
            frame.painter().line(Position::new(at.x, y), Position::new(at.x + width, y), fg, 1.0);
        }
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
    Color::rgba(f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, 1.0)
}

/// The RGB a spreadsheet colour resolves to, or `None` for the automatic
/// colour and for a palette index this build cannot resolve.
pub(crate) fn rgb_of(colour: &cell_style::Color) -> Option<[u8; 3]> {
    match colour {
        cell_style::Color::Rgb(rgb) => Some(*rgb),
        cell_style::Color::Theme { rgb, .. } => Some(*rgb),
        cell_style::Color::Auto | cell_style::Color::Indexed(_) => None,
    }
}

/// The colour of a solid fill, if the look has one.
pub(crate) fn solid_fill(look: &cell_style::Style) -> Option<[u8; 3]> {
    (look.fill.pattern == 1).then(|| rgb_of(&look.fill.fg)).flatten()
}

fn draw_borders(look: &cell_style::Style, rect: Rect, frame: &mut Frame<'_>) {
    let edges = [
        (&look.border.left, Position::new(rect.x, rect.y), Position::new(rect.x, rect.bottom())),
        (&look.border.right, Position::new(rect.right(), rect.y), Position::new(rect.right(), rect.bottom())),
        (&look.border.top, Position::new(rect.x, rect.y), Position::new(rect.right(), rect.y)),
        (&look.border.bottom, Position::new(rect.x, rect.bottom()), Position::new(rect.right(), rect.bottom())),
    ];
    for (side, from, to) in edges {
        let width = match side.style {
            BorderStyle::None => continue,
            BorderStyle::Hair | BorderStyle::Thin | BorderStyle::Dotted | BorderStyle::Dashed => 1.0,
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
mod window_tests {
    use super::*;

    #[test]
    fn the_window_skips_hidden_rows_and_follows_the_selection_no_further_than_needed() {
        assert_eq!(window_from(0, 4, ROW_LIMIT, &[1, 2]), [0, 3, 4, 5]);
        assert_eq!(window_from(ROW_LIMIT - 2, 4, ROW_LIMIT, &[]), [ROW_LIMIT - 2, ROW_LIMIT - 1]);
        // Inside the window: nothing moves. One past: one row moves.
        assert_eq!(follow(10, 13, 4, &[]), 10);
        assert_eq!(follow(10, 14, 4, &[]), 11);
        assert_eq!(follow(10, 3, 4, &[]), 3);
        // A far jump puts the selection last.
        assert_eq!(follow(0, 999_999, 20, &[]), 999_980);
        // Hidden rows do not use up the window.
        let first = follow(0, 9, 3, &[7, 8]);
        assert_eq!(window_from(first, 3, ROW_LIMIT, &[7, 8]), [5, 6, 9]);
    }
}

#[cfg(test)]
mod look_tests {
    use super::*;

    #[test]
    fn colours_resolve_and_only_a_solid_fill_paints() {
        assert_eq!(rgb_of(&cell_style::Color::Rgb([1, 2, 3])), Some([1, 2, 3]));
        assert_eq!(rgb_of(&cell_style::Color::Auto), None);
        assert_eq!(rgb_of(&cell_style::Color::Indexed(5)), None);
        let mut look = cell_style::Style::default();
        assert_eq!(solid_fill(&look), None);
        look.fill = cell_style::Fill { pattern: 1, fg: cell_style::Color::Rgb([255, 255, 0]), bg: cell_style::Color::Auto };
        assert_eq!(solid_fill(&look), Some([255, 255, 0]));
        look.fill.pattern = 0;
        assert_eq!(solid_fill(&look), None, "no pattern means no fill");
    }
}
