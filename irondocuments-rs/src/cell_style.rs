// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cell styles: the workbook's interned style table, and the per-sheet
//! row and column runs that format cells which do not exist.
//!
//! This is the model of `docs/implementation/CELL_STYLES_DESIGN.md`. ADF persists
//! the table and runs (stage S1, in `adf/styles.rs`), but only in a workbook that
//! has a style: an unstyled workbook is written exactly as it was before styles
//! existed. The JSON forms skip the table; the read-back (`workbook_json`, stage S4
//! part 3) adds a look to each styled cell and to the runs, and nothing else.
//!
//! # Shape
//!
//! - [`StyleTable`] belongs to the [`Workbook`]. Entry 0 is the default look,
//!   always present. A [`Style`] is the value a caller means ("bold, 11 pt");
//!   the table interns it as an [`Xf`], which refers to interned fonts, fills
//!   and borders by index. Interning is by value, so the same look always gets
//!   the same index.
//! - [`Cell::style`](crate::sheet::Cell) is an index into that table. `0` is the
//!   default.
//! - A sheet keeps two lists of [`StyleRun`]s, one for rows and one for
//!   columns. A run formats every cell in its span that does not exist, so a
//!   whole column costs one run rather than one cell per row.
//!
//! # Resolution (ECMA-376 section 18.3.1.4 semantics)
//!
//! For a cell at `(row, column)`:
//!
//! 1. A cell that exists: its own style, even when that is `0`.
//! 2. Otherwise the row run covering `row`, if it is non-zero.
//! 3. Otherwise the column run covering `column`, if it is non-zero.
//! 4. Otherwise the default, `0`.
//!
//! A run whose style is `0` is never stored, so "row run 0" and "no row run"
//! are the same thing, as they are in a file (a `<row>` element applies only
//! when it says `customFormat`).
//!
//! # Style-only cells
//!
//! A cell that exists only to carry a style (no value, formula, link or number
//! format, and a non-zero style) is a *style-only* cell. It is stored in the
//! sheet's sorted cell list, so [`Sheet::cell`](crate::sheet::Sheet::cell) finds
//! it, but it does not extend the used range, it is not written by the ADF
//! encoder, and its row is not yielded by [`Sheet::rows`](crate::sheet::Sheet::rows)
//! when it has no other cell.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::sheet::{Cell, Sheet, Workbook, a1};
use crate::sheet_edit::{MAX_COLUMNS, MAX_ROWS};

/// The most entries the style table may hold, default included, so the largest
/// index is `MAX_CELL_STYLES - 1`. Excel's own limit is 64,000 cell formats;
/// this build holds 65,535 so that a `u16` would still fit an index.
pub const MAX_CELL_STYLES: usize = 65_535;

/// A colour, as a file states it.
///
/// `Theme` keeps the theme reference, so an export can write it back, and the
/// RGB the reader resolved it to, so a display needs no theme part. `Indexed`
/// is kept as the palette index; its RGB is not resolved in S0.
///
/// On the wire (JSON) an RGB colour is `"#RRGGBB"`, `auto` is `"auto"`, a theme
/// colour is `{"theme": n, "tint": t, "rgb": "#RRGGBB"}` and an indexed colour
/// is `{"indexed": n}`. See [`ColorWire`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(into = "ColorWire", try_from = "ColorWire")]
pub enum Color {
    /// The application's automatic colour (black for text, none for fills).
    #[default]
    Auto,
    Rgb([u8; 3]),
    Theme {
        index: u8,
        /// Tint in thousandths, from -1000 (darker) to 1000 (lighter).
        tint: i16,
        rgb: [u8; 3],
    },
    Indexed(u8),
}

/// The JSON shape of a [`Color`]. Serde goes through this type, so the enum's
/// own variants are not the wire form: `"auto"`, `"#RRGGBB"`, or an object for
/// a theme or indexed colour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ColorWire {
    /// `"auto"`, or an RGB colour as `"#RRGGBB"`.
    Text(String),
    /// A theme colour, with the RGB the reader resolved it to.
    Theme {
        theme: u8,
        #[serde(default)]
        tint: i16,
        rgb: String,
    },
    /// A palette index. Its RGB is not resolved in this build.
    Indexed { indexed: u8 },
}

/// Parse `#RRGGBB` (hex digits in either case) into its three bytes.
pub fn parse_hex_color(text: &str) -> Result<[u8; 3], String> {
    let digits = text
        .strip_prefix('#')
        .filter(|digits| digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| format!("colour {text:?} is not of the form #RRGGBB"))?;
    let byte = |range: std::ops::Range<usize>| {
        u8::from_str_radix(&digits[range], 16).expect("checked as hex digits")
    };
    Ok([byte(0..2), byte(2..4), byte(4..6)])
}

fn hex_color(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

impl From<Color> for ColorWire {
    fn from(color: Color) -> ColorWire {
        match color {
            Color::Auto => ColorWire::Text("auto".into()),
            Color::Rgb(rgb) => ColorWire::Text(hex_color(rgb)),
            Color::Theme { index, tint, rgb } => ColorWire::Theme {
                theme: index,
                tint,
                rgb: hex_color(rgb),
            },
            Color::Indexed(index) => ColorWire::Indexed { indexed: index },
        }
    }
}

impl TryFrom<ColorWire> for Color {
    type Error = String;

    fn try_from(wire: ColorWire) -> Result<Color, String> {
        match wire {
            ColorWire::Text(text) if text.eq_ignore_ascii_case("auto") => Ok(Color::Auto),
            ColorWire::Text(text) => Ok(Color::Rgb(parse_hex_color(&text)?)),
            ColorWire::Theme { theme, tint, rgb } => {
                if !(-1000..=1000).contains(&tint) {
                    return Err(format!("theme tint {tint} is outside -1000..=1000"));
                }
                Ok(Color::Theme {
                    index: theme,
                    tint,
                    rgb: parse_hex_color(&rgb)?,
                })
            }
            ColorWire::Indexed { indexed } => Ok(Color::Indexed(indexed)),
        }
    }
}

/// Underline weight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Underline {
    #[default]
    None,
    Single,
    Double,
}

/// Baseline shift of a run of text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Script {
    #[default]
    Baseline,
    Superscript,
    Subscript,
}

/// A font. Every field has the value a file that states nothing would imply.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Font {
    /// The face as the file names it. A theme reference (`+mn-lt`) is resolved
    /// to its face before it gets here.
    pub name: Option<String>,
    /// Size in hundredths of a point (11 pt is 1100). `0` means unstated.
    pub size: u16,
    pub bold: bool,
    pub italic: bool,
    pub underline: Underline,
    pub strike: bool,
    pub color: Color,
    pub script: Script,
}

/// A fill. `pattern` is the ECMA-376 pattern index (`0` none, `1` solid).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Fill {
    pub pattern: u8,
    pub fg: Color,
    pub bg: Color,
}

/// The line style of one border edge, as ECMA-376 names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BorderStyle {
    #[default]
    None,
    Thin,
    Medium,
    Thick,
    Double,
    Hair,
    Dotted,
    Dashed,
    DashDot,
    DashDotDot,
    MediumDashed,
    MediumDashDot,
    MediumDashDotDot,
    SlantDashDot,
}

/// One edge of a border.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Side {
    pub style: BorderStyle,
    pub color: Color,
}

/// The four edges of a cell. Diagonal borders are not modelled; see the design
/// document's section 3.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Border {
    pub left: Side,
    pub right: Side,
    pub top: Side,
    pub bottom: Side,
}

/// Horizontal alignment of cell content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HAlign {
    #[default]
    General,
    Left,
    Center,
    Right,
    Fill,
    Justify,
    CenterContinuous,
    Distributed,
}

/// Vertical alignment of cell content. The default is bottom, as in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VAlign {
    Top,
    Center,
    #[default]
    Bottom,
    Justify,
    Distributed,
}

/// Alignment and text layout of a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Align {
    pub horizontal: HAlign,
    pub vertical: VAlign,
    pub wrap: bool,
    /// Indent level, in the file's own units.
    pub indent: u8,
    /// Text rotation as the file states it (0 to 180 degrees, or 255 for stacked).
    pub rotation: u8,
}

