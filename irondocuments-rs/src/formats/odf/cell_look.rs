// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cell looks in ODS table-cell styles, as LibreOffice writes them: the font,
//! fill, border and alignment properties of a style, its parent chain, and the
//! interned [`Look`] each style resolves to.
//!
//! This is stage S2 of `docs/implementation/CELL_STYLES_DESIGN.md`, for ODS. A
//! property this module maps exactly is stored in the workbook's style table. A
//! property it maps approximately, or cannot map, is named by kind in the import
//! notes (`sheet::loss`). Nothing is dropped without a note.
//!
//! Inheritance: a style's properties are applied over its parent's, root first,
//! so an unstated property keeps the value it inherits. The chain starts at the
//! named `Default` cell style, which LibreOffice writes on every cell it does not
//! format. The file's `style:default-style` is not read: its wrap setting would
//! make every plain cell wrap, which a model default cannot say.
//!
//! Zero: a look equal to the default look (`Default` as resolved) is index 0. So
//! a plain workbook interns nothing.
//!
//! Placement: a row or column default is a run, and the cells that do not exist
//! take it (see `cell_style.rs`). [`plan_row`] decides, for one row, which look
//! is its run and which empty cells need a cell of their own. A whole row that
//! is formatted to the edge costs one run, not a cell per column.

use std::collections::{HashMap, HashSet};

use super::workbook::{length_in_cm, length_in_points};
use crate::cell_style::{
    BorderStyle, Color, Fill, HAlign, Script, Side, Style, StyleRun, StyleTable, Underline, VAlign,
};
use crate::sheet::{Cell, ImportNotes, Value, loss};
use crate::xml::{Element, ns};

/// Empty cells that hold a look their row or column does not give them, kept as
/// cells. Past this many in one workbook the rest are not kept, and noted.
pub(super) const MAX_STYLE_ONLY_CELLS: usize = 250_000;

/// Width of one indent level, in points. LibreOffice writes Excel's indent
/// level as 7.5 pt per level (two levels are `0.2083in`).
const POINTS_PER_INDENT_LEVEL: f64 = 7.5;
/// The most indent levels a file may state.
const MAX_INDENT_LEVEL: f64 = 250.0;
/// The last column of a worksheet, which a run that reaches the edge ends at.
const LAST_COLUMN: u32 = 16383;

/// The properties one style states. `None` is a property the style leaves to its
/// parent. Each field is the value the model stores.
#[derive(Clone, Default)]
pub(super) struct Props {
    font_name: Option<String>,
    font_size: Option<u16>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<Underline>,
    strike: Option<bool>,
    color: Option<Color>,
    script: Option<Script>,
    fill: Option<Fill>,
    /// Left, right, top and bottom, in that order.
    sides: [Option<Side>; 4],
    horizontal: Option<HAlign>,
    vertical: Option<VAlign>,
    wrap: Option<bool>,
    indent: Option<u8>,
    rotation: Option<u8>,
}

impl Props {
    /// Lay this style's stated properties over `style`.
    fn apply(&self, style: &mut Style) {
        if let Some(name) = &self.font_name {
            style.font.name = Some(name.clone());
        }
        if let Some(size) = self.font_size {
            style.font.size = size;
        }
        if let Some(bold) = self.bold {
            style.font.bold = bold;
        }
        if let Some(italic) = self.italic {
            style.font.italic = italic;
        }
        if let Some(underline) = self.underline {
            style.font.underline = underline;
        }
        if let Some(strike) = self.strike {
            style.font.strike = strike;
        }
        if let Some(color) = self.color {
            style.font.color = color;
        }
        if let Some(script) = self.script {
            style.font.script = script;
        }
        if let Some(fill) = self.fill {
            style.fill = fill;
        }
        let [left, right, top, bottom] = self.sides;
        if let Some(side) = left {
            style.border.left = side;
        }
        if let Some(side) = right {
            style.border.right = side;
        }
        if let Some(side) = top {
            style.border.top = side;
        }
        if let Some(side) = bottom {
            style.border.bottom = side;
        }
        if let Some(horizontal) = self.horizontal {
            style.align.horizontal = horizontal;
        }
        if let Some(vertical) = self.vertical {
            style.align.vertical = vertical;
        }
        if let Some(wrap) = self.wrap {
            style.align.wrap = wrap;
        }
        if let Some(indent) = self.indent {
            style.align.indent = indent;
        }
        if let Some(rotation) = self.rotation {
            style.align.rotation = rotation;
        }
    }
}

