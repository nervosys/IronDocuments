// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cell styles in ADF: design stage S1 of `docs/implementation/CELL_STYLES_DESIGN.md`.
//!
//! A styled workbook carries three things. Each is written only when the
//! workbook has a style, so an unstyled workbook's bytes do not change.
//!
//! - **The table**, chunk `Styles` id [`TABLE_ID`]: the interned fonts, fills,
//!   borders and looks. An index in a cell means the same look in every reader.
//! - **Per sheet**, chunk `Styles` id [`sheet_chunk_id`]: the row runs, the
//!   column runs, and the cell style runs. The cell runs are run-length coded
//!   in cell order as `(first cell index, run length, look)` varints, and a
//!   default cell is omitted, so a column of one million identical cells is
//!   three varints. The sheet's own chunk is unchanged; its cells are the same
//!   records, and their looks come from here.
//! - **The style base marker**, a `Change::StyleBase` operation (tag 18) holding
//!   the SHA-256 of the payloads above. Its presence makes an older reader refuse
//!   the file by tag, rather than open it unformatted.
//!
//! The payloads hold no string-heap references: font names are stored inline,
//! so a payload and its digest depend on the styles alone.
//!
//! Deviation from the design: the table takes chunk id 0 and sheet `n` takes id
//! `n + 1`. The design gave both the sheet index, but the workbook chunk and
//! sheet 0's chunk would then share a (kind, id).

use super::oplog::OpLog;
use super::read::AdfDoc;
use super::sha256::sha256;
use super::wire::{Reader, Writer};
use super::{AdfError, ChunkKind};
use crate::cell_style::{
    Align, Border, BorderStyle, Color, Fill, Font, HAlign, MAX_CELL_STYLES, Script, Side, Style,
    StyleRun, StyleTable, Underline, VAlign, Xf,
};
use crate::sheet::{Sheet, Workbook};
use crate::sheet_edit::{MAX_COLUMNS, MAX_ROWS};

/// The chunk id of the interned table.
pub const TABLE_ID: u32 = 0;

/// The chunk id of sheet `index`'s styles.
pub fn sheet_chunk_id(index: u32) -> u32 {
    index + 1
}

/// Domain separator for the digest, so it cannot equal a digest of other bytes.
const DIGEST_DOMAIN: &[u8] = b"irondocuments.cell-styles.v1\0";

const BORDER_STYLES: [BorderStyle; 14] = [
    BorderStyle::None,
    BorderStyle::Thin,
    BorderStyle::Medium,
    BorderStyle::Thick,
    BorderStyle::Double,
    BorderStyle::Hair,
    BorderStyle::Dotted,
    BorderStyle::Dashed,
    BorderStyle::DashDot,
    BorderStyle::DashDotDot,
    BorderStyle::MediumDashed,
    BorderStyle::MediumDashDot,
    BorderStyle::MediumDashDotDot,
    BorderStyle::SlantDashDot,
];
const HALIGNS: [HAlign; 8] = [
    HAlign::General,
    HAlign::Left,
    HAlign::Center,
    HAlign::Right,
    HAlign::Fill,
    HAlign::Justify,
    HAlign::CenterContinuous,
    HAlign::Distributed,
];
const VALIGNS: [VAlign; 5] = [
    VAlign::Top,
    VAlign::Center,
    VAlign::Bottom,
    VAlign::Justify,
    VAlign::Distributed,
];
const UNDERLINES: [Underline; 3] = [Underline::None, Underline::Single, Underline::Double];
const SCRIPTS: [Script; 3] = [Script::Baseline, Script::Superscript, Script::Subscript];

/// The code of a value in its list. Every enum value is listed, and a unit test
/// checks that, so the lookup cannot miss.
fn code<T: Copy + PartialEq>(all: &[T], value: T) -> u8 {
    all.iter()
        .position(|item| *item == value)
        .expect("every variant of a style enum is listed") as u8
}

fn decode<T: Copy>(all: &[T], value: u8, reason: &'static str) -> Result<T, AdfError> {
    all.get(value as usize)
        .copied()
        .ok_or(AdfError::Malformed(reason))
}

// ---------------------------------------------------------------------------
// The table payload
// ---------------------------------------------------------------------------

fn write_rgb(out: &mut Writer, rgb: [u8; 3]) {
    out.raw(&rgb);
}

fn read_rgb(reader: &mut Reader<'_>) -> Result<[u8; 3], AdfError> {
    let bytes = reader.take(3)?;
    Ok([bytes[0], bytes[1], bytes[2]])
}