/// A complete look, by value. What a caller passes in and what
/// [`StyleTable::style`] hands back.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    pub font: Font,
    pub fill: Fill,
    pub border: Border,
    pub align: Align,
}

/// A look as stored: indices into the table's font, fill and border lists.
/// Index `0` is the default in each list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Xf {
    pub font: u32,
    pub fill: u32,
    pub border: u32,
    pub align: Align,
}

/// A rectangle of rows or columns sharing one style, inclusive at both ends.
///
/// A sheet's runs are sorted by `first`, disjoint, have no zero style, and no
/// two neighbours share a style: a run is merged into the one before it when
/// they touch and carry the same index. That form is canonical, so two lists
/// that describe the same formatting compare equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StyleRun {
    pub first: u32,
    pub last: u32,
    pub xf: u32,
}

/// A refusal from the style model. Each variant is a named case, so the caller
/// can say what was refused and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StyleError {
    /// A new distinct look would be the `limit + 1`th entry in the table.
    TableFull { limit: usize },
    /// The cell is inside a styled row or column and would need an explicit
    /// default cell to say "default here". This build does not store one.
    DefaultNeedsCell { reference: String },
    /// No sheet at this index.
    NoSuchSheet { index: usize },
    /// A cell or range falls outside the worksheet bounds, or is reversed.
    OutOfBounds { what: String },
    /// A cell scope covers more cells than one change may touch. Row and column
    /// scopes are runs and have no such limit.
    AreaTooLarge { cells: u64, limit: u64 },
}

impl std::fmt::Display for StyleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StyleError::TableFull { limit } => write!(
                f,
                "the workbook already holds {limit} distinct cell styles, the most this build keeps; reuse one of them"
            ),
            StyleError::DefaultNeedsCell { reference } => write!(
                f,
                "{reference} is inside a styled row or column; setting it to the default needs an explicit cell, which this build does not store yet"
            ),
            StyleError::NoSuchSheet { index } => write!(f, "no sheet at index {index}"),
            StyleError::OutOfBounds { what } => {
                write!(f, "{what} is outside supported worksheet bounds")
            }
            StyleError::AreaTooLarge { cells, limit } => write!(
                f,
                "a style change of {cells} cells is above the {limit}-cell limit; style whole rows or columns instead"
            ),
        }
    }
}

impl std::error::Error for StyleError {}

/// The workbook's interned looks.
///
/// Each component list (fonts, fills, borders) and the look list grow only by
/// appending, so an index never changes once given. A refused intern changes
/// nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyleTable {
    fonts: Vec<Font>,
    font_ids: HashMap<Font, u32>,
    fills: Vec<Fill>,
    fill_ids: HashMap<Fill, u32>,
    borders: Vec<Border>,
    border_ids: HashMap<Border, u32>,
    xfs: Vec<Xf>,
    xf_ids: HashMap<Xf, u32>,
}

impl Default for StyleTable {
    fn default() -> StyleTable {
        let mut table = StyleTable {
            fonts: Vec::new(),
            font_ids: HashMap::new(),
            fills: Vec::new(),
            fill_ids: HashMap::new(),
            borders: Vec::new(),
            border_ids: HashMap::new(),
            xfs: Vec::new(),
            xf_ids: HashMap::new(),
        };
        // The default look is entry 0 of every list. Interning it into an empty
        // table cannot hit the cap.
        let default = table.intern(&Style::default());
        debug_assert_eq!(default, Ok(0));
        table
    }
}

/// Map each entry to its index, refusing a list that repeats an entry: an
/// interned list never does, so a repeat means the file was not written by one.
fn index_unique<T: Clone + Eq + std::hash::Hash>(
    items: &[T],
) -> Result<HashMap<T, u32>, &'static str> {
    let mut ids = HashMap::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        if ids.insert(item.clone(), index as u32).is_some() {
            return Err("the cell style table repeats an entry");
        }
    }
    Ok(ids)
}

fn component<T: Clone + Eq + std::hash::Hash>(
    items: &mut Vec<T>,
    ids: &mut HashMap<T, u32>,
    value: &T,
) -> u32 {
    if let Some(&id) = ids.get(value) {
        return id;
    }
    let id = items.len() as u32;
    items.push(value.clone());
    ids.insert(value.clone(), id);
    id
}

impl StyleTable {
    /// Number of looks held, the default included. Never zero.
    pub fn count(&self) -> usize {
        self.xfs.len()
    }

    /// Intern a look, returning its index. An existing look returns its index
    /// without change. A new one is appended, unless the table already holds
    /// [`MAX_CELL_STYLES`] looks, in which case it is refused and nothing changes.
    pub fn intern(&mut self, style: &Style) -> Result<u32, StyleError> {
        if let Some(xf) = self.find(style) {
            return Ok(xf);
        }
        if self.xfs.len() >= MAX_CELL_STYLES {
            return Err(StyleError::TableFull {
                limit: MAX_CELL_STYLES,
            });
        }
        let xf = Xf {
            font: component(&mut self.fonts, &mut self.font_ids, &style.font),
            fill: component(&mut self.fills, &mut self.fill_ids, &style.fill),
            border: component(&mut self.borders, &mut self.border_ids, &style.border),
            align: style.align,
        };
        let index = self.xfs.len() as u32;
        self.xfs.push(xf);
        self.xf_ids.insert(xf, index);
        Ok(index)
    }

    /// The index of an existing look, without interning anything.
    pub fn find(&self, style: &Style) -> Option<u32> {
        let xf = Xf {
            font: *self.font_ids.get(&style.font)?,
            fill: *self.fill_ids.get(&style.fill)?,
            border: *self.border_ids.get(&style.border)?,
            align: style.align,
        };
        self.xf_ids.get(&xf).copied()
    }

    /// The component lists, in index order: fonts, fills, borders, looks.
    pub(crate) fn parts(&self) -> (&[Font], &[Fill], &[Border], &[Xf]) {
        (&self.fonts, &self.fills, &self.borders, &self.xfs)
    }

    /// Rebuild a table from its component lists, as read from a file. Refuses
    /// (by a fixed reason) any list a table built by interning could not hold:
    /// entry 0 of each list must be the default, no list may repeat an entry, a
    /// look may name only entries that exist, and no list may be longer than the
    /// look list, since each new look adds at most one entry to each.
    pub(crate) fn from_parts(
        fonts: Vec<Font>,
        fills: Vec<Fill>,
        borders: Vec<Border>,
        xfs: Vec<Xf>,
    ) -> Result<StyleTable, &'static str> {
        if xfs.is_empty() || xfs.len() > MAX_CELL_STYLES {
            return Err("the cell style table has no default look or more looks than the cap");
        }
        if fonts.first() != Some(&Font::default())
            || fills.first() != Some(&Fill::default())
            || borders.first() != Some(&Border::default())
            || xfs[0] != Xf::default()
        {
            return Err("the cell style table does not start with the default look");
        }
        if fonts.len() > xfs.len() || fills.len() > xfs.len() || borders.len() > xfs.len() {
            return Err("the cell style table holds more components than looks");
        }
        let font_ids = index_unique(&fonts)?;
        let fill_ids = index_unique(&fills)?;
        let border_ids = index_unique(&borders)?;
        for xf in &xfs {
            if xf.font as usize >= fonts.len()
                || xf.fill as usize >= fills.len()
                || xf.border as usize >= borders.len()
            {
                return Err("a cell style names a font, fill or border the table does not hold");
            }
        }
        let xf_ids = index_unique(&xfs)?;
        Ok(StyleTable {
            fonts,
            font_ids,
            fills,
            fill_ids,
            borders,
            border_ids,
            xfs,
            xf_ids,
        })
    }

    /// The stored indices for a look.
    pub fn xf(&self, index: u32) -> Option<Xf> {
        self.xfs.get(index as usize).copied()
    }

    /// The look at `index`, by value. `None` when no such index exists.
    pub fn style(&self, index: u32) -> Option<Style> {
        let xf = self.xf(index)?;
        Some(Style {
            font: self.fonts[xf.font as usize].clone(),
            fill: self.fills[xf.fill as usize],
            border: self.borders[xf.border as usize],
            align: xf.align,
        })
    }
}