/// One table-cell style as the reader keeps it: its parent, why it cannot be
/// ignored (if it cannot), and what it states about the look.
#[derive(Clone, Default)]
pub(super) struct CellStyle {
    pub(super) parent: Option<String>,
    pub(super) unsupported: Option<String>,
    props: Props,
    /// Kinds of formatting this style states that the model does not hold.
    lossy: Vec<&'static str>,
}

impl CellStyle {
    pub(super) fn new(parent: Option<String>, unsupported: Option<String>) -> CellStyle {
        CellStyle {
            parent,
            unsupported,
            ..CellStyle::default()
        }
    }

    /// Read one child of a table-cell style. Children that carry no look are
    /// ignored here; the caller refuses the ones it cannot ignore.
    pub(super) fn absorb(&mut self, e: &Element) {
        if e.is(ns::ODF_STYLE, "table-cell-properties") {
            table_cell(e, &mut self.props, &mut self.lossy);
        } else if e.is(ns::ODF_STYLE, "text-properties") {
            text(e, &mut self.props, &mut self.lossy);
        } else if e.is(ns::ODF_STYLE, "paragraph-properties") {
            paragraph(e, &mut self.props, &mut self.lossy);
        }
    }
}

fn lose(lossy: &mut Vec<&'static str>, kind: &'static str) {
    if !lossy.contains(&kind) {
        lossy.push(kind);
    }
}

/// `#rrggbb`, the only colour form ODF writes.
fn rgb(value: &str) -> Option<Color> {
    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let n = u32::from_str_radix(hex, 16).ok()?;
    Some(Color::Rgb([(n >> 16) as u8, (n >> 8) as u8, n as u8]))
}

/// A cell background: `transparent` is no fill, a colour is a solid fill.
fn fill(value: &str) -> Option<Fill> {
    if value == "transparent" {
        return Some(Fill::default());
    }
    Some(Fill {
        pattern: 1,
        fg: rgb(value)?,
        bg: Color::Auto,
    })
}

/// One border edge, as `width style colour` (for example `0.74pt solid #000000`),
/// or `none`. Returns the side, and whether its line style is drawn approximately.
fn side(value: &str) -> Option<(Side, bool)> {
    if value == "none" || value == "hidden" {
        return Some((Side::default(), false));
    }
    let mut parts = value.split_whitespace();
    let width = length_in_points(parts.next()?).ok()?;
    let kind = parts.next()?;
    let color = match parts.next() {
        None => Color::Auto,
        Some(text) => rgb(text)?,
    };
    if parts.next().is_some() {
        return None;
    }
    let (style, approximate) = match kind {
        "solid" if width < 0.2 => (BorderStyle::Hair, false),
        "solid" if width < 1.0 => (BorderStyle::Thin, false),
        "solid" if width < 2.0 => (BorderStyle::Medium, false),
        "solid" => (BorderStyle::Thick, false),
        "dashed" if width < 1.0 => (BorderStyle::Dashed, false),
        "dashed" => (BorderStyle::MediumDashed, false),
        "dotted" => (BorderStyle::Dotted, false),
        "double" => (BorderStyle::Double, false),
        "groove" | "ridge" | "inset" | "outset" => (BorderStyle::Thin, true),
        _ => return None,
    };
    Some((Side { style, color }, approximate))
}

