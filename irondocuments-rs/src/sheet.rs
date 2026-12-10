// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spreadsheet model.
//!
//! Every spreadsheet this crate could previously read was flattened into a
//! [`Table`](crate::doc::Table) of strings: enough to print, useless to compute
//! with. A cell holding `=SUM(B2:B9)` arrived as the text `1783.5`, and the
//! question "what does this number depend on?" had no answer left in the file.
//!
//! This model keeps the three things that flattening destroys:
//!
//! - **The type.** A cell is a number, a string, a boolean or an error, not a
//!   rendering of one. `42` and `"42"` are different cells, and only the first
//!   can be summed.
//! - **The formula.** Both the expression and its cached result are stored, so
//!   a reader that cannot evaluate still shows the right value, and one that
//!   can knows what to recompute.
//! - **The address.** Cells carry their `(row, column)` rather than their
//!   position in a dense array, so a sheet with one cell at `ZZ10000` costs one
//!   cell rather than ten million.
//!
//! # Sparse, sorted, chunked
//!
//! `Sheet::cells` is sorted by `(row, column)` and stored as a row-aligned
//! chunked B-tree leaf array ([`CellStore`]). Every row stays contiguous inside
//! one chunk, chunks split on row boundaries around 512 cells, and each chunk
//! caches its formula count and non-style-only extent. Lookup is a two-level
//! binary search (O(log chunks + log 512)), scattered writes move at most one
//! chunk instead of the whole sheet, `formulas()` skips chunks with no formulas,
//! `extent()` scans chunk headers instead of every cell, and iteration yields
//! cells in exact `(row, column)` reading order.

use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Import notes kept per workbook. A reader drops any further note, so a file
/// that loses something in every cell cannot grow the notes without limit.
pub const MAX_IMPORT_NOTES: usize = 256;

/// The kinds of loss the spreadsheet readers share, as [`ImportNotes::add`] takes
/// them. One constant per kind keeps a loss worded the same whichever format it
/// came from, and keeps the notes of one sheet grouped under one line.
pub mod loss {
    pub const CONDITIONAL_FORMAT: &str = "conditional-format rules not imported";
    pub const VALIDATION: &str = "data-validation rules not imported";
    pub const COMMENTS: &str = "cell comments not imported";
    pub const DRAWINGS: &str = "drawing objects (pictures, charts, shapes) not imported";
    pub const TABLES: &str = "tables kept as cell ranges, not as tables";
    pub const PIVOTS: &str = "pivot tables kept as cached values";
    pub const AUTOFILTER: &str = "autofilter ranges not imported";
    pub const PROTECTION: &str = "sheet protection not imported";
    pub const OUTLINE: &str = "rows or columns grouped (outline levels) not imported";
    pub const SPARKLINES: &str = "sparkline groups not imported";
    pub const FREEZE: &str = "frozen panes not imported";
    pub const RICH_TEXT: &str = "rich-text cells kept as plain text";
    pub const ARRAY_CACHED: &str =
        "array formulas kept as cached values; array evaluation is not modelled";
    pub const ARRAY_VALUES: &str = "multi-cell array formulas kept as values";
    pub const GRADIENT_FILL: &str = "gradient fills kept as their first colour";
    pub const PATTERN_FILL: &str = "pattern fills kept by pattern name; the pattern is not drawn";
    pub const DIAGONAL_BORDER: &str = "diagonal cell borders not imported";
    pub const CELL_PROTECTION: &str = "cell protection (locked, hidden) not imported";
    pub const CELL_OPTIONS: &str = "cell options not imported (shrink to fit, reading order, justified last line, quote prefix)";
    pub const FONT_EFFECTS: &str =
        "font effects not imported (shadow, outline, condensed, extended)";
    pub const NAMED_STYLES: &str =
        "named cell styles kept as their looks; the style names are not imported";
    pub const DEFAULT_FONT: &str = "default font face and size not imported";
    pub const STYLE_CAP: &str = "cell formats beyond 65,535 kept as the default";
    pub const RESET_CELLS: &str = "cells reset to the default inside a formatted row or column are not kept (they show the row or column format)";
    /// ODS cell styles beyond the number format (`formats/odf/cell_look.rs`).
    pub const ODS_EFFECTS: &str = "text or cell shadow, outline or relief not imported";
    pub const ODS_ROTATION: &str = "cells with text rotation or direction not imported";
    pub const ODS_FIRST_LINE_INDENT: &str = "cells with a first-line indent not imported";
    pub const ODS_LINE_COLOUR: &str = "cells with an underline colour not imported";
    pub const ODS_APPROXIMATE: &str = "cells with a line or border style drawn approximately";
    pub const ODS_UNREADABLE: &str = "cells with formatting the reader cannot read not imported";
    pub const ODS_EMPTY_CAP: &str = "empty formatted cells beyond the import limit not imported";
    pub const ODS_COVERED: &str = "formatting of cells covered by a merge not imported";
}

/// Import notes, collected so that a loss which repeats collapses into one line.
///
/// A reader calls [`ImportNotes::add`] once per loss, naming the sheet, the
/// kind of loss (in the plural, as it reads when it stands for several) and the
/// cell or name it concerns. Losses of one kind on one sheet share a line: one
/// alone is its full note, several are a count with the first and last place
/// they occurred. The cap of [`MAX_IMPORT_NOTES`] counts those lines, not the
/// losses, so a file that loses something in every cell still gets a bounded
/// list that says how often each thing happened.
#[derive(Debug, Default)]
pub struct ImportNotes {
    groups: Vec<NoteGroup>,
    /// A loss of a new kind arrived after the cap was reached.
    omitted: bool,
}

#[derive(Debug)]
struct NoteGroup {
    sheet: String,
    kind: String,
    count: usize,
    first: String,
    last: String,
    /// The note for a single loss of this kind.
    full: String,
}

impl ImportNotes {
    /// An empty set of notes.
    pub fn new() -> ImportNotes {
        ImportNotes::default()
    }

    /// Record one loss. `sheet` is empty for a workbook-level loss, `kind` is the
    /// plural phrase that groups repeats (`"data-table formulas (PtgTbl) not
    /// read, cached values kept"`), `place` is the cell or name it concerns, and
    /// `full` is the note when this is the only loss of its kind on its sheet.
    pub fn add(&mut self, sheet: &str, kind: &str, place: &str, full: String) {
        if let Some(group) = self
            .groups
            .iter_mut()
            .find(|group| group.sheet == sheet && group.kind == kind)
        {
            group.count += 1;
            group.last = place.to_string();
            return;
        }
        if self.groups.len() >= MAX_IMPORT_NOTES {
            self.omitted = true;
            return;
        }
        self.groups.push(NoteGroup {
            sheet: sheet.to_string(),
            kind: kind.to_string(),
            count: 1,
            first: place.to_string(),
            last: place.to_string(),
            full,
        });
    }

    /// The notes, one line each, in the order their kinds first occurred.
    pub fn into_lines(self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .groups
            .into_iter()
            .map(|group| {
                if group.count == 1 {
                    return group.full;
                }
                let summary = format!(
                    "{} {}; first {}, last {}",
                    group.count, group.kind, group.first, group.last
                );
                match group.sheet.is_empty() {
                    true => summary,
                    false => format!("{}: {summary}", group.sheet),
                }
            })
            .collect();
        if self.omitted {
            lines.push("further import notes omitted".to_string());
        }
        lines
    }
}

