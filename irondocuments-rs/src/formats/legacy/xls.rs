// SPDX-License-Identifier: AGPL-3.0-or-later
//! Excel 97-2003 binary (`.xls`), reading the BIFF8 record stream.
//!
//! The `Workbook` stream is a flat sequence of records — a 16-bit type, a
//! 16-bit length, then the payload — with no nesting and no index. Everything
//! is found by reading forward and remembering what has been seen.
//!
//! Three things make it awkward:
//!
//! - **Strings are shared.** Cell records mostly hold an index into a Shared
//!   String Table that appears once, near the start. A reader that prints the
//!   cell payload emits a spreadsheet full of integers.
//! - **Records have a maximum size.** A long string table spills into
//!   `CONTINUE` records, and a string may be split across the boundary — with
//!   its compression flag restated in the continuation, so the second half can
//!   have a different width from the first.
//! - **Numbers are compressed.** `RK` values pack a float into 32 bits with two
//!   flag bits: one selects a 100× scale, the other an integer encoding.
//!
//! This module is written from the format rather than ported: anydoc delegates
//! `.xls` entirely to the `calamine` crate, so there was nothing to adapt.

use crate::PdfError;
use crate::container::ole::{Ole2, decode_utf16le, u16_at, u32_at};
use crate::doc::{Block, Section, SectionKind, SemanticDoc, Table};
use crate::formats::SheetCell;

// Record types, from the BIFF8 specification.
const BOF: u16 = 0x0809;
const EOF_RECORD: u16 = 0x000A;
const BOUNDSHEET: u16 = 0x0085;
const SST: u16 = 0x00FC;
const CONTINUE: u16 = 0x003C;
const LABELSST: u16 = 0x00FD;
const LABEL: u16 = 0x0204;
const RK: u16 = 0x027E;
const MULRK: u16 = 0x00BD;
const NUMBER: u16 = 0x0203;
const BOOLERR: u16 = 0x0205;
const FORMULA: u16 = 0x0006;
const STRING: u16 = 0x0207;
const RSTRING: u16 = 0x00D6;
/// Cell formatting: its number-format index says whether a number is a date.
const XF: u16 = 0x00E0;
/// A custom number-format string, for indices at 164 and above.
const FORMAT: u16 = 0x041E;
const FILEPASS: u16 = 0x002F;
const ROW: u16 = 0x0208;
/// `HLINK`: a hyperlink over a range of cells.
const HLINK: u16 = 0x01B8;
const COLINFO: u16 = 0x007D;

/// `fDyZero` in a `ROW` record's flags: the row is hidden.
///
/// Pinned against a workbook Excel wrote with one row hidden: the hidden row's
/// flags read 0x0120 where every visible row's read 0x0100.
const ROW_HIDDEN: u16 = 0x0020;
/// `fHidden` in a `COLINFO` record's flags.
///
/// Pinned the same way, against a visible column with a set width in another
/// workbook: the hidden column read 0x0003 and the visible one 0x0006.
const COLUMN_HIDDEN: u16 = 0x0001;

/// Caps on the grid a single sheet may produce.
const MAX_COLUMNS: usize = 1_024;
const MAX_ROWS: usize = 65_536;

/// Parse an Excel 97-2003 workbook.
pub fn parse(data: &[u8]) -> Result<SemanticDoc, PdfError> {
    parse_with_limits(data, &crate::limits::ResourceLimits::default())
}

/// Parse an Excel 97-2003 workbook while enforcing [`crate::limits::ResourceLimits`].
pub fn parse_with_limits(
    data: &[u8],
    limits: &crate::limits::ResourceLimits,
) -> Result<SemanticDoc, PdfError> {
    let mut ole = Ole2::open_with_limits(data, limits)?;
    // Excel 97+ calls it "Workbook"; Excel 5/95 called it "Book".
    let stream = ole.read_first(&["Workbook", "Book"])?;

    let records = Records::new(&stream);
    let mut sheets: Vec<SheetRef> = Vec::new();
    let mut strings: Vec<String> = Vec::new();
    let mut formats = Formats::default();

    // First pass: the workbook globals, which hold the sheet directory and the
    // shared strings both needed before any cell can be read.
    for record in records.clone() {
        match record.kind {
            FILEPASS => return Err(PdfError::Encrypted),
            BOUNDSHEET => {
                if let Some(sheet) = parse_boundsheet(record.data) {
                    sheets.push(sheet);
                }
            }
            SST => strings = parse_sst(record.data, &record.continuations),
            // The format table: an `XF` names a number format by index, and a
            // `FORMAT` gives the code for the custom ones. Both are read here
            // because the globals precede every sheet and apply to all of them.
            XF => {
                if let Some(id) = u16_at(record.data, 2) {
                    formats.xf.push(id);
                }
            }
            FORMAT => {
                if let Some(id) = u16_at(record.data, 0)
                    && let Some(len) = u16_at(record.data, 2)
                    && let Some(&flags) = record.data.get(4)
                    && let Some((code, _)) =
                        read_string_body(&record.data[5..], len as usize, flags)
                {
                    formats.codes.insert(id, code);
                }
            }
            // The globals end at the first EOF; sheet substreams follow.
            EOF_RECORD => break,
            _ => {}
        }
    }

    let mut document = SemanticDoc::default();
    for sheet in &sheets {
        // A hidden sheet is content the author chose not to show.
        if sheet.hidden {
            continue;
        }
        let grid = read_sheet(&stream, sheet.offset, &strings, &formats);
        let blocks = if grid.is_empty() {
            Vec::new()
        } else {
            let rows = crate::formats::sheet_rows(grid);
            vec![Block::Table(Table {
                header_rows: 1.min(rows.len()),
                rows,
                ..Table::default()
            })]
        };
        document.sections.push(Section {
            kind: SectionKind::Sheet,
            title: Some(sheet.name.clone()),
            blocks,
            ..Section::default()
        });
    }

    if document.sections.is_empty() {
        return Err(PdfError::MissingPart("xls contains no worksheets".into()));
    }
    Ok(document)
}