impl Cell {
    /// Whether this cell exists only to carry a style. See the module docs.
    pub fn is_style_only(&self) -> bool {
        self.style != 0
            && self.value.is_empty()
            && self.formula.is_none()
            && self.href.is_none()
            && self.number_format.is_none()
    }
}

/// The index of an optional look. `None` is the default look, index `0`.
pub(crate) fn resolve_look(
    table: &mut StyleTable,
    look: Option<&Style>,
) -> Result<u32, StyleError> {
    match look {
        None => Ok(0),
        Some(style) => table.intern(style),
    }
}

/// The look at a table index by value. `None` for the default look, index `0`,
/// which is what an unstyled cell has.
pub(crate) fn look_of_index(table: &StyleTable, index: u32) -> Option<Style> {
    if index == 0 { None } else { table.style(index) }
}

/// The look of each cell by value, for a list that carries looks beside its
/// cells. Empty when every cell is unstyled, which is the form an unstyled list
/// has always had on the log and the wire.
pub(crate) fn looks_of<'a>(
    table: &StyleTable,
    cells: impl IntoIterator<Item = &'a Cell>,
) -> Vec<Option<Style>> {
    let looks: Vec<Option<Style>> = cells
        .into_iter()
        .map(|cell| look_of_index(table, cell.style))
        .collect();
    if looks.iter().all(Option::is_none) {
        Vec::new()
    } else {
        looks
    }
}

/// Give each cell of a restore list the index of its look, interning the looks
/// by value. The index a cell carried is replaced: the look is what is kept.
/// An empty `looks` means every cell is unstyled.
pub(crate) fn resolve_cells(
    table: &mut StyleTable,
    cells: &mut [(u32, Cell)],
    looks: &[Option<Style>],
) -> Result<(), StyleError> {
    for (index, (_, cell)) in cells.iter_mut().enumerate() {
        cell.style = resolve_look(table, looks.get(index).and_then(Option::as_ref))?;
    }
    Ok(())
}

/// The style of the run covering `index`, or `0` when none covers it.
pub(crate) fn run_at(runs: &[StyleRun], index: u32) -> u32 {
    let at = runs.partition_point(|run| run.last < index);
    match runs.get(at) {
        Some(run) if run.first <= index => run.xf,
        _ => 0,
    }
}

/// Sort, drop zero-style and empty runs, and merge neighbours that touch and
/// share a style. The result is canonical (see [`StyleRun`]).
pub(crate) fn normalize(runs: &mut Vec<StyleRun>) {
    runs.retain(|run| run.xf != 0 && run.first <= run.last);
    runs.sort_by_key(|run| run.first);
    let mut merged: Vec<StyleRun> = Vec::with_capacity(runs.len());
    for run in runs.drain(..) {
        if let Some(last) = merged.last_mut() {
            debug_assert!(last.last < run.first, "style runs overlap");
            if last.xf == run.xf && last.last.checked_add(1) == Some(run.first) {
                last.last = run.last;
                continue;
            }
        }
        merged.push(run);
    }
    *runs = merged;
}

/// Give `[first, last]` the style `xf` (zero clears it), splitting or trimming
/// any run it overlaps. O(runs).
pub(crate) fn set_run(runs: &mut Vec<StyleRun>, first: u32, last: u32, xf: u32) {
    let mut out = Vec::with_capacity(runs.len() + 2);
    for run in runs.drain(..) {
        if run.last < first || run.first > last {
            out.push(run);
            continue;
        }
        if run.first < first {
            out.push(StyleRun {
                first: run.first,
                last: first - 1,
                xf: run.xf,
            });
        }
        if run.last > last {
            out.push(StyleRun {
                first: last + 1,
                last: run.last,
                xf: run.xf,
            });
        }
    }
    out.push(StyleRun { first, last, xf });
    normalize(&mut out);
    *runs = out;
}

/// Move runs with the rows or columns they cover, for an insert or a delete of
/// `count` indices at `at`. A run that straddles an insert is split at it, and
/// the inserted indices are left uncovered; the caller decides whether they
/// inherit a style. A run that a delete takes part of keeps the part outside it.
pub(crate) fn shift_runs(runs: &mut Vec<StyleRun>, at: u32, count: u32, delete: bool) {
    let end = at.saturating_add(count);
    let mut out = Vec::with_capacity(runs.len() + 1);
    for run in runs.drain(..) {
        if delete {
            if run.first < at {
                out.push(StyleRun {
                    first: run.first,
                    last: run.last.min(at - 1),
                    xf: run.xf,
                });
            }
            if run.last >= end {
                out.push(StyleRun {
                    first: run.first.max(end) - count,
                    last: run.last - count,
                    xf: run.xf,
                });
            }
        } else if run.first >= at {
            out.push(StyleRun {
                first: run.first + count,
                last: run.last + count,
                xf: run.xf,
            });
        } else if run.last >= at {
            out.push(StyleRun {
                first: run.first,
                last: at - 1,
                xf: run.xf,
            });
            out.push(StyleRun {
                first: end,
                last: run.last + count,
                xf: run.xf,
            });
        } else {
            out.push(run);
        }
    }
    normalize(&mut out);
    *runs = out;
}

impl Sheet {
    /// The style index stored on the cell at `(row, column)`, or `0` when the
    /// cell does not exist. This is the cell's own style, not the resolved one;
    /// see [`Sheet::resolved_style`].
    pub fn cell_style(&self, row: u32, column: u32) -> u32 {
        self.cell(row, column).map_or(0, |cell| cell.style)
    }

    /// The style of the row run covering `row`, or `0`.
    pub fn row_style(&self, row: u32) -> u32 {
        run_at(&self.row_styles, row)
    }

    /// The style of the column run covering `column`, or `0`.
    pub fn column_style(&self, column: u32) -> u32 {
        run_at(&self.column_styles, column)
    }

    /// The style a cell displays with, by the resolution rule in the module
    /// docs: its own style when it exists, else the row run, else the column
    /// run, else `0`.
    pub fn resolved_style(&self, row: u32, column: u32) -> u32 {
        match self.cell(row, column) {
            Some(cell) => cell.style,
            None => self.covering_style(row, column),
        }
    }

    /// What a cell that does not exist would show: row run, else column run.
    fn covering_style(&self, row: u32, column: u32) -> u32 {
        match self.row_style(row) {
            0 => self.column_style(column),
            xf => xf,
        }
    }

    /// Set the style of one cell by index.
    ///
    /// - An existing cell takes the style, even `0`.
    /// - A missing cell is created only when its style is non-zero, as an
    ///   explicit style-only cell that then overrides the runs.
    /// - Setting `0` on a missing cell where no run applies does nothing.
    /// - Setting `0` on a style-only cell removes it, unless a run covers the
    ///   cell, which is refused as [`StyleError::DefaultNeedsCell`].
    ///
    /// `xf` is not checked against any table; [`Workbook::set_cell_style`] does
    /// that, and interns the look first.
    pub fn set_cell_style(&mut self, row: u32, column: u32, xf: u32) -> Result<(), StyleError> {
        match self
            .cells
            .binary_search_by_key(&(row, column), |cell| (cell.row, cell.column))
        {
            Ok(at) => {
                if xf == 0 && self.cells[at].is_style_only() {
                    if self.covering_style(row, column) != 0 {
                        return Err(StyleError::DefaultNeedsCell {
                            reference: a1(row, column),
                        });
                    }
                    self.cells.remove(at);
                } else {
                    self.cells[at].style = xf;
                }
            }
            Err(at) => {
                if xf == 0 {
                    if self.covering_style(row, column) != 0 {
                        return Err(StyleError::DefaultNeedsCell {
                            reference: a1(row, column),
                        });
                    }
                } else {
                    self.cells.insert(
                        at,
                        Cell {
                            row,
                            column,
                            style: xf,
                            ..Cell::default()
                        },
                    );
                }
            }
        }
        Ok(())
    }

    /// Give rows `first` to `last`, inclusive, the style `xf`. Zero clears them.
    /// Cells that exist keep their own styles. O(runs).
    pub fn set_row_style(&mut self, first: u32, last: u32, xf: u32) {
        debug_assert!(first <= last);
        set_run(&mut self.row_styles, first, last, xf);
    }

