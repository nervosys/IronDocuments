//! Structural edits to a workbook: insert and delete rows and columns.
//!
//! A cell edit changes one cell. A structural edit moves many, and every
//! formula that points at a moved cell must follow it or silently compute
//! something else. So the edit and the reference rewrite are one operation:
//! the workbook is never left with cells moved and formulas not.
//!
//! What follows the edit: cells, merges, hidden rows/columns, the frozen
//! pane, column widths, defined names, and every formula on every sheet that
//! refers to the edited sheet (unqualified refs on that sheet, or refs
//! qualified with its name).
//!
//! A reference whose target is deleted becomes `#REF!`, as in Excel. A range
//! that is partly deleted shrinks. An insertion inside a range grows it.
//!
//! Merges are made and removed by [`Workbook::merge_cells`] and
//! [`Workbook::unmerge_cells`]. A merge keeps its top-left cell; the cells it
//! covers are removed when it is made, and given back when it is undone.
//!
//! Worksheets are added, removed and renamed by [`Workbook::add_sheet`],
//! [`Workbook::remove_sheet`] and [`Workbook::rename_sheet`], and logged as a
//! [`SheetEdit`]. Renaming rewrites references by name; removing turns them into
//! `#REF!`. Each edit has an inverse with the restore that undo needs, from
//! [`sheet_inverse`].
//!
//! A sheet is also moved, hidden or shown, and its row heights and column
//! widths are set, as further kinds of [`SheetEdit`] (ADF 1.17).
//!
//! Not handled, and left untouched rather than guessed at: whole-column and
//! whole-row references (`A:A`, `1:1`), and 3-D references across sheets.

use crate::cell_style::{Style, StyleError, StyleRun, StyleTable, run_at, set_run, shift_runs};
use crate::sheet::{Cell, DefinedName, Range, Sheet, Workbook, column_name};
use serde::{Deserialize, Serialize};

/// Spreadsheet bounds shared with the cell commands.
pub const MAX_ROWS: u32 = 1_048_576;
pub const MAX_COLUMNS: u32 = 16_384;

/// The most cells one sheet may have under merges. The ODS writer lays out
/// every covered position, so a sheet past this could be made but not saved.
pub const MERGE_AREA_LIMIT: u64 = 250_000;

/// The tallest row, in points, and the widest column, in characters, a resize
/// may state. Excel's own limits.
pub const MAX_ROW_HEIGHT: f64 = 409.5;
pub const MAX_COLUMN_WIDTH: f64 = 255.0;
/// The most rows or columns one resize may name.
pub const MAX_RESIZE: usize = 16_384;

/// Which direction a structural edit runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Row,
    Column,
}

/// One structural edit, as it is recorded in the operation log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Structure {
    pub axis: Axis,
    /// Delete when true, insert when false.
    pub delete: bool,
    pub at: u32,
    pub count: u32,
}

impl Structure {
    fn edit(self) -> Edit {
        if self.delete {
            Edit::Delete {
                at: self.at,
                count: self.count,
            }
        } else {
            Edit::Insert {
                at: self.at,
                count: self.count,
            }
        }
    }

    /// The edit that undoes this one's movement (cells lost to a delete are
    /// not recoverable from this alone; see `Workbook::apply_structure`).
    pub fn inverse(self) -> Structure {
        Structure {
            delete: !self.delete,
            ..self
        }
    }

    pub fn limit(self) -> u32 {
        if self.axis == Axis::Row {
            MAX_ROWS
        } else {
            MAX_COLUMNS
        }
    }

    /// Reject arguments that cannot be a real edit of a worksheet.
    pub fn validate(self) -> Result<(), String> {
        let limit = self.limit();
        if self.count == 0 {
            return Err("count must be at least 1".into());
        }
        if self.at >= limit || self.count > limit || self.at.saturating_add(self.count) > limit {
            return Err("the edit is outside supported worksheet bounds".into());
        }
        Ok(())
    }
}

/// The layout a delete took away from its rows or columns, kept so that the
/// undo of the delete puts it back exactly.
///
/// A delete drops the row heights, column widths and hidden flags of the
/// indices it removes. An insert cannot recover them: it writes neutral values.
/// So the undo carries them here. Only an insert may carry a layout; see
/// [`StructureLayout::validate`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StructureLayout {
    /// Length of the sized list (row heights or column widths) before the
    /// delete. Restoring sets the list back to this length, so a delete that
    /// reached past the end of the list leaves no trace.
    pub len: u32,
    /// Sizes of the deleted indices, starting at the edit's first index. `0`
    /// means no size was stated.
    pub sizes: Vec<f64>,
    /// Deleted hidden entries as `(position, index)`, positions ascending.
    /// Each position is where the entry stood in the hidden list before the
    /// delete, so the list comes back in the same order.
    pub hidden: Vec<(u32, u32)>,
    /// The frozen count on the edit's axis (rows for a row edit, columns for a
    /// column edit) before the delete, when the sheet had a frozen pane. A
    /// delete that overlaps the pane shrinks it, and the shrunken count does not
    /// say what it was, so the undo restores this one. `None` when there was no
    /// frozen pane, and the pane is left as the edit leaves it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen: Option<u32>,
    /// The sheet's merged ranges before the delete, in their order, when the
    /// delete touched one of them. A delete shrinks or drops a merge, and an
    /// insert cannot give back the exact range (a merge whose top-left row is
    /// deleted moves its anchor), so the undo restores the whole list. `None`
    /// when no merge overlapped the deleted indices; the merges then follow the
    /// edit alone. Added in ADF 1.8 as tag 11.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merges: Option<Vec<Range>>,
    /// The sheet's style runs on the edit's axis before the delete, restored
    /// whole by the undo. Table indices, so in memory only: the log and the wire
    /// carry [`StructureLayout::style_runs`] instead, and [`StructureLayout::resolved`]
    /// rebuilds this from it.
    #[serde(skip)]
    pub runs: Option<Vec<StyleRun>>,
    /// The same runs by value, `(first, last, look)`, as the log and the wire
    /// carry them (ADF tag 20). `None` when the sheet had no run on the axis, so
    /// an unstyled delete serializes as it always did. Design stage S4.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style_runs: Option<Vec<(u32, u32, Style)>>,
}

impl StructureLayout {
    /// The layout with its runs set from [`StructureLayout::style_runs`], looks
    /// interned into `table`. A layout without style runs is returned unchanged.
    pub(crate) fn resolved(&self, table: &mut StyleTable) -> Result<StructureLayout, StyleError> {
        let mut layout = self.clone();
        if let Some(entries) = &self.style_runs {
            let mut runs = Vec::with_capacity(entries.len());
            for (first, last, look) in entries {
                runs.push(StyleRun {
                    first: *first,
                    last: *last,
                    xf: table.intern(look)?,
                });
            }
            crate::cell_style::normalize(&mut runs);
            layout.runs = Some(runs);
        }
        Ok(layout)
    }

    /// Check the layout against the edit it belongs to.
    pub fn validate(&self, s: Structure) -> Result<(), String> {
        if s.delete {
            return Err("a layout can only be restored by an insert".into());
        }
        if self.len > s.limit() {
            return Err("the layout is outside supported worksheet bounds".into());
        }
        // Sizes cover the deleted indices that the list held, so they sit
        // inside it. An empty list of sizes says nothing about its position.
        if self.sizes.len() > s.count as usize
            || (!self.sizes.is_empty() && s.at as usize + self.sizes.len() > self.len as usize)
        {
            return Err("the layout sizes do not fit the edit".into());
        }
        if self.sizes.iter().any(|size| !size.is_finite()) {
            return Err("layout sizes must be finite".into());
        }
        if self.hidden.len() > s.count as usize {
            return Err("the layout hides more entries than the edit holds".into());
        }
        if self.frozen.is_some_and(|count| count > s.limit()) {
            return Err(
                "the frozen pane in the layout is outside supported worksheet bounds".into(),
            );
        }
        if let Some(merges) = &self.merges {
            check_merges(merges)?;
        }
        let mut last: Option<u32> = None;
        for &(position, index) in &self.hidden {
            if index < s.at || index - s.at >= s.count || index >= s.limit() {
                return Err("a hidden entry in the layout lies outside the edit".into());
            }
            if last.is_some_and(|previous| position <= previous) {
                return Err("hidden entry positions must ascend".into());
            }
            last = Some(position);
        }
        Ok(())
    }
}

/// Whether two inclusive ranges share a cell.
fn overlaps(a: &Range, b: &Range) -> bool {
    a.first_row <= b.last_row
        && b.first_row <= a.last_row
        && a.first_column <= b.last_column
        && b.first_column <= a.last_column
}

/// A list of merged ranges is sound: each is in bounds, covers two or more
/// cells, does not overlap another, and the total stays under
/// [`MERGE_AREA_LIMIT`]. The check walks the covered cells, so its cost is
/// bounded by that limit.
fn check_merges(merges: &[Range]) -> Result<(), String> {
    let mut area: u64 = 0;
    let mut covered = std::collections::HashSet::new();
    for m in merges {
        if m.first_row > m.last_row
            || m.first_column > m.last_column
            || m.last_row >= MAX_ROWS
            || m.last_column >= MAX_COLUMNS
        {
            return Err("a merged range is outside supported worksheet bounds".into());
        }
        let cells =
            u64::from(m.last_row - m.first_row + 1) * u64::from(m.last_column - m.first_column + 1);
        if cells < 2 {
            return Err("a merged range must cover at least two cells".into());
        }
        area += cells;
        if area > MERGE_AREA_LIMIT {
            return Err("merged ranges cover more cells than this build supports".into());
        }
        for row in m.first_row..=m.last_row {
            for column in m.first_column..=m.last_column {
                if !covered.insert((row, column)) {
                    return Err("merged ranges overlap".into());
                }
            }
        }
    }
    Ok(())
}

/// Whether a cell holds anything a merge would lose: a value, a formula or a link.
fn holds_content(cell: &Cell) -> bool {
    !cell.value.is_empty() || cell.formula.is_some() || cell.href.is_some()
}