/// A workbook: the sheets, plus the names that span them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Workbook {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sheets: Vec<Sheet>,
    /// Workbook- or sheet-scoped names, such as `Tax_Rate` pointing at
    /// `Rates!$B$2`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub defined_names: Vec<DefinedName>,
    /// What an import could not carry across, one line each: a formula kept
    /// as its cached value, a name or sheet left out. Empty when the reader
    /// kept everything it read, which is every format but the ones that say
    /// otherwise here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub import_notes: Vec<String>,
    /// True when date serials count from 1904-01-01 (Mac Excel / OOXML
    /// `date1904="1"` / ODF `null-date="1904-01-01"`) instead of the default
    /// 1900 date system.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub date_1904: bool,
    /// The interned cell looks. Owned here because a look is a workbook
    /// property: two sheets that format alike share one entry. ADF persists it
    /// in a styled workbook (stage S1, `adf::styles`); the JSON forms skip it.
    #[serde(skip)]
    pub styles: crate::cell_style::StyleTable,
}

impl Workbook {
    pub fn sheet_by_name(&self, name: &str) -> Option<&Sheet> {
        self.sheets.iter().find(|sheet| sheet.name == name)
    }

    /// Total cell records across every sheet, style-only cells included: they are
    /// stored in the sorted cell list and persisted, though they hold no content.
    /// The used range (`extent`) is content-based and does not count them.
    pub fn cell_count(&self) -> usize {
        self.sheets.iter().map(|sheet| sheet.cells.len()).sum()
    }
}

/// Centimetres occupied by one character of [`Sheet::column_widths`].
///
/// Column widths are stored in character units, as XLSX states them. OpenDocument
/// states them in physical length, so the ODS writer and reader convert with this
/// one constant: 7 px per character at 96 dpi is 7 / 96 in = 0.1905 cm. A
/// three-decimal `cm` value round-trips to within 0.003 character.
pub const CM_PER_CHAR_UNIT: f64 = 0.1905;

/// Points in one inch. Row heights are stated in points, as XLSX states them.
pub const POINTS_PER_INCH: f64 = 72.0;

/// Centimetres in one inch.
pub const CM_PER_INCH: f64 = 2.54;

/// Centimetres occupied by one point of [`Sheet::row_heights`].
pub const CM_PER_POINT: f64 = CM_PER_INCH / POINTS_PER_INCH;

/// The height of a row that states none in LibreOffice: 0.178 in.
///
/// LibreOffice writes this height on nearly every row, so the ODS reader does
/// not store it. A row at this height and a row with no stated height display
/// the same, and storing it would cost one entry per row of a 1M-row sheet.
pub const DEFAULT_ROW_HEIGHT_POINTS: f64 = 0.178 * POINTS_PER_INCH;

/// How far a stated height may sit from [`DEFAULT_ROW_HEIGHT_POINTS`] and still
/// count as the default. LibreOffice's own rounding of 0.178 in is far inside this.
pub const DEFAULT_ROW_HEIGHT_TOLERANCE_POINTS: f64 = 0.05;

/// Drops trailing unstated rows, so a height vector never ends in a zero.
///
/// An empty vector therefore means no row states a height, and the vector
/// reaches only as far as the last row that does.
pub fn trim_row_heights(heights: &mut Vec<f64>) {
    while heights.last().is_some_and(|height| *height <= 0.0) {
        heights.pop();
    }
}

/// Maximum cells per chunk before splitting on a row boundary.
const CELL_CHUNK_MAX: usize = 512;
/// Minimum cells before attempting to coalesce with the following chunk.
const CELL_CHUNK_MIN: usize = 128;

#[derive(Debug, Clone)]
struct CellChunk {
    cells: Vec<Cell>,
    /// `(row, column)` of `cells.last()`. Always valid because chunks are non-empty.
    max_key: (u32, u32),
    /// Count of cells with `formula.is_some()`.
    formulas: u32,
    /// Count of cells with `!cell.is_style_only()`.
    content_cells: u32,
    /// Maximum `row` among content cells (valid iff `content_cells > 0`).
    max_content_row: u32,
    /// Maximum `column` among content cells (valid iff `content_cells > 0`).
    max_content_col: u32,
}

impl CellChunk {
    fn from_vec(cells: Vec<Cell>) -> CellChunk {
        debug_assert!(!cells.is_empty());
        let mut chunk = CellChunk {
            max_key: (0, 0),
            formulas: 0,
            content_cells: 0,
            max_content_row: 0,
            max_content_col: 0,
            cells,
        };
        chunk.refresh();
        chunk
    }

    fn refresh(&mut self) {
        let last = self.cells.last().expect("CellChunk is never empty");
        self.max_key = (last.row, last.column);
        let mut formulas = 0u32;
        let mut content_cells = 0u32;
        let mut max_content_row = 0u32;
        let mut max_content_col = 0u32;
        for cell in &self.cells {
            if cell.formula.is_some() {
                formulas += 1;
            }
            if !cell.is_style_only() {
                content_cells += 1;
                max_content_row = max_content_row.max(cell.row);
                max_content_col = max_content_col.max(cell.column);
            }
        }
        self.formulas = formulas;
        self.content_cells = content_cells;
        self.max_content_row = max_content_row;
        self.max_content_col = max_content_col;
    }

    #[inline]
    fn record_inserted(&mut self, cell: &Cell) {
        let key = (cell.row, cell.column);
        if key > self.max_key {
            self.max_key = key;
        }
        if cell.formula.is_some() {
            self.formulas += 1;
        }
        if !cell.is_style_only() {
            self.content_cells += 1;
            self.max_content_row = self.max_content_row.max(cell.row);
            self.max_content_col = self.max_content_col.max(cell.column);
        }
    }

    /// Split on the row boundary closest to the midpoint when this chunk holds
    /// more than [`CELL_CHUNK_MAX`] cells across at least two distinct rows.
    fn try_split(&mut self) -> Option<CellChunk> {
        let len = self.cells.len();
        if len <= CELL_CHUNK_MAX {
            return None;
        }
        let mid = len / 2;
        let mid_row = self.cells[mid].row;
        let mut right = mid + 1;
        while right < len && self.cells[right].row == mid_row {
            right += 1;
        }
        let mut left = mid;
        while left > 0 && self.cells[left - 1].row == mid_row {
            left -= 1;
        }
        let split_at = match (left > 0, right < len) {
            (true, true) => {
                if mid - left <= right - mid {
                    left
                } else {
                    right
                }
            }
            (true, false) => left,
            (false, true) => right,
            (false, false) => return None,
        };
        let tail = self.cells.split_off(split_at);
        self.refresh();
        Some(CellChunk::from_vec(tail))
    }
}

/// Sparse, sorted, row-aligned chunked store for a worksheet's cells.
///
/// Serializes and deserializes as a flat JSON array of [`Cell`] records in
/// ascending `(row, column)` order, identical to `Vec<Cell>`.
#[derive(Debug, Clone, Default)]
pub struct CellStore {
    chunks: Vec<CellChunk>,
    len: usize,
}

impl CellStore {
    pub fn new() -> CellStore {
        CellStore::default()
    }