fn table_cell(e: &Element, p: &mut Props, lossy: &mut Vec<&'static str>) {
    if let Some(value) = e.attr_local("background-color") {
        match fill(value) {
            Some(fill) => p.fill = Some(fill),
            None => lose(lossy, loss::ODS_UNREADABLE),
        }
    }
    if let Some(value) = e.attr_local("border") {
        match side(value) {
            Some((side, approximate)) => {
                p.sides = [Some(side); 4];
                if approximate {
                    lose(lossy, loss::ODS_APPROXIMATE);
                }
            }
            None => lose(lossy, loss::ODS_UNREADABLE),
        }
    }
    // The single edges follow the whole-cell border, as ODF's own cascade does.
    for (local, index) in [
        ("border-left", 0),
        ("border-right", 1),
        ("border-top", 2),
        ("border-bottom", 3),
    ] {
        if let Some(value) = e.attr_local(local) {
            match side(value) {
                Some((side, approximate)) => {
                    p.sides[index] = Some(side);
                    if approximate {
                        lose(lossy, loss::ODS_APPROXIMATE);
                    }
                }
                None => lose(lossy, loss::ODS_UNREADABLE),
            }
        }
    }
    for local in ["diagonal-bl-tr", "diagonal-tl-br"] {
        if e.attr_local(local).is_some_and(|value| value != "none") {
            lose(lossy, loss::DIAGONAL_BORDER);
        }
    }
    if let Some(value) = e.attr_local("vertical-align") {
        match value {
            "top" => p.vertical = Some(VAlign::Top),
            "middle" => p.vertical = Some(VAlign::Center),
            "bottom" | "automatic" => p.vertical = Some(VAlign::Bottom),
            _ => lose(lossy, loss::ODS_UNREADABLE),
        }
    }
    if let Some(value) = e.attr_local("wrap-option") {
        match value {
            "wrap" => p.wrap = Some(true),
            "no-wrap" => p.wrap = Some(false),
            _ => lose(lossy, loss::ODS_UNREADABLE),
        }
    }
    if e.attr_local("shrink-to-fit") == Some("true") {
        lose(lossy, loss::CELL_OPTIONS);
    }
    if let Some(value) = e.attr_local("rotation-angle") {
        // ODF counts degrees counter-clockwise. Excel's 0 to 90 is the same; its 91 to
        // 180 is clockwise, which is ODF's 270 to 359 (450 minus the angle).
        match value.parse::<u32>() {
            Ok(angle) if angle <= 90 => p.rotation = Some(angle as u8),
            Ok(angle) if (270..=359).contains(&angle) => p.rotation = Some((450 - angle) as u8),
            _ => lose(lossy, loss::ODS_ROTATION),
        }
    }
    if e.attr_local("direction")
        .is_some_and(|value| value != "ltr")
    {
        lose(lossy, loss::ODS_ROTATION);
    }
    if e.attr_local("cell-protect")
        .is_some_and(|value| value != "protected")
    {
        lose(lossy, loss::CELL_PROTECTION);
    }
    if e.attr_local("shadow").is_some_and(|value| value != "none") {
        lose(lossy, loss::ODS_EFFECTS);
    }
}

/// Where a character's script position reads as superscript, subscript or neither.
fn script(value: &str) -> Option<Script> {
    match value.split_whitespace().next()? {
        "super" => Some(Script::Superscript),
        "sub" => Some(Script::Subscript),
        other => {
            let percent: f64 = other.strip_suffix('%')?.parse().ok()?;
            Some(match percent {
                p if p > 0.0 => Script::Superscript,
                p if p < 0.0 => Script::Subscript,
                _ => Script::Baseline,
            })
        }
    }
}