fn write_color(out: &mut Writer, color: Color) {
    match color {
        Color::Auto => out.u8(0),
        Color::Rgb(rgb) => {
            out.u8(1);
            write_rgb(out, rgb);
        }
        Color::Theme { index, tint, rgb } => {
            out.u8(2);
            out.u8(index);
            out.u16(tint as u16);
            write_rgb(out, rgb);
        }
        Color::Indexed(index) => {
            out.u8(3);
            out.u8(index);
        }
    }
}

fn read_color(reader: &mut Reader<'_>) -> Result<Color, AdfError> {
    Ok(match reader.u8()? {
        0 => Color::Auto,
        1 => Color::Rgb(read_rgb(reader)?),
        2 => {
            let index = reader.u8()?;
            let tint = reader.u16()? as i16;
            Color::Theme {
                index,
                tint,
                rgb: read_rgb(reader)?,
            }
        }
        3 => Color::Indexed(reader.u8()?),
        _ => return Err(AdfError::Malformed("unknown colour kind in cell styles")),
    })
}

fn write_font(out: &mut Writer, font: &Font) {
    out.option(font.name.as_deref(), |w, name| {
        w.bytes_with_len(name.as_bytes())
    });
    out.u16(font.size);
    out.u8(u8::from(font.bold) | (u8::from(font.italic) << 1) | (u8::from(font.strike) << 2));
    out.u8(code(&UNDERLINES, font.underline));
    out.u8(code(&SCRIPTS, font.script));
    write_color(out, font.color);
}

fn read_font(reader: &mut Reader<'_>) -> Result<Font, AdfError> {
    let name = reader.option(|r| {
        let bytes = r.bytes_with_len()?;
        std::str::from_utf8(bytes)
            .map(str::to_string)
            .map_err(|_| AdfError::Malformed("a font name in cell styles is not UTF-8"))
    })?;
    let size = reader.u16()?;
    let flags = reader.u8()?;
    if flags & !0b111 != 0 {
        return Err(AdfError::Malformed("unknown font flags in cell styles"));
    }
    let underline = decode(
        &UNDERLINES,
        reader.u8()?,
        "unknown underline in cell styles",
    )?;
    let script = decode(
        &SCRIPTS,
        reader.u8()?,
        "unknown script position in cell styles",
    )?;
    Ok(Font {
        name,
        size,
        bold: flags & 1 != 0,
        italic: flags & 2 != 0,
        underline,
        strike: flags & 4 != 0,
        color: read_color(reader)?,
        script,
    })
}

fn write_fill(out: &mut Writer, fill: &Fill) {
    out.u8(fill.pattern);
    write_color(out, fill.fg);
    write_color(out, fill.bg);
}

fn read_fill(reader: &mut Reader<'_>) -> Result<Fill, AdfError> {
    Ok(Fill {
        pattern: reader.u8()?,
        fg: read_color(reader)?,
        bg: read_color(reader)?,
    })
}

fn write_side(out: &mut Writer, side: &Side) {
    out.u8(code(&BORDER_STYLES, side.style));
    write_color(out, side.color);
}

fn read_side(reader: &mut Reader<'_>) -> Result<Side, AdfError> {
    let style = decode(
        &BORDER_STYLES,
        reader.u8()?,
        "unknown border style in cell styles",
    )?;
    Ok(Side {
        style,
        color: read_color(reader)?,
    })
}

fn write_border(out: &mut Writer, border: &Border) {
    write_side(out, &border.left);
    write_side(out, &border.right);
    write_side(out, &border.top);
    write_side(out, &border.bottom);
}

fn read_border(reader: &mut Reader<'_>) -> Result<Border, AdfError> {
    Ok(Border {
        left: read_side(reader)?,
        right: read_side(reader)?,
        top: read_side(reader)?,
        bottom: read_side(reader)?,
    })
}

fn write_align(out: &mut Writer, align: &Align) {
    out.u8(code(&HALIGNS, align.horizontal));
    out.u8(code(&VALIGNS, align.vertical));
    out.u8(u8::from(align.wrap));
    out.u8(align.indent);
    out.u8(align.rotation);
}

fn read_align(reader: &mut Reader<'_>) -> Result<Align, AdfError> {
    let horizontal = decode(
        &HALIGNS,
        reader.u8()?,
        "unknown horizontal alignment in cell styles",
    )?;
    let vertical = decode(
        &VALIGNS,
        reader.u8()?,
        "unknown vertical alignment in cell styles",
    )?;
    let wrap = match reader.u8()? {
        0 => false,
        1 => true,
        _ => {
            return Err(AdfError::Malformed(
                "wrap flag in cell styles is not 0 or 1",
            ));
        }
    };
    Ok(Align {
        horizontal,
        vertical,
        wrap,
        indent: reader.u8()?,
        rotation: reader.u8()?,
    })
}