    /// Build from an iterator already sorted strictly ascending by `(row, column)`.
    pub fn from_sorted(iter: impl IntoIterator<Item = Cell>) -> CellStore {
        let mut store = CellStore::new();
        let mut current: Vec<Cell> = Vec::new();
        for cell in iter {
            if current.len() >= CELL_CHUNK_MAX
                && current.last().is_some_and(|last| last.row != cell.row)
            {
                let chunk = CellChunk::from_vec(std::mem::take(&mut current));
                store.len += chunk.cells.len();
                store.chunks.push(chunk);
            }
            current.push(cell);
        }
        if !current.is_empty() {
            let chunk = CellChunk::from_vec(current);
            store.len += chunk.cells.len();
            store.chunks.push(chunk);
        }
        store
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Number of internal chunks (useful for diagnostics and tests).
    #[inline]
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    pub fn clear(&mut self) {
        self.chunks.clear();
        self.len = 0;
    }

    pub fn first(&self) -> Option<&Cell> {
        self.chunks.first().and_then(|c| c.cells.first())
    }

    pub fn last(&self) -> Option<&Cell> {
        self.chunks.last().and_then(|c| c.cells.last())
    }

    /// Cell at positional index `index` in `(row, column)` order.
    pub fn get(&self, mut index: usize) -> Option<&Cell> {
        if index >= self.len {
            return None;
        }
        for chunk in &self.chunks {
            if index < chunk.cells.len() {
                return Some(&chunk.cells[index]);
            }
            index -= chunk.cells.len();
        }
        None
    }

    /// Whether cells are in strictly ascending `(row, column)` order with no duplicates.
    pub fn is_strictly_sorted(&self) -> bool {
        let mut prev: Option<(u32, u32)> = None;
        for cell in self.iter() {
            let key = (cell.row, cell.column);
            if prev.is_some_and(|p| p >= key) {
                return false;
            }
            prev = Some(key);
        }
        true
    }

    /// Look up the cell at `(row, column)`.
    pub fn get_at(&self, row: u32, column: u32) -> Option<&Cell> {
        let idx = self.chunks.partition_point(|c| c.max_key.0 < row);
        let chunk = self.chunks.get(idx)?;
        chunk
            .cells
            .binary_search_by_key(&(row, column), |cell| (cell.row, cell.column))
            .ok()
            .map(|at| &chunk.cells[at])
    }

    /// Append or insert/replace a cell while keeping `(row, column)` order and
    /// the row-boundary chunk invariant.
    pub fn upsert(&mut self, cell: Cell) {
        let key = (cell.row, cell.column);
        // Fast path: strictly increasing append (importers, builders).
        if let Some(last_chunk) = self.chunks.last_mut() {
            if last_chunk.max_key < key {
                if last_chunk.cells.len() >= CELL_CHUNK_MAX && last_chunk.max_key.0 != cell.row {
                    let mut cells = Vec::with_capacity(CELL_CHUNK_MAX);
                    cells.push(cell);
                    self.chunks.push(CellChunk::from_vec(cells));
                } else {
                    last_chunk.record_inserted(&cell);
                    last_chunk.cells.push(cell);
                }
                self.len += 1;
                return;
            }
        } else {
            let mut cells = Vec::with_capacity(CELL_CHUNK_MAX.min(64));
            cells.push(cell);
            self.chunks.push(CellChunk::from_vec(cells));
            self.len = 1;
            return;
        }

        let idx = self.chunks.partition_point(|c| c.max_key.0 < cell.row);
        if idx == self.chunks.len() {
            let last_chunk = self.chunks.last_mut().expect("non-empty chunks");
            if last_chunk.cells.len() >= CELL_CHUNK_MAX && last_chunk.max_key.0 != cell.row {
                self.chunks.push(CellChunk::from_vec(vec![cell]));
            } else {
                last_chunk.record_inserted(&cell);
                last_chunk.cells.push(cell);
            }
            self.len += 1;
            return;
        }

        let chunk = &mut self.chunks[idx];
        match chunk
            .cells
            .binary_search_by_key(&key, |c| (c.row, c.column))
        {
            Ok(at) => {
                let prev = &chunk.cells[at];
                let meta_changed = prev.formula.is_some() != cell.formula.is_some()
                    || prev.is_style_only() != cell.is_style_only();
                chunk.cells[at] = cell;
                if meta_changed {
                    chunk.refresh();
                }
            }
            Err(at) => {
                chunk.record_inserted(&cell);
                chunk.cells.insert(at, cell);
                self.len += 1;
                if let Some(right) = chunk.try_split() {
                    self.chunks.insert(idx + 1, right);
                }
            }
        }
    }

    /// Alias for [`CellStore::upsert`] for sorted builders.
    #[inline]
    pub fn push(&mut self, cell: Cell) {
        self.upsert(cell);
    }

    /// Remove and return the cell at `(row, column)`, if present.
    pub fn remove_at_key(&mut self, row: u32, column: u32) -> Option<Cell> {
        let idx = self.chunks.partition_point(|c| c.max_key.0 < row);
        let chunk = self.chunks.get_mut(idx)?;
        let at = chunk
            .cells
            .binary_search_by_key(&(row, column), |c| (c.row, c.column))
            .ok()?;
        let removed = chunk.cells.remove(at);
        self.len -= 1;
        if chunk.cells.is_empty() {
            self.chunks.remove(idx);
        } else {
            chunk.refresh();
            if self.chunks[idx].cells.len() < CELL_CHUNK_MIN
                && idx + 1 < self.chunks.len()
                && self.chunks[idx].cells.len() + self.chunks[idx + 1].cells.len() <= CELL_CHUNK_MAX
            {
                let next = self.chunks.remove(idx + 1);
                self.chunks[idx].cells.extend(next.cells);
                self.chunks[idx].refresh();
            }
        }
        Some(removed)
    }

    /// Remove and return the first cell in `(row, column)` order.
    pub fn pop_first(&mut self) -> Option<Cell> {
        let first = self.chunks.first_mut()?;
        let cell = first.cells.remove(0);
        self.len -= 1;
        if first.cells.is_empty() {
            self.chunks.remove(0);
        } else {
            first.refresh();
        }
        Some(cell)
    }

    /// Update the value of an existing cell at `(row, column)` in place.
    /// Returns `true` if the cell existed.
    pub fn set_value_at(&mut self, row: u32, column: u32, value: Value) -> bool {
        let idx = self.chunks.partition_point(|c| c.max_key.0 < row);
        let Some(chunk) = self.chunks.get_mut(idx) else {
            return false;
        };
        let Ok(at) = chunk
            .cells
            .binary_search_by_key(&(row, column), |c| (c.row, c.column))
        else {
            return false;
        };
        let was_style_only = chunk.cells[at].is_style_only();
        chunk.cells[at].value = value;
        if was_style_only != chunk.cells[at].is_style_only() {
            chunk.refresh();
        }
        true
    }

    /// Update the style index of an existing cell at `(row, column)` in place.
    /// Returns `true` if the cell existed.
    pub fn set_style_at(&mut self, row: u32, column: u32, xf: u32) -> bool {
        let idx = self.chunks.partition_point(|c| c.max_key.0 < row);
        let Some(chunk) = self.chunks.get_mut(idx) else {
            return false;
        };
        let Ok(at) = chunk
            .cells
            .binary_search_by_key(&(row, column), |c| (c.row, c.column))
        else {
            return false;
        };
        let was_style_only = chunk.cells[at].is_style_only();
        chunk.cells[at].style = xf;
        if was_style_only != chunk.cells[at].is_style_only() {
            chunk.refresh();
        }
        true
    }

    /// Apply sorted, non-overlapping `(first_cell_index, length, xf)` runs
    /// decoded from ADF style chunks in a single pass over chunks.
    pub fn apply_style_runs(&mut self, runs: &[(u32, u32, u32)]) {
        if runs.is_empty() || self.chunks.is_empty() {
            return;
        }
        let mut run_idx = 0usize;
        let mut chunk_start = 0usize;
        for chunk in &mut self.chunks {
            let chunk_end = chunk_start + chunk.cells.len();
            let mut touched = false;
            while run_idx < runs.len() {
                let (first, length, xf) = runs[run_idx];
                let run_start = first as usize;
                let run_end = run_start + length as usize;
                if run_end <= chunk_start {
                    run_idx += 1;
                    continue;
                }
                if run_start >= chunk_end {
                    break;
                }
                let lo = run_start.saturating_sub(chunk_start);
                let hi = run_end.min(chunk_end) - chunk_start;
                for cell in &mut chunk.cells[lo..hi] {
                    cell.style = xf;
                }
                touched = true;
                if run_end <= chunk_end {
                    run_idx += 1;
                } else {
                    break;
                }
            }
            if touched {
                chunk.refresh();
            }
            chunk_start = chunk_end;
            if run_idx >= runs.len() {
                break;
            }
        }
    }

    /// Mutate every cell that carries a formula, skipping chunks with no formulas.
    /// The callback must not change `cell.row` or `cell.column`.
    pub fn for_each_formula_mut(&mut self, mut f: impl FnMut(&mut Cell)) {
        for chunk in &mut self.chunks {
            if chunk.formulas == 0 {
                continue;
            }
            for cell in &mut chunk.cells {
                if cell.formula.is_some() {
                    f(cell);
                }
            }
            chunk.refresh();
        }
    }

    /// Mutate every cell in place without changing `(row, column)` ordering.
    pub fn for_each_mut(&mut self, mut f: impl FnMut(&mut Cell)) {
        for chunk in &mut self.chunks {
            for cell in &mut chunk.cells {
                f(cell);
            }
            chunk.refresh();
        }
    }

    /// Retain only cells matching `pred`.
    pub fn retain(&mut self, mut pred: impl FnMut(&Cell) -> bool) {
        let mut new_len = 0usize;
        self.chunks.retain_mut(|chunk| {
            let before = chunk.cells.len();
            chunk.cells.retain(&mut pred);
            if chunk.cells.is_empty() {
                return false;
            }
            if chunk.cells.len() != before {
                chunk.refresh();
            }
            new_len += chunk.cells.len();
            true
        });
        self.len = new_len;
    }

    /// Contiguous slice of cells in `row`, or empty if `row` has no cells.
    pub fn row_slice(&self, row: u32) -> &[Cell] {
        let idx = self.chunks.partition_point(|c| c.max_key.0 < row);
        let Some(chunk) = self.chunks.get(idx) else {
            return &[];
        };
        let start = chunk.cells.partition_point(|c| c.row < row);
        if start >= chunk.cells.len() || chunk.cells[start].row != row {
            return &[];
        }
        let end = start + chunk.cells[start..].partition_point(|c| c.row == row);
        &chunk.cells[start..end]
    }

    /// Cells whose row lies in `first_row..=last_row`, in ascending `(row, column)`
    /// order. Supports reverse iteration via [`DoubleEndedIterator`].
    pub fn range_rows(&self, first_row: u32, last_row: u32) -> RowRangeIter<'_> {
        if first_row > last_row || self.chunks.is_empty() {
            return RowRangeIter::empty();
        }
        let first_chunk = self.chunks.partition_point(|c| c.max_key.0 < first_row);
        if first_chunk >= self.chunks.len() {
            return RowRangeIter::empty();
        }
        let last_chunk_excl = self.chunks.partition_point(|c| c.cells[0].row <= last_row);
        if first_chunk >= last_chunk_excl {
            return RowRangeIter::empty();
        }
        if first_chunk + 1 == last_chunk_excl {
            let cells = &self.chunks[first_chunk].cells;
            let lo = cells.partition_point(|c| c.row < first_row);
            let hi = cells.partition_point(|c| c.row <= last_row);
            RowRangeIter {
                front: &cells[lo..hi],
                middle: &[],
                back: &[],
            }
        } else {
            let first = &self.chunks[first_chunk].cells;
            let lo = first.partition_point(|c| c.row < first_row);
            let last = &self.chunks[last_chunk_excl - 1].cells;
            let hi = last.partition_point(|c| c.row <= last_row);
            RowRangeIter {
                front: &first[lo..],
                middle: &self.chunks[first_chunk + 1..last_chunk_excl - 1],
                back: &last[..hi],
            }
        }
    }