    /// Give columns `first` to `last`, inclusive, the style `xf`. Zero clears
    /// them. Cells that exist keep their own styles. O(runs).
    pub fn set_column_style(&mut self, first: u32, last: u32, xf: u32) {
        debug_assert!(first <= last);
        set_run(&mut self.column_styles, first, last, xf);
    }
}

impl Workbook {
    /// The style at `index` in the workbook's table, by value.
    pub fn style_at(&self, index: u32) -> Option<Style> {
        self.styles.style(index)
    }

    /// The style a cell displays with, by value.
    ///
    /// `None` when the sheet does not exist.
    pub fn effective_style(&self, sheet: usize, row: u32, column: u32) -> Option<Style> {
        let sheet = self.sheets.get(sheet)?;
        self.styles.style(sheet.resolved_style(row, column))
    }

    /// Give one cell the look `style`, interning it first. Refusals change
    /// nothing: the sheet and bounds are checked before the table is touched,
    /// and the default look needs no interning.
    pub fn set_cell_style(
        &mut self,
        sheet: usize,
        row: u32,
        column: u32,
        style: &Style,
    ) -> Result<(), StyleError> {
        self.check_sheet(sheet)?;
        if row >= MAX_ROWS || column >= MAX_COLUMNS {
            return Err(StyleError::OutOfBounds {
                what: a1(row, column),
            });
        }
        let xf = self.styles.intern(style)?;
        self.sheets[sheet].set_cell_style(row, column, xf)
    }

    /// Give rows `first` to `last` of a sheet the look `style`.
    pub fn set_row_style(
        &mut self,
        sheet: usize,
        first: u32,
        last: u32,
        style: &Style,
    ) -> Result<(), StyleError> {
        self.check_range(sheet, first, last, MAX_ROWS, "rows")?;
        let xf = self.styles.intern(style)?;
        self.sheets[sheet].set_row_style(first, last, xf);
        Ok(())
    }

    /// Give columns `first` to `last` of a sheet the look `style`.
    pub fn set_column_style(
        &mut self,
        sheet: usize,
        first: u32,
        last: u32,
        style: &Style,
    ) -> Result<(), StyleError> {
        self.check_range(sheet, first, last, MAX_COLUMNS, "columns")?;
        let xf = self.styles.intern(style)?;
        self.sheets[sheet].set_column_style(first, last, xf);
        Ok(())
    }

    fn check_sheet(&self, sheet: usize) -> Result<(), StyleError> {
        if sheet >= self.sheets.len() {
            return Err(StyleError::NoSuchSheet { index: sheet });
        }
        Ok(())
    }

    fn check_range(
        &self,
        sheet: usize,
        first: u32,
        last: u32,
        limit: u32,
        what: &str,
    ) -> Result<(), StyleError> {
        self.check_sheet(sheet)?;
        if first > last || last >= limit {
            return Err(StyleError::OutOfBounds {
                what: format!("{what} {first} to {last}"),
            });
        }
        Ok(())
    }
}

// ---- SetStyle (design stage S4, part 2) -------------------------------------

/// Where a style change lands. See [`Command::SetStyle`](crate::command::Command::SetStyle).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum StyleScope {
    /// Every cell of a rectangle. A look where no cell exists creates a style-only cell.
    Cells {
        #[serde(deserialize_with = "crate::command::range_argument")]
        range: crate::sheet::Range,
    },
    /// Whole rows `first` to `last`, inclusive, as one run.
    Rows { first: u32, last: u32 },
    /// Whole columns `first` to `last`, inclusive, as one run.
    Columns { first: u32, last: u32 },
}

/// One restore entry: a cell `(row, column)` for a cell scope, or a run
/// `(first, last)` for a row or column scope, with the look it has by value.
pub type StyleEntry = (u32, u32, Style);

/// Whether a cell holds content, as opposed to existing only to carry a look.
pub(crate) fn has_content(cell: &Cell) -> bool {
    !cell.value.is_empty()
        || cell.formula.is_some()
        || cell.href.is_some()
        || cell.number_format.is_some()
}

/// The number of cells a `Cells` scope covers.
pub(crate) fn scope_area(range: &crate::sheet::Range) -> u64 {
    u64::from(range.last_row - range.first_row + 1)
        * u64::from(range.last_column - range.first_column + 1)
}

/// The runs of `table` clipped to `first..=last`, by value.
fn clipped_looks(runs: &[StyleRun], first: u32, last: u32, table: &StyleTable) -> Vec<StyleEntry> {
    runs.iter()
        .filter(|run| run.first <= last && run.last >= first)
        .filter_map(|run| {
            Some((
                run.first.max(first),
                run.last.min(last),
                table.style(run.xf)?,
            ))
        })
        .collect()
}

fn check_lines(first: u32, last: u32, max: u32, what: &str) -> Result<(), StyleError> {
    if first > last || last >= max {
        return Err(StyleError::OutOfBounds {
            what: format!("{what} {first} to {last}"),
        });
    }
    Ok(())
}

fn check_cells(range: &crate::sheet::Range) -> Result<(), StyleError> {
    check_lines(range.first_row, range.last_row, MAX_ROWS, "rows")?;
    check_lines(
        range.first_column,
        range.last_column,
        MAX_COLUMNS,
        "columns",
    )?;
    if scope_area(range) > crate::sheet_edit::MERGE_AREA_LIMIT {
        return Err(StyleError::AreaTooLarge {
            cells: scope_area(range),
            limit: crate::sheet_edit::MERGE_AREA_LIMIT,
        });
    }
    Ok(())
}

impl Sheet {
    /// The explicit looks inside `scope`: each existing cell that carries a
    /// look, or each run clipped to the scope. An undo of a change to `scope`
    /// needs this list before the change is applied.
    pub(crate) fn looks_in(&self, table: &StyleTable, scope: &StyleScope) -> Vec<StyleEntry> {
        match scope {
            StyleScope::Cells { range } => self
                .cells
                .iter()
                .filter(|cell| cell.style != 0 && range.contains(cell.row, cell.column))
                .filter_map(|cell| Some((cell.row, cell.column, table.style(cell.style)?)))
                .collect(),
            StyleScope::Rows { first, last } => {
                clipped_looks(&self.row_styles, *first, *last, table)
            }
            StyleScope::Columns { first, last } => {
                clipped_looks(&self.column_styles, *first, *last, table)
            }
        }
    }

    /// The first cell of a `Cells` scope that the default look cannot reach: it
    /// has no content and a styled row or column covers it, so the default would
    /// need an explicit cell, which this build does not store.
    pub(crate) fn default_unreachable(&self, scope: &StyleScope) -> Option<String> {
        let StyleScope::Cells { range } = scope else {
            return None;
        };
        for row in range.first_row..=range.last_row {
            for column in range.first_column..=range.last_column {
                let content = self.cell(row, column).is_some_and(has_content);
                if !content && self.covering_style(row, column) != 0 {
                    return Some(a1(row, column));
                }
            }
        }
        None
    }