fn text(e: &Element, p: &mut Props, lossy: &mut Vec<&'static str>) {
    if let Some(value) = e.attr_local("font-name") {
        p.font_name = Some(value.to_string());
    }
    if let Some(value) = e.attr_local("font-size") {
        match length_in_points(value) {
            Ok(points) if (0.01..=655.35).contains(&points) => {
                p.font_size = Some((points * 100.0).round() as u16);
            }
            _ => lose(lossy, loss::ODS_UNREADABLE),
        }
    }
    if let Some(value) = e.attr_local("font-weight") {
        match value {
            "bold" => p.bold = Some(true),
            "normal" => p.bold = Some(false),
            _ => match value.parse::<u16>() {
                Ok(weight @ 100..=900) => p.bold = Some(weight >= 600),
                _ => lose(lossy, loss::ODS_UNREADABLE),
            },
        }
    }
    if let Some(value) = e.attr_local("font-style") {
        match value {
            "italic" | "oblique" => p.italic = Some(true),
            "normal" => p.italic = Some(false),
            _ => lose(lossy, loss::ODS_UNREADABLE),
        }
    }
    let double = e.attr_local("text-underline-type") == Some("double");
    if let Some(value) = e.attr_local("text-underline-style") {
        match value {
            "none" => p.underline = Some(Underline::None),
            "solid" => {
                p.underline = Some(if double {
                    Underline::Double
                } else {
                    Underline::Single
                })
            }
            // Dotted, dashed and wavy underlines are drawn as a plain line.
            _ => {
                p.underline = Some(if double {
                    Underline::Double
                } else {
                    Underline::Single
                });
                lose(lossy, loss::ODS_APPROXIMATE);
            }
        }
    }
    if e.attr_local("text-underline-color")
        .is_some_and(|value| value != "font-color")
    {
        lose(lossy, loss::ODS_LINE_COLOUR);
    }
    if let Some(value) = e.attr_local("text-line-through-style") {
        match value {
            "none" => p.strike = Some(false),
            "solid" => p.strike = Some(true),
            _ => {
                p.strike = Some(true);
                lose(lossy, loss::ODS_APPROXIMATE);
            }
        }
    }
    if let Some(value) = e.attr_local("color") {
        match rgb(value) {
            Some(color) => p.color = Some(color),
            None => lose(lossy, loss::ODS_UNREADABLE),
        }
    } else if e.attr_local("use-window-font-color") == Some("true") {
        p.color = Some(Color::Auto);
    }
    if let Some(value) = e.attr_local("text-position") {
        match script(value) {
            Some(script) => p.script = Some(script),
            None => lose(lossy, loss::ODS_UNREADABLE),
        }
    }
    if e.attr_local("text-outline") == Some("true")
        || e.attr_local("font-relief")
            .is_some_and(|value| value != "none")
        || e.attr_local("text-shadow")
            .is_some_and(|value| value != "none")
    {
        lose(lossy, loss::ODS_EFFECTS);
    }
}

fn paragraph(e: &Element, p: &mut Props, lossy: &mut Vec<&'static str>) {
    if e.attr_local("text-align-source") == Some("value-type") {
        p.horizontal = Some(HAlign::General);
    } else if let Some(value) = e.attr_local("text-align") {
        p.horizontal = match value {
            "start" | "left" => Some(HAlign::Left),
            "end" | "right" => Some(HAlign::Right),
            "center" => Some(HAlign::Center),
            "justify" => Some(HAlign::Justify),
            _ => {
                lose(lossy, loss::ODS_UNREADABLE);
                None
            }
        };
    }
    if let Some(value) = e.attr_local("margin-left") {
        match length_in_points(value) {
            Ok(points) => {
                let level = (points / POINTS_PER_INDENT_LEVEL).round();
                if level <= MAX_INDENT_LEVEL {
                    p.indent = Some(level as u8);
                } else {
                    lose(lossy, loss::ODS_UNREADABLE);
                }
            }
            Err(_) => lose(lossy, loss::ODS_UNREADABLE),
        }
    }
    if let Some(value) = e.attr_local("text-indent")
        && !matches!(length_in_cm(value), Ok(cm) if cm == 0.0)
    {
        lose(lossy, loss::ODS_FIRST_LINE_INDENT);
    }
}