    /// Iterate over all cells in ascending `(row, column)` order.
    pub fn iter(&self) -> CellIter<'_> {
        match self.chunks.as_slice() {
            [] => CellIter {
                front: &[],
                middle: &[],
                back: &[],
                remaining: 0,
            },
            [only] => CellIter {
                front: &only.cells,
                middle: &[],
                back: &[],
                remaining: self.len,
            },
            [first, rest @ .., last] => CellIter {
                front: &first.cells,
                middle: rest,
                back: &last.cells,
                remaining: self.len,
            },
        }
    }

    /// Cells carrying a formula, skipping chunks with no formulas.
    pub fn formulas(&self) -> impl Iterator<Item = &Cell> {
        self.chunks
            .iter()
            .filter(|chunk| chunk.formulas > 0)
            .flat_map(|chunk| chunk.cells.iter().filter(|cell| cell.formula.is_some()))
    }

    /// Content extent `(rows, columns)` computed from chunk headers in O(chunks).
    pub fn extent(&self) -> (u32, u32) {
        let mut rows = 0u32;
        let mut columns = 0u32;
        for chunk in &self.chunks {
            if chunk.content_cells > 0 {
                rows = rows.max(chunk.max_content_row + 1);
                columns = columns.max(chunk.max_content_col + 1);
            }
        }
        (rows, columns)
    }

    /// Apply many set (`Some`) and clear (`None`) edits. Uses sparse chunk
    /// updates when `edits` is small relative to `self.len()`, and a single
    /// linear merge pass for dense batches.
    pub fn apply_batch(
        &mut self,
        edits: &mut std::collections::BTreeMap<(u32, u32), Option<Cell>>,
    ) {
        if edits.is_empty() {
            return;
        }
        if edits.len().saturating_mul(8) < self.len {
            for ((row, column), edit) in std::mem::take(edits) {
                match edit {
                    Some(cell) => self.upsert(cell),
                    None => {
                        self.remove_at_key(row, column);
                    }
                }
            }
            return;
        }
        let old = std::mem::take(self);
        let mut pending = std::mem::take(edits).into_iter().peekable();
        let mut merged = Vec::with_capacity(old.len() + pending.len());
        for cell in old {
            let key = (cell.row, cell.column);
            while let Some((_, edit)) = pending.next_if(|(k, _)| *k < key) {
                if let Some(new) = edit {
                    merged.push(new);
                }
            }
            match pending.next_if(|(k, _)| *k == key) {
                Some((_, Some(new))) => merged.push(new),
                Some((_, None)) => {}
                None => merged.push(cell),
            }
        }
        merged.extend(pending.filter_map(|(_, edit)| edit));
        *self = CellStore::from_sorted(merged);
    }
}