/// Whether `range` may be merged on `sheet`: well formed, clear of every
/// existing merge, and within the bounds and [`MERGE_AREA_LIMIT`].
pub fn check_new_merge(sheet: &Sheet, range: Range) -> Result<(), String> {
    if range.first_row > range.last_row || range.first_column > range.last_column {
        return Err(format!(
            "{} does not run from its top-left to its bottom-right cell",
            range.reference()
        ));
    }
    if let Some(existing) = sheet.merges.iter().find(|m| overlaps(m, &range)) {
        return Err(format!(
            "{} overlaps the existing merge {}; unmerge it first",
            range.reference(),
            existing.reference()
        ));
    }
    let mut merged = sheet.merges.clone();
    merged.push(range);
    check_merges(&merged)
}

/// What a coordinate becomes after the edit; `None` if it was deleted.
#[derive(Debug, Clone, Copy)]
enum Edit {
    Insert { at: u32, count: u32 },
    Delete { at: u32, count: u32 },
}

impl Edit {
    fn point(self, c: u32) -> Option<u32> {
        match self {
            Edit::Insert { at, count } => Some(if c >= at { c.saturating_add(count) } else { c }),
            Edit::Delete { at, count } => {
                if c < at {
                    Some(c)
                } else if c >= at.saturating_add(count) {
                    Some(c - count)
                } else {
                    None
                }
            }
        }
    }

    /// An inclusive span `[first, last]` after the edit.
    fn span(self, first: u32, last: u32) -> Option<(u32, u32)> {
        match self {
            Edit::Insert { .. } => Some((self.point(first)?, self.point(last)?)),
            Edit::Delete { at, count } => {
                if first >= at && last < at.saturating_add(count) {
                    return None;
                }
                let f = if first >= at.saturating_add(count) {
                    first - count
                } else if first >= at {
                    at
                } else {
                    first
                };
                let l = if last >= at.saturating_add(count) {
                    last - count
                } else if last >= at {
                    // Only reachable when first < at, so at >= 1.
                    at - 1
                } else {
                    last
                };
                Some((f, l))
            }
        }
    }
}

struct Cellref {
    abs_col: bool,
    col: u32,
    abs_row: bool,
    row: u32,
}

fn parse_ref(word: &str) -> Option<Cellref> {
    let (abs_col, rest) = match word.strip_prefix('$') {
        Some(r) => (true, r),
        None => (false, word),
    };
    let letters: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    if letters.is_empty() || letters.len() > 3 {
        return None;
    }
    let rest = &rest[letters.len()..];
    let (abs_row, digits) = match rest.strip_prefix('$') {
        Some(r) => (true, r),
        None => (false, rest),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (row, col) = crate::sheet::parse_a1(&format!("{letters}{digits}"))?;
    Some(Cellref {
        abs_col,
        col,
        abs_row,
        row,
    })
}

fn render(r: &Cellref) -> String {
    format!(
        "{}{}{}{}",
        if r.abs_col { "$" } else { "" },
        column_name(r.col),
        if r.abs_row { "$" } else { "" },
        r.row + 1
    )
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '$'
}

/// Rewrite the references in `formula` that point at the edited sheet.
///
/// `own` is true when unqualified references in this formula mean the edited
/// sheet. `sheet_name` is the edited sheet's name, for qualified references.
fn rewrite(formula: &str, own: bool, sheet_name: &str, axis: Axis, edit: Edit) -> String {
    let chars: Vec<char> = formula.chars().collect();
    let mut out = String::with_capacity(formula.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            // A string literal; "" inside it re-enters on the next pass.
            out.push(c);
            i += 1;
            while i < chars.len() {
                out.push(chars[i]);
                i += 1;
                if chars[i - 1] == '"' {
                    break;
                }
            }
            continue;
        }
        if !(is_word(c) || c == '\'') {
            out.push(c);
            i += 1;
            continue;
        }

        // Optional sheet qualifier.
        let start = i;
        let mut qualifier: Option<String> = None;
        let mut j = i;
        if c == '\'' {
            let mut name = String::new();
            j += 1;
            while j < chars.len() {
                if chars[j] == '\'' {
                    if chars.get(j + 1) == Some(&'\'') {
                        name.push('\'');
                        j += 2;
                        continue;
                    }
                    break;
                }
                name.push(chars[j]);
                j += 1;
            }
            if chars.get(j) == Some(&'\'') && chars.get(j + 1) == Some(&'!') {
                qualifier = Some(name);
                j += 2;
            } else {
                out.extend(&chars[start..(j + 1).min(chars.len())]);
                i = (j + 1).min(chars.len());
                continue;
            }
        } else {
            let mut k = j;
            while k < chars.len() && is_word(chars[k]) {
                k += 1;
            }
            if chars.get(k) == Some(&'!') {
                qualifier = Some(chars[j..k].iter().collect());
                j = k + 1;
            }
        }

        let word_start = j;
        let mut k = j;
        while k < chars.len() && is_word(chars[k]) {
            k += 1;
        }
        let word: String = chars[word_start..k].iter().collect();
        let first = parse_ref(&word);
        let followed_by_call = chars.get(k) == Some(&'(');
        let preceded_by_word = start > 0 && is_word(chars[start - 1]);
        let (Some(first), false, false) = (first, followed_by_call, preceded_by_word) else {
            out.extend(&chars[start..k.max(start + 1)]);
            i = k.max(start + 1);
            continue;
        };

        // A range, if a second reference follows a colon.
        let mut second: Option<Cellref> = None;
        let mut end = k;
        if chars.get(k) == Some(&':') {
            let mut m = k + 1;
            while m < chars.len() && is_word(chars[m]) {
                m += 1;
            }
            let w: String = chars[k + 1..m].iter().collect();
            if let Some(s) = parse_ref(&w) {
                second = Some(s);
                end = m;
            }
        }

        let applies = match &qualifier {
            Some(q) => q.eq_ignore_ascii_case(sheet_name),
            None => own,
        };
        let prefix: String = chars[start..word_start].iter().collect();
        if !applies {
            out.extend(&chars[start..end]);
            i = end;
            continue;
        }

        let coord = |r: &Cellref| if axis == Axis::Row { r.row } else { r.col };
        let with = |r: &Cellref, v: u32| {
            let mut n = Cellref { ..*r };
            if axis == Axis::Row {
                n.row = v;
            } else {
                n.col = v;
            }
            n
        };
        match second {
            None => match edit.point(coord(&first)) {
                Some(v) => {
                    out.push_str(&prefix);
                    out.push_str(&render(&with(&first, v)));
                }
                None => out.push_str("#REF!"),
            },
            Some(second) => {
                let (lo, hi) = (
                    coord(&first).min(coord(&second)),
                    coord(&first).max(coord(&second)),
                );
                match edit.span(lo, hi) {
                    Some((f, l)) => {
                        let (a, b) = if coord(&first) <= coord(&second) {
                            (with(&first, f), with(&second, l))
                        } else {
                            (with(&first, l), with(&second, f))
                        };
                        out.push_str(&prefix);
                        out.push_str(&render(&a));
                        out.push(':');
                        out.push_str(&render(&b));
                    }
                    None => out.push_str("#REF!"),
                }
            }
        }
        i = end;
    }
    out
}

impl Clone for Cellref {
    fn clone(&self) -> Self {
        Cellref {
            abs_col: self.abs_col,
            col: self.col,
            abs_row: self.abs_row,
            row: self.row,
        }
    }
}

fn shift_list(list: &mut Vec<u32>, edit: Edit) {
    *list = list.iter().filter_map(|&v| edit.point(v)).collect();
}

/// Moves row heights with their rows. An inserted row states no height, so it
/// takes 0 rather than a neighbour's, and a deleted row takes its height with it.
fn shift_heights(heights: &mut Vec<f64>, edit: Edit) {
    match edit {
        Edit::Insert { at, count } => {
            let at = at as usize;
            if at < heights.len() {
                heights.splice(at..at, std::iter::repeat_n(0.0, count as usize));
            }
        }
        Edit::Delete { at, count } => {
            let (at, end) = (at as usize, at as usize + count as usize);
            if at < heights.len() {
                heights.drain(at..end.min(heights.len()));
            }
        }
    }
    crate::sheet::trim_row_heights(heights);
}

fn edit_sheet(sheet: &mut Sheet, axis: Axis, edit: Edit) {
    let mut kept = Vec::with_capacity(sheet.cells.len());
    for mut cell in std::mem::take(&mut sheet.cells) {
        let coord = if axis == Axis::Row {
            cell.row
        } else {
            cell.column
        };
        if let Some(v) = edit.point(coord) {
            if axis == Axis::Row {
                cell.row = v;
            } else {
                cell.column = v;
            }
            kept.push(cell);
        }
    }
    kept.sort_by_key(|c| (c.row, c.column));
    sheet.cells = kept;

    sheet.merges = std::mem::take(&mut sheet.merges)
        .into_iter()
        .filter_map(|m| {
            let (first, last) = if axis == Axis::Row {
                (m.first_row, m.last_row)
            } else {
                (m.first_column, m.last_column)
            };
            let (f, l) = edit.span(first, last)?;
            let mut n: Range = m;
            if axis == Axis::Row {
                n.first_row = f;
                n.last_row = l;
            } else {
                n.first_column = f;
                n.last_column = l;
            }
            // A merge shrunk to one cell is no longer a merge.
            (n.first_row != n.last_row || n.first_column != n.last_column).then_some(n)
        })
        .collect();

    if axis == Axis::Row {
        shift_list(&mut sheet.hidden_rows, edit);
        shift_heights(&mut sheet.row_heights, edit);
    } else {
        shift_list(&mut sheet.hidden_columns, edit);
        match edit {
            Edit::Insert { at, count } => {
                let at = at as usize;
                if at <= sheet.column_widths.len() && count <= MAX_COLUMNS {
                    // The new column takes its left neighbour's width (or the
                    // right one's at the edge), never zero, which would hide it.
                    let width = at
                        .checked_sub(1)
                        .and_then(|i| sheet.column_widths.get(i))
                        .or_else(|| sheet.column_widths.get(at))
                        .copied()
                        .unwrap_or(0.0);
                    sheet
                        .column_widths
                        .splice(at..at, std::iter::repeat_n(width, count as usize));
                }
            }
            Edit::Delete { at, count } => {
                let (at, end) = (at as usize, at as usize + count as usize);
                if at < sheet.column_widths.len() {
                    sheet
                        .column_widths
                        .drain(at..end.min(sheet.column_widths.len()));
                }
            }
        }
    }

    // Style runs move with their rows or columns. A column inserted inside a
    // run takes the style of the column to its left, as in Excel; a row
    // inserted takes none, as its height does not come from a neighbour.
    match (axis, edit) {
        (Axis::Row, Edit::Insert { at, count }) => {
            shift_runs(&mut sheet.row_styles, at, count, false);
        }
        (Axis::Row, Edit::Delete { at, count }) => {
            shift_runs(&mut sheet.row_styles, at, count, true);
        }
        (Axis::Column, Edit::Insert { at, count }) => {
            let inherited = at
                .checked_sub(1)
                .map_or(0, |left| run_at(&sheet.column_styles, left));
            shift_runs(&mut sheet.column_styles, at, count, false);
            if inherited != 0 {
                set_run(&mut sheet.column_styles, at, at + count - 1, inherited);
            }
        }
        (Axis::Column, Edit::Delete { at, count }) => {
            shift_runs(&mut sheet.column_styles, at, count, true);
        }
    }

    if let Some((rows, cols)) = sheet.frozen {
        let n = if axis == Axis::Row { rows } else { cols };
        let n2 = match edit {
            Edit::Insert { at, count } => {
                if at < n {
                    n + count
                } else {
                    n
                }
            }
            Edit::Delete { at, count } => n - n.min(at.saturating_add(count)).saturating_sub(at),
        };
        sheet.frozen = Some(if axis == Axis::Row {
            (n2, cols)
        } else {
            (rows, n2)
        });
    }
}