    /// Apply a style change. Every position of `scope` takes `look` (`None` is
    /// the default), then each `restore` entry sets its position to its exact
    /// look. An undo is a change with `look` `None` and the restore list it was
    /// given. Refusals change nothing.
    ///
    /// Replay calls this directly, so it does not refuse a default that a styled
    /// row or column would show: the command checks that first.
    pub(crate) fn apply_style(
        &mut self,
        table: &mut StyleTable,
        scope: &StyleScope,
        look: Option<&Style>,
        restore: &[StyleEntry],
    ) -> Result<(), StyleError> {
        let base = resolve_look(table, look)?;
        let mut entries = Vec::with_capacity(restore.len());
        for (first, last, style) in restore {
            entries.push((*first, *last, table.intern(style)?));
        }
        match scope {
            StyleScope::Cells { range } => {
                check_cells(range)?;
                let mut explicit: HashMap<(u32, u32), u32> = HashMap::with_capacity(entries.len());
                for (row, column, xf) in &entries {
                    if !range.contains(*row, *column) {
                        return Err(StyleError::OutOfBounds {
                            what: a1(*row, *column),
                        });
                    }
                    explicit.insert((*row, *column), *xf);
                }
                // Cells and scope are both in row-major order, so one pass
                // merges them. Cells outside the scope pass through unchanged.
                let mut old = std::mem::take(&mut self.cells).into_iter().peekable();
                let mut merged = Vec::with_capacity(old.len());
                for row in range.first_row..=range.last_row {
                    for column in range.first_column..=range.last_column {
                        while old
                            .peek()
                            .is_some_and(|cell| (cell.row, cell.column) < (row, column))
                        {
                            merged.push(old.next().expect("peeked"));
                        }
                        let existing = if old
                            .peek()
                            .is_some_and(|cell| (cell.row, cell.column) == (row, column))
                        {
                            old.next()
                        } else {
                            None
                        };
                        let target = explicit.get(&(row, column)).copied().unwrap_or(base);
                        match existing {
                            Some(mut cell) if has_content(&cell) => {
                                cell.style = target;
                                merged.push(cell);
                            }
                            Some(mut cell) if target != 0 => {
                                cell.style = target;
                                merged.push(cell);
                            }
                            Some(_) => {}
                            None if target != 0 => merged.push(Cell {
                                row,
                                column,
                                style: target,
                                ..Cell::default()
                            }),
                            None => {}
                        }
                    }
                }
                merged.extend(old);
                self.cells = merged;
            }
            StyleScope::Rows { first, last } => {
                check_lines(*first, *last, MAX_ROWS, "rows")?;
                for (a, b, _) in &entries {
                    check_lines(*a, *b, MAX_ROWS, "rows")?;
                    if *a < *first || *b > *last {
                        return Err(StyleError::OutOfBounds {
                            what: format!("rows {a} to {b}"),
                        });
                    }
                }
                set_run(&mut self.row_styles, *first, *last, base);
                for (a, b, xf) in entries {
                    set_run(&mut self.row_styles, a, b, xf);
                }
            }
            StyleScope::Columns { first, last } => {
                check_lines(*first, *last, MAX_COLUMNS, "columns")?;
                for (a, b, _) in &entries {
                    check_lines(*a, *b, MAX_COLUMNS, "columns")?;
                    if *a < *first || *b > *last {
                        return Err(StyleError::OutOfBounds {
                            what: format!("columns {a} to {b}"),
                        });
                    }
                }
                set_run(&mut self.column_styles, *first, *last, base);
                for (a, b, xf) in entries {
                    set_run(&mut self.column_styles, a, b, xf);
                }
            }
        }
        Ok(())
    }
}

impl Workbook {
    /// The restore list an undo of a change to `scope` on `sheet` needs. Read it
    /// before the change is applied.
    pub(crate) fn scope_looks(
        &self,
        sheet: usize,
        scope: &StyleScope,
    ) -> Result<Vec<StyleEntry>, StyleError> {
        self.check_sheet(sheet)?;
        Ok(self.sheets[sheet].looks_in(&self.styles, scope))
    }

    /// Check a scope against the sheet count, the worksheet bounds and the area limit.
    pub(crate) fn check_style_scope(
        &self,
        sheet: usize,
        scope: &StyleScope,
    ) -> Result<(), StyleError> {
        self.check_sheet(sheet)?;
        match scope {
            StyleScope::Cells { range } => check_cells(range),
            StyleScope::Rows { first, last } => check_lines(*first, *last, MAX_ROWS, "rows"),
            StyleScope::Columns { first, last } => {
                check_lines(*first, *last, MAX_COLUMNS, "columns")
            }
        }
    }

    /// Apply a style change to `scope` of `sheet`. See [`Sheet::apply_style`].
    pub(crate) fn apply_style(
        &mut self,
        sheet: usize,
        scope: &StyleScope,
        look: Option<&Style>,
        restore: &[StyleEntry],
    ) -> Result<(), StyleError> {
        self.check_style_scope(sheet, scope)?;
        self.sheets[sheet].apply_style(&mut self.styles, scope, look, restore)
    }
}

// ---- Read-back (design stage S4, part 3) -------------------------------------

/// The look at a table index as JSON, or `None` for the default, which is
/// never written: an unstyled cell reads exactly as it did before styles.
fn look_json(table: &StyleTable, index: u32) -> Option<serde_json::Value> {
    look_of_index(table, index).map(|look| serde_json::to_value(look).expect("a look serializes"))
}

/// A cell as JSON. A cell whose look is not the default gains a `style` field
/// holding the whole look; every other cell is what it always was.
pub fn cell_json(table: &StyleTable, cell: &Cell) -> serde_json::Value {
    let mut value = serde_json::to_value(cell).expect("a cell serializes");
    if let Some(look) = look_json(table, cell.style) {
        value["style"] = look;
    }
    value
}

/// The runs that intersect `within`, as JSON objects `{first, last, style}`.
/// Runs are clipped to nothing: a reader sees each run's own span.
pub fn runs_json(
    runs: &[StyleRun],
    table: &StyleTable,
    within: std::ops::Range<u32>,
) -> Vec<serde_json::Value> {
    runs.iter()
        .filter(|run| run.first < within.end && run.last >= within.start)
        .filter_map(|run| {
            Some(serde_json::json!({
                "first": run.first,
                "last": run.last,
                "style": look_json(table, run.xf)?,
            }))
        })
        .collect()
}

/// Whether any cell or run of `book` carries a look. An unstyled workbook is
/// printed in the serde form, which keeps its field order.
pub fn has_looks(book: &Workbook) -> bool {
    book.sheets.iter().any(|sheet| {
        sheet.cells.iter().any(|cell| cell.style != 0)
            || !sheet.row_styles.is_empty()
            || !sheet.column_styles.is_empty()
    })
}