/// The properties of a style and its ancestors, applied root first. Returns the
/// look and the kinds of formatting the chain states that the model does not hold.
fn style_of(
    cells: &HashMap<String, CellStyle>,
    name: Option<&str>,
) -> Result<(Style, Vec<&'static str>), String> {
    let start = match name {
        Some(name) => Some(name),
        None if cells.contains_key("Default") => Some("Default"),
        None => None,
    };
    let mut chain: Vec<&CellStyle> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut current = start;
    while let Some(n) = current {
        if !seen.insert(n) || seen.len() > 64 {
            return Err(format!(
                "cell style '{n}' inherits in a cycle or too deeply"
            ));
        }
        let style = cells
            .get(n)
            .ok_or_else(|| format!("cell style '{n}' is not defined"))?;
        chain.push(style);
        current = style.parent.as_deref();
    }
    let mut look = Style::default();
    let mut lossy: Vec<&'static str> = Vec::new();
    for style in chain.iter().rev().copied() {
        style.props.apply(&mut look);
        for kind in &style.lossy {
            lose(&mut lossy, kind);
        }
    }
    Ok((look, lossy))
}

/// A cell look as the import uses it: its index in the table, and what the look
/// holds that the model does not.
#[derive(Clone)]
pub(super) struct Look {
    pub(super) xf: u32,
    pub(super) lossy: Vec<&'static str>,
    /// The table is full, so the look is kept as the default.
    pub(super) capped: bool,
}

/// The workbook's looks, resolved from its styles and interned into its table,
/// with the import notes they give rise to.
pub(super) struct Looks<'a> {
    table: &'a mut StyleTable,
    cells: &'a HashMap<String, CellStyle>,
    spans: &'a HashMap<String, CellStyle>,
    /// The document default look. A look equal to it is index 0.
    base: Style,
    named: HashMap<String, Look>,
    default: Option<Look>,
    pub(super) notes: ImportNotes,
    /// Empty cells that hold a look, kept so far across the workbook.
    pub(super) style_cells: usize,
}

impl<'a> Looks<'a> {
    pub(super) fn new(
        table: &'a mut StyleTable,
        cells: &'a HashMap<String, CellStyle>,
        spans: &'a HashMap<String, CellStyle>,
    ) -> Looks<'a> {
        // A broken default style is reported where a cell uses it, not here.
        let base = style_of(cells, None)
            .map(|(style, _)| style)
            .unwrap_or_default();
        Looks {
            table,
            cells,
            spans,
            base,
            named: HashMap::new(),
            default: None,
            notes: ImportNotes::new(),
            style_cells: 0,
        }
    }

    /// The look of a named cell style, or of the default when `name` is `None`.
    pub(super) fn resolve(&mut self, name: Option<&str>) -> Result<Look, String> {
        let cached = match name {
            Some(name) => self.named.get(name),
            None => self.default.as_ref(),
        };
        if let Some(look) = cached {
            return Ok(look.clone());
        }
        let (style, lossy) = style_of(self.cells, name)?;
        let look = self.look_of(style, lossy);
        match name {
            Some(name) => {
                self.named.insert(name.to_string(), look.clone());
            }
            None => self.default = Some(look.clone()),
        }
        Ok(look)
    }

    /// Whether the workbook has a text style of this name, which a span may name.
    pub(super) fn has_span(&self, name: &str) -> bool {
        self.spans.contains_key(name)
    }

    /// The look of a cell whose text is one span: the cell's look with the span's
    /// text properties laid over it.
    pub(super) fn resolve_span(&mut self, name: Option<&str>, span: &str) -> Result<Look, String> {
        let spans = self.spans;
        let text = spans
            .get(span)
            .ok_or_else(|| format!("text style '{span}' is not defined"))?;
        let (mut style, mut lossy) = style_of(self.cells, name)?;
        text.props.apply(&mut style);
        for kind in &text.lossy {
            lose(&mut lossy, kind);
        }
        Ok(self.look_of(style, lossy))
    }

    /// Intern a resolved look, or keep it as the default when it is the document's
    /// default or the table is full.
    fn look_of(&mut self, style: Style, lossy: Vec<&'static str>) -> Look {
        if style == self.base {
            return Look {
                xf: 0,
                lossy,
                capped: false,
            };
        }
        match self.table.intern(&style) {
            Ok(xf) => Look {
                xf,
                lossy,
                capped: false,
            },
            Err(_) => Look {
                xf: 0,
                lossy: Vec::new(),
                capped: true,
            },
        }
    }

    /// Note what a look that the model stores at `place` does not carry.
    pub(super) fn note(&mut self, sheet: &str, place: &str, look: &Look) {
        if look.capped {
            self.kind(sheet, loss::STYLE_CAP, place);
        }
        for kind in &look.lossy {
            self.kind(sheet, kind, place);
        }
    }

    /// Note one loss of `kind` at `place`.
    pub(super) fn kind(&mut self, sheet: &str, kind: &str, place: &str) {
        self.notes
            .add(sheet, kind, place, format!("{sheet}!{place}: {kind}"));
    }
}