impl Sheet {
    /// Apply a structural edit as seen from this sheet.
    ///
    /// `is_target` is true for the edited sheet itself, whose cells move.
    /// Every sheet's formulas are rewritten; `target_name` qualifies refs.
    pub fn apply_structure(&mut self, is_target: bool, target_name: &str, s: Structure) {
        let edit = s.edit();
        for cell in &mut self.cells {
            if let Some(f) = &cell.formula {
                let new = rewrite(f, is_target, target_name, s.axis, edit);
                if &new != f {
                    cell.formula = Some(new);
                }
            }
        }
        if is_target {
            edit_sheet(self, s.axis, edit);
        }
    }

    /// Put back the layout a delete took away, after the edit itself.
    ///
    /// The sized list is restored to its recorded length and the deleted
    /// indices take their recorded sizes. The hidden entries return to their
    /// recorded positions, which is what makes the list the same order as
    /// before. `layout` must already have passed [`StructureLayout::validate`].
    pub fn apply_layout(&mut self, s: Structure, layout: &StructureLayout) -> Result<(), String> {
        let at = s.at as usize;
        // The frozen pane is worked out first and set only once every check has
        // passed, so a refused layout leaves the sheet as it was.
        let frozen = match (layout.frozen, self.frozen) {
            (None, _) => None,
            (Some(count), Some((rows, columns))) => Some(match s.axis {
                Axis::Row => (count, columns),
                Axis::Column => (rows, count),
            }),
            (Some(_), None) => {
                return Err("the layout restores a frozen pane the edit removed".into());
            }
        };
        let (sizes, hidden) = match s.axis {
            Axis::Row => (&mut self.row_heights, &mut self.hidden_rows),
            Axis::Column => (&mut self.column_widths, &mut self.hidden_columns),
        };
        let total = hidden.len() + layout.hidden.len();
        if layout
            .hidden
            .iter()
            .any(|&(position, _)| position as usize >= total)
        {
            return Err("a hidden entry in the layout names a position past the list".into());
        }
        if let Some(pane) = frozen {
            self.frozen = Some(pane);
        }
        if let Some(merges) = &layout.merges {
            self.merges = merges.clone();
        }
        if let Some(runs) = &layout.runs {
            match s.axis {
                Axis::Row => self.row_styles = runs.clone(),
                Axis::Column => self.column_styles = runs.clone(),
            }
        }
        sizes.resize(layout.len as usize, 0.0);
        for (offset, size) in layout.sizes.iter().enumerate() {
            if let Some(slot) = sizes.get_mut(at + offset) {
                *slot = *size;
            }
        }
        if s.axis == Axis::Row {
            crate::sheet::trim_row_heights(sizes);
        }
        // Ascending positions are final positions, so each insert lands where
        // the entry stood and the entries not yet put back keep their order.
        for &(position, index) in &layout.hidden {
            hidden.insert(position as usize, index);
        }
        Ok(())
    }
}

/// Rewrite a defined name's target for an edit of `target_name`.
pub fn rewrite_defined_name(
    refers_to: &str,
    scoped_to_target: bool,
    target_name: &str,
    s: Structure,
) -> String {
    rewrite(refers_to, scoped_to_target, target_name, s.axis, s.edit())
}

impl Workbook {
    /// Apply a recorded structural edit, then set `restore` cells and `layout`.
    ///
    /// The restore list is how an undo of a delete brings back the cells and
    /// formulas the delete destroyed, in one self-contained operation. The
    /// layout does the same for row heights, column widths and hidden flags.
    pub fn apply_structure(
        &mut self,
        sheet: usize,
        s: Structure,
        restore: &[(u32, Cell)],
        layout: Option<&StructureLayout>,
    ) -> Result<(), String> {
        s.validate()?;
        if let Some(layout) = layout {
            layout.validate(s)?;
        }
        if sheet >= self.sheets.len() {
            return Err(format!("no sheet at index {sheet}"));
        }
        if !s.delete {
            let (rows, columns) = self.sheets[sheet].extent();
            let used = if s.axis == Axis::Row { rows } else { columns };
            if used.saturating_add(s.count) > s.limit() {
                return Err("the insertion would push cells past the worksheet bounds".into());
            }
        }
        let name = self.sheets[sheet].name.clone();
        for (index, sh) in self.sheets.iter_mut().enumerate() {
            sh.apply_structure(index == sheet, &name, s);
        }
        for dn in &mut self.defined_names {
            dn.refers_to =
                rewrite_defined_name(&dn.refers_to, dn.sheet == Some(sheet as u32), &name, s);
        }
        if let Some(layout) = layout {
            self.sheets[sheet].apply_layout(s, layout)?;
        }
        for (target, cell) in restore {
            if cell.row >= MAX_ROWS || cell.column >= MAX_COLUMNS {
                return Err("a restored cell is outside worksheet bounds".into());
            }
            self.sheets
                .get_mut(*target as usize)
                .ok_or("a restored cell names a missing sheet")?
                .set(cell.clone());
        }
        Ok(())
    }

    /// The layout that undoing `s` must put back, if `s` is a delete.
    ///
    /// Read from `before`, the workbook prior to the edit. The delete itself
    /// keeps none of it, so this is the only copy. `None` for an insert, and
    /// for a delete whose layout cannot be carried exactly (a non-finite size).
    pub fn inverse_layout(
        before: &Workbook,
        sheet: usize,
        s: Structure,
    ) -> Option<StructureLayout> {
        if !s.delete {
            return None;
        }
        let sheet = before.sheets.get(sheet)?;
        let (sizes, hidden) = match s.axis {
            Axis::Row => (&sheet.row_heights, &sheet.hidden_rows),
            Axis::Column => (&sheet.column_widths, &sheet.hidden_columns),
        };
        let len = sizes.len();
        let first = (s.at as usize).min(len);
        let end = (s.at as usize + s.count as usize).min(len);
        let deleted_sizes = sizes[first..end].to_vec();
        if deleted_sizes.iter().any(|size| !size.is_finite()) {
            return None;
        }
        let range = s.at..s.at.saturating_add(s.count);
        let hidden = hidden
            .iter()
            .enumerate()
            .filter(|(_, index)| range.contains(*index))
            .map(|(position, index)| (position as u32, *index))
            .collect();
        let frozen = sheet.frozen.map(|(rows, columns)| match s.axis {
            Axis::Row => rows,
            Axis::Column => columns,
        });
        // A merge that overlaps the deleted indices is shrunk or dropped by the
        // delete, and only the whole list says where it was.
        let span = s.at..s.at.saturating_add(s.count);
        let touched = sheet.merges.iter().any(|m| {
            let (first, last) = match s.axis {
                Axis::Row => (m.first_row, m.last_row),
                Axis::Column => (m.first_column, m.last_column),
            };
            first < span.end && span.start <= last
        });
        let merges = touched.then(|| sheet.merges.clone());
        // Always the whole list: a delete takes part of a run, and the parts
        // that survive cannot be joined back up without knowing what was there.
        let runs = match s.axis {
            Axis::Row => sheet.row_styles.clone(),
            Axis::Column => sheet.column_styles.clone(),
        };
        let style_runs = (!runs.is_empty()).then(|| {
            runs.iter()
                .filter_map(|run| Some((run.first, run.last, before.styles.style(run.xf)?)))
                .collect::<Vec<_>>()
        });
        Some(StructureLayout {
            len: len as u32,
            sizes: deleted_sizes,
            hidden,
            frozen,
            merges,
            runs: Some(runs),
            style_runs,
        })
    }

    /// The structural edit that undoes `s`, plus the cells it must restore.
    ///
    /// Compares `before` (this workbook prior to the edit) against the state
    /// after re-inserting, so every destroyed cell or formula is carried.
    pub fn inverse_restore(before: &Workbook, sheet: usize, s: Structure) -> Vec<(u32, Cell)> {
        if !s.delete {
            return Vec::new();
        }
        let mut after = before.clone();
        if after.apply_structure(sheet, s, &[], None).is_err()
            || after
                .apply_structure(sheet, s.inverse(), &[], None)
                .is_err()
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (i, (old, new)) in before.sheets.iter().zip(&after.sheets).enumerate() {
            for cell in &old.cells {
                if new.cell(cell.row, cell.column) != Some(cell) {
                    out.push((i as u32, cell.clone()));
                }
            }
        }
        out
    }