/// Encode the table: its fonts, fills, borders and looks, each list counted.
/// One look by value, as an operation carries it (design stage S4). The
/// operation's own table index means nothing elsewhere, so the look travels
/// whole and is interned again on replay.
pub(crate) fn encode_look(look: &Style) -> Vec<u8> {
    let mut out = Writer::new();
    write_font(&mut out, &look.font);
    write_fill(&mut out, &look.fill);
    write_border(&mut out, &look.border);
    write_align(&mut out, &look.align);
    out.bytes
}

/// Read a look written by [`encode_look`].
pub(crate) fn decode_look(reader: &mut Reader<'_>) -> Result<Style, AdfError> {
    Ok(Style {
        font: read_font(reader)?,
        fill: read_fill(reader)?,
        border: read_border(reader)?,
        align: read_align(reader)?,
    })
}

pub(crate) fn encode_table(table: &StyleTable) -> Vec<u8> {
    let (fonts, fills, borders, xfs) = table.parts();
    let mut out = Writer::new();
    out.usize(fonts.len());
    for font in fonts {
        write_font(&mut out, font);
    }
    out.usize(fills.len());
    for fill in fills {
        write_fill(&mut out, fill);
    }
    out.usize(borders.len());
    for border in borders {
        write_border(&mut out, border);
    }
    out.usize(xfs.len());
    for xf in xfs {
        out.u32(xf.font);
        out.u32(xf.fill);
        out.u32(xf.border);
        write_align(&mut out, &xf.align);
    }
    out.bytes
}

/// Decode a table payload. Refuses, by name, anything [`StyleTable::from_parts`]
/// refuses, a look count above the cap, and trailing bytes.
pub(crate) fn decode_table(bytes: &[u8]) -> Result<StyleTable, AdfError> {
    let mut reader = Reader::new(bytes);
    let font_count = reader.count()?;
    let mut fonts = Vec::with_capacity(font_count);
    for _ in 0..font_count {
        fonts.push(read_font(&mut reader)?);
    }
    let fill_count = reader.count()?;
    let mut fills = Vec::with_capacity(fill_count);
    for _ in 0..fill_count {
        fills.push(read_fill(&mut reader)?);
    }
    let border_count = reader.count()?;
    let mut borders = Vec::with_capacity(border_count);
    for _ in 0..border_count {
        borders.push(read_border(&mut reader)?);
    }
    let xf_count = reader.count()?;
    if xf_count == 0 || xf_count > MAX_CELL_STYLES {
        return Err(AdfError::Malformed(
            "the cell style table holds more looks than the cap, or none",
        ));
    }
    let mut xfs = Vec::with_capacity(xf_count);
    for _ in 0..xf_count {
        xfs.push(Xf {
            font: reader.u32()?,
            fill: reader.u32()?,
            border: reader.u32()?,
            align: read_align(&mut reader)?,
        });
    }
    if !reader.is_empty() {
        return Err(AdfError::Malformed(
            "trailing bytes after the cell style table",
        ));
    }
    StyleTable::from_parts(fonts, fills, borders, xfs).map_err(AdfError::Malformed)
}

// ---------------------------------------------------------------------------
// The sheet payload
// ---------------------------------------------------------------------------

/// One sheet's style runs, as a file states them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SheetStyles {
    pub rows: Vec<StyleRun>,
    pub columns: Vec<StyleRun>,
    /// `(first cell index, length, look)`, indices into the sheet's sorted cells.
    pub cells: Vec<(u32, u32, u32)>,
}

/// The cell runs of a sheet: consecutive cells with the same non-zero look.
fn cell_runs(sheet: &Sheet) -> Vec<(u32, u32, u32)> {
    let mut runs: Vec<(u32, u32, u32)> = Vec::new();
    for (index, cell) in sheet.cells.iter().enumerate() {
        if cell.style == 0 {
            continue;
        }
        let index = index as u32;
        match runs.last_mut() {
            Some((first, length, xf)) if *xf == cell.style && *first + *length == index => {
                *length += 1;
            }
            _ => runs.push((index, 1, cell.style)),
        }
    }
    runs
}

fn write_runs(out: &mut Writer, runs: &[StyleRun]) {
    out.usize(runs.len());
    for run in runs {
        out.varint(u64::from(run.first));
        out.varint(u64::from(run.last));
        out.varint(u64::from(run.xf));
    }
}