impl PartialEq for CellStore {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.iter().eq(other.iter())
    }
}

impl std::ops::Index<usize> for CellStore {
    type Output = Cell;

    fn index(&self, index: usize) -> &Self::Output {
        self.get(index).expect("cell index out of bounds")
    }
}

impl From<Vec<Cell>> for CellStore {
    fn from(cells: Vec<Cell>) -> CellStore {
        CellStore::from_sorted(cells)
    }
}

impl FromIterator<Cell> for CellStore {
    fn from_iter<T: IntoIterator<Item = Cell>>(iter: T) -> CellStore {
        let mut store = CellStore::new();
        for cell in iter {
            store.upsert(cell);
        }
        store
    }
}

impl Serialize for CellStore {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.len))?;
        for cell in self.iter() {
            seq.serialize_element(cell)?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for CellStore {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct CellStoreVisitor;
        impl<'de> serde::de::Visitor<'de> for CellStoreVisitor {
            type Value = CellStore;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a sequence of worksheet cells")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<CellStore, A::Error> {
                let mut store = CellStore::new();
                while let Some(cell) = seq.next_element::<Cell>()? {
                    store.upsert(cell);
                }
                Ok(store)
            }
        }
        deserializer.deserialize_seq(CellStoreVisitor)
    }
}

/// Forward/backward iterator over all cells in a [`CellStore`].
pub struct CellIter<'a> {
    front: &'a [Cell],
    middle: &'a [CellChunk],
    back: &'a [Cell],
    remaining: usize,
}

impl<'a> Iterator for CellIter<'a> {
    type Item = &'a Cell;

    #[inline]
    fn next(&mut self) -> Option<&'a Cell> {
        loop {
            if let Some((cell, rest)) = self.front.split_first() {
                self.front = rest;
                self.remaining -= 1;
                return Some(cell);
            }
            if let Some((chunk, rest)) = self.middle.split_first() {
                self.middle = rest;
                self.front = &chunk.cells;
                continue;
            }
            if let Some((cell, rest)) = self.back.split_first() {
                self.back = rest;
                self.remaining -= 1;
                return Some(cell);
            }
            return None;
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl<'a> DoubleEndedIterator for CellIter<'a> {
    #[inline]
    fn next_back(&mut self) -> Option<&'a Cell> {
        loop {
            if let Some((cell, rest)) = self.back.split_last() {
                self.back = rest;
                self.remaining -= 1;
                return Some(cell);
            }
            if let Some((chunk, rest)) = self.middle.split_last() {
                self.middle = rest;
                self.back = &chunk.cells;
                continue;
            }
            if let Some((cell, rest)) = self.front.split_last() {
                self.front = rest;
                self.remaining -= 1;
                return Some(cell);
            }
            return None;
        }
    }
}

impl ExactSizeIterator for CellIter<'_> {
    #[inline]
    fn len(&self) -> usize {
        self.remaining
    }
}

/// Forward/backward iterator over cells inside a row range in a [`CellStore`].
pub struct RowRangeIter<'a> {
    front: &'a [Cell],
    middle: &'a [CellChunk],
    back: &'a [Cell],
}

impl<'a> RowRangeIter<'a> {
    fn empty() -> RowRangeIter<'a> {
        RowRangeIter {
            front: &[],
            middle: &[],
            back: &[],
        }
    }
}

impl<'a> Iterator for RowRangeIter<'a> {
    type Item = &'a Cell;

    #[inline]
    fn next(&mut self) -> Option<&'a Cell> {
        loop {
            if let Some((cell, rest)) = self.front.split_first() {
                self.front = rest;
                return Some(cell);
            }
            if let Some((chunk, rest)) = self.middle.split_first() {
                self.middle = rest;
                self.front = &chunk.cells;
                continue;
            }
            if let Some((cell, rest)) = self.back.split_first() {
                self.back = rest;
                return Some(cell);
            }
            return None;
        }
    }
}

impl<'a> DoubleEndedIterator for RowRangeIter<'a> {
    #[inline]
    fn next_back(&mut self) -> Option<&'a Cell> {
        loop {
            if let Some((cell, rest)) = self.back.split_last() {
                self.back = rest;
                return Some(cell);
            }
            if let Some((chunk, rest)) = self.middle.split_last() {
                self.middle = rest;
                self.back = &chunk.cells;
                continue;
            }
            if let Some((cell, rest)) = self.front.split_last() {
                self.front = rest;
                return Some(cell);
            }
            return None;
        }
    }
}

/// Owning iterator over a [`CellStore`].
pub struct CellIntoIter {
    chunks: std::vec::IntoIter<CellChunk>,
    current: std::vec::IntoIter<Cell>,
    remaining: usize,
}

impl Iterator for CellIntoIter {
    type Item = Cell;

    #[inline]
    fn next(&mut self) -> Option<Cell> {
        loop {
            if let Some(cell) = self.current.next() {
                self.remaining -= 1;
                return Some(cell);
            }
            let chunk = self.chunks.next()?;
            self.current = chunk.cells.into_iter();
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl ExactSizeIterator for CellIntoIter {
    #[inline]
    fn len(&self) -> usize {
        self.remaining
    }
}

impl IntoIterator for CellStore {
    type Item = Cell;
    type IntoIter = CellIntoIter;

    fn into_iter(self) -> CellIntoIter {
        CellIntoIter {
            chunks: self.chunks.into_iter(),
            current: Vec::new().into_iter(),
            remaining: self.len,
        }
    }
}

impl<'a> IntoIterator for &'a CellStore {
    type Item = &'a Cell;
    type IntoIter = CellIter<'a>;

    fn into_iter(self) -> CellIter<'a> {
        self.iter()
    }
}

/// One worksheet.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sheet {
    pub name: String,
    /// Non-empty cells, sorted by `(row, column)` in a chunked store. See the module docs.
    #[serde(default, skip_serializing_if = "CellStore::is_empty")]
    pub cells: CellStore,
    /// Merged regions. A merge is a property of the sheet rather than of its
    /// anchor cell, because the cells it covers still exist and still hold
    /// values that a reader must not attribute to the anchor.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merges: Vec<Range>,
    /// Column widths in characters, where the source states them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub column_widths: Vec<f64>,
    /// Row heights in points, by row index, where the source states them.
    ///
    /// `0` means no height is stated. The vector is empty when no row states
    /// one, and otherwise ends at the last row that does (see
    /// [`trim_row_heights`]), so a sheet with no heights costs nothing here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub row_heights: Vec<f64>,
    /// Rows and columns frozen at the top-left, as `(rows, columns)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen: Option<(u32, u32)>,
    /// The author hid this sheet.
    ///
    /// Hidden content is *kept* here and dropped by [`Sheet::to_section`]
    /// instead. This is a format rather than an extraction: silently losing a
    /// hidden sheet would corrupt a workbook on the way through, while
    /// surfacing its text would show a reader what the author chose to
    /// conceal. Storing it and filtering the view does neither.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// Rows the author hid, by index.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_rows: Vec<u32>,
    /// Columns the author hid, by index.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_columns: Vec<u32>,
    /// Style runs over whole rows, sorted and disjoint (see `cell_style.rs`).
    /// ADF persists it in a styled workbook (stage S1); the JSON forms skip it.
    #[serde(skip)]
    pub row_styles: Vec<crate::cell_style::StyleRun>,
    /// Style runs over whole columns. As for rows, persisted in ADF (stage S1).
    #[serde(skip)]
    pub column_styles: Vec<crate::cell_style::StyleRun>,
}

impl Sheet {
    pub fn new(name: impl Into<String>) -> Sheet {
        Sheet {
            name: name.into(),
            ..Sheet::default()
        }
    }