// ============================================================================
// Record stream
// ============================================================================

/// One record, with any `CONTINUE` payloads that follow it.
pub(super) struct Record<'a> {
    pub(super) kind: u16,
    pub(super) data: &'a [u8],
    pub(super) continuations: Vec<&'a [u8]>,
}

/// An iterator over the record stream that folds `CONTINUE` records into the
/// record they extend.
#[derive(Clone)]
pub(super) struct Records<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Records<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Records<'a> {
        Records { bytes, pos: 0 }
    }

    /// The records of `bytes` from byte `pos` on.
    pub(super) fn starting_at(bytes: &'a [u8], pos: usize) -> Records<'a> {
        Records { bytes, pos }
    }

    /// Read the header and payload at `pos`, without interpreting it.
    fn raw_at(&self, pos: usize) -> Option<(u16, &'a [u8], usize)> {
        let kind = u16_at(self.bytes, pos)?;
        let len = u16_at(self.bytes, pos + 2)? as usize;
        let data = self.bytes.get(pos + 4..)?.get(..len)?;
        Some((kind, data, pos + 4 + len))
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = Record<'a>;

    fn next(&mut self) -> Option<Record<'a>> {
        let (kind, data, mut next) = self.raw_at(self.pos)?;

        // Gather the continuations now, so consumers never have to know that a
        // record was split.
        let mut continuations = Vec::new();
        while let Some((CONTINUE, extra, after)) = self.raw_at(next) {
            continuations.push(extra);
            next = after;
        }

        self.pos = next;
        Some(Record {
            kind,
            data,
            continuations,
        })
    }
}

// ============================================================================
// Workbook globals
// ============================================================================

struct SheetRef {
    name: String,
    /// Byte offset of the sheet's substream in the Workbook stream.
    offset: usize,
    hidden: bool,
}

fn parse_boundsheet(data: &[u8]) -> Option<SheetRef> {
    let offset = u32_at(data, 0)? as usize;
    let state = *data.get(4)?;
    // 0 = visible, 1 = hidden, 2 = very hidden.
    let hidden = state & 0x03 != 0;
    let name = parse_short_string(data.get(6..)?)?.0;
    Some(SheetRef {
        name,
        offset,
        hidden,
    })
}

/// Parse a BIFF8 string with a one-byte length prefix.
pub(super) fn parse_short_string(data: &[u8]) -> Option<(String, usize)> {
    let len = *data.first()? as usize;
    let flags = *data.get(1)?;
    read_string_body(data.get(2..)?, len, flags).map(|(text, used)| (text, 2 + used))
}

/// Decode a string body of `len` characters.
///
/// The low bit of `flags` selects the width: clear means one byte per character
/// (the low half of Latin-1), set means UTF-16.
pub(super) fn read_string_body(data: &[u8], len: usize, flags: u8) -> Option<(String, usize)> {
    if flags & 0x01 == 0 {
        let bytes = data.get(..len)?;
        // Compressed text is Latin-1's low half, one byte per character.
        Some((bytes.iter().map(|&b| b as char).collect(), len))
    } else {
        let bytes = data.get(..len.checked_mul(2)?)?;
        Some((decode_utf16le(bytes), len * 2))
    }
}

/// Parse the shared string table, following it across `CONTINUE` records.
///
/// A string may straddle a record boundary, and the continuation restates the
/// compression flag — so the two halves can differ in width. Splicing the
/// payloads together and parsing once would corrupt exactly those strings, so
/// this walks the segments explicitly.
pub(super) fn parse_sst(first: &[u8], continuations: &[&[u8]]) -> Vec<String> {
    parse_sst_detailed(first, continuations).strings
}

/// The shared string table, and which of its strings are rich text.
pub(super) struct Sst {
    pub(super) strings: Vec<String>,
    /// The index of each string made of formatted runs, in ascending order.
    pub(super) rich: Vec<usize>,
}