    fn structural(&mut self, sheet: usize, axis: Axis, edit: Edit) -> Result<(), String> {
        let count = match edit {
            Edit::Insert { count, .. } | Edit::Delete { count, .. } => count,
        };
        if sheet >= self.sheets.len() {
            return Err(format!("no sheet at index {sheet}"));
        }
        if count == 0 {
            return Err("count must be at least 1".into());
        }
        let name = self.sheets[sheet].name.clone();
        for (index, s) in self.sheets.iter_mut().enumerate() {
            for cell in &mut s.cells {
                if let Some(f) = &cell.formula {
                    let new = rewrite(f, index == sheet, &name, axis, edit);
                    if &new != f {
                        cell.formula = Some(new);
                    }
                }
            }
        }
        for dn in &mut self.defined_names {
            let own = dn.sheet == Some(sheet as u32);
            dn.refers_to = rewrite(&dn.refers_to, own, &name, axis, edit);
        }
        edit_sheet(&mut self.sheets[sheet], axis, edit);
        Ok(())
    }

    /// Insert `count` empty rows before row `at` (zero-based).
    pub fn insert_rows(&mut self, sheet: usize, at: u32, count: u32) -> Result<(), String> {
        self.structural(sheet, Axis::Row, Edit::Insert { at, count })
    }

    /// Delete `count` rows starting at row `at`.
    pub fn delete_rows(&mut self, sheet: usize, at: u32, count: u32) -> Result<(), String> {
        self.structural(sheet, Axis::Row, Edit::Delete { at, count })
    }

    /// Insert `count` empty columns before column `at`.
    pub fn insert_columns(&mut self, sheet: usize, at: u32, count: u32) -> Result<(), String> {
        self.structural(sheet, Axis::Column, Edit::Insert { at, count })
    }

    /// Delete `count` columns starting at column `at`.
    pub fn delete_columns(&mut self, sheet: usize, at: u32, count: u32) -> Result<(), String> {
        self.structural(sheet, Axis::Column, Edit::Delete { at, count })
    }
}

impl Sheet {
    /// The cells a merge of `range` would cover: every cell inside it except its
    /// top-left one, in reading order.
    pub fn covered_cells(&self, range: Range) -> Vec<Cell> {
        let anchor = (range.first_row, range.first_column);
        self.cells
            .iter()
            .filter(|cell| {
                range.contains(cell.row, cell.column) && (cell.row, cell.column) != anchor
            })
            .cloned()
            .collect()
    }

    /// Record `range` as merged and remove the cells it covers, returning them.
    /// The caller has checked the range with [`check_new_merge`].
    pub fn add_merge(&mut self, range: Range) -> Vec<Cell> {
        let covered = self.covered_cells(range);
        let positions: std::collections::HashSet<(u32, u32)> =
            covered.iter().map(|cell| (cell.row, cell.column)).collect();
        self.cells
            .retain(|cell| !positions.contains(&(cell.row, cell.column)));
        self.merges.push(range);
        covered
    }

    /// Remove the merge that is exactly `range`.
    pub fn remove_merge(&mut self, range: Range) -> Result<(), String> {
        let at = self
            .merges
            .iter()
            .position(|m| *m == range)
            .ok_or_else(|| format!("no merge covers exactly {}", range.reference()))?;
        self.merges.remove(at);
        Ok(())
    }
}

impl Workbook {
    /// Merge `range` on sheet `sheet`, keeping its top-left cell.
    ///
    /// The cells it covers must hold nothing, unless `discard` is set: a merge
    /// keeps only the top-left value, so the rest is refused rather than lost.
    /// Covered cells that hold no content (a style, a format) are removed
    /// silently. Returns every cell removed, tagged with the sheet index, which
    /// is what the undo restores.
    pub fn merge_cells(
        &mut self,
        sheet: usize,
        range: Range,
        discard: bool,
    ) -> Result<Vec<(u32, Cell)>, String> {
        let worksheet = self
            .sheets
            .get_mut(sheet)
            .ok_or_else(|| format!("no sheet at index {sheet}"))?;
        check_new_merge(worksheet, range)?;
        let covered = worksheet.covered_cells(range);
        if let Some(cell) = covered.iter().find(|cell| !discard && holds_content(cell)) {
            return Err(format!(
                "{} holds content that merging {} would discard; clear it first, or pass discard: true",
                cell.reference(),
                range.reference()
            ));
        }
        worksheet.add_merge(range);
        Ok(covered
            .into_iter()
            .map(|cell| (sheet as u32, cell))
            .collect())
    }

    /// Unmerge the merge that is exactly `range` on sheet `sheet`, then set
    /// `restore`: the covered cells an undo of a merge gives back.
    ///
    /// Each restored cell must be on this sheet, inside the range, and not its
    /// top-left cell, which the merge never removed.
    pub fn unmerge_cells(
        &mut self,
        sheet: usize,
        range: Range,
        restore: &[(u32, Cell)],
    ) -> Result<(), String> {
        let worksheet = self
            .sheets
            .get(sheet)
            .ok_or_else(|| format!("no sheet at index {sheet}"))?;
        if !worksheet.merges.contains(&range) {
            return Err(format!("no merge covers exactly {}", range.reference()));
        }
        let anchor = (range.first_row, range.first_column);
        for (target, cell) in restore {
            if *target as usize != sheet {
                return Err("a restored cell names another sheet".into());
            }
            if !range.contains(cell.row, cell.column) || (cell.row, cell.column) == anchor {
                return Err(format!(
                    "a restored cell lies outside the covered cells of {}",
                    range.reference()
                ));
            }
            if matches!(cell.value, crate::sheet::Value::Number(n) if !n.is_finite()) {
                return Err("numeric cells must contain finite values".into());
            }
        }
        let worksheet = &mut self.sheets[sheet];
        worksheet.remove_merge(range)?;
        for (_, cell) in restore {
            worksheet.set(cell.clone());
        }
        Ok(())
    }
}

// -- worksheets: add, remove, rename -------------------------------------------

/// The longest sheet name Excel allows, in UTF-16 units.
pub const MAX_SHEET_NAME: usize = 31;

/// Checks a worksheet name against Excel's rules, so a workbook saved by this
/// build opens under the same names in Excel and LibreOffice. `others` are the
/// names already in use; they are compared without regard to case, as Excel does.
pub fn check_sheet_name<'a>(
    name: &str,
    others: impl Iterator<Item = &'a str>,
) -> Result<(), String> {
    if name.is_empty() {
        return Err("a sheet name cannot be empty".into());
    }
    if name.encode_utf16().count() > MAX_SHEET_NAME {
        return Err(format!(
            "sheet name {name:?} is longer than {MAX_SHEET_NAME} characters"
        ));
    }
    if let Some(bad) = name
        .chars()
        .find(|c| matches!(c, '[' | ']' | ':' | '*' | '?' | '/' | '\\') || c.is_control())
    {
        return Err(format!(
            "sheet name {name:?} contains {bad:?}, which a sheet name cannot hold"
        ));
    }
    // Excel allows an apostrophe inside a name, but a formula quotes such a name by
    // doubling the apostrophe, and the formula reader does not take that form yet.
    // Refusing the name keeps every formula on it evaluable, rather than unparsed.
    if name.contains('\'') {
        return Err(format!("sheet name {name:?} cannot contain an apostrophe"));
    }
    if name.eq_ignore_ascii_case("history") {
        return Err("History is reserved by Excel and cannot name a sheet".into());
    }
    let mut others = others;
    if others.any(|other| other.eq_ignore_ascii_case(name)) {
        return Err(format!("another sheet is already named {name:?}"));
    }
    Ok(())
}

/// A sheet name as it is written before `!` in a formula: bare when every
/// character is one a bare reference may hold and it does not read as a cell,
/// quoted (with apostrophes doubled) otherwise.
pub fn sheet_qualifier(name: &str) -> String {
    let bare = !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        && parse_ref(name).is_none();
    if bare {
        name.to_string()
    } else {
        format!("'{}'", name.replace('\'', "''"))
    }
}

/// Rewrites every reference in `formula` that is qualified with the sheet named
/// `sheet` (case-insensitively). `replace` receives the reference after the `!`,
/// such as `A1:B2`, and returns the text that replaces the whole qualified
/// reference. Strings, unqualified references and other sheets are copied as
/// they are, and a word followed by `(` is a function name, never a reference.
fn retarget(formula: &str, sheet: &str, replace: &mut dyn FnMut(&str) -> String) -> String {
    let chars: Vec<char> = formula.chars().collect();
    let len = chars.len();
    let mut out = String::with_capacity(formula.len());
    let mut i = 0;
    while i < len {
        let c = chars[i];
        if c == '"' {
            out.push(c);
            i += 1;
            while i < len {
                out.push(chars[i]);
                i += 1;
                if chars[i - 1] == '"' {
                    break;
                }
            }
            continue;
        }
        if !(is_word(c) || c == '\'') {
            out.push(c);
            i += 1;
            continue;
        }
        let start = i;
        let qualifier: String;
        let mut j;
        if c == '\'' {
            let mut name = String::new();
            j = i + 1;
            while j < len {
                if chars[j] == '\'' {
                    if chars.get(j + 1) == Some(&'\'') {
                        name.push('\'');
                        j += 2;
                        continue;
                    }
                    break;
                }
                name.push(chars[j]);
                j += 1;
            }
            if chars.get(j) == Some(&'\'') && chars.get(j + 1) == Some(&'!') {
                qualifier = name;
                j += 2;
            } else {
                // A quoted word that is not a qualifier: copy it through its closing quote.
                let end = (j + 1).min(len);
                out.extend(&chars[start..end]);
                i = end;
                continue;
            }
        } else {
            let mut k = i;
            while k < len && is_word(chars[k]) {
                k += 1;
            }
            if chars.get(k) != Some(&'!') {
                out.extend(&chars[start..k]);
                i = k;
                continue;
            }
            qualifier = chars[i..k].iter().collect();
            j = k + 1;
        }
        let mut end = j;
        while end < len && is_word(chars[end]) {
            end += 1;
        }
        if chars.get(end) == Some(&':') {
            let mut more = end + 1;
            while more < len && is_word(chars[more]) {
                more += 1;
            }
            if more > end + 1 {
                end = more;
            }
        }
        if qualifier.eq_ignore_ascii_case(sheet) && chars.get(end) != Some(&'(') {
            let reference: String = chars[j..end].iter().collect();
            out.push_str(&replace(&reference));
        } else {
            out.extend(&chars[start..end]);
        }
        i = end;
    }
    out
}