    /// The cell at `(row, column)`, if it holds anything.
    pub fn cell(&self, row: u32, column: u32) -> Option<&Cell> {
        self.cells.get_at(row, column)
    }

    /// Insert or replace a cell, keeping `cells` sorted.
    ///
    /// Importers append in reading order, which is O(1) amortized; scattered
    /// writes touch only a single row-aligned chunk instead of moving the whole
    /// sheet.
    pub fn set(&mut self, cell: Cell) {
        self.cells.upsert(cell);
    }

    /// Apply many set (`Some`) and clear (`None`) edits.
    pub fn apply_batch(
        &mut self,
        edits: &mut std::collections::BTreeMap<(u32, u32), Option<Cell>>,
    ) {
        self.cells.apply_batch(edits);
    }

    /// Remove a cell completely, including its formula and formatting.
    pub fn clear(&mut self, row: u32, column: u32) -> Option<Cell> {
        self.cells.remove_at_key(row, column)
    }

    /// The extent of the used range, as `(rows, columns)`. Both are exclusive
    /// upper bounds, so an empty sheet is `(0, 0)`.
    ///
    /// A style-only cell (see `cell_style.rs`) does not count: formatting an
    /// empty cell does not make the sheet longer.
    pub fn extent(&self) -> (u32, u32) {
        self.cells.extent()
    }

    /// Contiguous slice of cells stored in `row` (including style-only cells).
    pub fn row_slice(&self, row: u32) -> &[Cell] {
        self.cells.row_slice(row)
    }

    /// The used rows, each as the slice of cells it holds. Rows with no cells
    /// are not yielded — a sheet is sparse in rows as well as in columns. A row
    /// holding only style-only cells is not used, so it is not yielded either.
    pub fn rows(&self) -> impl Iterator<Item = (u32, &[Cell])> {
        let mut chunk_idx = 0usize;
        let mut at = 0usize;
        std::iter::from_fn(move || {
            loop {
                let chunk = self.cells.chunks.get(chunk_idx)?;
                if at >= chunk.cells.len() {
                    chunk_idx += 1;
                    at = 0;
                    continue;
                }
                let row = chunk.cells[at].row;
                let start = at;
                while chunk.cells.get(at).is_some_and(|cell| cell.row == row) {
                    at += 1;
                }
                let cells = &chunk.cells[start..at];
                if cells.iter().all(Cell::is_style_only) {
                    continue;
                }
                return Some((row, cells));
            }
        })
    }

    /// Cells holding a formula, in reading order.
    pub fn formulas(&self) -> impl Iterator<Item = &Cell> {
        self.cells.formulas()
    }
}

/// The text of one row, as the retrieval index and the provenance table both
/// see it.
///
/// One definition rather than two: the index stores this text and the
/// provenance row stores its hash, so if the two ever disagreed every citation
/// out of a spreadsheet would fail to verify.
pub fn row_text(cells: &[Cell]) -> String {
    let mut text = String::new();
    for cell in cells {
        let value = cell.value.to_exact_text();
        if value.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&value);
    }
    text
}

/// One cell: where it is, what it holds, and how it got there.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Cell {
    /// Zero-based row.
    pub row: u32,
    /// Zero-based column.
    pub column: u32,
    pub value: Value,
    /// The formula source without its leading `=`, when the cell is computed.
    /// The cached result stays in `value`, so a reader that does not evaluate
    /// still shows what the author saw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
    /// The number-format code, such as `0.00` or `yyyy-mm-dd`. Kept because it
    /// is the only thing that distinguishes a date from the number it is
    /// stored as.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    /// Index into the workbook's [`StyleTable`](crate::cell_style::StyleTable);
    /// `0` is the default look. ADF persists it in a styled workbook (stage S1);
    /// the JSON forms skip it. A style-only cell is an empty record in ADF.
    /// See `cell_style.rs`.
    #[serde(skip)]
    pub style: u32,
}

impl Cell {
    /// A cell holding a literal value.
    pub fn new(row: u32, column: u32, value: Value) -> Cell {
        Cell {
            row,
            column,
            value,
            ..Cell::default()
        }
    }

    /// A computed cell: the expression and the result the source cached for it.
    pub fn computed(row: u32, column: u32, formula: impl Into<String>, cached: Value) -> Cell {
        Cell {
            row,
            column,
            value: cached,
            formula: Some(formula.into()),
            ..Cell::default()
        }
    }

    /// This cell's A1 reference, such as `B7`.
    pub fn reference(&self) -> String {
        a1(self.row, self.column)
    }
}

/// What a cell holds.
///
/// Adjacently tagged so the JSON an agent reads says which of these it got —
/// `{"type":"number","value":42}` rather than a bare `42` that could equally
/// have been text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "lowercase")]
pub enum Value {
    /// Present but empty: a cell that carries a format or a merge, no content.
    #[default]
    Empty,
    Number(f64),
    Text(String),
    Bool(bool),
    /// A spreadsheet error, which is a value in its own right: it propagates
    /// through formulas and must survive a round trip.
    Error(CellError),
}

impl Value {
    /// How the cell reads to a human, ignoring number formatting: a number in
    /// General form, to fifteen significant digits (see `formats::format_number`).
    pub fn to_text(&self) -> String {
        match self {
            Value::Empty => String::new(),
            Value::Number(number) => crate::formats::format_number(*number),
            Value::Text(text) => text.clone(),
            Value::Bool(true) => "TRUE".to_string(),
            Value::Bool(false) => "FALSE".to_string(),
            Value::Error(error) => error.code().to_string(),
        }
    }

    /// The same, except that a number is the shortest text that reads back as
    /// the same `f64`. For the index and the provenance hash, which must not
    /// change when the display rounds.
    pub fn to_exact_text(&self) -> String {
        match self {
            Value::Number(number) => crate::formats::format_number_exact(*number),
            other => other.to_text(),
        }
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Value::Empty)
    }

    /// The number this cell contributes to a sum; `None` for anything that is
    /// not a number, which is what keeps text out of arithmetic.
    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Number(number) => Some(*number),
            _ => None,
        }
    }
}

/// The seven spreadsheet errors, which are identical across Excel, OpenDocument
/// and Google Sheets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CellError {
    /// Division by zero.
    Div0,
    /// A lookup found nothing.
    NotAvailable,
    /// An unrecognised name.
    Name,
    /// An empty intersection of two ranges.
    Null,
    /// A number too large, or undefined for the operation.
    Num,
    /// A reference to a cell that no longer exists.
    Ref,
    /// An operand of the wrong type.
    Value,
}