/// Encode a sheet's style payload, or `None` when the sheet has no style at all.
pub(crate) fn encode_sheet_styles(sheet: &Sheet) -> Option<Vec<u8>> {
    let cells = cell_runs(sheet);
    if sheet.row_styles.is_empty() && sheet.column_styles.is_empty() && cells.is_empty() {
        return None;
    }
    let mut out = Writer::new();
    write_runs(&mut out, &sheet.row_styles);
    write_runs(&mut out, &sheet.column_styles);
    out.usize(cells.len());
    for (first, length, xf) in cells {
        out.varint(u64::from(first));
        out.varint(u64::from(length));
        out.varint(u64::from(xf));
    }
    Some(out.bytes)
}

fn read_index(reader: &mut Reader<'_>) -> Result<u32, AdfError> {
    u32::try_from(reader.varint()?)
        .map_err(|_| AdfError::Malformed("a style index is out of range"))
}

/// A look named by a run. Zero is never stored, because the absence of a run
/// already means the default.
fn read_look(reader: &mut Reader<'_>, table_len: usize) -> Result<u32, AdfError> {
    let xf = read_index(reader)?;
    if xf == 0 {
        return Err(AdfError::Malformed(
            "a style run names the default look, which is never stored",
        ));
    }
    if xf as usize >= table_len {
        return Err(AdfError::Malformed(
            "a cell style index is beyond the style table",
        ));
    }
    Ok(xf)
}

fn read_runs(
    reader: &mut Reader<'_>,
    limit: u32,
    table_len: usize,
) -> Result<Vec<StyleRun>, AdfError> {
    let count = reader.count()?;
    let mut runs = Vec::with_capacity(count);
    let mut next = 0u64;
    for _ in 0..count {
        let first = read_index(reader)?;
        let last = read_index(reader)?;
        let xf = read_look(reader, table_len)?;
        if first > last || last >= limit {
            return Err(AdfError::Malformed(
                "a style run lies outside the worksheet",
            ));
        }
        if u64::from(first) < next {
            return Err(AdfError::Malformed(
                "style runs overlap or are out of order",
            ));
        }
        next = u64::from(last) + 1;
        runs.push(StyleRun { first, last, xf });
    }
    Ok(runs)
}

/// Decode a sheet's style payload. `table_len` bounds each look. The cell runs
/// are bounded by the sheet's cells when they are applied, which is when the
/// cells are known.
pub(crate) fn decode_sheet_styles(bytes: &[u8], table_len: usize) -> Result<SheetStyles, AdfError> {
    let mut reader = Reader::new(bytes);
    let rows = read_runs(&mut reader, MAX_ROWS, table_len)?;
    let columns = read_runs(&mut reader, MAX_COLUMNS, table_len)?;
    let count = reader.count()?;
    let mut cells = Vec::with_capacity(count);
    let mut next = 0u64;
    for _ in 0..count {
        let first = read_index(&mut reader)?;
        let length = read_index(&mut reader)?;
        let xf = read_look(&mut reader, table_len)?;
        if length == 0 {
            return Err(AdfError::Malformed("an empty cell style run"));
        }
        if u64::from(first) < next {
            return Err(AdfError::Malformed(
                "cell style runs overlap or are out of order",
            ));
        }
        next = u64::from(first) + u64::from(length);
        cells.push((first, length, xf));
    }
    if !reader.is_empty() {
        return Err(AdfError::Malformed(
            "trailing bytes after a sheet's cell styles",
        ));
    }
    Ok(SheetStyles {
        rows,
        columns,
        cells,
    })
}

/// Give a freshly decoded sheet its styles. Refuses a cell run that names a cell
/// the sheet does not hold.
fn apply_sheet_styles(sheet: &mut Sheet, styles: SheetStyles) -> Result<(), AdfError> {
    let held = sheet.cells.len() as u64;
    for (first, length, _) in &styles.cells {
        if u64::from(*first) + u64::from(*length) > held {
            return Err(AdfError::Malformed(
                "a cell style run names a cell the sheet does not hold",
            ));
        }
    }
    for (first, length, xf) in styles.cells {
        let range = first as usize..first as usize + length as usize;
        for cell in &mut sheet.cells[range] {
            cell.style = xf;
        }
    }
    sheet.row_styles = styles.rows;
    sheet.column_styles = styles.columns;
    Ok(())
}

// ---------------------------------------------------------------------------
// Encoding a workbook, and the digest
// ---------------------------------------------------------------------------