/// Whether `formula` contains `name` as a case-insensitive substring. A cheap
/// filter before [`retarget`], which is the exact test.
fn mentions(formula: &str, name: &str) -> bool {
    let (text, name) = (formula.as_bytes(), name.as_bytes());
    !name.is_empty()
        && text
            .windows(name.len())
            .any(|w| w.eq_ignore_ascii_case(name))
}

/// Whether two defined-name lists hold the same names, targets and scopes.
fn same_names(a: &[DefinedName], b: &[DefinedName]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.name == y.name && x.refers_to == y.refers_to && x.sheet == y.sheet)
}

/// One change to the set of worksheets, as the operation log records it.
/// Positions are the index the sheet has when the edit is applied.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "edit", rename_all = "snake_case")]
pub enum SheetEdit {
    /// Insert `sheet` at `index`; the sheets from there on move up one.
    Add { index: u32, sheet: Box<Sheet> },
    /// Remove the sheet at `index`.
    Remove { index: u32 },
    /// Give the sheet at `index` a new name.
    Rename { index: u32, name: String },
    /// Move the sheet at `index` so that it is at position `to`. ADF 1.17.
    Move { index: u32, to: u32 },
    /// Hide the sheet at `index`, or show it. ADF 1.17.
    SetHidden { index: u32, hidden: bool },
    /// Set the heights (points) of rows, or the widths (characters) of columns,
    /// of the sheet at `index`, one size for each from `at`. `0` states none, so
    /// the default applies. ADF 1.17.
    Resize {
        index: u32,
        axis: Axis,
        at: u32,
        sizes: Vec<f64>,
    },
}

impl SheetEdit {
    /// The position the history files this edit under. A move takes the lower
    /// of its two ends, so that it and its inverse are filed together.
    pub fn history_position(&self) -> u32 {
        match self {
            SheetEdit::Move { index, to } => *index.min(to),
            SheetEdit::Add { index, .. }
            | SheetEdit::Remove { index }
            | SheetEdit::Rename { index, .. }
            | SheetEdit::SetHidden { index, .. }
            | SheetEdit::Resize { index, .. } => *index,
        }
    }

    /// Whether this is one of the kinds a reader older than ADF 1.17 cannot read.
    pub fn is_layout(&self) -> bool {
        matches!(
            self,
            SheetEdit::Move { .. } | SheetEdit::SetHidden { .. } | SheetEdit::Resize { .. }
        )
    }

    /// Whether the edit leaves every cell address meaning the cell it meant.
    pub fn keeps_addresses(&self) -> bool {
        matches!(
            self,
            SheetEdit::Rename { .. } | SheetEdit::SetHidden { .. } | SheetEdit::Resize { .. }
        )
    }
}

/// What an undo puts back once a sheet edit's structure is restored. Set only
/// by undo: an edit a caller types carries none of it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SheetRestore {
    /// The sheet a removal took away, with its cells, merges and layout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<Sheet>,
    /// Cells, on any sheet, whose formula the edit rewrote, in their prior state.
    /// The index is the sheet's position once the structure is restored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cells: Vec<(u32, Cell)>,
    /// The defined names before the edit, when the edit changed any of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defined_names: Option<Vec<DefinedName>>,
}

impl SheetRestore {
    /// Whether this restores nothing.
    pub fn is_empty(&self) -> bool {
        self.sheet.is_none() && self.cells.is_empty() && self.defined_names.is_none()
    }
}

impl Workbook {
    /// Insert `sheet` at `index`. Defined names scoped to later sheets follow
    /// their sheets. A reference that already names `sheet.name` but was written
    /// while no such sheet existed becomes `#REF!` (see [`Self::dangling_to_ref`]).
    /// Refused, with nothing changed, for a bad position or name.
    pub fn add_sheet(&mut self, index: usize, sheet: Sheet) -> Result<(), String> {
        if index > self.sheets.len() {
            return Err(format!(
                "a sheet cannot be added at position {index} of {}",
                self.sheets.len()
            ));
        }
        check_sheet_name(&sheet.name, self.sheets.iter().map(|s| s.name.as_str()))?;
        self.dangling_to_ref(&sheet.name);
        for name in &mut self.defined_names {
            if name.sheet.is_some_and(|s| s as usize >= index) {
                name.sheet = name.sheet.map(|s| s + 1);
            }
        }
        self.sheets.insert(index, sheet);
        Ok(())
    }

    /// Remove the sheet at `index` and return it. Every formula that refers to
    /// it becomes `#REF!` (the whole qualified reference), and defined names
    /// scoped to it are removed; a name whose target was it refers to `#REF!`.
    /// The last sheet of a workbook cannot be removed.
    pub fn remove_sheet(&mut self, index: usize) -> Result<Sheet, String> {
        if index >= self.sheets.len() {
            return Err(format!("no sheet at index {index}"));
        }
        if self.sheets.len() == 1 {
            return Err("a workbook keeps at least one sheet".into());
        }
        let name = self.sheets[index].name.clone();
        let removed = self.sheets.remove(index);
        for sheet in &mut self.sheets {
            for cell in &mut sheet.cells {
                if let Some(formula) = &cell.formula {
                    let new = retarget(formula, &name, &mut |_| "#REF!".to_string());
                    if &new != formula {
                        cell.formula = Some(new);
                    }
                }
            }
        }
        self.defined_names
            .retain(|dn| dn.sheet != Some(index as u32));
        for dn in &mut self.defined_names {
            dn.refers_to = retarget(&dn.refers_to, &name, &mut |_| "#REF!".to_string());
            if dn.sheet.is_some_and(|s| s as usize > index) {
                dn.sheet = dn.sheet.map(|s| s - 1);
            }
        }
        Ok(removed)
    }

    /// Rename the sheet at `index`. Formulas and defined names that qualify a
    /// reference with the old name are rewritten to the new one. A reference
    /// that already names the new name, written while no such sheet existed,
    /// becomes `#REF!` first (see [`Self::dangling_to_ref`]). Names are
    /// checked as [`check_sheet_name`] checks them, and a sheet already carrying
    /// `name` is refused.
    pub fn rename_sheet(&mut self, index: usize, name: &str) -> Result<(), String> {
        let Some(current) = self.sheets.get(index) else {
            return Err(format!("no sheet at index {index}"));
        };
        if current.name == name {
            return Err(format!("the sheet is already named {name:?}"));
        }
        let old = current.name.clone();
        check_sheet_name(
            name,
            self.sheets
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != index)
                .map(|(_, s)| s.name.as_str()),
        )?;
        // Only a case change keeps the old name's references live under the new
        // one, so only then is `name` already in use by the sheet being renamed.
        if !old.eq_ignore_ascii_case(name) {
            self.dangling_to_ref(name);
        }
        let qualifier = sheet_qualifier(name);
        let mut to_new = |reference: &str| format!("{qualifier}!{reference}");
        for sheet in &mut self.sheets {
            for cell in &mut sheet.cells {
                if let Some(formula) = &cell.formula {
                    let new = retarget(formula, &old, &mut to_new);
                    if &new != formula {
                        cell.formula = Some(new);
                    }
                }
            }
        }
        for dn in &mut self.defined_names {
            dn.refers_to = retarget(&dn.refers_to, &old, &mut to_new);
        }
        self.sheets[index].name = name.to_string();
        Ok(())
    }

    /// Move the sheet at `index` to position `to`. Defined names scoped to a
    /// sheet follow it. Formulas name sheets, so they do not change.
    pub fn move_sheet(&mut self, index: usize, to: usize) -> Result<(), String> {
        let count = self.sheets.len();
        if index >= count || to >= count {
            return Err(format!(
                "a sheet cannot move between positions {index} and {to} of {count}"
            ));
        }
        if index == to {
            return Err("the sheet is already at that position".into());
        }
        for name in &mut self.defined_names {
            name.sheet = name.sheet.map(|scope| {
                let at = scope as usize;
                let moved = if at == index {
                    to
                } else {
                    let without = if at > index { at - 1 } else { at };
                    if without >= to { without + 1 } else { without }
                };
                moved as u32
            });
        }
        let sheet = self.sheets.remove(index);
        self.sheets.insert(to, sheet);
        Ok(())
    }

    /// Hide or show the sheet at `index`. The last visible sheet cannot be
    /// hidden: XLSX and ODS require one.
    pub fn set_sheet_hidden(&mut self, index: usize, hidden: bool) -> Result<(), String> {
        let Some(sheet) = self.sheets.get(index) else {
            return Err(format!("no sheet at index {index}"));
        };
        if sheet.hidden == hidden {
            return Err(format!(
                "the sheet is already {}",
                if hidden { "hidden" } else { "shown" }
            ));
        }
        if hidden
            && !self
                .sheets
                .iter()
                .enumerate()
                .any(|(i, other)| i != index && !other.hidden)
        {
            return Err("a workbook keeps at least one visible sheet".into());
        }
        self.sheets[index].hidden = hidden;
        Ok(())
    }

    /// Set the heights of rows or the widths of columns from `at`.
    pub fn resize(
        &mut self,
        index: usize,
        axis: Axis,
        at: u32,
        sizes: &[f64],
    ) -> Result<(), String> {
        if index >= self.sheets.len() {
            return Err(format!("no sheet at index {index}"));
        }
        let (limit, largest, what) = match axis {
            Axis::Row => (
                MAX_ROWS,
                MAX_ROW_HEIGHT,
                "a row height is 0 to 409.5 points",
            ),
            Axis::Column => (
                MAX_COLUMNS,
                MAX_COLUMN_WIDTH,
                "a column width is 0 to 255 characters",
            ),
        };
        if sizes.is_empty() || sizes.len() > MAX_RESIZE {
            return Err("a resize names 1 to 16384 rows or columns".into());
        }
        if u64::from(at) + sizes.len() as u64 > u64::from(limit) {
            return Err("the resize is outside supported worksheet bounds".into());
        }
        if sizes.iter().any(|size| !(0.0..=largest).contains(size)) {
            return Err(what.into());
        }
        let sheet = &mut self.sheets[index];
        let list = match axis {
            Axis::Row => &mut sheet.row_heights,
            Axis::Column => &mut sheet.column_widths,
        };
        let end = at as usize + sizes.len();
        if list.len() < end {
            list.resize(end, 0.0);
        }
        list[at as usize..end].copy_from_slice(sizes);
        crate::sheet::trim_row_heights(list);
        Ok(())
    }

    /// Rewrites every formula and defined name that qualifies a reference with
    /// `name` (case-insensitively) to `#REF!`. Called before a sheet takes `name`,
    /// so a reference that was written against a sheet which did not exist stays
    /// `#REF!` and does not start to resolve, as in Excel. A reference to a sheet
    /// that existed is never found here: removing that sheet already turned it
    /// into `#REF!`. The incoming sheet of an add is not scanned, because its own
    /// references to its name were valid when it was last part of the workbook.
    /// The cost is one case-insensitive scan of each formula's text, and a rewrite
    /// only where a formula mentions `name`.
    fn dangling_to_ref(&mut self, name: &str) {
        for sheet in &mut self.sheets {
            for cell in &mut sheet.cells {
                if let Some(formula) = &cell.formula {
                    if !mentions(formula, name) {
                        continue;
                    }
                    let new = retarget(formula, name, &mut |_| "#REF!".to_string());
                    if &new != formula {
                        cell.formula = Some(new);
                    }
                }
            }
        }
        for dn in &mut self.defined_names {
            if mentions(&dn.refers_to, name) {
                dn.refers_to = retarget(&dn.refers_to, name, &mut |_| "#REF!".to_string());
            }
        }
    }

    /// Apply one logged sheet edit, then put back what `restore` holds. Refusals
    /// leave the workbook unchanged: every check runs before the first change.
    pub fn apply_sheet_edit(
        &mut self,
        edit: &SheetEdit,
        restore: &SheetRestore,
    ) -> Result<(), String> {
        let count_after = match edit {
            SheetEdit::Add { .. } => self.sheets.len() + 1,
            SheetEdit::Remove { .. } => self.sheets.len().saturating_sub(1),
            SheetEdit::Rename { .. }
            | SheetEdit::Move { .. }
            | SheetEdit::SetHidden { .. }
            | SheetEdit::Resize { .. } => self.sheets.len(),
        };
        for (target, cell) in &restore.cells {
            if cell.row >= MAX_ROWS || cell.column >= MAX_COLUMNS {
                return Err("a restored cell is outside worksheet bounds".into());
            }
            if *target as usize >= count_after {
                return Err("a restored cell names a missing sheet".into());
            }
        }
        match edit {
            SheetEdit::Add { index, sheet } => {
                self.add_sheet(*index as usize, sheet.as_ref().clone())?
            }
            SheetEdit::Remove { index } => {
                self.remove_sheet(*index as usize)?;
            }
            SheetEdit::Rename { index, name } => self.rename_sheet(*index as usize, name)?,
            SheetEdit::Move { index, to } => self.move_sheet(*index as usize, *to as usize)?,
            SheetEdit::SetHidden { index, hidden } => {
                self.set_sheet_hidden(*index as usize, *hidden)?
            }
            SheetEdit::Resize {
                index,
                axis,
                at,
                sizes,
            } => self.resize(*index as usize, *axis, *at, sizes)?,
        }
        for (target, cell) in &restore.cells {
            self.sheets[*target as usize].set(cell.clone());
        }
        if let Some(names) = &restore.defined_names {
            self.defined_names = names.clone();
        }
        Ok(())
    }
}