impl CellError {
    pub fn code(self) -> &'static str {
        match self {
            CellError::Div0 => "#DIV/0!",
            CellError::NotAvailable => "#N/A",
            CellError::Name => "#NAME?",
            CellError::Null => "#NULL!",
            CellError::Num => "#NUM!",
            CellError::Ref => "#REF!",
            CellError::Value => "#VALUE!",
        }
    }

    /// Parse the code a file stores. Unknown codes are not guessed at: a cell
    /// whose error this build does not know is better kept as text than
    /// silently turned into the wrong error.
    pub fn from_code(code: &str) -> Option<CellError> {
        match code.trim().to_ascii_uppercase().as_str() {
            "#DIV/0!" => Some(CellError::Div0),
            "#N/A" => Some(CellError::NotAvailable),
            "#NAME?" => Some(CellError::Name),
            "#NULL!" => Some(CellError::Null),
            "#NUM!" => Some(CellError::Num),
            "#REF!" => Some(CellError::Ref),
            "#VALUE!" => Some(CellError::Value),
            _ => None,
        }
    }

    pub fn to_u8(self) -> u8 {
        match self {
            CellError::Div0 => 0,
            CellError::NotAvailable => 1,
            CellError::Name => 2,
            CellError::Null => 3,
            CellError::Num => 4,
            CellError::Ref => 5,
            CellError::Value => 6,
        }
    }

    pub fn from_u8(value: u8) -> Option<CellError> {
        match value {
            0 => Some(CellError::Div0),
            1 => Some(CellError::NotAvailable),
            2 => Some(CellError::Name),
            3 => Some(CellError::Null),
            4 => Some(CellError::Num),
            5 => Some(CellError::Ref),
            6 => Some(CellError::Value),
            _ => None,
        }
    }
}

/// A rectangular region, inclusive at both ends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Range {
    pub first_row: u32,
    pub first_column: u32,
    pub last_row: u32,
    pub last_column: u32,
}

impl Range {
    pub fn contains(&self, row: u32, column: u32) -> bool {
        (self.first_row..=self.last_row).contains(&row)
            && (self.first_column..=self.last_column).contains(&column)
    }

    /// `A1:C3` form.
    pub fn reference(&self) -> String {
        format!(
            "{}:{}",
            a1(self.first_row, self.first_column),
            a1(self.last_row, self.last_column)
        )
    }

    /// Parse `A1:C3`, or a single `B2` as a one-cell range.
    pub fn parse(reference: &str) -> Option<Range> {
        let (from, to) = reference.split_once(':').unwrap_or((reference, reference));
        let (first_row, first_column) = parse_a1(from)?;
        let (last_row, last_column) = parse_a1(to)?;
        Some(Range {
            first_row: first_row.min(last_row),
            first_column: first_column.min(last_column),
            last_row: first_row.max(last_row),
            last_column: first_column.max(last_column),
        })
    }
}

/// A named reference, such as `Tax_Rate` standing for `Rates!$B$2`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DefinedName {
    pub name: String,
    /// The formula the name expands to, verbatim.
    pub refers_to: String,
    /// The sheet the name is scoped to; `None` for workbook scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<u32>,
}

/// The A1 reference for a zero-based `(row, column)`.
pub fn a1(row: u32, column: u32) -> String {
    format!("{}{}", column_name(column), row + 1)
}

/// The column letters for a zero-based index: 0 is `A`, 25 is `Z`, 26 is `AA`.
///
/// Bijective base-26, which is *not* ordinary base-26: there is no zero digit,
/// so `Z` is followed by `AA` rather than by `BA`.
pub fn column_name(column: u32) -> String {
    let mut letters = Vec::new();
    let mut value = column as u64 + 1;
    while value > 0 {
        let digit = ((value - 1) % 26) as u8;
        letters.push(b'A' + digit);
        value = (value - 1) / 26;
    }
    letters.reverse();
    String::from_utf8(letters).unwrap_or_default()
}

/// Parse an A1 reference into a zero-based `(row, column)`.
///
/// Absolute markers are accepted and dropped: `$B$7` addresses the same cell as
/// `B7`, and the difference only matters when a formula is copied.
pub fn parse_a1(reference: &str) -> Option<(u32, u32)> {
    let reference = reference.trim();
    let body = reference.strip_prefix('$').unwrap_or(reference);
    let letters: String = body
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    if letters.is_empty() {
        return None;
    }
    let rest = &body[letters.len()..];
    let digits = rest.strip_prefix('$').unwrap_or(rest);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    let mut column = 0u32;
    for letter in letters.bytes() {
        let digit = letter.to_ascii_uppercase().checked_sub(b'A')? as u32 + 1;
        column = column.checked_mul(26)?.checked_add(digit)?;
    }
    let row: u32 = digits.parse().ok()?;
    Some((row.checked_sub(1)?, column.checked_sub(1)?))
}

// ---------------------------------------------------------------------------
// The bridge to the prose model
//
// Everything this crate already does — Markdown and text output, retrieval
// chunking, typesetting, the structure tree — is written against
// [`SemanticDoc`](crate::doc::SemanticDoc). Rendering a workbook into that
// model on demand is what lets all of it work on a spreadsheet without any of
// it learning what a cell is.
//
// The conversion is deliberately lossy and deliberately not stored: types and
// formulas do not survive it. The cells stay the file's truth, and this is the
// view.
// ---------------------------------------------------------------------------

impl Sheet {
    /// The worksheet as a document section holding one table.
    pub fn to_section(&self) -> crate::doc::Section {
        use crate::doc::{Block, Row, Section, SectionKind, Table};

        let (_, columns) = self.extent();
        let mut rows: Vec<Row> = Vec::new();

        // Hidden columns are removed rather than blanked, so the remaining
        // columns close up exactly as they did before cells were modelled.
        let visible: Vec<u32> = (0..columns)
            .filter(|column| !self.hidden_columns.contains(column))
            .collect();

        for (index, cells) in self.rows() {
            if self.hidden_rows.contains(&index) {
                continue;
            }
            let mut row = Row {
                cells: vec![crate::doc::Cell::default(); visible.len()],
            };
            for cell in cells {
                let text = cell.value.to_text();
                if text.is_empty() {
                    continue;
                }
                // A hidden column has no slot at all; the rest shift left by
                // however many hidden columns precede them.
                let Ok(at) = visible.binary_search(&cell.column) else {
                    continue;
                };
                if let Some(slot) = row.cells.get_mut(at) {
                    let run = crate::doc::Run {
                        text,
                        style: Default::default(),
                    };
                    // A cell's hyperlink is part of what it says, so it
                    // survives into the view rather than being flattened away
                    // with everything else.
                    let content = match &cell.href {
                        Some(href) => vec![crate::doc::Inline::Link {
                            href: href.clone(),
                            runs: vec![run],
                        }],
                        None => vec![crate::doc::Inline::Run(run)],
                    };
                    *slot = crate::doc::Cell {
                        blocks: vec![Block::Paragraph {
                            content,
                            align: Default::default(),
                            indent: 0.0,
                        }],
                        col_span: 1,
                        row_span: 1,
                    };
                }
            }
            rows.push(row);
        }

        let blocks = match rows.is_empty() {
            true => Vec::new(),
            false => vec![Block::Table(Table {
                // A spreadsheet carries no header marker. The first used row is
                // one by overwhelming convention, and the Markdown writer needs
                // one to emit a table at all.
                header_rows: 1.min(rows.len()),
                rows,
                ..Table::default()
            })],
        };

        Section {
            kind: SectionKind::Sheet,
            title: Some(self.name.clone()),
            blocks,
            ..Section::default()
        }
    }
}