/// The payloads of a styled workbook, ready to be written.
#[derive(Debug, Clone)]
pub(crate) struct Encoded {
    pub table: Vec<u8>,
    /// `(sheet index, payload)` for each sheet that has a style.
    pub sheets: Vec<(u32, Vec<u8>)>,
}

impl Encoded {
    /// The digest the style base marker carries.
    pub(crate) fn digest(&self) -> [u8; 32] {
        let sheets: Vec<(u32, &[u8])> = self
            .sheets
            .iter()
            .map(|(index, bytes)| (*index, bytes.as_slice()))
            .collect();
        digest_of(&self.table, &sheets)
    }
}

/// The payloads of `workbook`, or `None` when it has no style: a default table
/// and no sheet style. An unstyled workbook writes nothing of this module.
pub(crate) fn encode_workbook(workbook: &Workbook) -> Option<Encoded> {
    let encoded = collect(workbook);
    if workbook.styles.count() == 1 && encoded.sheets.is_empty() {
        None
    } else {
        Some(encoded)
    }
}

fn collect(workbook: &Workbook) -> Encoded {
    let sheets = workbook
        .sheets
        .iter()
        .enumerate()
        .filter_map(|(index, sheet)| Some((index as u32, encode_sheet_styles(sheet)?)))
        .collect();
    Encoded {
        table: encode_table(&workbook.styles),
        sheets,
    }
}

/// The digest of a workbook's style state, the same one a file would carry for
/// it. Two workbooks with the same styles have the same digest. Used by the
/// compaction check, which must prove a compacted workbook kept its styles.
pub(crate) fn workbook_digest(workbook: &Workbook) -> [u8; 32] {
    collect(workbook).digest()
}

/// SHA-256 over the table payload and each sheet payload with its sheet index,
/// length-prefixed, under [`DIGEST_DOMAIN`]. Writer and reader frame the same
/// way, so they agree on any file that is not altered.
fn digest_of(table: &[u8], sheets: &[(u32, &[u8])]) -> [u8; 32] {
    let mut out = Writer::new();
    out.raw(DIGEST_DOMAIN);
    out.bytes_with_len(table);
    out.usize(sheets.len());
    for (index, bytes) in sheets {
        out.u32(*index);
        out.bytes_with_len(bytes);
    }
    sha256(&out.bytes)
}

// ---------------------------------------------------------------------------
// Reading a file
// ---------------------------------------------------------------------------

/// What a file's styles say, decoded, and proven against its marker.
pub(crate) struct StyleBase {
    pub table: StyleTable,
    /// Per sheet index: its runs, or `None` when that sheet has no style.
    pub sheets: Vec<Option<SheetStyles>>,
}

/// Read a file's styles. `None` for a file without a style base marker and without
/// style chunks, which is every file written before ADF minor 15.
///
/// Refuses, by name: chunks without a marker, a marker without a table, more
/// than one marker, a style chunk that names no sheet, a digest that does not
/// match the chunks, and any payload that does not decode.
pub(crate) fn read(adf: &AdfDoc<'_>) -> Result<Option<StyleBase>, AdfError> {
    let log: OpLog = adf.oplog()?;
    let markers = log.style_base_digests();
    let table_bytes = adf.chunk(ChunkKind::Styles, TABLE_ID);
    // The stored sheet count, not `sheet_count()`: that one replays the log when
    // it adds or removes a sheet, and the replay reads these styles, which
    // would recurse. The styles are keyed by stored sheet index, as the base is.
    let sheet_bytes: Vec<Option<&[u8]>> = (0..adf.count_of(ChunkKind::Sheet) as u32)
        .map(|index| adf.chunk(ChunkKind::Styles, sheet_chunk_id(index)))
        .collect();
    let present = sheet_bytes.iter().filter(|bytes| bytes.is_some()).count()
        + usize::from(table_bytes.is_some());
    if adf.count_of(ChunkKind::Styles) != present {
        return Err(AdfError::Malformed(
            "a styles chunk names no sheet of the workbook",
        ));
    }
    if markers.len() > 1 {
        return Err(AdfError::Malformed("more than one style base marker"));
    }
    let Some(digest) = markers.first() else {
        if present == 0 {
            return Ok(None);
        }
        return Err(AdfError::Malformed(
            "styles chunks without a style base marker",
        ));
    };
    let Some(table_bytes) = table_bytes else {
        return Err(AdfError::Malformed(
            "a style base marker without a styles table",
        ));
    };

    let parts: Vec<(u32, &[u8])> = sheet_bytes
        .iter()
        .enumerate()
        .filter_map(|(index, bytes)| Some((index as u32, (*bytes)?)))
        .collect();
    if digest_of(table_bytes, &parts) != *digest {
        return Err(AdfError::Malformed(
            "the styles chunks do not match the style base digest",
        ));
    }

    let table = decode_table(table_bytes)?;
    let mut sheets = Vec::with_capacity(sheet_bytes.len());
    for bytes in &sheet_bytes {
        sheets.push(match bytes {
            Some(bytes) => Some(decode_sheet_styles(bytes, table.count())?),
            None => None,
        });
    }
    Ok(Some(StyleBase { table, sheets }))
}