/// A workbook as JSON, for an agent or a reader.
///
/// The serde form, plus what the serde form leaves out of a styled workbook:
/// a `style` field on each cell whose look is not the default, and the row and
/// column runs of a sheet as `row_styles` and `column_styles`, each present only
/// when non-empty. A cell that is not listed takes the look of the run covering
/// it (row, then column), as [`Sheet::resolved_style`] resolves it.
///
/// An unstyled workbook produces exactly the serde form, byte for byte.
pub fn workbook_json(book: &Workbook) -> serde_json::Value {
    let mut value = serde_json::to_value(book).expect("a workbook serializes");
    let Some(slots) = value
        .get_mut("sheets")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return value;
    };
    for (index, sheet) in book.sheets.iter().enumerate() {
        let Some(slot) = slots.get_mut(index) else {
            continue;
        };
        if let Some(cells) = slot
            .get_mut("cells")
            .and_then(serde_json::Value::as_array_mut)
        {
            for (cell_slot, cell) in cells.iter_mut().zip(&sheet.cells) {
                if let Some(look) = look_json(&book.styles, cell.style) {
                    cell_slot["style"] = look;
                }
            }
        }
        if !sheet.row_styles.is_empty() {
            slot["row_styles"] =
                serde_json::Value::Array(runs_json(&sheet.row_styles, &book.styles, 0..u32::MAX));
        }
        if !sheet.column_styles.is_empty() {
            slot["column_styles"] = serde_json::Value::Array(runs_json(
                &sheet.column_styles,
                &book.styles,
                0..u32::MAX,
            ));
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    fn bold() -> Style {
        Style {
            font: Font {
                bold: true,
                ..Font::default()
            },
            ..Style::default()
        }
    }

    fn filled(rgb: [u8; 3]) -> Style {
        Style {
            fill: Fill {
                pattern: 1,
                fg: Color::Rgb(rgb),
                bg: Color::Auto,
            },
            ..Style::default()
        }
    }

    fn sized(hundredths: u16) -> Style {
        Style {
            font: Font {
                size: hundredths,
                ..Font::default()
            },
            ..Style::default()
        }
    }

    fn book() -> Workbook {
        let mut wb = Workbook::default();
        wb.sheets.push(Sheet::new("One"));
        wb
    }

    #[test]
    fn cell_is_112_bytes_and_the_gate_says_so() {
        // Compile-time gate: the cell grew by one u32 (104 -> 112 with padding).
        const _: () = assert!(size_of::<Cell>() == 112);
        assert_eq!(size_of::<Cell>(), 112);
    }

    #[test]
    fn a_million_styled_cells_fit_the_budget_by_estimate() {
        // An estimate, not a measurement: the cell vector's bytes at 1M cells.
        // The RSS of a real 1M-cell build is measured at S5 (design section 6).
        let bytes = 1_000_000 * size_of::<Cell>();
        assert!(bytes <= 107 * 1024 * 1024, "{bytes} bytes");
        let reserved = Vec::<Cell>::with_capacity(100_000);
        assert!(reserved.capacity() * size_of::<Cell>() <= 11 * 1024 * 1024);
    }

    #[test]
    fn the_default_look_is_entry_zero_and_always_present() {
        let table = StyleTable::default();
        assert_eq!(table.count(), 1);
        assert_eq!(table.find(&Style::default()), Some(0));
        assert_eq!(table.style(0), Some(Style::default()));
        assert_eq!(table.xf(0), Some(Xf::default()));
        assert_eq!(table.style(1), None);
    }

    #[test]
    fn interning_dedups_by_value() {
        let mut table = StyleTable::default();
        let a = table.intern(&bold()).unwrap();
        let b = table.intern(&bold()).unwrap();
        assert_eq!(a, b);
        assert_ne!(a, 0);
        assert_eq!(table.count(), 2);
        assert_eq!(table.style(a), Some(bold()));
        // A look that shares a font with an existing one shares the font entry.
        let red_bold = Style {
            fill: Fill {
                pattern: 1,
                fg: Color::Rgb([255, 0, 0]),
                bg: Color::Auto,
            },
            ..bold()
        };
        let c = table.intern(&red_bold).unwrap();
        assert_eq!(table.xf(a).unwrap().font, table.xf(c).unwrap().font);
        assert_ne!(table.xf(a).unwrap().fill, table.xf(c).unwrap().fill);
        assert_eq!(table.style(c), Some(red_bold));
    }

    #[test]
    fn colours_that_differ_only_in_kind_are_different_looks() {
        let mut table = StyleTable::default();
        let rgb = table.intern(&filled([0, 0, 0])).unwrap();
        let theme = table
            .intern(&Style {
                fill: Fill {
                    pattern: 1,
                    fg: Color::Theme {
                        index: 1,
                        tint: 0,
                        rgb: [0, 0, 0],
                    },
                    bg: Color::Auto,
                },
                ..Style::default()
            })
            .unwrap();
        let indexed = table
            .intern(&Style {
                fill: Fill {
                    pattern: 1,
                    fg: Color::Indexed(0),
                    bg: Color::Auto,
                },
                ..Style::default()
            })
            .unwrap();
        assert!(rgb != theme && theme != indexed && rgb != indexed);
    }

    #[test]
    fn the_cap_refuses_the_next_look_by_name_and_changes_nothing() {
        let mut table = StyleTable::default();
        // Sizes 1..=65534 give 65,534 distinct looks, plus the default: the cap.
        for size in 1..MAX_CELL_STYLES as u16 {
            table.intern(&sized(size)).unwrap();
        }
        assert_eq!(table.count(), MAX_CELL_STYLES);
        // An existing look is still found at the cap.
        assert_eq!(table.intern(&sized(1)).unwrap(), 1);
        let before = table.count();
        let error = table.intern(&sized(u16::MAX)).unwrap_err();
        assert_eq!(
            error,
            StyleError::TableFull {
                limit: MAX_CELL_STYLES
            }
        );
        assert!(error.to_string().contains("65535"));
        assert_eq!(table.count(), before);
        assert_eq!(table.find(&sized(u16::MAX)), None);
        // A refused look leaves no orphan font behind either.
        assert_eq!(table.fonts.len(), MAX_CELL_STYLES);
    }

    #[test]
    fn the_cap_is_on_looks_not_on_components() {
        // 65,535 looks that share one font need one font, not 65,535.
        let mut table = StyleTable::default();
        for r in 0..(MAX_CELL_STYLES as u32 - 1) {
            let style = Style {
                fill: Fill {
                    pattern: 1,
                    fg: Color::Rgb([(r & 0xff) as u8, (r >> 8) as u8, 0]),
                    bg: Color::Auto,
                },
                ..Style::default()
            };
            table.intern(&style).unwrap();
        }
        assert_eq!(table.count(), MAX_CELL_STYLES);
        assert_eq!(table.fonts.len(), 1);
    }

    #[test]
    fn a_cell_style_is_zero_for_a_missing_cell() {
        let sheet = Sheet::new("S");
        assert_eq!(sheet.cell_style(3, 3), 0);
        assert_eq!(sheet.resolved_style(3, 3), 0);
    }

    #[test]
    fn setting_a_missing_cell_creates_a_style_only_cell() {
        let mut sheet = Sheet::new("S");
        sheet.set_cell_style(2, 5, 7).unwrap();
        assert_eq!(sheet.cells.len(), 1);
        assert!(sheet.cells[0].is_style_only());
        assert_eq!(sheet.cell_style(2, 5), 7);
        assert_eq!(sheet.resolved_style(2, 5), 7);
        // Setting it again changes it in place.
        sheet.set_cell_style(2, 5, 9).unwrap();
        assert_eq!(sheet.cell_style(2, 5), 9);
        assert_eq!(sheet.cells.len(), 1);
    }

    #[test]
    fn a_style_only_cell_does_not_extend_the_used_range() {
        let mut sheet = Sheet::new("S");
        sheet.set_cell_style(900, 40, 3).unwrap();
        assert_eq!(sheet.extent(), (0, 0));
        sheet.set(Cell::new(4, 2, crate::sheet::Value::Number(1.0)));
        assert_eq!(sheet.extent(), (5, 3));
    }

    #[test]
    fn a_style_only_row_is_not_yielded_as_a_row() {
        let mut sheet = Sheet::new("S");
        sheet.set_cell_style(1, 0, 4).unwrap();
        sheet.set(Cell::new(2, 0, crate::sheet::Value::Text("x".into())));
        sheet.set_cell_style(2, 3, 4).unwrap();
        let rows: Vec<u32> = sheet.rows().map(|(row, _)| row).collect();
        assert_eq!(rows, vec![2]);
    }

    #[test]
    fn setting_zero_on_a_content_cell_keeps_the_cell() {
        let mut sheet = Sheet::new("S");
        sheet.set(Cell::new(0, 0, crate::sheet::Value::Number(1.0)));
        sheet.set_cell_style(0, 0, 5).unwrap();
        sheet.set_cell_style(0, 0, 0).unwrap();
        assert_eq!(sheet.cells.len(), 1);
        assert_eq!(sheet.cell_style(0, 0), 0);
    }

    #[test]
    fn setting_zero_on_a_style_only_cell_removes_it_when_no_run_applies() {
        let mut sheet = Sheet::new("S");
        sheet.set_cell_style(1, 1, 5).unwrap();
        sheet.set_cell_style(1, 1, 0).unwrap();
        assert!(sheet.cells.is_empty());
    }

    #[test]
    fn resolution_is_cell_then_row_then_column_then_default() {
        let mut sheet = Sheet::new("S");
        sheet.set_column_style(2, 2, 10);
        sheet.set_row_style(5, 5, 20);
        // Neither: default.
        assert_eq!(sheet.resolved_style(0, 0), 0);
        // Column only.
        assert_eq!(sheet.resolved_style(0, 2), 10);
        // Row beats column where both cover an absent cell.
        assert_eq!(sheet.resolved_style(5, 2), 20);
        // A present cell beats both, including when it is 0.
        sheet.set(Cell::new(5, 2, crate::sheet::Value::Number(1.0)));
        assert_eq!(sheet.resolved_style(5, 2), 0);
        sheet.set_cell_style(5, 2, 30).unwrap();
        assert_eq!(sheet.resolved_style(5, 2), 30);
    }

    #[test]
    fn a_zero_row_run_is_no_run_so_the_column_shows_through() {
        let mut sheet = Sheet::new("S");
        sheet.set_column_style(0, 0, 10);
        sheet.set_row_style(3, 3, 20);
        sheet.set_row_style(3, 3, 0);
        assert_eq!(sheet.resolved_style(3, 0), 10);
        assert!(sheet.row_styles.is_empty());
    }

    #[test]
    fn a_zero_on_a_missing_cell_inside_a_styled_row_is_refused_by_name() {
        let mut sheet = Sheet::new("S");
        sheet.set_row_style(4, 4, 6);
        let error = sheet.set_cell_style(4, 9, 0).unwrap_err();
        assert!(
            matches!(error, StyleError::DefaultNeedsCell { ref reference } if reference == "J5")
        );
        assert!(sheet.cells.is_empty());
        // Nothing covers a missing cell, so the same zero is a no-op.
        sheet.set_cell_style(5, 9, 0).unwrap();
        assert!(sheet.cells.is_empty());
    }

    #[test]
    fn runs_are_sorted_disjoint_and_merged_when_they_touch() {
        let mut sheet = Sheet::new("S");
        sheet.set_row_style(10, 19, 4);
        sheet.set_row_style(20, 29, 4);
        assert_eq!(
            sheet.row_styles,
            vec![StyleRun {
                first: 10,
                last: 29,
                xf: 4
            }]
        );
        // Overwriting the middle splits the run in two, with the new one between.
        sheet.set_row_style(15, 16, 9);
        assert_eq!(
            sheet.row_styles,
            vec![
                StyleRun {
                    first: 10,
                    last: 14,
                    xf: 4
                },
                StyleRun {
                    first: 15,
                    last: 16,
                    xf: 9
                },
                StyleRun {
                    first: 17,
                    last: 29,
                    xf: 4
                },
            ]
        );
        // Clearing the new run's range merges the outer pieces back into one.
        sheet.set_row_style(15, 16, 4);
        assert_eq!(sheet.row_styles.len(), 1);
    }

    #[test]
    fn a_column_run_covering_a_million_rows_is_one_run() {
        let mut sheet = Sheet::new("S");
        sheet.set_column_style(3, 3, 2);
        assert_eq!(sheet.column_styles.len(), 1);
        assert_eq!(sheet.resolved_style(1_048_575, 3), 2);
        assert_eq!(sheet.resolved_style(1_048_575, 4), 0);
    }

    #[test]
    fn run_lookup_is_by_binary_search_over_the_runs() {
        let runs = vec![
            StyleRun {
                first: 2,
                last: 4,
                xf: 1,
            },
            StyleRun {
                first: 9,
                last: 9,
                xf: 2,
            },
        ];
        assert_eq!(run_at(&runs, 0), 0);
        assert_eq!(run_at(&runs, 2), 1);
        assert_eq!(run_at(&runs, 4), 1);
        assert_eq!(run_at(&runs, 5), 0);
        assert_eq!(run_at(&runs, 9), 2);
        assert_eq!(run_at(&runs, 10), 0);
    }

    #[test]
    fn a_workbook_style_round_trip_resolves_by_value() {
        let mut wb = book();
        wb.set_cell_style(0, 1, 1, &bold()).unwrap();
        wb.set_row_style(0, 4, 4, &filled([1, 2, 3])).unwrap();
        assert_eq!(wb.effective_style(0, 1, 1), Some(bold()));
        assert_eq!(wb.effective_style(0, 4, 0), Some(filled([1, 2, 3])));
        assert_eq!(wb.effective_style(0, 0, 0), Some(Style::default()));
        assert_eq!(wb.effective_style(7, 0, 0), None);
    }

    #[test]
    fn workbook_refusals_name_the_case_and_change_nothing() {
        let mut wb = book();
        let interned = wb.styles.count();
        assert_eq!(
            wb.set_cell_style(3, 0, 0, &bold()),
            Err(StyleError::NoSuchSheet { index: 3 })
        );
        assert!(matches!(
            wb.set_cell_style(0, MAX_ROWS, 0, &bold()),
            Err(StyleError::OutOfBounds { .. })
        ));
        assert!(matches!(
            wb.set_row_style(0, 5, 2, &bold()),
            Err(StyleError::OutOfBounds { .. })
        ));
        assert!(matches!(
            wb.set_column_style(0, 0, MAX_COLUMNS, &bold()),
            Err(StyleError::OutOfBounds { .. })
        ));
        assert_eq!(wb.styles.count(), interned);
        assert!(wb.sheets[0].cells.is_empty());
        assert!(wb.sheets[0].row_styles.is_empty());
    }

    #[test]
    fn a_refused_default_leaves_the_table_as_it_was() {
        let mut wb = book();
        wb.set_row_style(0, 2, 2, &filled([9, 9, 9])).unwrap();
        let interned = wb.styles.count();
        // The default on a cell inside the styled row is refused. The default is
        // already entry 0, so the refusal must not add an entry either.
        assert!(matches!(
            wb.set_cell_style(0, 2, 0, &Style::default()),
            Err(StyleError::DefaultNeedsCell { .. })
        ));
        assert_eq!(wb.styles.count(), interned);
    }

    #[test]
    fn shifting_runs_on_insert_splits_a_straddler_and_leaves_the_gap_open() {
        let mut runs = vec![StyleRun {
            first: 2,
            last: 8,
            xf: 1,
        }];
        shift_runs(&mut runs, 5, 3, false);
        assert_eq!(
            runs,
            vec![
                StyleRun {
                    first: 2,
                    last: 4,
                    xf: 1
                },
                StyleRun {
                    first: 8,
                    last: 11,
                    xf: 1
                },
            ]
        );
    }

    #[test]
    fn shifting_runs_on_delete_keeps_the_parts_outside_the_span() {
        let mut runs = vec![
            StyleRun {
                first: 0,
                last: 3,
                xf: 1,
            },
            StyleRun {
                first: 6,
                last: 12,
                xf: 2,
            },
            StyleRun {
                first: 20,
                last: 22,
                xf: 3,
            },
        ];
        // Delete rows 2..=7 (count 6 at 2).
        shift_runs(&mut runs, 2, 6, true);
        assert_eq!(
            runs,
            vec![
                StyleRun {
                    first: 0,
                    last: 1,
                    xf: 1
                },
                StyleRun {
                    first: 2,
                    last: 6,
                    xf: 2
                },
                StyleRun {
                    first: 14,
                    last: 16,
                    xf: 3
                },
            ]
        );
    }

    #[test]
    fn insert_then_delete_of_the_same_rows_restores_the_runs_exactly() {
        let original = vec![
            StyleRun {
                first: 1,
                last: 9,
                xf: 4,
            },
            StyleRun {
                first: 12,
                last: 12,
                xf: 5,
            },
        ];
        for at in 0..14 {
            for count in 1..4 {
                let mut runs = original.clone();
                shift_runs(&mut runs, at, count, false);
                shift_runs(&mut runs, at, count, true);
                assert_eq!(runs, original, "insert {count} at {at}");
            }
        }
    }

    #[test]
    fn an_inserted_column_inherits_its_left_neighbours_run() {
        let mut wb = book();
        wb.set_column_style(0, 0, 0, &bold()).unwrap();
        wb.set_column_style(0, 1, 1, &filled([7, 7, 7])).unwrap();
        let a = wb.styles.find(&bold()).unwrap();
        let b = wb.styles.find(&filled([7, 7, 7])).unwrap();
        // Insert a column before column 1: the old column 1 moves to 2, and the
        // new column 1 takes the style of column 0, its left neighbour.
        wb.insert_columns(0, 1, 1).unwrap();
        assert_eq!(wb.sheets[0].column_style(0), a);
        assert_eq!(wb.sheets[0].column_style(1), a);
        assert_eq!(wb.sheets[0].column_style(2), b);
        assert_eq!(wb.sheets[0].column_styles.len(), 2);
        // Undoing the insert (a delete of the same column) gives the runs back.
        wb.delete_columns(0, 1, 1).unwrap();
        assert_eq!(wb.sheets[0].column_style(0), a);
        assert_eq!(wb.sheets[0].column_style(1), b);
        assert_eq!(wb.sheets[0].column_style(2), 0);
    }

    #[test]
    fn a_new_column_at_the_left_edge_is_uncovered() {
        let mut wb = book();
        wb.set_column_style(0, 1, 1, &bold()).unwrap();
        wb.insert_columns(0, 0, 1).unwrap();
        // No left neighbour, so column 0 is uncovered and the old column 1 is 2.
        assert_eq!(wb.sheets[0].column_style(0), 0);
        assert_eq!(
            wb.sheets[0].column_style(2),
            wb.styles.find(&bold()).unwrap()
        );
    }

    /// The same content with and without formatting, for the persistence and
    /// serde tests below.
    fn plain_sheet() -> Sheet {
        let mut sheet = Sheet::new("Figures");
        sheet.set(Cell::new(0, 0, crate::sheet::Value::Text("Total".into())));
        sheet.set(Cell::new(0, 1, crate::sheet::Value::Number(1783.5)));
        sheet.set(Cell::new(7, 1, crate::sheet::Value::Number(2.0)));
        sheet.column_widths = vec![12.0, 9.0];
        sheet
    }

    fn styled_sheet() -> Sheet {
        let mut sheet = plain_sheet();
        // Style a content cell, a missing cell (style-only), and whole rows
        // and columns, so every style-carrying field is non-empty.
        sheet.set_cell_style(0, 1, 3).unwrap();
        sheet.set_cell_style(4, 4, 2).unwrap();
        sheet.set_row_style(5, 9, 6);
        sheet.set_column_style(0, 0, 7);
        sheet
    }

    /// Styling content cells and whole rows and columns leaves the sheet record
    /// as it was: their looks are in the styles payload (stage S1), not here.
    #[test]
    fn the_adf_sheet_record_is_byte_identical_with_or_without_styles() {
        use crate::adf::codec::{StringTable, encode_sheet};
        let mut styled = plain_sheet();
        styled.set_cell_style(0, 1, 3).unwrap();
        styled.set_row_style(5, 9, 6);
        styled.set_column_style(0, 0, 7);
        let plain = encode_sheet(&plain_sheet(), &mut StringTable::new());
        assert_eq!(plain, encode_sheet(&styled, &mut StringTable::new()));
    }

    /// A style-only cell is an empty cell record once it is persisted (S1), so
    /// the sheet record grows by exactly that cell; its look is in the payload.
    #[test]
    fn a_style_only_cell_adds_one_empty_record_to_the_sheet() {
        use crate::adf::codec::{StringTable, encode_sheet};
        let plain = encode_sheet(&plain_sheet(), &mut StringTable::new());
        let styled = encode_sheet(&styled_sheet(), &mut StringTable::new());
        assert!(styled.len() > plain.len());
    }

    #[test]
    fn serde_forms_of_a_sheet_ignore_styles() {
        let plain = serde_json::to_value(plain_sheet()).unwrap();
        // Styling existing content, and whole rows and columns, changes no byte
        // of the JSON. Only a style-only cell would add an entry; this sheet has
        // none, so the check covers the content and the runs.
        let mut styled = plain_sheet();
        styled.set_cell_style(0, 1, 3).unwrap();
        styled.set_row_style(5, 9, 6);
        styled.set_column_style(0, 0, 7);
        assert_eq!(serde_json::to_value(styled).unwrap(), plain);
    }

    #[test]
    fn serde_forms_of_a_workbook_ignore_the_style_table() {
        let mut plain = Workbook::default();
        plain.sheets.push(plain_sheet());
        let mut styled = plain.clone();
        styled
            .set_cell_style(
                0,
                0,
                0,
                &Style {
                    font: Font {
                        bold: true,
                        ..Font::default()
                    },
                    ..Style::default()
                },
            )
            .unwrap();
        assert_eq!(styled.styles.count(), 2);
        assert_eq!(
            serde_json::to_value(&styled).unwrap(),
            serde_json::to_value(&plain).unwrap()
        );
    }

    /// Stage S1 writes a style-only cell as an empty record (S0 skipped it). Its
    /// look is in the styles payload, so the record carries no style of its own.
    #[test]
    fn a_style_only_cell_is_written_as_an_empty_record() {
        use crate::adf::codec::{StringTable, decode_sheet, encode_sheet};
        let mut sheet = plain_sheet();
        sheet.set_cell_style(3, 3, 5).unwrap();
        assert_eq!(sheet.cells.len(), 4);
        let mut table = StringTable::new();
        let bytes = encode_sheet(&sheet, &mut table);
        let strings = table.encode();
        let heap = crate::adf::codec::StringHeap::parse(&strings).unwrap();
        let back = decode_sheet(&bytes, &heap).unwrap();
        assert_eq!(back.cells.len(), 4);
        let empty = back.cell(3, 3).unwrap();
        assert!(empty.value.is_empty());
        assert_eq!(empty.style, 0, "the look is not in the sheet record");
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;
    use crate::sheet::Value as CellValue;
    use serde_json::json;

    #[test]
    fn colours_are_hex_auto_theme_or_indexed_on_the_wire_and_round_trip() {
        let cases = [
            (Color::Auto, json!("auto")),
            (Color::Rgb([0xFF, 0xEE, 0x00]), json!("#FFEE00")),
            (
                Color::Theme {
                    index: 4,
                    tint: -250,
                    rgb: [0x44, 0x72, 0xC4],
                },
                json!({"theme": 4, "tint": -250, "rgb": "#4472C4"}),
            ),
            (Color::Indexed(9), json!({"indexed": 9})),
        ];
        for (color, wire) in cases {
            assert_eq!(serde_json::to_value(color).unwrap(), wire);
            let back: Color = serde_json::from_value(wire).unwrap();
            assert_eq!(back, color);
        }
    }

    #[test]
    fn a_colour_outside_the_wire_form_is_refused_by_name() {
        for bad in [
            json!("red"),
            json!("#FFF"),
            json!("#GGGGGG"),
            json!("ffeeff"),
        ] {
            let error = serde_json::from_value::<Color>(bad.clone()).unwrap_err();
            assert!(error.to_string().contains("#RRGGBB"), "{bad}: {error}");
        }
        let tint = json!({"theme": 1, "tint": 1500, "rgb": "#000000"});
        assert!(serde_json::from_value::<Color>(tint).is_err());
    }

    #[test]
    fn a_partial_look_takes_the_default_for_what_it_leaves_out() {
        let look: Style = serde_json::from_value(json!({"font": {"bold": true}})).unwrap();
        assert!(look.font.bold);
        assert_eq!(look.align, Align::default());
        assert_eq!(look.border, Border::default());
    }

    #[test]
    fn an_unstyled_workbook_is_its_serde_form_byte_for_byte() {
        let mut sheet = Sheet::new("One");
        sheet.set(Cell::new(0, 0, CellValue::Number(1.0)));
        let book = Workbook {
            sheets: vec![sheet],
            ..Default::default()
        };
        assert_eq!(workbook_json(&book), serde_json::to_value(&book).unwrap());
        assert!(!has_looks(&book));
    }

    #[test]
    fn a_styled_cell_and_its_run_carry_the_look_and_an_unstyled_cell_does_not() {
        let mut book = Workbook {
            sheets: vec![Sheet::new("One"), Sheet::new("Two")],
            ..Default::default()
        };
        book.sheets[0].set(Cell::new(0, 0, CellValue::Number(1.0)));
        book.sheets[0].set(Cell::new(0, 1, CellValue::Number(2.0)));
        let bold = Style {
            font: Font {
                bold: true,
                ..Font::default()
            },
            ..Style::default()
        };
        book.set_cell_style(0, 0, 0, &bold).unwrap();
        book.set_column_style(0, 1, 1, &bold).unwrap();
        let value = workbook_json(&book);
        let cells = &value["sheets"][0]["cells"];
        assert_eq!(cells[0]["style"], serde_json::to_value(&bold).unwrap());
        assert!(
            cells[1].get("style").is_none(),
            "the cell is not in the run"
        );
        assert_eq!(value["sheets"][0]["column_styles"][0]["first"], 1);
        assert!(value["sheets"][0].get("row_styles").is_none());
        assert!(value["sheets"][1].get("column_styles").is_none());
        // A cell the run covers but that is not listed reads through the runs.
        let region = runs_json(&book.sheets[0].column_styles, &book.styles, 0..5);
        assert_eq!(region.len(), 1);
    }
}