/// The edit that undoes `edit`, with `restore`, on `before`, and what the undo
/// must put back. Found by applying the edit and then its inverse to a copy, so
/// the restore lists exactly the cells and names the round trip did not return.
pub fn sheet_inverse(
    before: &Workbook,
    edit: &SheetEdit,
    restore: &SheetRestore,
) -> Result<(SheetEdit, SheetRestore), String> {
    let inverse = match edit {
        SheetEdit::Add { index, .. } => SheetEdit::Remove { index: *index },
        SheetEdit::Remove { index } => SheetEdit::Add {
            index: *index,
            sheet: Box::new(
                before
                    .sheets
                    .get(*index as usize)
                    .ok_or_else(|| format!("no sheet at index {index}"))?
                    .clone(),
            ),
        },
        SheetEdit::Rename { index, .. } => SheetEdit::Rename {
            index: *index,
            name: before
                .sheets
                .get(*index as usize)
                .ok_or_else(|| format!("no sheet at index {index}"))?
                .name
                .clone(),
        },
        SheetEdit::Move { index, to } => SheetEdit::Move {
            index: *to,
            to: *index,
        },
        SheetEdit::SetHidden { index, hidden } => SheetEdit::SetHidden {
            index: *index,
            hidden: !hidden,
        },
        SheetEdit::Resize {
            index,
            axis,
            at,
            sizes,
        } => {
            let sheet = before
                .sheets
                .get(*index as usize)
                .ok_or_else(|| format!("no sheet at index {index}"))?;
            let list = match axis {
                Axis::Row => &sheet.row_heights,
                Axis::Column => &sheet.column_widths,
            };
            SheetEdit::Resize {
                index: *index,
                axis: *axis,
                at: *at,
                sizes: (0..sizes.len())
                    .map(|i| list.get(*at as usize + i).copied().unwrap_or(0.0))
                    .collect(),
            }
        }
    };
    let mut after = before.clone();
    after.apply_sheet_edit(edit, restore)?;
    after.apply_sheet_edit(&inverse, &SheetRestore::default())?;
    let mut out = SheetRestore::default();
    // These three change no formula and no name, so there is nothing to restore.
    if edit.is_layout() {
        return Ok((inverse, out));
    }
    for (index, (old, new)) in before.sheets.iter().zip(&after.sheets).enumerate() {
        for cell in &old.cells {
            if new.cell(cell.row, cell.column) != Some(cell) {
                out.cells.push((index as u32, cell.clone()));
            }
        }
    }
    if !same_names(&before.defined_names, &after.defined_names) {
        out.defined_names = Some(before.defined_names.clone());
    }
    Ok((inverse, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::Cell;

    fn rw(f: &str, axis: Axis, e: Edit) -> String {
        rewrite(f, true, "S", axis, e)
    }
    const INS2: Edit = Edit::Insert { at: 2, count: 1 };
    const DEL2: Edit = Edit::Delete { at: 2, count: 2 };

    #[test]
    fn insert_shifts_refs_at_or_after() {
        assert_eq!(rw("A1+A3+$B$4", Axis::Row, INS2), "A1+A4+$B$5");
    }

    #[test]
    fn insert_inside_range_grows_it() {
        assert_eq!(rw("SUM(A1:A5)", Axis::Row, INS2), "SUM(A1:A6)");
        assert_eq!(rw("SUM(A3:A5)", Axis::Row, INS2), "SUM(A4:A6)");
    }

    #[test]
    fn delete_makes_ref_error_and_shrinks_ranges() {
        assert_eq!(rw("A3+A5", Axis::Row, DEL2), "#REF!+A3");
        assert_eq!(rw("SUM(A1:A5)", Axis::Row, DEL2), "SUM(A1:A3)");
        assert_eq!(rw("SUM(A3:A4)", Axis::Row, DEL2), "SUM(#REF!)");
        assert_eq!(rw("SUM(A2:A3)", Axis::Row, DEL2), "SUM(A2:A2)");
    }

    #[test]
    fn columns_move_independently_of_rows() {
        let e = Edit::Insert { at: 1, count: 2 };
        assert_eq!(rw("A1+B1+C9", Axis::Column, e), "A1+D1+E9");
        assert_eq!(rw("A1+B1", Axis::Row, e), "A1+B1");
    }

    #[test]
    fn strings_functions_and_names_are_left_alone() {
        assert_eq!(rw("\"A3\"&LOG10(A3)", Axis::Row, INS2), "\"A3\"&LOG10(A4)");
        assert_eq!(rw("Tax_Rate*A3", Axis::Row, INS2), "Tax_Rate*A4");
    }

    #[test]
    fn qualified_refs_follow_only_their_sheet() {
        let e = INS2;
        assert_eq!(rewrite("S!A3+T!A3", false, "S", Axis::Row, e), "S!A4+T!A3");
        assert_eq!(
            rewrite("'My S'!A3", false, "my s", Axis::Row, e),
            "'My S'!A4"
        );
        // Unqualified on another sheet means that sheet.
        assert_eq!(rewrite("A3", false, "S", Axis::Row, e), "A3");
    }

    #[test]
    fn empty_arguments_pass_through_the_rewrite_untouched() {
        // The commas of an empty argument are text to the rewriter, and only
        // the references around them move.
        assert_eq!(rw("IF(A3,,A5)", Axis::Row, INS2), "IF(A4,,A6)");
        assert_eq!(
            rw("XLOOKUP(A3,B3:B5,C3:C5,,0)", Axis::Row, INS2),
            "XLOOKUP(A4,B4:B6,C4:C6,,0)"
        );
        assert_eq!(
            rw("VLOOKUP(A3,B3:C5,2,)", Axis::Row, INS2),
            "VLOOKUP(A4,B4:C6,2,)"
        );
        assert_eq!(rw("SUM(,A3,)", Axis::Row, INS2), "SUM(,A4,)");
        assert_eq!(rw("SUM(A3,,A5)", Axis::Row, DEL2), "SUM(#REF!,,A3)");
        assert_eq!(rw("F(,)", Axis::Row, INS2), "F(,)");
    }

    fn book() -> Workbook {
        let mut s = Sheet::new("S");
        s.set(Cell::new(0, 0, crate::sheet::Value::Number(1.0)));
        s.set(Cell::new(2, 0, crate::sheet::Value::Number(5.0)));
        s.set(Cell::computed(
            3,
            0,
            "SUM(A1:A3)",
            crate::sheet::Value::Number(6.0),
        ));
        s.merges.push(Range::parse("B3:C4").unwrap());
        s.hidden_rows = vec![1, 2];
        s.frozen = Some((2, 0));
        let mut t = Sheet::new("T");
        t.set(Cell::computed(
            0,
            0,
            "S!A3",
            crate::sheet::Value::Number(5.0),
        ));
        Workbook {
            styles: Default::default(),
            sheets: vec![s, t],
            defined_names: vec![crate::sheet::DefinedName {
                name: "N".into(),
                refers_to: "S!$A$3".into(),
                sheet: None,
            }],
            import_notes: Vec::new(),
        }
    }

    #[test]
    fn insert_rows_moves_everything_together() {
        let mut wb = book();
        wb.insert_rows(0, 1, 2).unwrap();
        let s = &wb.sheets[0];
        assert!(s.cell(4, 0).is_some(), "the cell at row 2 moved to row 4");
        assert_eq!(s.cell(5, 0).unwrap().formula.as_deref(), Some("SUM(A1:A5)"));
        assert_eq!(s.merges[0].reference(), "B5:C6");
        assert_eq!(s.hidden_rows, vec![3, 4]);
        assert_eq!(s.frozen, Some((4, 0)));
        assert_eq!(
            wb.sheets[1].cell(0, 0).unwrap().formula.as_deref(),
            Some("S!A5")
        );
        assert_eq!(wb.defined_names[0].refers_to, "S!$A$5");
        assert!(
            s.cells
                .windows(2)
                .all(|w| (w[0].row, w[0].column) < (w[1].row, w[1].column))
        );
    }

    #[test]
    fn delete_rows_removes_cells_and_errors_dangling_refs() {
        let mut wb = book();
        wb.delete_rows(0, 2, 1).unwrap();
        assert_eq!(
            wb.sheets[1].cell(0, 0).unwrap().formula.as_deref(),
            Some("#REF!")
        );
        assert_eq!(wb.defined_names[0].refers_to, "#REF!");
        let s = &wb.sheets[0];
        assert_eq!(s.cell(2, 0).unwrap().formula.as_deref(), Some("SUM(A1:A2)"));
        assert_eq!(s.hidden_rows, vec![1]);
    }

    #[test]
    fn row_heights_move_with_their_rows() {
        let mut wb = book();
        wb.sheets[0].row_heights = vec![10.0, 20.0, 30.0];
        // Inserting before row 1 leaves the new row unstated and moves the rest down.
        wb.insert_rows(0, 1, 2).unwrap();
        assert_eq!(wb.sheets[0].row_heights, vec![10.0, 0.0, 0.0, 20.0, 30.0]);
        // Deleting rows 0 to 3 takes their heights with them. The stated height of
        // old row 4 moves up to row 0.
        wb.delete_rows(0, 0, 4).unwrap();
        assert_eq!(wb.sheets[0].row_heights, vec![30.0]);
        // Deleting the only stated row leaves nothing stated, so nothing is stored.
        wb.delete_rows(0, 0, 1).unwrap();
        assert_eq!(wb.sheets[0].row_heights, Vec::<f64>::new());
        // Trailing unstated rows are not kept either.
        wb.sheets[0].row_heights = vec![0.0, 0.0, 5.0];
        wb.delete_rows(0, 2, 1).unwrap();
        assert_eq!(wb.sheets[0].row_heights, Vec::<f64>::new());
        // An insert past the last stated row needs no storage at all.
        wb.sheets[0].row_heights = vec![7.0];
        wb.insert_rows(0, 5, 3).unwrap();
        assert_eq!(wb.sheets[0].row_heights, vec![7.0]);
        // Deleting a range that holds an unstated row keeps the rest in step.
        wb.sheets[0].row_heights = vec![1.0, 0.0, 3.0];
        wb.delete_rows(0, 1, 1).unwrap();
        assert_eq!(wb.sheets[0].row_heights, vec![1.0, 3.0]);
    }

    fn laid_out() -> Workbook {
        let mut wb = book();
        let s = &mut wb.sheets[0];
        s.row_heights = vec![10.0, 0.0, 30.0, 40.0, 0.0, 60.0];
        s.hidden_rows = vec![4, 1, 2];
        s.column_widths = vec![5.0, 0.0, 7.0];
        s.hidden_columns = vec![2, 0];
        wb
    }

    /// Delete, then undo the delete as the executor does: the undo is an
    /// insert carrying the layout the delete computed from `before`.
    fn delete_then_undo(before: &Workbook, s: Structure) -> Workbook {
        let restore = Workbook::inverse_restore(before, 0, s);
        let layout = Workbook::inverse_layout(before, 0, s);
        let mut wb = before.clone();
        wb.apply_structure(0, s, &[], None).unwrap();
        wb.apply_structure(0, s.inverse(), &restore, layout.as_ref())
            .unwrap();
        wb
    }

    fn assert_same_sheet(after: &Sheet, before: &Sheet) {
        assert_eq!(after.cells, before.cells, "cells");
        assert_eq!(after.row_heights, before.row_heights, "row heights");
        assert_eq!(after.column_widths, before.column_widths, "column widths");
        assert_eq!(after.hidden_rows, before.hidden_rows, "hidden rows");
        assert_eq!(
            after.hidden_columns, before.hidden_columns,
            "hidden columns"
        );
        assert_eq!(after.frozen, before.frozen, "frozen pane");
    }

    /// A row or column delete, short enough to list several at once.
    fn delete_at(axis: Axis, at: u32, count: u32) -> Structure {
        Structure {
            axis,
            delete: true,
            at,
            count,
        }
    }

    #[test]
    fn undoing_a_delete_restores_the_frozen_pane_it_shrank() {
        // A delete that overlaps the freeze shrinks it, and the shrunken count
        // does not say what it was, so the undo must bring back the recorded one.
        let mut before = laid_out();
        before.sheets[0].frozen = Some((3, 1));
        let cases = [
            delete_at(Axis::Row, 1, 2),    // 3 -> 1
            delete_at(Axis::Row, 0, 9),    // 3 -> 0
            delete_at(Axis::Row, 2, 5),    // 3 -> 2
            delete_at(Axis::Row, 5, 1),    // below the freeze
            delete_at(Axis::Column, 0, 1), // 1 -> 0
            delete_at(Axis::Column, 1, 3), // past the freeze
        ];
        for s in cases {
            let undone = delete_then_undo(&before, s);
            assert_same_sheet(&undone.sheets[0], &before.sheets[0]);
            assert_eq!(undone.sheets[0].frozen, Some((3, 1)), "{s:?}");
        }

        // Without a frozen pane, a delete creates none and the undo creates none.
        let mut none = laid_out();
        none.sheets[0].frozen = None;
        let s = delete_at(Axis::Row, 1, 2);
        assert_eq!(delete_then_undo(&none, s).sheets[0].frozen, None);
    }

    #[test]
    fn a_layout_written_before_the_frozen_count_still_deserializes() {
        let old = r#"{"len":4,"sizes":[2.5],"hidden":[[0,1]]}"#;
        let layout: StructureLayout = serde_json::from_str(old).unwrap();
        assert_eq!(layout.frozen, None);
        assert_eq!(layout.hidden, vec![(0, 1)]);
    }

    #[test]
    fn a_frozen_count_is_refused_when_the_pane_is_gone_or_out_of_bounds() {
        let before = laid_out();
        let s = delete_at(Axis::Row, 1, 2);
        let insert = s.inverse();
        let mut layout = Workbook::inverse_layout(&before, 0, s).unwrap();
        layout.frozen = Some(2);
        let mut wb = before.clone();
        wb.sheets[0].frozen = None;
        assert!(
            wb.apply_structure(0, insert, &[], Some(&layout)).is_err(),
            "no pane to restore"
        );
        assert_eq!(wb.sheets[0].frozen, None);

        let mut wb = before.clone();
        wb.sheets[0].frozen = Some((1, 0));
        layout.frozen = Some(MAX_ROWS + 1);
        assert!(
            wb.apply_structure(0, insert, &[], Some(&layout)).is_err(),
            "past the row bound"
        );
        assert_eq!(wb.sheets[0].frozen, Some((1, 0)));
    }

    #[test]
    fn undoing_a_delete_restores_the_layout_exactly() {
        let before = laid_out();
        let cases = [
            Structure {
                axis: Axis::Row,
                delete: true,
                at: 1,
                count: 2,
            },
            Structure {
                axis: Axis::Row,
                delete: true,
                at: 0,
                count: 6,
            },
            Structure {
                axis: Axis::Row,
                delete: true,
                at: 4,
                count: 5,
            }, // reaches past the end
            Structure {
                axis: Axis::Row,
                delete: true,
                at: 9,
                count: 2,
            }, // wholly past the end
            Structure {
                axis: Axis::Row,
                delete: true,
                at: 2,
                count: 1,
            },
            Structure {
                axis: Axis::Column,
                delete: true,
                at: 0,
                count: 1,
            },
            Structure {
                axis: Axis::Column,
                delete: true,
                at: 2,
                count: 4,
            }, // reaches past the end
            Structure {
                axis: Axis::Column,
                delete: true,
                at: 3,
                count: 1,
            }, // at the end
            Structure {
                axis: Axis::Column,
                delete: true,
                at: 9,
                count: 1,
            },
        ];
        for s in cases {
            let undone = delete_then_undo(&before, s);
            assert_same_sheet(&undone.sheets[0], &before.sheets[0]);
            assert_eq!(undone.sheets[0].cells, before.sheets[0].cells, "{s:?}");
        }
    }

    #[test]
    fn undoing_a_delete_restores_a_sheet_with_no_layout_exactly() {
        // With no widths stated, an unlayered insert would invent zero widths.
        let before = book();
        for at in [0, 1, 3] {
            let s = Structure {
                axis: Axis::Column,
                delete: true,
                at,
                count: 2,
            };
            assert_same_sheet(&delete_then_undo(&before, s).sheets[0], &before.sheets[0]);
        }
    }

    #[test]
    fn redo_of_the_delete_after_an_undo_matches_the_first_delete() {
        let before = laid_out();
        let s = Structure {
            axis: Axis::Row,
            delete: true,
            at: 1,
            count: 2,
        };
        let mut once = before.clone();
        once.apply_structure(0, s, &[], None).unwrap();
        let undone = delete_then_undo(&before, s);
        let mut redone = undone.clone();
        redone.apply_structure(0, s, &[], None).unwrap();
        assert_same_sheet(&redone.sheets[0], &once.sheets[0]);
    }

    #[test]
    fn an_insert_has_no_layout_to_restore() {
        let s = Structure {
            axis: Axis::Row,
            delete: false,
            at: 1,
            count: 2,
        };
        assert!(Workbook::inverse_layout(&laid_out(), 0, s).is_none());
    }

    #[test]
    fn a_layout_is_refused_on_a_delete_and_when_it_does_not_fit_the_edit() {
        let before = laid_out();
        let s = Structure {
            axis: Axis::Row,
            delete: true,
            at: 1,
            count: 2,
        };
        let layout = Workbook::inverse_layout(&before, 0, s).unwrap();
        let mut wb = before.clone();
        assert!(
            wb.apply_structure(0, s, &[], Some(&layout)).is_err(),
            "only an insert restores"
        );

        let insert = s.inverse();
        let mut bad = layout.clone();
        bad.sizes.push(1.0);
        assert!(
            wb.clone()
                .apply_structure(0, insert, &[], Some(&bad))
                .is_err(),
            "sizes past the edit"
        );
        let mut bad = layout.clone();
        bad.hidden = vec![(1, 0)];
        assert!(
            wb.clone()
                .apply_structure(0, insert, &[], Some(&bad))
                .is_err(),
            "hidden outside the edit"
        );
        let mut bad = layout.clone();
        bad.sizes = vec![f64::NAN, 0.0];
        assert!(
            wb.clone()
                .apply_structure(0, insert, &[], Some(&bad))
                .is_err(),
            "non-finite sizes"
        );
        assert!(wb.apply_structure(0, insert, &[], Some(&layout)).is_ok());
    }

    #[test]
    fn a_merge_reduced_to_one_cell_is_dropped() {
        let mut wb = book();
        wb.delete_rows(0, 2, 1).unwrap(); // B3:C4 -> B3:C3 (still 2 wide)
        assert_eq!(wb.sheets[0].merges[0].reference(), "B3:C3");
        wb.delete_columns(0, 2, 1).unwrap(); // -> B3:B3
        assert!(wb.sheets[0].merges.is_empty());
    }

    #[test]
    fn bad_arguments_are_refused() {
        let mut wb = book();
        assert!(wb.insert_rows(9, 0, 1).is_err());
        assert!(wb.insert_rows(0, 0, 0).is_err());
    }
}

#[cfg(test)]
mod batch_tests {
    use crate::sheet::{Cell, Sheet, Value};
    use std::collections::BTreeMap;

    #[test]
    fn a_batch_equals_the_same_edits_applied_one_by_one() {
        let mut a = Sheet::new("S");
        for r in 0..20 {
            a.set(Cell::new(r, 0, Value::Number(r as f64)));
        }
        let mut b = a.clone();
        let edits: Vec<((u32, u32), Option<f64>)> = vec![
            ((5, 0), Some(50.0)),   // replace
            ((7, 0), None),         // clear existing
            ((3, 1), Some(31.0)),   // new, mid
            ((99, 0), Some(990.0)), // new, tail
            ((0, 0), None),         // clear first
            ((50, 3), None),        // clear absent
            ((5, 0), Some(51.0)),   // later edit of same cell wins
        ];
        let mut batch = BTreeMap::new();
        for (key, v) in &edits {
            match v {
                Some(n) => {
                    a.set(Cell::new(key.0, key.1, Value::Number(*n)));
                    batch.insert(*key, Some(Cell::new(key.0, key.1, Value::Number(*n))));
                }
                None => {
                    a.clear(key.0, key.1);
                    batch.insert(*key, None);
                }
            }
        }
        b.apply_batch(&mut batch);
        assert_eq!(a.cells, b.cells);
        assert!(batch.is_empty());
    }
}

/// Cell styles through structural edits and their undo (design stage S0). The
/// undo is the executor's: an insert carrying the layout the delete computed.
#[cfg(test)]
mod style_tests {
    use super::*;
    use crate::cell_style::{Font, Style, StyleRun};
    use crate::sheet::Value;

    fn bold() -> Style {
        Style {
            font: Font {
                bold: true,
                ..Font::default()
            },
            ..Style::default()
        }
    }

    fn styled_book() -> Workbook {
        let mut wb = Workbook::default();
        let mut s = Sheet::new("S");
        s.set(Cell::new(0, 0, Value::Number(1.0)));
        s.set(Cell::new(4, 1, Value::Number(2.0)));
        wb.sheets.push(s);
        wb.set_column_style(0, 0, 4, &bold()).unwrap();
        wb.set_row_style(0, 2, 5, &bold()).unwrap();
        wb.set_cell_style(0, 3, 0, &bold()).unwrap();
        wb.set_cell_style(0, 9, 9, &bold()).unwrap();
        wb
    }

    fn delete_then_undo(before: &Workbook, s: Structure) -> Workbook {
        let restore = Workbook::inverse_restore(before, 0, s);
        let layout = Workbook::inverse_layout(before, 0, s);
        let mut wb = before.clone();
        wb.apply_structure(0, s, &[], None).unwrap();
        wb.apply_structure(0, s.inverse(), &restore, layout.as_ref())
            .unwrap();
        wb
    }

    fn delete(axis: Axis, at: u32, count: u32) -> Structure {
        Structure {
            axis,
            delete: true,
            at,
            count,
        }
    }

    #[test]
    fn a_column_delete_cuts_its_runs_and_the_undo_restores_them_exactly() {
        let before = styled_book();
        let bold_xf = before.styles.find(&bold()).unwrap();
        let s = delete(Axis::Column, 2, 2);
        let mut after = before.clone();
        // The delete itself carries no layout; only its undo does.
        after.apply_structure(0, s, &[], None).unwrap();
        // Columns 0..=4 lose columns 2 and 3; the part past them moves to 2..=2,
        // and the two pieces are one run again.
        assert_eq!(
            after.sheets[0].column_styles,
            vec![StyleRun {
                first: 0,
                last: 2,
                xf: bold_xf
            }]
        );
        // Rows are not touched by a column delete.
        assert_eq!(after.sheets[0].row_styles, before.sheets[0].row_styles);
        let undone = delete_then_undo(&before, s);
        assert_eq!(
            undone.sheets[0].column_styles,
            before.sheets[0].column_styles
        );
        assert_eq!(undone.sheets[0].row_styles, before.sheets[0].row_styles);
        assert_eq!(undone.sheets[0].cells, before.sheets[0].cells);
    }

    #[test]
    fn a_row_delete_takes_its_styled_cells_and_the_undo_gives_them_back() {
        let before = styled_book();
        let s = delete(Axis::Row, 3, 2);
        let bold_xf = before.styles.find(&bold()).unwrap();
        let mut after = before.clone();
        after.apply_structure(0, s, &[], None).unwrap();
        // The row run 2..=5 loses rows 3 and 4 and keeps 2 and 5, now 2..=3.
        assert_eq!(
            after.sheets[0].row_styles,
            vec![StyleRun {
                first: 2,
                last: 3,
                xf: bold_xf
            }]
        );
        // The style-only cell in row 3 was deleted with its row.
        assert!(after.sheets[0].cell(3, 0).is_none());
        let undone = delete_then_undo(&before, s);
        assert_eq!(undone.sheets[0].row_styles, before.sheets[0].row_styles);
        assert_eq!(undone.sheets[0].cells, before.sheets[0].cells);
        assert_eq!(undone.sheets[0].cell_style(3, 0), bold_xf);
    }

    #[test]
    fn an_insert_undone_by_its_delete_gives_back_the_same_runs() {
        let before = styled_book();
        let mut wb = before.clone();
        wb.insert_rows(0, 3, 2).unwrap();
        wb.insert_columns(0, 2, 1).unwrap();
        // Undo in the executor's order: the inverse of each insert is a delete.
        wb.apply_structure(0, delete(Axis::Column, 2, 1), &[], None)
            .unwrap();
        wb.apply_structure(0, delete(Axis::Row, 3, 2), &[], None)
            .unwrap();
        assert_eq!(wb.sheets[0].row_styles, before.sheets[0].row_styles);
        assert_eq!(wb.sheets[0].column_styles, before.sheets[0].column_styles);
    }

    /// Design stage S4: the table indices stay in memory, and the runs travel by
    /// value as `style_runs`. A layout read back has the looks, and resolving it
    /// interns them to the same runs.
    #[test]
    fn a_layout_carries_its_runs_by_value_and_not_their_indices() {
        let before = styled_book();
        let s = delete(Axis::Row, 3, 2);
        let layout = Workbook::inverse_layout(&before, 0, s).unwrap();
        assert_eq!(layout.runs, Some(before.sheets[0].row_styles.clone()));
        let json = serde_json::to_string(&layout).unwrap();
        assert!(json.contains("style_runs"), "{json}");
        assert!(!json.contains("\"runs\""), "{json}");
        let read: StructureLayout = serde_json::from_str(&json).unwrap();
        assert_eq!(read.runs, None);
        let mut table = before.styles.clone();
        let resolved = read.resolved(&mut table).unwrap();
        assert_eq!(resolved.runs, layout.runs);
    }

    #[test]
    fn an_unstyled_delete_has_the_same_layout_it_always_had() {
        let mut before = Workbook::default();
        let mut sheet = Sheet::new("S");
        sheet.set(Cell::new(1, 0, Value::Number(1.0)));
        before.sheets.push(sheet);
        let s = delete(Axis::Row, 1, 1);
        let layout = Workbook::inverse_layout(&before, 0, s).unwrap();
        assert_eq!(layout.runs, Some(Vec::new()));
        let json = serde_json::to_string(&layout).unwrap();
        assert_eq!(
            json,
            serde_json::to_string(&StructureLayout {
                runs: None,
                style_runs: None,
                ..layout.clone()
            })
            .unwrap()
        );
    }
}