/// [`parse_sst`], also reporting the rich-text entries.
pub(super) fn parse_sst_detailed(first: &[u8], continuations: &[&[u8]]) -> Sst {
    let Some(count) = u32_at(first, 4) else {
        return Sst {
            strings: Vec::new(),
            rich: Vec::new(),
        };
    };
    let mut strings = Vec::with_capacity((count as usize).min(1 << 16));
    let mut rich = Vec::new();

    let mut segments: Vec<&[u8]> = Vec::with_capacity(1 + continuations.len());
    segments.push(&first[8.min(first.len())..]);
    segments.extend_from_slice(continuations);

    let mut segment = 0usize;
    let mut pos = 0usize;

    for _ in 0..count {
        // Move to a segment with room for a header.
        while segment < segments.len() && pos + 3 > segments[segment].len() {
            segment += 1;
            pos = 0;
        }
        if segment >= segments.len() {
            break;
        }
        let data = segments[segment];

        let Some(len) = u16_at(data, pos).map(|value| value as usize) else {
            break;
        };
        let flags = data[pos + 2];
        pos += 3;

        // Rich-text and Far East runs add trailing arrays that are not text.
        let rich_runs = if flags & 0x08 != 0 {
            let runs = u16_at(data, pos).unwrap_or(0) as usize;
            pos += 2;
            runs
        } else {
            0
        };
        let extended = if flags & 0x04 != 0 {
            let size = u32_at(data, pos).unwrap_or(0) as usize;
            pos += 4;
            size
        } else {
            0
        };

        // Read the characters, crossing segments when the string is split.
        let mut text = String::with_capacity(len);
        let mut remaining = len;
        let mut wide = flags & 0x01 != 0;
        loop {
            let data = segments[segment];
            let available = data.len().saturating_sub(pos);
            let per_char = if wide { 2 } else { 1 };
            let fits = (available / per_char).min(remaining);

            if fits > 0
                && let Some((part, used)) =
                    read_string_body(&data[pos..], fits, if wide { 1 } else { 0 })
            {
                text.push_str(&part);
                pos += used;
                remaining -= fits;
            }
            if remaining == 0 {
                break;
            }

            // The rest is in the next segment, which restates the width.
            segment += 1;
            if segment >= segments.len() {
                break;
            }
            pos = 0;
            let Some(&next_flags) = segments[segment].first() else {
                break;
            };
            wide = next_flags & 0x01 != 0;
            pos = 1;
        }

        // Skip the formatting runs and extended data that follow the text.
        pos += rich_runs * 4 + extended;
        if flags & 0x08 != 0 {
            rich.push(strings.len());
        }
        strings.push(text);
    }
    Sst { strings, rich }
}

// ============================================================================
// Worksheets
// ============================================================================

/// Read one sheet substream into a dense grid.
/// Which cell formats show a date, indexed as the cell records index them.
///
/// A cell record carries its format index two bytes after the column; that
/// selects an `XF`, which names a number format, which decides whether the
/// stored number is a quantity or a moment. Without the chain a date reports
/// its serial -- `46095` for 2026-03-14 -- exactly as the OOXML reader did
/// before it learned to read `styles.xml`.
#[derive(Debug, Default)]
struct Formats {
    /// XF index -> number format id, in record order.
    xf: Vec<u16>,
    /// Custom format id -> its code.
    codes: std::collections::HashMap<u16, String>,
}

impl Formats {
    fn shows_a_date(&self, xf_index: u16) -> bool {
        let Some(&id) = self.xf.get(xf_index as usize) else {
            return false;
        };
        crate::formats::is_date_format(id as u32, self.codes.get(&id).map(String::as_str))
    }
}