/// What a column range of one row holds, before the row is settled.
pub(super) enum Piece {
    /// A cell with content or a number format. It is stored with its look.
    Content {
        first: u32,
        next: u32,
        cell: Cell,
        look: Look,
    },
    /// Cells that hold nothing. `own` is the look the cells state, when they state
    /// one. Without one they take the row's default, or the column's.
    Blank {
        first: u32,
        next: u32,
        own: Option<Look>,
    },
}

/// The look a range of cells has: one value across it, or the column runs'.
#[derive(Clone, Copy)]
pub(super) enum Field {
    Uniform(u32),
    Columns,
}

fn value_at(field: Field, column_xf: u32) -> u32 {
    match field {
        Field::Uniform(xf) => xf,
        Field::Columns => column_xf,
    }
}

/// The sub-ranges of `first..=last` where the look the cells should have
/// (`desire`) differs from the look the model gives them (`cover`). Each is
/// `(first, last, desired)`, adjacent pieces of one look merged.
pub(super) fn mismatches(
    runs: &[StyleRun],
    first: u32,
    last: u32,
    desire: Field,
    cover: Field,
) -> Vec<(u32, u32, u32)> {
    if let (Field::Uniform(d), Field::Uniform(c)) = (desire, cover) {
        return if d == c {
            Vec::new()
        } else {
            vec![(first, last, d)]
        };
    }
    let mut out: Vec<(u32, u32, u32)> = Vec::new();
    let mut index = runs.partition_point(|run| run.last < first);
    let mut start = first;
    loop {
        // The column run covering `start`, or the gap before the next run.
        let (xf, end) = match runs.get(index) {
            Some(run) if run.first <= start => (run.xf, run.last.min(last)),
            Some(run) => (0, (run.first - 1).min(last)),
            None => (0, last),
        };
        let (d, c) = (value_at(desire, xf), value_at(cover, xf));
        if d != c {
            match out.last_mut() {
                Some(prev) if prev.2 == d && prev.1 + 1 == start => prev.1 = end,
                _ => out.push((start, end, d)),
            }
        }
        if end >= last {
            break;
        }
        start = end + 1;
        if runs.get(index).is_some_and(|run| run.last <= end) {
            index += 1;
        }
    }
    out
}

/// The look a blank range should have: its own, else the row default's, else
/// the column runs'.
fn blank_desire(own: Option<&Look>, row: Option<&Look>) -> Field {
    match (own, row) {
        (Some(look), _) => Field::Uniform(look.xf),
        (None, Some(row)) => Field::Uniform(row.xf),
        (None, None) => Field::Columns,
    }
}