impl Workbook {
    /// The workbook as a document: one section per visible sheet.
    ///
    /// Hidden sheets are omitted for the same reason `to_section` omits hidden
    /// rows — they remain in the workbook, they just do not become text.
    pub fn to_semantic(&self) -> crate::doc::SemanticDoc {
        crate::doc::SemanticDoc {
            sections: self
                .sheets
                .iter()
                .filter(|sheet| !sheet.hidden)
                .map(Sheet::to_section)
                .collect(),
            ..crate::doc::SemanticDoc::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_names_are_bijective_base_26() {
        assert_eq!(column_name(0), "A");
        assert_eq!(column_name(25), "Z");
        // The case ordinary base-26 gets wrong: after Z comes AA, not BA.
        assert_eq!(column_name(26), "AA");
        assert_eq!(column_name(51), "AZ");
        assert_eq!(column_name(52), "BA");
        assert_eq!(column_name(16_383), "XFD");
    }

    #[test]
    fn a1_round_trips() {
        for (row, column) in [(0, 0), (6, 1), (9_999, 16_383), (41, 27)] {
            assert_eq!(parse_a1(&a1(row, column)), Some((row, column)));
        }
    }

    #[test]
    fn absolute_references_address_the_same_cell() {
        assert_eq!(parse_a1("$B$7"), parse_a1("B7"));
        assert_eq!(parse_a1("B$7"), parse_a1("B7"));
    }

    #[test]
    fn rubbish_references_are_rejected() {
        for bad in ["", "7", "B", "$", "B7B", "-1"] {
            assert_eq!(parse_a1(bad), None, "{bad} should not parse");
        }
    }

    #[test]
    fn cells_stay_sorted_however_they_are_inserted() {
        let mut sheet = Sheet::new("Sheet1");
        sheet.set(Cell::new(5, 0, Value::Number(1.0)));
        sheet.set(Cell::new(0, 3, Value::Number(2.0)));
        sheet.set(Cell::new(0, 1, Value::Number(3.0)));
        sheet.set(Cell::new(5, 0, Value::Number(9.0)));

        let keys: Vec<_> = sheet.cells.iter().map(|c| (c.row, c.column)).collect();
        assert_eq!(keys, vec![(0, 1), (0, 3), (5, 0)]);
        // The second write to (5, 0) replaced rather than duplicated.
        assert_eq!(sheet.cell(5, 0).unwrap().value, Value::Number(9.0));
    }

    #[test]
    fn rows_group_a_sparse_sheet() {
        let mut sheet = Sheet::new("Sheet1");
        sheet.set(Cell::new(0, 0, Value::Text("a".into())));
        sheet.set(Cell::new(0, 1, Value::Text("b".into())));
        sheet.set(Cell::new(4, 0, Value::Text("c".into())));

        let rows: Vec<_> = sheet
            .rows()
            .map(|(row, cells)| (row, cells.len()))
            .collect();
        // Rows 1 to 3 hold nothing and are not yielded at all.
        assert_eq!(rows, vec![(0, 2), (4, 1)]);
        assert_eq!(sheet.extent(), (5, 2));
    }

    #[test]
    fn ranges_parse_and_round_trip() {
        let range = Range::parse("B2:D10").unwrap();
        assert_eq!(range.reference(), "B2:D10");
        assert!(range.contains(5, 2));
        assert!(!range.contains(0, 2));
        // Reversed corners normalise rather than producing an empty range.
        assert_eq!(Range::parse("D10:B2"), Some(range));
        assert_eq!(Range::parse("C3").unwrap().reference(), "C3:C3");
    }

    #[test]
    fn error_codes_round_trip() {
        for error in [
            CellError::Div0,
            CellError::NotAvailable,
            CellError::Name,
            CellError::Null,
            CellError::Num,
            CellError::Ref,
            CellError::Value,
        ] {
            assert_eq!(CellError::from_code(error.code()), Some(error));
            assert_eq!(CellError::from_u8(error.to_u8()), Some(error));
        }
        assert_eq!(CellError::from_code("#WAT?"), None);
    }
    /// A loss that occurs once is its own note. Repeats of one kind on one sheet
    /// share a line that counts them and names the first and last place.
    #[test]
    fn repeated_losses_of_one_kind_on_a_sheet_collapse_into_one_line() {
        let mut notes = ImportNotes::new();
        for cell in ["B4", "C4", "Z90"] {
            notes.add(
                "Calculator",
                "data-table formulas (PtgTbl) not read, cached values kept",
                cell,
                format!("Calculator!{cell}: the formula is not read (a data table (PtgTbl))"),
            );
        }
        notes.add(
            "Help",
            "array formulas kept as cached values",
            "A1",
            "Help!A1: one".into(),
        );
        assert_eq!(
            notes.into_lines(),
            vec![
                "Calculator: 3 data-table formulas (PtgTbl) not read, cached values kept; first B4, last Z90"
                    .to_string(),
                "Help!A1: one".to_string(),
            ]
        );
    }

    /// The same kind of loss on two sheets is two lines, and a workbook-level
    /// loss, with no sheet, is summarised without one.
    #[test]
    fn losses_are_grouped_by_sheet_and_the_workbook_is_named_without_one() {
        let mut notes = ImportNotes::new();
        notes.add("One", "formulas not read", "A1", "One!A1".into());
        notes.add("Two", "formulas not read", "A2", "Two!A2".into());
        notes.add("One", "formulas not read", "A3", "One!A3".into());
        notes.add(
            "",
            "chart sheets are not imported",
            "'C1'",
            "chart sheet 'C1' is not imported".into(),
        );
        notes.add(
            "",
            "chart sheets are not imported",
            "'C2'",
            "chart sheet 'C2' is not imported".into(),
        );
        assert_eq!(
            notes.into_lines(),
            vec![
                "One: 2 formulas not read; first A1, last A3".to_string(),
                "Two!A2".to_string(),
                "2 chart sheets are not imported; first 'C1', last 'C2'".to_string(),
            ]
        );
    }

    /// The cap bounds the lines, not the losses. A kind that arrives after it
    /// is reached is counted as omitted, and a kind already kept keeps counting.
    #[test]
    fn the_cap_counts_distinct_lines_and_a_kept_line_keeps_counting() {
        let mut notes = ImportNotes::new();
        for index in 0..MAX_IMPORT_NOTES {
            notes.add("S", &format!("kind {index}"), "A1", format!("kind {index}"));
        }
        notes.add("S", "kind 0", "B2", "unused".into());
        notes.add("S", "a new kind", "A9", "a new kind".into());
        let lines = notes.into_lines();
        assert_eq!(lines.len(), MAX_IMPORT_NOTES + 1);
        assert_eq!(lines[0], "S: 2 kind 0; first A1, last B2");
        assert_eq!(lines[MAX_IMPORT_NOTES], "further import notes omitted");
    }
}