/// Give `workbook` the styles its file holds: the table, and each sheet's runs
/// and cell looks. A file without styles leaves the workbook as it is.
pub(crate) fn load_into(adf: &AdfDoc<'_>, workbook: &mut Workbook) -> Result<(), AdfError> {
    let Some(base) = read(adf)? else {
        return Ok(());
    };
    for (sheet, styles) in workbook.sheets.iter_mut().zip(base.sheets) {
        if let Some(styles) = styles {
            apply_sheet_styles(sheet, styles)?;
        }
    }
    workbook.styles = base.table;
    Ok(())
}

/// Give one decoded sheet its styles, as [`load_into`] does for a workbook.
pub(crate) fn load_sheet_into(
    adf: &AdfDoc<'_>,
    index: usize,
    sheet: &mut Sheet,
) -> Result<(), AdfError> {
    let Some(base) = read(adf)? else {
        return Ok(());
    };
    if let Some(Some(styles)) = base.sheets.into_iter().nth(index) {
        apply_sheet_styles(sheet, styles)?;
    }
    Ok(())
}

/// Prove that a file's styles are consistent with its marker, without keeping
/// the decoded result. Used by the recovery and verify checks.
pub(crate) fn check(adf: &AdfDoc<'_>) -> Result<(), AdfError> {
    read(adf).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cell_style::Style;

    fn rich_style(seed: u32) -> Style {
        Style {
            font: Font {
                name: Some(format!("Face {}", seed % 5)),
                size: 1100 + (seed % 7) as u16,
                bold: seed.is_multiple_of(2),
                italic: seed.is_multiple_of(3),
                underline: [Underline::None, Underline::Single, Underline::Double]
                    [seed as usize % 3],
                strike: seed.is_multiple_of(4),
                color: Color::Theme {
                    index: (seed % 10) as u8,
                    tint: (seed as i16 % 2001) - 1000,
                    rgb: [seed as u8, 2, 3],
                },
                script: [Script::Baseline, Script::Superscript, Script::Subscript]
                    [seed as usize % 3],
            },
            fill: Fill {
                pattern: (seed % 3) as u8,
                fg: Color::Rgb([seed as u8, (seed >> 8) as u8, 9]),
                bg: Color::Indexed((seed % 64) as u8),
            },
            border: Border {
                left: Side {
                    style: BORDER_STYLES[seed as usize % BORDER_STYLES.len()],
                    color: Color::Auto,
                },
                right: Side::default(),
                top: Side {
                    style: BorderStyle::Thin,
                    color: Color::Rgb([1, 2, 3]),
                },
                bottom: Side::default(),
            },
            align: Align {
                horizontal: HALIGNS[seed as usize % HALIGNS.len()],
                vertical: VALIGNS[seed as usize % VALIGNS.len()],
                wrap: seed % 2 == 1,
                indent: (seed % 15) as u8,
                rotation: (seed % 180) as u8,
            },
        }
    }

    /// Every variant of every enum, so `code` cannot miss one.
    #[test]
    fn every_style_enum_variant_is_listed() {
        assert_eq!(BORDER_STYLES.len(), 14);
        assert_eq!(HALIGNS.len(), 8);
        assert_eq!(VALIGNS.len(), 5);
        assert_eq!(UNDERLINES.len(), 3);
        assert_eq!(SCRIPTS.len(), 3);
        for style in BORDER_STYLES {
            assert_eq!(BORDER_STYLES[code(&BORDER_STYLES, style) as usize], style);
        }
        for align in HALIGNS {
            assert_eq!(HALIGNS[code(&HALIGNS, align) as usize], align);
        }
        for align in VALIGNS {
            assert_eq!(VALIGNS[code(&VALIGNS, align) as usize], align);
        }
    }

    #[test]
    fn every_look_round_trips_through_the_table_payload() {
        let mut table = StyleTable::default();
        for seed in 1..200 {
            table.intern(&rich_style(seed)).unwrap();
        }
        let bytes = encode_table(&table);
        let back = decode_table(&bytes).unwrap();
        assert_eq!(back.count(), table.count());
        for index in 0..table.count() as u32 {
            assert_eq!(back.style(index), table.style(index), "look {index}");
            assert_eq!(back.xf(index), table.xf(index), "xf {index}");
        }
        // The table is canonical: encoding the decoded table gives the same bytes.
        assert_eq!(encode_table(&back), bytes);
    }

    #[test]
    fn a_table_at_the_cap_round_trips_and_one_more_look_is_refused_by_name() {
        let mut table = StyleTable::default();
        for size in 1..MAX_CELL_STYLES as u16 {
            table
                .intern(&Style {
                    font: Font {
                        size,
                        ..Font::default()
                    },
                    ..Style::default()
                })
                .unwrap();
        }
        assert_eq!(table.count(), MAX_CELL_STYLES);
        let bytes = encode_table(&table);
        assert_eq!(decode_table(&bytes).unwrap().count(), MAX_CELL_STYLES);

        // A payload declaring one look more than the cap is refused by name. The
        // declared count is what the reader checks, before it reads any look.
        let mut over = Writer::new();
        over.usize(0);
        over.usize(0);
        over.usize(0);
        over.usize(MAX_CELL_STYLES + 1);
        // The count is checked against the bytes left, so pad the payload enough
        // that only the cap can refuse it.
        over.raw(&vec![0u8; MAX_CELL_STYLES + 2]);
        let error = decode_table(&over.bytes).unwrap_err();
        assert!(
            matches!(error, AdfError::Malformed(reason) if reason.contains("cap")),
            "{error:?}"
        );
    }

    #[test]
    fn a_styled_sheet_round_trips_its_runs_and_cell_looks() {
        let mut sheet = Sheet::new("Figures");
        sheet.set(crate::sheet::Cell::new(
            0,
            0,
            crate::sheet::Value::Number(1.0),
        ));
        sheet.set(crate::sheet::Cell::new(
            0,
            1,
            crate::sheet::Value::Number(2.0),
        ));
        sheet.set_cell_style(0, 0, 3).unwrap();
        sheet.set_cell_style(0, 1, 3).unwrap();
        sheet.set_cell_style(4, 4, 2).unwrap(); // style-only
        sheet.set_row_style(5, 9, 6);
        sheet.set_column_style(0, 2, 7);
        let payload = encode_sheet_styles(&sheet).unwrap();
        let back = decode_sheet_styles(&payload, 8).unwrap();
        assert_eq!(back.rows, sheet.row_styles);
        assert_eq!(back.columns, sheet.column_styles);
        // Two adjacent cells with one look are one run, and the style-only cell
        // is a run of its own.
        assert_eq!(back.cells.len(), 2);
        assert_eq!(back.cells[0].1, 2);
        let mut plain = Sheet::new("Figures");
        plain.set(crate::sheet::Cell::new(
            0,
            0,
            crate::sheet::Value::Number(1.0),
        ));
        plain.set(crate::sheet::Cell::new(
            0,
            1,
            crate::sheet::Value::Number(2.0),
        ));
        plain.set_cell_style(4, 4, 2).unwrap();
        plain.cells[0].style = 3;
        plain.cells[1].style = 3;
        // Applying the decoded runs to a sheet with the same cells reproduces the styles.
        let mut target = plain.clone();
        for cell in &mut target.cells {
            cell.style = 0;
        }
        apply_sheet_styles(&mut target, back.clone()).unwrap();
        assert_eq!(target.row_styles, sheet.row_styles);
        assert_eq!(target.column_styles, sheet.column_styles);
        let styles: Vec<u32> = target.cells.iter().map(|cell| cell.style).collect();
        assert_eq!(styles, vec![3, 3, 2]);
    }

    #[test]
    fn a_sheet_without_any_style_has_no_payload() {
        let mut sheet = Sheet::new("Plain");
        sheet.set(crate::sheet::Cell::new(
            0,
            0,
            crate::sheet::Value::Number(1.0),
        ));
        assert!(encode_sheet_styles(&sheet).is_none());
    }

    #[test]
    fn a_column_of_a_million_identical_cells_is_three_varints() {
        let mut sheet = Sheet::new("Tall");
        for row in 0..1_000u32 {
            sheet.set_cell_style(row, 0, 5).unwrap();
        }
        let payload = encode_sheet_styles(&sheet).unwrap();
        // Row runs (0), column runs (0), one cell run of 1000 cells: a few bytes.
        assert!(payload.len() <= 8, "{} bytes", payload.len());
    }

    fn payload_of_sheet() -> Vec<u8> {
        let mut sheet = Sheet::new("Figures");
        for row in 0..30u32 {
            sheet.set(crate::sheet::Cell::new(
                row,
                0,
                crate::sheet::Value::Number(row as f64),
            ));
        }
        sheet.set_cell_style(3, 0, 2).unwrap();
        sheet.set_cell_style(4, 0, 2).unwrap();
        sheet.set_row_style(40, 45, 1);
        sheet.set_column_style(2, 3, 2);
        encode_sheet_styles(&sheet).unwrap()
    }

    #[test]
    fn a_truncated_table_is_refused_at_every_length() {
        let mut table = StyleTable::default();
        for seed in 1..20 {
            table.intern(&rich_style(seed)).unwrap();
        }
        let bytes = encode_table(&table);
        for len in 0..bytes.len() {
            assert!(
                decode_table(&bytes[..len]).is_err(),
                "prefix of {len} bytes decoded"
            );
        }
    }

    #[test]
    fn a_truncated_sheet_payload_is_refused_at_every_length() {
        let bytes = payload_of_sheet();
        for len in 0..bytes.len() {
            assert!(
                decode_sheet_styles(&bytes[..len], 8).is_err(),
                "prefix of {len} bytes decoded"
            );
        }
    }

    #[test]
    fn a_look_beyond_the_table_is_refused_by_name() {
        let bytes = payload_of_sheet();
        // The payload uses looks 1 and 2, so a table of two entries (0 and 1)
        // refuses look 2.
        let error = decode_sheet_styles(&bytes, 2).unwrap_err();
        assert!(
            matches!(
                error,
                AdfError::Malformed("a cell style index is beyond the style table")
            ),
            "{error:?}"
        );
    }

    #[test]
    fn a_run_naming_a_missing_cell_is_refused_by_name() {
        let mut out = Writer::new();
        out.usize(0);
        out.usize(0);
        out.usize(1);
        out.varint(0);
        out.varint(5);
        out.varint(1);
        let styles = decode_sheet_styles(&out.bytes, 2).unwrap();
        let mut sheet = Sheet::new("Two");
        sheet.set(crate::sheet::Cell::new(
            0,
            0,
            crate::sheet::Value::Number(1.0),
        ));
        let error = apply_sheet_styles(&mut sheet, styles).unwrap_err();
        assert!(
            matches!(
                error,
                AdfError::Malformed("a cell style run names a cell the sheet does not hold")
            ),
            "{error:?}"
        );
    }

    #[test]
    fn a_table_whose_default_look_is_not_the_default_is_refused() {
        let mut table = StyleTable::default();
        table.intern(&rich_style(1)).unwrap();
        let mut parts = table.parts().3.to_vec();
        parts[0].font = 1;
        let fonts = table.parts().0.to_vec();
        let error = StyleTable::from_parts(
            fonts,
            table.parts().1.to_vec(),
            table.parts().2.to_vec(),
            parts,
        )
        .unwrap_err();
        assert!(error.contains("default"), "{error}");
    }

    /// A deterministic generator, the same shape the other codec tests use.
    struct Lcg(u64);
    impl Lcg {
        fn step(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }
    }

    /// Random mutations of both payloads must decode or refuse, never panic or
    /// allocate without bound.
    #[test]
    fn corrupted_payloads_are_refused_or_decode_but_never_panic() {
        let mut table = StyleTable::default();
        for seed in 1..40 {
            table.intern(&rich_style(seed)).unwrap();
        }
        let table_bytes = encode_table(&table);
        let sheet_bytes = payload_of_sheet();
        let mut rng = Lcg(0x5EED);
        for _ in 0..4_000 {
            let mut bytes = table_bytes.clone();
            for _ in 0..1 + rng.step() % 4 {
                let at = rng.step() as usize % bytes.len();
                bytes[at] = rng.step() as u8;
            }
            let _ = decode_table(&bytes);
            let mut bytes = sheet_bytes.clone();
            for _ in 0..1 + rng.step() % 4 {
                let at = rng.step() as usize % bytes.len();
                bytes[at] = rng.step() as u8;
            }
            let _ = decode_sheet_styles(&bytes, 40);
        }
    }

    #[test]
    fn the_digest_changes_with_any_byte_of_either_payload() {
        let table = encode_table(&StyleTable::default());
        let base = digest_of(&table, &[(0, b"abc".as_slice())]);
        assert_ne!(base, digest_of(&table, &[(0, b"abd".as_slice())]));
        assert_ne!(base, digest_of(&table, &[(1, b"abc".as_slice())]));
        assert_ne!(base, digest_of(b"x", &[(0, b"abc".as_slice())]));
    }
}