/// Settle one row: the look of its row run, if it has one, and for each piece
/// the column ranges that need a cell of their own (`(first, last, look)`).
///
/// The segments a planned row needs cells for: per blank piece, `(first, last, xf)`
/// column ranges.
pub(super) type PlannedSegments = Vec<Vec<(u32, u32, u32)>>;

/// A row run is the row default when the row has a non-default one. Otherwise,
/// when the row ends in blank cells that state a look, that look becomes the
/// run, provided no other blank cell in the row would then show a look it
/// cannot have. A run is never a stand-in for a cell that must be default.
pub(super) fn plan_row(
    pieces: &[Piece],
    row: Option<&Look>,
    column_runs: &[StyleRun],
) -> (Option<Look>, PlannedSegments) {
    let trailing = match pieces.last() {
        Some(Piece::Blank {
            next: LAST_COLUMN_END,
            own: Some(look),
            ..
        }) if look.xf != 0 && !look.capped => Some(look.clone()),
        _ => None,
    };
    let run = match row {
        Some(look) if look.xf != 0 => Some(look.clone()),
        Some(_) => None,
        None => trailing.filter(|look| {
            // Every blank piece before the trailing one must be able to show
            // `look` or a non-default look of its own.
            let mut before = pieces.iter().rev().skip(1);
            before.all(|piece| match piece {
                Piece::Blank { first, next, own } => !mismatches(
                    column_runs,
                    *first,
                    next - 1,
                    blank_desire(own.as_ref(), None),
                    Field::Uniform(look.xf),
                )
                .iter()
                .any(|(_, _, d)| *d == 0),
                Piece::Content { .. } => true,
            })
        }),
    };
    let cover = match &run {
        Some(look) => Field::Uniform(look.xf),
        None => Field::Columns,
    };
    let plans = pieces
        .iter()
        .map(|piece| match piece {
            Piece::Content { .. } => Vec::new(),
            Piece::Blank { first, next, own } => {
                let desire = blank_desire(own.as_ref(), row);
                if matches!((desire, cover), (Field::Columns, Field::Columns)) {
                    return Vec::new();
                }
                mismatches(column_runs, *first, next - 1, desire, cover)
            }
        })
        .collect();
    (run, plans)
}

/// The column one past the last column of a worksheet.
const LAST_COLUMN_END: u32 = LAST_COLUMN + 1;

/// The cell a blank piece's style-only cell is built from.
pub(super) fn style_only_cell(column: u32, xf: u32) -> Cell {
    let mut cell = Cell::new(0, column, Value::Empty);
    cell.style = xf;
    cell
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cell_style::{MAX_CELL_STYLES, StyleTable};
    use std::collections::HashMap;

    /// A solid fill whose colour encodes `index`, so each index is its own look.
    fn fill_style(index: usize) -> Style {
        let mut style = Style::default();
        style.fill.pattern = 1;
        style.fill.fg = crate::cell_style::Color::Rgb([0, (index >> 8) as u8, index as u8]);
        style
    }

    #[test]
    fn a_look_past_the_table_cap_is_the_default_with_one_note() {
        let mut table = StyleTable::default();
        // Entry 0 is the default look, so this fills the table to its cap.
        for index in 1..MAX_CELL_STYLES {
            table.intern(&fill_style(index)).expect("below the cap");
        }
        assert_eq!(table.count(), MAX_CELL_STYLES);

        let cells: HashMap<String, CellStyle> = HashMap::new();
        let spans: HashMap<String, CellStyle> = HashMap::new();
        let mut looks = Looks::new(&mut table, &cells, &spans);
        let over = looks.look_of(fill_style(MAX_CELL_STYLES), Vec::new());
        assert!(over.capped);
        assert_eq!(over.xf, 0, "the default look stands in for it");
        looks.note("Looks", "A1", &over);
        let lines = looks.notes.into_lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("65,535"), "{lines:?}");
    }
}