fn read_sheet(
    stream: &[u8],
    offset: usize,
    strings: &[String],
    formats: &Formats,
) -> Vec<Vec<SheetCell>> {
    let mut grid: Vec<Vec<SheetCell>> = Vec::new();
    if offset >= stream.len() {
        return grid;
    }

    let mut records = Records::new(stream);
    records.pos = offset;
    let mut started = false;
    // A hidden row or column is content the author chose not to show, as a
    // hidden sheet is. Both are stated in records of their own rather than on
    // the cells, so they are collected here and applied once the grid is built.
    let mut hidden_rows: Vec<usize> = Vec::new();
    let mut hidden_columns: Vec<usize> = Vec::new();

    for record in records {
        match record.kind {
            BOF if started => break,
            BOF => started = true,
            EOF_RECORD if started => break,

            ROW => {
                if let (Some(row), Some(flags)) = (u16_at(record.data, 0), u16_at(record.data, 12))
                    && flags & ROW_HIDDEN != 0
                {
                    hidden_rows.push(row as usize);
                }
            }
            COLINFO => {
                if let (Some(first), Some(last), Some(flags)) = (
                    u16_at(record.data, 0),
                    u16_at(record.data, 2),
                    u16_at(record.data, 8),
                ) && flags & COLUMN_HIDDEN != 0
                {
                    // The range is inclusive, and a whole-sheet range is
                    // bounded before being materialised.
                    for column in first as usize..=(last as usize).min(MAX_COLUMNS) {
                        hidden_columns.push(column);
                    }
                }
            }

            LABELSST => {
                if let (Some(row), Some(column), Some(index)) = (
                    u16_at(record.data, 0),
                    u16_at(record.data, 2),
                    u32_at(record.data, 6),
                ) {
                    let value = strings.get(index as usize).cloned().unwrap_or_default();
                    place(&mut grid, row as usize, column as usize, value);
                }
            }
            LABEL | RSTRING => {
                if let (Some(row), Some(column)) = (u16_at(record.data, 0), u16_at(record.data, 2))
                    && let Some(len) = u16_at(record.data, 6).map(|v| v as usize)
                    && let Some(flags) = record.data.get(8)
                    && let Some((text, _)) = read_string_body(&record.data[9..], len, *flags)
                {
                    place(&mut grid, row as usize, column as usize, text);
                }
            }
            RK => {
                if let (Some(row), Some(column), Some(raw)) = (
                    u16_at(record.data, 0),
                    u16_at(record.data, 2),
                    u32_at(record.data, 6),
                ) {
                    let xf = u16_at(record.data, 4).unwrap_or(0);
                    place(
                        &mut grid,
                        row as usize,
                        column as usize,
                        render_number(decode_rk(raw), xf, formats),
                    );
                }
            }
            // A run of RK values sharing one row, ending with the last column.
            MULRK => {
                let (Some(row), Some(first)) = (u16_at(record.data, 0), u16_at(record.data, 2))
                else {
                    continue;
                };
                let mut at = 4usize;
                let mut column = first as usize;
                while at + 6 <= record.data.len().saturating_sub(2) {
                    if let Some(raw) = u32_at(record.data, at + 2) {
                        // Each entry in the run is its own format index
                        // and value: two bytes then four.
                        let xf = u16_at(record.data, at).unwrap_or(0);
                        place(
                            &mut grid,
                            row as usize,
                            column,
                            render_number(decode_rk(raw), xf, formats),
                        );
                    }
                    at += 6;
                    column += 1;
                }
            }
            NUMBER => {
                if let (Some(row), Some(column)) = (u16_at(record.data, 0), u16_at(record.data, 2))
                    && let Some(bytes) = record.data.get(6..14)
                {
                    let value = f64::from_le_bytes(bytes.try_into().unwrap_or([0; 8]));
                    let xf = u16_at(record.data, 4).unwrap_or(0);
                    place(
                        &mut grid,
                        row as usize,
                        column as usize,
                        render_number(value, xf, formats),
                    );
                }
            }
            BOOLERR => {
                if let (Some(row), Some(column), Some(&value), Some(&is_error)) = (
                    u16_at(record.data, 0),
                    u16_at(record.data, 2),
                    record.data.get(6),
                    record.data.get(7),
                ) {
                    let text = if is_error != 0 {
                        error_text(value).to_string()
                    } else if value != 0 {
                        "TRUE".to_string()
                    } else {
                        "FALSE".to_string()
                    };
                    place(&mut grid, row as usize, column as usize, text);
                }
            }
            // A formula's cached result: a number, or a marker saying the
            // result is the string in the record that follows.
            FORMULA => {
                let (Some(row), Some(column)) = (u16_at(record.data, 0), u16_at(record.data, 2))
                else {
                    continue;
                };
                let Some(bytes) = record.data.get(6..14) else {
                    continue;
                };
                // A leading 0xFFFF in the high word marks a non-numeric result.
                if u16_at(record.data, 12) == Some(0xFFFF) {
                    match bytes[0] {
                        1 => place(
                            &mut grid,
                            row as usize,
                            column as usize,
                            if bytes[2] != 0 { "TRUE" } else { "FALSE" }.to_string(),
                        ),
                        2 => place(
                            &mut grid,
                            row as usize,
                            column as usize,
                            error_text(bytes[2]).to_string(),
                        ),
                        // 0 means the value is in the next STRING record; 3 is
                        // an empty string.
                        _ => {}
                    }
                    continue;
                }
                let value = f64::from_le_bytes(bytes.try_into().unwrap_or([0; 8]));
                place(
                    &mut grid,
                    row as usize,
                    column as usize,
                    format_number_exact(value),
                );
            }
            // The string result of the formula immediately before it.
            STRING => {
                if let Some(len) = u16_at(record.data, 0).map(|v| v as usize)
                    && let Some(&flags) = record.data.get(2)
                    && let Some((text, _)) = read_string_body(&record.data[3..], len, flags)
                    && let Some((row, column)) = last_position(&grid)
                {
                    place(&mut grid, row, column, text);
                }
            }
            // A cell's hyperlink is a record of its own, written after the
            // cells and covering a range. Read on the spot rather than
            // collected by position, because the hidden rows and columns are
            // taken out of the grid afterwards and would move anything keyed
            // to a coordinate.
            HLINK => {
                if let Some(href) = hyperlink_target(record.data) {
                    for (row, column) in hlink_range(record.data) {
                        if let Some(cell) =
                            grid.get_mut(row).and_then(|cells| cells.get_mut(column))
                        {
                            cell.href = Some(href.clone());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    remove_hidden(&mut grid, &hidden_rows, &hidden_columns);
    crate::formats::square_grid(&mut grid);
    grid
}

/// Drop the rows and columns the sheet marked hidden.
///
/// Applied at the end rather than while reading: the records that state them
/// need not precede every cell they cover, and a row block states its rows just
/// before its own cells but says nothing about the blocks after it.
fn remove_hidden(grid: &mut Vec<Vec<SheetCell>>, rows: &[usize], columns: &[usize]) {
    for row in grid.iter_mut() {
        for column in columns
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
            .iter()
            .rev()
        {
            if *column < row.len() {
                row.remove(*column);
            }
        }
    }
    let drop: std::collections::BTreeSet<usize> = rows.iter().copied().collect();
    let mut index = 0usize;
    grid.retain(|_| {
        let keep = !drop.contains(&index);
        index += 1;
        keep
    });
}

/// The most recently written position, for attaching a formula's string result.
fn last_position(grid: &[Vec<SheetCell>]) -> Option<(usize, usize)> {
    let row = grid.len().checked_sub(1)?;
    let column = grid[row].len().checked_sub(1)?;
    Some((row, column))
}

/// Write a value at its true coordinates, growing the grid as needed.
fn place(grid: &mut Vec<Vec<SheetCell>>, row: usize, column: usize, value: String) {
    if row >= MAX_ROWS || column >= MAX_COLUMNS || value.is_empty() {
        return;
    }
    if grid.len() <= row {
        grid.resize(row + 1, Vec::new());
    }
    if grid[row].len() <= column {
        grid[row].resize(column + 1, SheetCell::default());
    }
    grid[row][column].text = value;
}

/// The cells an `HLINK` record covers.
///
/// The record opens with the range it applies to, as four 16-bit numbers:
/// first and last row, then first and last column.
pub(super) fn hlink_range(body: &[u8]) -> Vec<(usize, usize)> {
    /// A link over more than this is a whole-sheet link, and marking every
    /// cell of it says nothing.
    const MAX_SPAN: usize = 4096;

    let value = |at: usize| u16_at(body, at).map(usize::from);
    let (Some(first_row), Some(last_row), Some(first_column), Some(last_column)) =
        (value(0), value(2), value(4), value(6))
    else {
        return Vec::new();
    };
    if last_row < first_row || last_column < first_column {
        return Vec::new();
    }
    let rows = first_row..=last_row;
    let columns = first_column..=last_column;
    if rows.clone().count() * columns.clone().count() > MAX_SPAN {
        return Vec::new();
    }
    rows.flat_map(|row| columns.clone().map(move |column| (row, column)))
        .collect()
}

/// The URL an `HLINK` record points at.
///
/// The record is a chain of optional pieces -- a display name, a target frame,
/// the moniker itself -- each present only if a flag says so. Rather than walk
/// the flags, this finds the URL moniker by its class identifier, which is the
/// one piece that is always written the same way: the identifier, then the
/// length in bytes, then the URL as UTF-16.
pub(super) fn hyperlink_target(body: &[u8]) -> Option<String> {
    /// The class identifier of a URL moniker.
    const URL_MONIKER: [u8; 16] = [
        0xE0, 0xC9, 0xEA, 0x79, 0xF9, 0xBA, 0xCE, 0x11, 0x8C, 0x82, 0x00, 0xAA, 0x00, 0x4B, 0xA9,
        0x0B,
    ];

    let at = body
        .windows(URL_MONIKER.len())
        .position(|window| window == URL_MONIKER)?;
    let start = at + URL_MONIKER.len();
    let length = u32_at(body, start)? as usize;
    let text = body.get(start + 4..start + 4 + length)?;
    // The length covers the terminating null and whatever the moniker keeps
    // after it, so the URL ends at the null rather than at the length.
    let decoded = decode_utf16le(text);
    let url = decoded.split('\0').next().unwrap_or("").trim();
    match url.is_empty() {
        true => None,
        false => Some(url.to_string()),
    }
}

/// Decode an RK value.
///
/// Two flag bits ride in the low end: bit 0 selects an integer encoding rather
/// than the top 30 bits of an IEEE double, and bit 1 a division by 100.
pub(super) fn decode_rk(raw: u32) -> f64 {
    let integer = raw & 0x02 != 0;
    let scaled = raw & 0x01 != 0;
    let value = if integer {
        ((raw as i32) >> 2) as f64
    } else {
        f64::from_bits(((raw & 0xFFFF_FFFC) as u64) << 32)
    };
    if scaled { value / 100.0 } else { value }
}

use crate::formats::{format_number, format_number_exact};

/// A number as its cell shows it: a date where the format says so, otherwise
/// the number itself.
fn render_number(value: f64, xf: u16, formats: &Formats) -> String {
    match formats.shows_a_date(xf) {
        true => crate::formats::format_date_serial(value).unwrap_or_else(|| format_number(value)),
        false => format_number(value),
    }
}

/// The displayed form of a BIFF error code.
fn error_text(code: u8) -> &'static str {
    match code {
        0x00 => "#NULL!",
        0x07 => "#DIV/0!",
        0x0F => "#VALUE!",
        0x17 => "#REF!",
        0x1D => "#NAME?",
        0x24 => "#NUM!",
        0x2A => "#N/A",
        _ => "#ERR",
    }
}

// ============================================================================
// Cell formats, fonts, palette and row formats (XF, FONT, PALETTE, ROW)
// ============================================================================

/// The bytes of a cell format record, which is always this long in BIFF8.
pub(super) const XF_RECORD_LEN: usize = 20;

/// A cell format (`XF`, BIFF8 layout) as the file states it.
///
/// Colours are palette indices (`icv`); the reader resolves them against the
/// palette in `xls_cells.rs`. A cell format's fields are kept as they are
/// written. A style format (`style`) is decoded the same way, but a cell only
/// ever names the cell format of its own index.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct XfRecord {
    /// Index of the font in the `FONT` records.
    pub(super) font: u16,
    /// `fLocked`: the cell is locked (the default).
    pub(super) locked: bool,
    /// `fHidden`: the formula is hidden.
    pub(super) hidden: bool,
    /// `fStyle`: this is a named style, not a cell format.
    pub(super) style: bool,
    /// `f123Prefix`: the text was entered with a leading apostrophe.
    pub(super) quote_prefix: bool,
    /// `ixfParent`: the named style a cell format derives from (0 is `Normal`).
    pub(super) parent: u16,
    /// Horizontal alignment, as the 3-bit code (0 general, 1 left, ..., 7 distributed).
    pub(super) horizontal: u8,
    /// Vertical alignment, as the 3-bit code (0 top, 1 centre, 2 bottom, 3 justify, 4 distributed).
    pub(super) vertical: u8,
    pub(super) wrap: bool,
    /// `fJustLast`: the last line of a justified cell is justified too.
    pub(super) justify_last: bool,
    /// `trot`: the text rotation, in the same units as `textRotation` in xlsx.
    pub(super) rotation: u8,
    /// `cIndent`: the indent level (0 to 15).
    pub(super) indent: u8,
    /// `fShrinkToFit`.
    pub(super) shrink: bool,
    /// `iReadingOrder`: 0 is context, 1 left to right, 2 right to left.
    pub(super) reading_order: u8,
    /// Left, right, top and bottom: line style code and palette index.
    pub(super) border: [(u8, u16); 4],
    /// The diagonal border: line style code and palette index.
    pub(super) diagonal: (u8, u16),
    /// `fls`: the fill pattern, as the 6-bit code (0 none, 1 solid, ...).
    pub(super) fill_pattern: u8,
    /// `icvFore`: the pattern's foreground colour.
    pub(super) fill_fore: u16,
    /// `icvBack`: the pattern's background colour.
    pub(super) fill_back: u16,
}

/// Decode an `XF` record. `None` when it is too short to be one.
pub(super) fn decode_xf(data: &[u8]) -> Option<XfRecord> {
    if data.len() < XF_RECORD_LEN {
        return None;
    }
    let flags = u16_at(data, 4)?;
    let alignment = *data.get(6)?;
    let indent = *data.get(8)?;
    // Four 4-bit line styles and four 7-bit colours: left, right, top, bottom.
    let edges = u32_at(data, 10)?;
    let colours = u32_at(data, 14)?;
    let fills = u16_at(data, 18)?;
    Some(XfRecord {
        font: u16_at(data, 0)?,
        locked: flags & 0x0001 != 0,
        hidden: flags & 0x0002 != 0,
        style: flags & 0x0004 != 0,
        quote_prefix: flags & 0x0008 != 0,
        parent: flags >> 4,
        horizontal: alignment & 0x07,
        wrap: alignment & 0x08 != 0,
        vertical: (alignment >> 4) & 0x07,
        justify_last: alignment & 0x80 != 0,
        rotation: *data.get(7)?,
        indent: indent & 0x0F,
        shrink: indent & 0x10 != 0,
        reading_order: (indent >> 6) & 0x03,
        border: [
            ((edges & 0xF) as u8, ((edges >> 16) & 0x7F) as u16),
            (((edges >> 4) & 0xF) as u8, ((edges >> 23) & 0x7F) as u16),
            (((edges >> 8) & 0xF) as u8, (colours & 0x7F) as u16),
            (((edges >> 12) & 0xF) as u8, ((colours >> 7) & 0x7F) as u16),
        ],
        diagonal: (
            ((colours >> 21) & 0xF) as u8,
            ((colours >> 14) & 0x7F) as u16,
        ),
        fill_pattern: ((colours >> 26) & 0x3F) as u8,
        fill_fore: fills & 0x7F,
        fill_back: (fills >> 7) & 0x7F,
    })
}

/// A font (`FONT`) as the file states it, before its colour is resolved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct FontRecord {
    /// The face name; empty when the record names none.
    pub(super) name: String,
    /// Height in twentieths of a point.
    pub(super) twips: u16,
    /// Palette index of the colour.
    pub(super) colour: u16,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) strike: bool,
    /// `sss`: 0 baseline, 1 superscript, 2 subscript.
    pub(super) script: u16,
    /// `uls`: 0 none, 1 single, 2 double (the accounting forms are 0x21 and 0x22).
    pub(super) underline: u8,
    /// Shadow, outline, condensed or extended is set: the model does not keep it.
    pub(super) effects: bool,
}

/// Decode a `FONT` record. `None` when it is too short to hold its fields.
pub(super) fn decode_font(data: &[u8]) -> Option<FontRecord> {
    let grbit = u16_at(data, 2)?;
    let name = data
        .get(14..)
        .and_then(parse_short_string)
        .map(|(name, _)| name)
        .unwrap_or_default();
    Some(FontRecord {
        name,
        twips: u16_at(data, 0)?,
        colour: u16_at(data, 4)?,
        // Weight 400 is regular and 700 is bold; anything heavier counts as bold.
        bold: u16_at(data, 6)? > 400,
        italic: grbit & 0x0002 != 0,
        strike: grbit & 0x0008 != 0,
        effects: grbit & 0x00F0 != 0,
        script: u16_at(data, 8)?,
        underline: *data.get(10)?,
    })
}

/// The colours of a `PALETTE` record, from index 8 on. A record that is cut short
/// keeps the entries it has.
pub(super) fn decode_palette(data: &[u8]) -> Vec<[u8; 3]> {
    let count = u16_at(data, 0).unwrap_or(0) as usize;
    let available = data.len().saturating_sub(2) / 4;
    (0..count.min(available))
        .map(|index| {
            let at = 2 + index * 4;
            [data[at], data[at + 1], data[at + 2]]
        })
        .collect()
}

/// The cell format a `ROW` record gives its row, when it gives one. Bit 7 of the
/// option word at offset 12 (`fGhostDirty`) is set on a row that carries a format;
/// the format is the low 12 bits of the word at offset 14.
pub(super) fn decode_row_xf(data: &[u8]) -> Option<u16> {
    let options = u16_at(data, 12)?;
    let word = u16_at(data, 14)?;
    (options & 0x0080 != 0).then_some(word & 0x0FFF)
}

#[cfg(test)]
mod hyperlink_tests {
    use super::{hlink_range, hyperlink_target};

    /// The class identifier that always precedes a URL, and the URL after it.
    fn hlink(url: &str) -> Vec<u8> {
        // The range: rows 10 to 10, columns 1 to 1.
        let mut out: Vec<u8> = [10u16, 10, 1, 1]
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        // The pieces before the moniker, which this reader skips over.
        out.extend_from_slice(&[0u8; 24]);
        out.extend_from_slice(&[
            0xE0, 0xC9, 0xEA, 0x79, 0xF9, 0xBA, 0xCE, 0x11, 0x8C, 0x82, 0x00, 0xAA, 0x00, 0x4B,
            0xA9, 0x0B,
        ]);
        let mut text: Vec<u8> = url.encode_utf16().flat_map(u16::to_le_bytes).collect();
        text.extend_from_slice(&[0, 0]); // the terminating null
        // The length also covers what the moniker keeps after the null.
        let trailing = vec![0xABu8; 24];
        out.extend_from_slice(&((text.len() + trailing.len()) as u32).to_le_bytes());
        out.extend_from_slice(&text);
        out.extend_from_slice(&trailing);
        out
    }

    /// The URL ends at its null, not at the length the record states.
    ///
    /// The record's length covers the terminator and the moniker's own trailing
    /// bytes, so reading to the length appended a run of mojibake to every link
    /// in an .xls -- where the .xlsx and .ods of the same workbook gave a URL.
    #[test]
    fn reads_the_url_a_hyperlink_record_points_at() {
        let body = hlink("https://example.invalid/cell");
        assert_eq!(
            hyperlink_target(&body).as_deref(),
            Some("https://example.invalid/cell")
        );
        assert_eq!(hlink_range(&body), vec![(10, 1)]);
    }

    /// A length reaching past the record gives no URL rather than a panic.
    ///
    /// The length is the record's own claim about itself, and a damaged or
    /// hostile file is free to claim anything.
    #[test]
    fn a_url_length_past_the_end_of_the_record_is_refused() {
        let mut body = hlink("https://example.invalid/cell");
        // The length sits directly after the class identifier, which is how
        // the reader finds it too.
        let guid = &body[8 + 24..8 + 24 + 16].to_vec();
        let at = body.windows(16).position(|window| window == guid).unwrap() + 16;
        body[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(hyperlink_target(&body), None);
    }

    /// A record with no moniker in it points nowhere.
    #[test]
    fn a_record_without_a_url_moniker_is_not_a_link() {
        assert_eq!(hyperlink_target(&[0u8; 40]), None);
    }

    /// A link over a whole sheet says nothing about any particular cell.
    #[test]
    fn a_range_too_large_to_mean_anything_is_dropped() {
        let mut body: Vec<u8> = [0u16, 65_535, 0, 255]
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        body.extend_from_slice(&[0u8; 8]);
        assert!(hlink_range(&body).is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a BIFF record.
    fn record(kind: u16, payload: &[u8]) -> Vec<u8> {
        let mut out = kind.to_le_bytes().to_vec();
        out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn decodes_all_four_rk_encodings() {
        // An integer, shifted left two with the integer flag set.
        assert_eq!(decode_rk((42i32 << 2) as u32 | 0x02), 42.0);
        // The same, scaled by 100.
        assert_eq!(decode_rk((4250i32 << 2) as u32 | 0x03), 42.5);
        // A double, keeping only its top 30 bits.
        let bits = (1.5f64.to_bits() >> 32) as u32 & 0xFFFF_FFFC;
        assert_eq!(decode_rk(bits), 1.5);
        assert_eq!(decode_rk(bits | 0x01), 0.015);
    }

    #[test]
    fn formats_numbers_without_spurious_decimals() {
        assert_eq!(format_number(42.0), "42");
        assert_eq!(format_number(42.5), "42.5");
        assert_eq!(format_number(3.50), "3.5");
        assert_eq!(format_number(f64::NAN), "");
    }

    #[test]
    fn reads_compressed_and_wide_strings() {
        let (text, used) = read_string_body(b"hello", 5, 0).unwrap();
        assert_eq!((text.as_str(), used), ("hello", 5));

        let wide: Vec<u8> = "hi".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let (text, used) = read_string_body(&wide, 2, 1).unwrap();
        assert_eq!((text.as_str(), used), ("hi", 4));
    }

    #[test]
    fn the_record_iterator_folds_continuations_into_their_owner() {
        let mut stream = record(SST, b"aaaa");
        stream.extend(record(CONTINUE, b"bbbb"));
        stream.extend(record(CONTINUE, b"cccc"));
        stream.extend(record(EOF_RECORD, b""));

        let records: Vec<_> = Records::new(&stream).collect();
        assert_eq!(records.len(), 2, "continuations are not separate records");
        assert_eq!(records[0].kind, SST);
        assert_eq!(records[0].continuations.len(), 2);
        assert_eq!(records[1].kind, EOF_RECORD);
    }

    #[test]
    fn a_truncated_record_ends_the_stream_rather_than_panicking() {
        // A header claiming more payload than exists.
        let stream = vec![0x09, 0x08, 0xFF, 0xFF, 0x01];
        assert_eq!(Records::new(&stream).count(), 0);
    }

    #[test]
    fn parses_a_shared_string_table() {
        let mut payload = 2u32.to_le_bytes().to_vec(); // total
        payload.extend_from_slice(&2u32.to_le_bytes()); // unique
        for text in ["Region", "Revenue"] {
            payload.extend_from_slice(&(text.len() as u16).to_le_bytes());
            payload.push(0); // compressed
            payload.extend_from_slice(text.as_bytes());
        }
        assert_eq!(parse_sst(&payload, &[]), vec!["Region", "Revenue"]);
    }

    #[test]
    fn a_shared_string_split_across_a_continue_is_rejoined() {
        // "abcdef" with the tail in a continuation that restates the width.
        let mut first = 1u32.to_le_bytes().to_vec();
        first.extend_from_slice(&1u32.to_le_bytes());
        first.extend_from_slice(&6u16.to_le_bytes());
        first.push(0);
        first.extend_from_slice(b"abc");

        let mut continuation = vec![0u8]; // compressed again
        continuation.extend_from_slice(b"def");

        assert_eq!(parse_sst(&first, &[&continuation]), vec!["abcdef"]);
    }

    #[test]
    fn a_split_string_may_change_width_at_the_boundary() {
        // The first half is compressed; the continuation is UTF-16. Splicing
        // the payloads and parsing once would garble it.
        let mut first = 1u32.to_le_bytes().to_vec();
        first.extend_from_slice(&1u32.to_le_bytes());
        first.extend_from_slice(&4u16.to_le_bytes());
        first.push(0);
        first.extend_from_slice(b"ab");

        let mut continuation = vec![1u8]; // now wide
        continuation.extend_from_slice(&[0x63, 0x00, 0x64, 0x00]); // "cd"

        assert_eq!(parse_sst(&first, &[&continuation]), vec!["abcd"]);
    }

    #[test]
    fn reads_a_boundsheet_and_its_hidden_flag() {
        let mut payload = 0x1234u32.to_le_bytes().to_vec();
        payload.push(0x00); // visible
        payload.push(0x00); // worksheet
        payload.push(5);
        payload.push(0);
        payload.extend_from_slice(b"Sales");

        let sheet = parse_boundsheet(&payload).expect("parsed");
        assert_eq!(sheet.name, "Sales");
        assert_eq!(sheet.offset, 0x1234);
        assert!(!sheet.hidden);

        payload[4] = 0x01;
        assert!(parse_boundsheet(&payload).unwrap().hidden);
    }

    #[test]
    fn places_cells_at_their_true_coordinates() {
        let mut grid = Vec::new();
        place(&mut grid, 4, 2, "far".into());
        place(&mut grid, 0, 0, "near".into());
        crate::formats::square_grid(&mut grid);

        assert_eq!(grid.len(), 5, "the gap rows are kept");
        assert_eq!(grid[0][0].text, "near");
        assert_eq!(grid[4][2].text, "far");
        assert!(grid.iter().all(|row| row.len() == 3), "grid is rectangular");
    }

    /// Wrap a workbook stream in a real compound file, so tests drive `parse`
    /// itself rather than a stand-in for it.
    fn workbook_file(stream: &[u8]) -> Vec<u8> {
        use std::io::Write;

        let mut file = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new()))
            .expect("create compound file");
        file.create_stream("Workbook")
            .expect("create stream")
            .write_all(stream)
            .expect("write stream");
        file.flush().expect("flush");
        file.into_inner().into_inner()
    }

    #[test]
    fn an_encrypted_workbook_is_reported_as_such() {
        let mut stream = record(BOF, &[0; 16]);
        stream.extend(record(FILEPASS, &[0; 4]));
        stream.extend(record(EOF_RECORD, b""));

        let error = parse(&workbook_file(&stream)).unwrap_err();
        assert!(matches!(error, PdfError::Encrypted), "got {error:?}");
    }

    #[test]
    fn a_workbook_without_a_filepass_record_is_not_reported_as_encrypted() {
        // The negative half: without this, a reader that returned `Encrypted`
        // unconditionally would pass the test above.
        let mut stream = record(BOF, &[0; 16]);
        stream.extend(record(EOF_RECORD, b""));

        let result = parse(&workbook_file(&stream));
        assert!(
            !matches!(result, Err(PdfError::Encrypted)),
            "got {result:?}"
        );
    }

    #[test]
    fn maps_error_codes_to_their_displayed_form() {
        assert_eq!(error_text(0x07), "#DIV/0!");
        assert_eq!(error_text(0x2A), "#N/A");
        assert_eq!(error_text(0xFF), "#ERR");
    }
}
