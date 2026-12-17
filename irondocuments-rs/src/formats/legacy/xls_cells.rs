// SPDX-License-Identifier: AGPL-3.0-or-later
//! Excel 97-2003 (`.xls`, BIFF8) read as a typed workbook.
//!
//! [`super::xls`] reads the same stream as text for display. This module reads
//! it as the cell model the `.xlsx` reader builds: a value with its type, a
//! formula with its cached result, a number format, merges, widths, heights,
//! hidden rows and columns, defined names and the date system. A workbook read
//! here can be edited, recalculated and exported like one read from `.xlsx`.
//!
//! The file is a flat stream of records. Four things need more than one pass:
//!
//! - **Strings and names come before the cells that use them.** The shared
//!   string table, the sheet directory, the `XF` and `FORMAT` records, the
//!   `EXTERNSHEET` table and the defined names are all in the workbook globals,
//!   so the globals are read first.
//! - **A shared formula is stored once.** A cell in a shared block holds a
//!   `PtgExp` that names no formula of its own; the formula is in a `SHRFMLA`
//!   record covering the block. Those records are collected and each formula
//!   is decoded after the sheet has been read.
//! - **A string result is a record of its own.** A formula whose result is text
//!   is followed by a `STRING` record that carries it.
//! - **Dates depend on the workbook's date system.** A workbook may count days
//!   from 1 January 1904. Dates are stored in the 1900 system the model uses,
//!   so a date-formatted number from a 1904 workbook is moved by 1462 days.
//!
//! What cannot be carried across is either refused, when keeping it would
//! change what the workbook says, or recorded in [`Workbook::import_notes`]
//! when the cell itself can still be kept with its cached value. The rule is
//! the one `calc` applies to a function it does not implement: the value the
//! file stored is kept, and the loss is named.

use std::collections::{BTreeMap, HashMap};

use crate::PdfError;
use crate::calc;
use crate::cell_style::{
    Align, Border, BorderStyle, Color, Fill, Font, HAlign, Script, Side, Style, StyleRun,
    StyleTable, Underline, VAlign, normalize,
};
use crate::container::ole::{Ole2, u16_at, u32_at};
use crate::formats::legacy::biff_formula::{
    self, Context, ExternSheet, OTHER_WORKBOOK, error_from_biff,
};
use crate::formats::legacy::xls::{self, Records, parse_sst_detailed};
use crate::formats::ooxml::xlsx::{INDEXED_COLOURS, constant_rgb};
use crate::sheet::{
    Cell, CellError, DefinedName, ImportNotes, Range, Sheet, Value, Workbook, loss,
    trim_row_heights,
};

// Record types, from the BIFF8 specification.
const BOF: u16 = 0x0809;
const EOF_RECORD: u16 = 0x000A;
const BOUNDSHEET: u16 = 0x0085;
const SST: u16 = 0x00FC;
const LABELSST: u16 = 0x00FD;
const LABEL: u16 = 0x0204;
const RSTRING: u16 = 0x00D6;
const RK: u16 = 0x027E;
const MULRK: u16 = 0x00BD;
const NUMBER: u16 = 0x0203;
const BOOLERR: u16 = 0x0205;
const FORMULA: u16 = 0x0006;
const STRING: u16 = 0x0207;
const XF: u16 = 0x00E0;
const FONT: u16 = 0x0031;
const PALETTE: u16 = 0x0092;
const BLANK: u16 = 0x0201;
const MULBLANK: u16 = 0x00BE;
const FORMAT: u16 = 0x041E;
const FILEPASS: u16 = 0x002F;
const DATEMODE: u16 = 0x0022;
const ROW: u16 = 0x0208;
const COLINFO: u16 = 0x007D;
const HLINK: u16 = 0x01B8;
const MERGEDCELLS: u16 = 0x00E5;
const NAME: u16 = 0x0018;
const EXTERNSHEET: u16 = 0x0017;
const SUPBOOK: u16 = 0x01AE;
const SHRFMLA: u16 = 0x04BC;
const ARRAY: u16 = 0x0221;
const CONDFMT: u16 = 0x01B0;
const DV: u16 = 0x01BE;
const NOTE: u16 = 0x001C;
const OBJ: u16 = 0x005D;
const AUTOFILTERINFO: u16 = 0x009D;
const PROTECT: u16 = 0x0012;
const WINDOW2: u16 = 0x023E;
const SXVIEW: u16 = 0x00B0;

/// `fHidden` in a `ROW` record's flags (the same bit [`super::xls`] reads).
const ROW_HIDDEN: u16 = 0x0020;
/// `fHidden` in a `COLINFO` record's flags.
const COLUMN_HIDDEN: u16 = 0x0001;
/// The outline level of a `ROW` record (low three bits of its flags). A `COLINFO`
/// record keeps its level three bits up, from bit 8, see `COLUMN_OUTLINE_SHIFT`.
const ROW_OUTLINE: u16 = 0x0007;
/// Where the outline level of a `COLINFO` record starts.
const COLUMN_OUTLINE_SHIFT: u16 = 8;
/// `fFrozen` in a `WINDOW2` record's flags: the sheet has frozen panes.
const WINDOW_FROZEN: u16 = 0x0008;
/// `fLock` in a `PROTECT` record: the sheet is protected.
const PROTECT_LOCKED: u16 = 0x0001;
/// The `ftCmo` subrecord that opens an `OBJ` record, and holds its object type.
const FT_CMO: u16 = 0x0015;
/// The object types a drawing holds: lines, shapes, charts, text boxes, pictures
/// and polygons. Comments, groups, form controls and the filter buttons of an
/// autofilter are other types, and their `OBJ` records are not counted.
const OBJ_DRAWN: std::ops::RangeInclusive<u16> = 0x0001..=0x0009;
/// The prefix LibreOffice gives a built-in name it writes as an ordinary name.
const LO_BUILTIN_COPY: &str = "Excel_BuiltIn_";
/// `fBuiltin` in a `NAME` record's flags.
const NAME_BUILTIN: u16 = 0x0020;
/// The `SUPBOOK` marker for this workbook itself, as opposed to another file.
const SUPBOOK_SELF: u16 = 0x0401;

/// BIFF8 bounds: 65,536 rows and 256 columns.
const MAX_ROWS: u32 = 65_536;
const MAX_COLUMNS: u32 = 256;
/// Caps on what one workbook may hold. Each is well past anything a person
/// writes in a `.xls` and bounds what a damaged or hostile stream can allocate.
const MAX_SHEETS: usize = 1_024;
const MAX_CELLS: usize = 2_000_000;
const MAX_NAMES: usize = 1 << 14;

/// Losses recorded while reading, grouped into lines. See [`Workbook::import_notes`].
type Notes = ImportNotes;

/// Read an Excel 97-2003 workbook into the cell model.
pub fn parse_workbook(data: &[u8]) -> Result<Workbook, PdfError> {
    parse_workbook_with_limits(data, &crate::limits::ResourceLimits::default())
}

/// Read an Excel 97-2003 workbook into the cell model while enforcing
/// [`crate::limits::ResourceLimits`].
pub fn parse_workbook_with_limits(
    data: &[u8],
    limits: &crate::limits::ResourceLimits,
) -> Result<Workbook, PdfError> {
    let mut ole = Ole2::open_with_limits(data, limits)?;
    // Excel 97+ calls it "Workbook"; Excel 5/95 called it "Book".
    let stream = ole.read_first(&["Workbook", "Book"])?;

    let globals = read_globals(&stream)?;
    let mut notes: Notes = ImportNotes::new();
    if globals.date_1904 {
        let text = "the workbook uses the 1904 date system; date serials are kept as written, counted from 1 January 1904";
        notes.add("", text, "", text.to_string());
    }

    // Worksheet index for each sheet in the directory. Chart sheets are not
    // worksheets, so they take no index in the workbook.
    let mut worksheet_index: Vec<Option<u32>> = Vec::with_capacity(globals.sheets.len());
    let mut next_index = 0u32;
    for sheet in &globals.sheets {
        if sheet.worksheet {
            worksheet_index.push(Some(next_index));
            next_index += 1;
        } else {
            worksheet_index.push(None);
            notes.add(
                "",
                "chart sheets are not imported",
                &format!("'{}'", sheet.name),
                format!("chart sheet '{}' is not imported", sheet.name),
            );
        }
    }

    if globals.protected {
        notes.add(
            "",
            loss::PROTECTION,
            "workbook",
            "workbook protection not imported; the structure opens unlocked".to_string(),
        );
    }

    let sheet_names: Vec<String> = globals.sheets.iter().map(|s| s.name.clone()).collect();
    let (defined_names, name_text) =
        read_names(&globals, &sheet_names, &worksheet_index, &mut notes)?;
    let name_shapes = name_shapes(&defined_names);

    let context = Context {
        sheets: &sheet_names,
        externs: &globals.externs,
        supbook_internal: &globals.supbook_internal,
        supbook_names: &globals.supbook_names,
        names: &name_text,
    };

    let mut workbook = Workbook {
        defined_names,
        date_1904: globals.date_1904,
        ..Workbook::default()
    };

    let mut looks = Looks::new(&globals);
    for sheet in &globals.sheets {
        if !sheet.worksheet {
            continue;
        }
        if workbook.sheets.len() >= MAX_SHEETS {
            return Err(PdfError::ResourceLimit(format!(
                "a workbook of more than {MAX_SHEETS} worksheets"
            )));
        }
        let read = read_sheet(
            &stream,
            sheet.offset,
            &globals,
            &context,
            &name_shapes,
            &sheet.name,
            &mut looks,
            &mut notes,
        )?;
        let mut built = Sheet::new(sheet.name.clone());
        built.hidden = sheet.hidden;
        built.column_widths = read.column_widths;
        built.row_heights = read.row_heights;
        trim_row_heights(&mut built.row_heights);
        built.hidden_rows = read.hidden_rows;
        built.hidden_columns = read.hidden_columns;
        built.merges = read.merges;
        built.row_styles = read.row_styles;
        built.column_styles = read.column_styles;
        let mut cells = read.cells;
        apply_links(&mut cells, &read.links);
        built.cells = crate::sheet::CellStore::from_sorted(cells);
        workbook.sheets.push(built);
    }

    if workbook.sheets.is_empty() {
        return Err(PdfError::MissingPart("xls contains no worksheets".into()));
    }
    // The default face is only worth a note when the workbook has a look of its
    // own, since a plain workbook has nothing that depends on it.
    if looks.default_font_unusual && looks.table.count() > 1 {
        notes.add(
            "",
            loss::DEFAULT_FONT,
            "default font",
            "the workbook's default font face and size are not imported; unformatted cells use the application font".to_string(),
        );
    }
    workbook.styles = looks.table;
    workbook.import_notes = notes.into_lines();
    Ok(workbook)
}

/// What each defined name stands for, by its lowercased name. A name defined
/// more than once, in different scopes, takes the shape they all share, or
/// [`calc::NameShape::Other`] when they differ.
fn name_shapes(names: &[DefinedName]) -> HashMap<String, calc::NameShape> {
    let mut shapes: HashMap<String, calc::NameShape> = HashMap::new();
    for name in names {
        let shape = calc::name_shape(&name.refers_to);
        shapes
            .entry(name.name.to_ascii_lowercase())
            .and_modify(|known| {
                if *known != shape {
                    *known = calc::NameShape::Other;
                }
            })
            .or_insert(shape);
    }
    shapes
}

// ============================================================================
// Workbook globals
// ============================================================================

/// What the workbook globals say, collected before any sheet is read.
struct Globals {
    /// The 1904 date system is in use.
    date_1904: bool,
    /// Every `BOUNDSHEET`, in directory order.
    sheets: Vec<BoundSheet>,
    /// The shared string table.
    strings: Vec<String>,
    /// The index of each shared string that is rich text, ascending.
    rich_strings: Vec<usize>,
    /// The number-format id of each `XF`, by its index.
    xf_formats: Vec<u16>,
    /// The code of each custom number format, by its id.
    format_codes: HashMap<u16, String>,
    /// Which `SUPBOOK` entries are this workbook.
    supbook_internal: Vec<bool>,
    /// The file name of each `SUPBOOK`'s other workbook, empty when it names none.
    supbook_names: Vec<String>,
    /// The `EXTERNSHEET` table.
    externs: Vec<ExternSheet>,
    /// The workbook's structure is locked (`PROTECT` in the globals).
    protected: bool,
    /// Every `NAME` record, in order, undecoded.
    names: Vec<RawName>,
    /// The raw `FONT` records, in order; decoded once the palette is known.
    fonts: Vec<Vec<u8>>,
    /// The raw `XF` records, in order; each is one cell format.
    xf_records: Vec<Vec<u8>>,
    /// The file's own colours from index 8, from the `PALETTE` record.
    palette: Vec<[u8; 3]>,
}

struct BoundSheet {
    name: String,
    offset: usize,
    hidden: bool,
    worksheet: bool,
}

struct RawName {
    /// The built-in name's id, when the name is one.
    builtin: Option<u8>,
    /// The name as written; empty for a built-in.
    name: String,
    /// The sheet the name is scoped to, as an index into [`Globals::sheets`].
    scope: Option<usize>,
    /// The formula the name stands for, as tokens.
    tokens: Vec<u8>,
}

fn read_globals(stream: &[u8]) -> Result<Globals, PdfError> {
    let mut globals = Globals {
        date_1904: false,
        sheets: Vec::new(),
        strings: Vec::new(),
        rich_strings: Vec::new(),
        xf_formats: Vec::new(),
        format_codes: HashMap::new(),
        supbook_internal: Vec::new(),
        supbook_names: Vec::new(),
        externs: Vec::new(),
        protected: false,
        names: Vec::new(),
        fonts: Vec::new(),
        xf_records: Vec::new(),
        palette: Vec::new(),
    };

    let mut first = true;
    for record in Records::new(stream) {
        if first {
            first = false;
            if record.kind != BOF {
                return Err(PdfError::Malformed(
                    "the workbook stream does not begin with a BOF record".into(),
                ));
            }
            // The version word: 0x0600 is BIFF8, the only layout read here.
            match u16_at(record.data, 0) {
                Some(0x0600) => {}
                Some(version) => {
                    return Err(PdfError::Unsupported(format!(
                        "BIFF version 0x{version:04X} (Excel 5 or 95) has no typed reader; it is read as text"
                    )));
                }
                None => {
                    return Err(PdfError::Malformed("a truncated BOF record".into()));
                }
            }
            continue;
        }
        match record.kind {
            FILEPASS => return Err(PdfError::Encrypted),
            DATEMODE => {
                globals.date_1904 = record.data.first().is_some_and(|flag| flag & 1 != 0);
            }
            BOUNDSHEET => {
                if globals.sheets.len() >= MAX_SHEETS {
                    return Err(PdfError::ResourceLimit(format!(
                        "a workbook of more than {MAX_SHEETS} sheets"
                    )));
                }
                globals.sheets.push(parse_boundsheet(record.data)?);
            }
            PROTECT => {
                globals.protected =
                    u16_at(record.data, 0).is_some_and(|flags| flags & PROTECT_LOCKED != 0);
            }
            SST => {
                let sst = parse_sst_detailed(record.data, &record.continuations);
                globals.strings = sst.strings;
                globals.rich_strings = sst.rich;
            }
            XF => {
                if let Some(id) = u16_at(record.data, 2) {
                    globals.xf_formats.push(id);
                }
                globals.xf_records.push(record.data.to_vec());
            }
            FONT => globals.fonts.push(record.data.to_vec()),
            PALETTE => globals.palette = xls::decode_palette(record.data),
            FORMAT => {
                if let Some(id) = u16_at(record.data, 0)
                    && let Some(len) = u16_at(record.data, 2)
                    && let Some(&flags) = record.data.get(4)
                    && let Some((code, _)) =
                        xls::read_string_body(&record.data[5..], len as usize, flags)
                {
                    globals.format_codes.insert(id, code);
                }
            }
            SUPBOOK => {
                globals
                    .supbook_internal
                    .push(u16_at(record.data, 2) == Some(SUPBOOK_SELF));
                globals.supbook_names.push(supbook_file_name(record.data));
            }
            EXTERNSHEET => globals.externs = parse_externsheet(record.data)?,
            NAME => {
                if globals.names.len() >= MAX_NAMES {
                    return Err(PdfError::ResourceLimit(format!(
                        "a workbook of more than {MAX_NAMES} defined names"
                    )));
                }
                globals.names.push(parse_name(&record)?);
            }
            EOF_RECORD => break,
            _ => {}
        }
    }
    Ok(globals)
}

fn parse_boundsheet(data: &[u8]) -> Result<BoundSheet, PdfError> {
    let malformed = || PdfError::Malformed("a truncated BOUNDSHEET record".to_string());
    let offset = u32_at(data, 0).ok_or_else(malformed)? as usize;
    let state = *data.get(4).ok_or_else(malformed)?;
    let kind = *data.get(5).ok_or_else(malformed)?;
    // State 0 is visible; 1 hidden and 2 very hidden.
    let hidden = state & 0x03 != 0;
    // Kind 0 is a worksheet. Chart sheets (2) and macro sheets (6) are not.
    let worksheet = kind == 0;
    let name = xls::parse_short_string(data.get(6..).ok_or_else(malformed)?)
        .ok_or_else(malformed)?
        .0;
    Ok(BoundSheet {
        name,
        offset,
        hidden,
        worksheet,
    })
}

/// The `EXTERNSHEET` table: a count, then three words per entry.
fn parse_externsheet(data: &[u8]) -> Result<Vec<ExternSheet>, PdfError> {
    let count = u16_at(data, 0)
        .ok_or_else(|| PdfError::Malformed("a truncated EXTERNSHEET record".into()))?
        as usize;
    let mut entries = Vec::with_capacity(count.min(data.len() / 6));
    for index in 0..count {
        let at = 2 + index * 6;
        let (Some(book), Some(first), Some(last)) =
            (u16_at(data, at), u16_at(data, at + 2), u16_at(data, at + 4))
        else {
            break;
        };
        entries.push(ExternSheet { book, first, last });
    }
    Ok(entries)
}

/// A `NAME` record: its flags, scope, name and formula.
fn parse_name(record: &xls::Record) -> Result<RawName, PdfError> {
    let malformed = || PdfError::Malformed("a truncated NAME record".to_string());
    let data = record.data;
    let flags = u16_at(data, 0).ok_or_else(malformed)?;
    let length = *data.get(3).ok_or_else(malformed)? as usize;
    let formula_length = u16_at(data, 4).ok_or_else(malformed)? as usize;
    let itab = u16_at(data, 8).ok_or_else(malformed)? as usize;
    // The name starts after four bytes of menu and help text lengths.
    let text_flags = *data.get(14).ok_or_else(malformed)?;

    let (builtin, name, after) = if flags & NAME_BUILTIN != 0 {
        let id = *data.get(15).ok_or_else(malformed)?;
        (Some(id), String::new(), 16)
    } else {
        let (name, used) =
            xls::read_string_body(data.get(15..).ok_or_else(malformed)?, length, text_flags)
                .ok_or_else(malformed)?;
        (None, name, 15 + used)
    };

    // The formula may be continued past the record's own end only when the
    // continuation would have to restate a string's width, which is refused.
    let tokens = formula_tokens(record, after, formula_length).ok_or_else(|| {
        PdfError::Unsupported(format!(
            "the defined name '{name}' is continued across CONTINUE records"
        ))
    })?;

    // Zero is the workbook; otherwise the index is one-based.
    let scope = match itab {
        0 => None,
        index => Some(index - 1),
    };
    Ok(RawName {
        builtin,
        name,
        scope,
        tokens,
    })
}

/// The tokens of a record's formula, starting at `at` and `length` bytes long,
/// when they lie within the record itself.
fn formula_tokens(record: &xls::Record, at: usize, length: usize) -> Option<Vec<u8>> {
    let end = at.checked_add(length)?;
    let tokens = record.data.get(at..end)?;
    Some(tokens.to_vec())
}

fn read_names<'a>(
    globals: &'a Globals,
    sheet_names: &'a [String],
    worksheet_index: &[Option<u32>],
    notes: &mut Notes,
) -> Result<(Vec<DefinedName>, Vec<Option<String>>), PdfError> {
    let mut defined = Vec::new();
    // The text each name index resolves to, for `PtgName`. A name that is not
    // read has none, so a formula using it is refused.
    let mut resolved: Vec<Option<String>> = Vec::with_capacity(globals.names.len());

    for raw in &globals.names {
        // A placeholder for a function added after Excel 97 is not a name the
        // user wrote. A formula calling that function reads the name's text,
        // and the placeholder is not carried into the workbook.
        if raw.name.starts_with("_xlfn.") {
            resolved.push(Some(raw.name.clone()));
            continue;
        }
        // Built-in names keep their own spelling; only the ones a workbook
        // uses for print areas and filters carry over.
        if let Some(id) = raw.builtin {
            let Some(name) = builtin_name(id) else {
                notes.add(
                    "",
                    "built-in names are not imported",
                    &format!("id {id}"),
                    format!("the built-in name with id {id} is not imported"),
                );
                resolved.push(None);
                continue;
            };
            resolved.push(None);
            let scope = match scoped(raw.scope, worksheet_index) {
                Ok(scope) => scope,
                Err(index) => {
                    scope_loss(notes, name, sheet_names, index);
                    continue;
                }
            };
            let ctx = context_for(sheet_names, globals, &resolved);
            match biff_formula::decode(&raw.tokens, None, &ctx) {
                Ok(refers_to) => defined.push(DefinedName {
                    name: name.to_string(),
                    refers_to,
                    sheet: scope,
                }),
                Err(reason) => name_loss(notes, name, &reason),
            }
            continue;
        }

        let scope = match scoped(raw.scope, worksheet_index) {
            Ok(scope) => scope,
            Err(index) => {
                scope_loss(notes, &raw.name, sheet_names, index);
                resolved.push(None);
                continue;
            }
        };
        let ctx = context_for(sheet_names, globals, &resolved);
        match biff_formula::decode(&raw.tokens, None, &ctx) {
            Ok(refers_to) => {
                // LibreOffice writes some built-in names a second time as
                // ordinary names spelled `Excel_BuiltIn_NAME`. Such a copy is
                // the built-in name, so it takes the `_xlnm.` spelling; a copy
                // of a name already imported in the same scope is dropped.
                let (text, copy) = match raw.name.strip_prefix(LO_BUILTIN_COPY) {
                    Some(rest) => (format!("_xlnm.{rest}"), true),
                    None => (raw.name.clone(), false),
                };
                let duplicate = copy
                    && defined
                        .iter()
                        .any(|d: &DefinedName| d.name == text && d.sheet == scope);
                if !duplicate {
                    defined.push(DefinedName {
                        name: text.clone(),
                        refers_to,
                        sheet: scope,
                    });
                }
                resolved.push(Some(text));
            }
            Err(reason) => {
                name_loss(notes, &raw.name, &reason);
                resolved.push(None);
            }
        }
    }
    Ok((defined, resolved))
}

/// Record a name scoped to a sheet that is not imported: a chart sheet, or an
/// index the workbook does not hold, which a damaged file can state.
fn scope_loss(notes: &mut Notes, name: &str, sheet_names: &[String], index: usize) {
    let full = match sheet_names.get(index) {
        Some(sheet) => format!("the name '{name}' scoped to chart sheet '{sheet}' is not imported"),
        None => format!(
            "the name '{name}' scoped to sheet {index}, which the workbook does not hold, is not imported"
        ),
    };
    notes.add(
        "",
        "names scoped to a sheet that is not imported are not imported",
        &format!("'{name}'"),
        full,
    );
}

/// Record a defined name that is not imported, with the reason. A name for a
/// reference into another workbook is named with that workbook's file name,
/// and such names are grouped together.
fn name_loss(notes: &mut Notes, name: &str, reason: &str) {
    if let Some(rest) = reason.strip_prefix(OTHER_WORKBOOK) {
        let book = rest
            .trim()
            .trim_start_matches('(')
            .trim_end_matches(')')
            .trim();
        let (place, into) = match book.is_empty() {
            true => (format!("'{name}'"), String::new()),
            false => (format!("'{name}' ({book})"), format!(" ({book})")),
        };
        let full = format!("the name '{name}' refers into another workbook{into}, not imported");
        notes.add(
            "",
            "defined names refer into other workbooks, not imported",
            &place,
            full,
        );
        return;
    }
    notes.add(
        "",
        &format!("defined names are not imported: {reason}"),
        &format!("'{name}'"),
        format!("the name '{name}' is not imported: {reason}"),
    );
}

/// The file name of the other workbook a `SUPBOOK` record names, without its
/// folder. Empty for this workbook, an add-in, or a record that states no path.
fn supbook_file_name(data: &[u8]) -> String {
    // The record is a sheet count, then the book's path as an XLUnicodeString.
    let Some(count) = u16_at(data, 2) else {
        return String::new();
    };
    if count == SUPBOOK_SELF {
        return String::new();
    }
    let Some(&flags) = data.get(4) else {
        return String::new();
    };
    let wide = flags & 0x01 != 0;
    let units = count as usize;
    let body = match wide {
        true => data.get(5..5 + 2 * units),
        false => data.get(5..5 + units),
    };
    let Some(body) = body else {
        return String::new();
    };
    let path: String = match wide {
        true => char::decode_utf16(
            body.as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair)),
        )
        .map(|unit| unit.unwrap_or('\u{FFFD}'))
        .collect(),
        false => body.iter().map(|&byte| byte as char).collect(),
    };
    // Separators are backslash, slash, and the control characters Excel uses
    // in an encoded path: a leading 0x01 marks the encoding, and 0x02 and 0x03
    // split the folders. The last piece is the file name.
    path.rsplit(|c: char| c == '\\' || c == '/' || c < ' ')
        .find(|piece| !piece.is_empty())
        .unwrap_or("")
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string()
}

/// The worksheet a name is scoped to. The error is the directory index of a
/// chart sheet, which the workbook does not hold.
fn scoped(scope: Option<usize>, worksheet_index: &[Option<u32>]) -> Result<Option<u32>, usize> {
    match scope {
        None => Ok(None),
        Some(index) => match worksheet_index.get(index) {
            Some(Some(sheet)) => Ok(Some(*sheet)),
            _ => Err(index),
        },
    }
}

/// The name a built-in id stands for. Macro hooks are not imported; the
/// others become `_xlnm.` names, as the `.xlsx` format writes them.
fn builtin_name(id: u8) -> Option<&'static str> {
    Some(match id {
        0x00 => "_xlnm.Consolidate_Area",
        0x03 => "_xlnm.Extract",
        0x04 => "_xlnm.Database",
        0x05 => "_xlnm.Criteria",
        0x06 => "_xlnm.Print_Area",
        0x07 => "_xlnm.Print_Titles",
        0x09 => "_xlnm.Data_Form",
        0x0C => "_xlnm.Sheet_Title",
        0x0D => "_xlnm._FilterDatabase",
        _ => return None,
    })
}

/// The decoding context for a name's formula, from the names read so far.
fn context_for<'a>(
    sheet_names: &'a [String],
    globals: &'a Globals,
    resolved: &'a [Option<String>],
) -> Context<'a> {
    Context {
        sheets: sheet_names,
        externs: &globals.externs,
        supbook_internal: &globals.supbook_internal,
        supbook_names: &globals.supbook_names,
        names: resolved,
    }
}

// ============================================================================
// Worksheets
// ============================================================================

/// What one worksheet substream holds.
#[derive(Default)]
struct SheetRead {
    cells: Vec<Cell>,
    merges: Vec<Range>,
    column_widths: Vec<f64>,
    row_heights: Vec<f64>,
    hidden_rows: Vec<u32>,
    hidden_columns: Vec<u32>,
    links: Vec<(u32, u32, String)>,
    /// Row and column looks as runs, from the `ROW` and `COLINFO` records.
    row_styles: Vec<StyleRun>,
    column_styles: Vec<StyleRun>,
}

/// A formula cell whose tokens are decoded once the whole sheet is read.
struct PendingFormula {
    row: u32,
    column: u32,
    xf: u16,
    /// The cached result, once known. A string result is set by `STRING`.
    value: Value,
    /// The tokens, or why they could not be taken from the record.
    tokens: Result<Vec<u8>, String>,
    /// A `STRING` record is due to carry this formula's text result.
    awaiting_string: bool,
}

/// An array formula: the range it fills and its tokens. The first cell of the
/// range holds a `FORMULA` record whose tokens are only a reference to this one.
/// The other cells of the range hold their cached values and no formula text,
/// whether or not they have a `FORMULA` record of their own.
struct ArrayFormula {
    range: Range,
    tokens: Result<Vec<u8>, String>,
}

/// A shared formula: the cells it covers and its tokens.
struct SharedFormula {
    first_row: u32,
    last_row: u32,
    first_column: u32,
    last_column: u32,
    tokens: Vec<u8>,
}

/// Read one worksheet substream.
#[allow(clippy::too_many_arguments)]
fn read_sheet(
    stream: &[u8],
    offset: usize,
    globals: &Globals,
    context: &Context<'_>,
    name_shapes: &HashMap<String, calc::NameShape>,
    name: &str,
    looks: &mut Looks,
    notes: &mut Notes,
) -> Result<SheetRead, PdfError> {
    if offset >= stream.len() {
        return Err(PdfError::Malformed(format!(
            "the sheet '{name}' starts beyond the end of the workbook"
        )));
    }

    let mut read = SheetRead::default();
    let mut pending: Vec<PendingFormula> = Vec::new();
    let mut shared: Vec<SharedFormula> = Vec::new();
    let mut arrays: Vec<ArrayFormula> = Vec::new();
    let mut started = false;
    let mut hidden_rows: Vec<u32> = Vec::new();
    let mut hidden_columns: Vec<u32> = Vec::new();
    // Counts for the notes that name an object by its order on the sheet.
    let mut validations = 0usize;
    let mut drawn = 0usize;
    let mut pivots = 0usize;
    // The cell format each row's `ROW` record gives, and each column's `COLINFO`
    // format (0 for none). Both are resolved to looks once the sheet is read.
    let mut row_xfs: BTreeMap<u32, u16> = BTreeMap::new();
    let mut column_xfs = vec![0u16; MAX_COLUMNS as usize];

    for record in Records::starting_at(stream, offset) {
        match record.kind {
            BOF if started => break,
            BOF => started = true,
            EOF_RECORD if started => break,

            ROW => {
                let (Some(row), Some(height), Some(flags)) = (
                    u16_at(record.data, 0),
                    u16_at(record.data, 6),
                    u16_at(record.data, 12),
                ) else {
                    continue;
                };
                let row = row as u32;
                if row < MAX_ROWS
                    && let Some(xf) = xls::decode_row_xf(record.data)
                {
                    row_xfs.insert(row, xf);
                }
                if flags & ROW_HIDDEN != 0 {
                    hidden_rows.push(row);
                }
                if flags & ROW_OUTLINE != 0 {
                    let place = format!("row {}", row + 1);
                    notes.add(
                        name,
                        loss::OUTLINE,
                        &place,
                        format!("{name}: {place} is grouped, grouping not imported"),
                    );
                }
                // The height is in twips, and a set top bit marks a default
                // height that the row does not state.
                let twips = height & 0x7FFF;
                if twips > 0 && row < MAX_ROWS {
                    if read.row_heights.len() <= row as usize {
                        read.row_heights.resize(row as usize + 1, 0.0);
                    }
                    read.row_heights[row as usize] = twips as f64 / 20.0;
                }
            }
            COLINFO => {
                let (Some(first), Some(last), Some(width), Some(flags)) = (
                    u16_at(record.data, 0),
                    u16_at(record.data, 2),
                    u16_at(record.data, 4),
                    u16_at(record.data, 8),
                ) else {
                    continue;
                };
                let xf = u16_at(record.data, 6).unwrap_or(0);
                let last = (last as u32).min(MAX_COLUMNS - 1);
                for column in first as u32..=last {
                    if column >= MAX_COLUMNS {
                        break;
                    }
                    column_xfs[column as usize] = xf;
                    if width > 0 {
                        if read.column_widths.len() <= column as usize {
                            read.column_widths.resize(column as usize + 1, 0.0);
                        }
                        // Stored in 1/256 of a character.
                        read.column_widths[column as usize] = width as f64 / 256.0;
                    }
                    if flags & COLUMN_HIDDEN != 0 {
                        hidden_columns.push(column);
                    }
                }
                if (flags >> COLUMN_OUTLINE_SHIFT) & ROW_OUTLINE != 0 {
                    let place = format!("column {}", crate::sheet::column_name(first as u32));
                    notes.add(
                        name,
                        loss::OUTLINE,
                        &place,
                        format!("{name}: {place} is grouped, grouping not imported"),
                    );
                }
            }
            CONDFMT => {
                // The rule count is at offset 0, the bounding box from 4, and the
                // ranges the rules apply to from 14 (a `Ref8` list, of which the
                // first range is named).
                let count = u16_at(record.data, 0).unwrap_or(0);
                let place = match parse_ref_u(record.data, 14) {
                    Some(range) => format!("range {}", range.reference()),
                    None => "range unknown".to_string(),
                };
                for _ in 0..count {
                    notes.add(
                        name,
                        loss::CONDITIONAL_FORMAT,
                        &place,
                        format!("{name}: conditional-format rule not imported, {place}"),
                    );
                }
            }
            DV => {
                validations += 1;
                let place = format!("rule {validations}");
                notes.add(
                    name,
                    loss::VALIDATION,
                    &place,
                    format!("{name}: data-validation rule not imported, {place}"),
                );
            }
            NOTE => {
                let (Some(row), Some(column)) = (u16_at(record.data, 0), u16_at(record.data, 2))
                else {
                    continue;
                };
                let at = crate::sheet::a1(row as u32, column as u32);
                notes.add(
                    name,
                    loss::COMMENTS,
                    &at,
                    format!("{name}: cell comment at {at} not imported"),
                );
            }
            OBJ => {
                // The first subrecord is `ftCmo`, and its object type sits at offset 4.
                // Comments, groups, form controls and the autofilter buttons are other
                // types; only the drawn ones are pictures, charts and shapes.
                let drawn_object = u16_at(record.data, 0) == Some(FT_CMO)
                    && u16_at(record.data, 4).is_some_and(|kind| OBJ_DRAWN.contains(&kind));
                if drawn_object {
                    drawn += 1;
                    let place = format!("object {drawn}");
                    notes.add(
                        name,
                        loss::DRAWINGS,
                        &place,
                        format!("{name}: drawing object not imported ({place})"),
                    );
                }
            }
            AUTOFILTERINFO => notes.add(
                name,
                loss::AUTOFILTER,
                "sheet",
                format!("{name}: autofilter not imported; the rows it hides stay hidden"),
            ),
            PROTECT => {
                if u16_at(record.data, 0).is_some_and(|flags| flags & PROTECT_LOCKED != 0) {
                    notes.add(
                        name,
                        loss::PROTECTION,
                        "sheet",
                        format!(
                            "{name}: sheet protection not imported; the sheet opens unprotected"
                        ),
                    );
                }
            }
            WINDOW2 => {
                if u16_at(record.data, 0).is_some_and(|flags| flags & WINDOW_FROZEN != 0) {
                    notes.add(
                        name,
                        loss::FREEZE,
                        "sheet",
                        format!("{name}: frozen panes not imported"),
                    );
                }
            }
            SXVIEW => {
                pivots += 1;
                let place = format!("pivot table {pivots}");
                notes.add(
                    name,
                    loss::PIVOTS,
                    &place,
                    format!(
                        "{name}: {place} kept as cached values, its definition is not imported"
                    ),
                );
            }
            MERGEDCELLS => {
                let count = u16_at(record.data, 0).unwrap_or(0) as usize;
                for index in 0..count {
                    let at = 2 + index * 8;
                    let (Some(first_row), Some(last_row), Some(first_column), Some(last_column)) = (
                        u16_at(record.data, at),
                        u16_at(record.data, at + 2),
                        u16_at(record.data, at + 4),
                        u16_at(record.data, at + 6),
                    ) else {
                        break;
                    };
                    let range = Range {
                        first_row: first_row as u32,
                        last_row: last_row as u32,
                        first_column: first_column as u32,
                        last_column: last_column as u32,
                    };
                    if range.last_row < range.first_row
                        || range.last_column < range.first_column
                        || range.last_row >= MAX_ROWS
                        || range.last_column >= MAX_COLUMNS
                    {
                        return Err(PdfError::Malformed(format!(
                            "a merged range outside the sheet in '{name}'"
                        )));
                    }
                    read.merges.push(range);
                }
            }
            HLINK => {
                if let Some(href) = xls::hyperlink_target(record.data) {
                    for (row, column) in xls::hlink_range(record.data) {
                        read.links.push((row as u32, column as u32, href.clone()));
                    }
                }
            }

            BLANK => {
                let (Some(row), Some(column), Some(xf)) = (
                    u16_at(record.data, 0),
                    u16_at(record.data, 2),
                    u16_at(record.data, 4),
                ) else {
                    continue;
                };
                push_cell(
                    &mut read.cells,
                    name,
                    row as u32,
                    column as u32,
                    Value::Empty,
                    None,
                    globals,
                    xf,
                )?;
            }
            MULBLANK => {
                // Formatting-only cells: the row, the first column, one format per
                // column, and the last column, which fixes how many there are.
                let (Some(row), Some(first)) = (u16_at(record.data, 0), u16_at(record.data, 2))
                else {
                    continue;
                };
                let Some(last) = u16_at(record.data, record.data.len().saturating_sub(2)) else {
                    continue;
                };
                let count = (last as usize).checked_sub(first as usize).map(|n| n + 1);
                let Some(count) = count.filter(|count| 6 + count * 2 == record.data.len()) else {
                    return Err(PdfError::Malformed(format!(
                        "a run of blank cells in '{name}' whose columns do not match its length"
                    )));
                };
                for index in 0..count {
                    let Some(xf) = u16_at(record.data, 4 + index * 2) else {
                        break;
                    };
                    push_cell(
                        &mut read.cells,
                        name,
                        row as u32,
                        first as u32 + index as u32,
                        Value::Empty,
                        None,
                        globals,
                        xf,
                    )?;
                }
            }
            LABELSST => {
                let (Some(row), Some(column), Some(xf), Some(index)) = (
                    u16_at(record.data, 0),
                    u16_at(record.data, 2),
                    u16_at(record.data, 4),
                    u32_at(record.data, 6),
                ) else {
                    continue;
                };
                let text = globals.strings.get(index as usize).ok_or_else(|| {
                    PdfError::Malformed(format!(
                        "a string index {index} beyond the {} strings of the table, in '{name}'",
                        globals.strings.len()
                    ))
                })?;
                if globals
                    .rich_strings
                    .binary_search(&(index as usize))
                    .is_ok()
                {
                    let at = crate::sheet::a1(row as u32, column as u32);
                    notes.add(
                        name,
                        loss::RICH_TEXT,
                        &at,
                        format!(
                            "{name}!{at}: rich-text cell kept as plain text, its run formatting is not imported"
                        ),
                    );
                }
                push_cell(
                    &mut read.cells,
                    name,
                    row as u32,
                    column as u32,
                    Value::Text(text.clone()),
                    None,
                    globals,
                    xf,
                )?;
            }
            LABEL | RSTRING => {
                let (Some(row), Some(column), Some(xf)) = (
                    u16_at(record.data, 0),
                    u16_at(record.data, 2),
                    u16_at(record.data, 4),
                ) else {
                    continue;
                };
                let (Some(length), Some(&flags)) = (u16_at(record.data, 6), record.data.get(8))
                else {
                    continue;
                };
                let Some((text, _)) = xls::read_string_body(
                    record.data.get(9..).unwrap_or(&[]),
                    length as usize,
                    flags,
                ) else {
                    return Err(PdfError::Malformed(format!(
                        "a truncated label in '{name}'"
                    )));
                };
                if record.kind == RSTRING {
                    let at = crate::sheet::a1(row as u32, column as u32);
                    notes.add(
                        name,
                        loss::RICH_TEXT,
                        &at,
                        format!(
                            "{name}!{at}: rich-text cell kept as plain text, its run formatting is not imported"
                        ),
                    );
                }
                push_cell(
                    &mut read.cells,
                    name,
                    row as u32,
                    column as u32,
                    Value::Text(text),
                    None,
                    globals,
                    xf,
                )?;
            }
            RK => {
                let (Some(row), Some(column), Some(xf), Some(raw)) = (
                    u16_at(record.data, 0),
                    u16_at(record.data, 2),
                    u16_at(record.data, 4),
                    u32_at(record.data, 6),
                ) else {
                    continue;
                };
                let value = number_value(xls::decode_rk(raw));
                push_cell(
                    &mut read.cells,
                    name,
                    row as u32,
                    column as u32,
                    value,
                    None,
                    globals,
                    xf,
                )?;
            }
            MULRK => {
                let (Some(row), Some(first)) = (u16_at(record.data, 0), u16_at(record.data, 2))
                else {
                    continue;
                };
                let Some(last) = u16_at(record.data, record.data.len().saturating_sub(2)) else {
                    continue;
                };
                // Each cell is a format index and a value; the record closes
                // with the last column, which fixes how many there are.
                let count = (last as usize).checked_sub(first as usize).map(|n| n + 1);
                let Some(count) = count.filter(|count| 6 + count * 6 == record.data.len()) else {
                    return Err(PdfError::Malformed(format!(
                        "a run of numbers in '{name}' whose columns do not match its length"
                    )));
                };
                for index in 0..count {
                    let at = 4 + index * 6;
                    let (Some(xf), Some(raw)) =
                        (u16_at(record.data, at), u32_at(record.data, at + 2))
                    else {
                        break;
                    };
                    let value = number_value(xls::decode_rk(raw));
                    push_cell(
                        &mut read.cells,
                        name,
                        row as u32,
                        first as u32 + index as u32,
                        value,
                        None,
                        globals,
                        xf,
                    )?;
                }
            }
            NUMBER => {
                let (Some(row), Some(column), Some(xf)) = (
                    u16_at(record.data, 0),
                    u16_at(record.data, 2),
                    u16_at(record.data, 4),
                ) else {
                    continue;
                };
                let Some(bytes) = record.data.get(6..14) else {
                    continue;
                };
                let mut raw = [0u8; 8];
                raw.copy_from_slice(bytes);
                let value = number_value(f64::from_le_bytes(raw));
                push_cell(
                    &mut read.cells,
                    name,
                    row as u32,
                    column as u32,
                    value,
                    None,
                    globals,
                    xf,
                )?;
            }
            BOOLERR => {
                let (Some(row), Some(column), Some(xf)) = (
                    u16_at(record.data, 0),
                    u16_at(record.data, 2),
                    u16_at(record.data, 4),
                ) else {
                    continue;
                };
                let (Some(&value), Some(&is_error)) = (record.data.get(6), record.data.get(7))
                else {
                    continue;
                };
                let cell_value = if is_error != 0 {
                    Value::Error(error_value(value, name, row, column)?)
                } else {
                    Value::Bool(value != 0)
                };
                push_cell(
                    &mut read.cells,
                    name,
                    row as u32,
                    column as u32,
                    cell_value,
                    None,
                    globals,
                    xf,
                )?;
            }
            FORMULA => {
                let (Some(row), Some(column), Some(xf)) = (
                    u16_at(record.data, 0),
                    u16_at(record.data, 2),
                    u16_at(record.data, 4),
                ) else {
                    continue;
                };
                let Some(result) = record.data.get(6..14) else {
                    continue;
                };
                let (value, awaiting_string) = if u16_at(record.data, 12) == Some(0xFFFF) {
                    match result[0] {
                        // A string result: the STRING record that follows holds it.
                        0 => (Value::Empty, true),
                        1 => (Value::Bool(result[2] != 0), false),
                        2 => (
                            Value::Error(error_value(result[2], name, row, column)?),
                            false,
                        ),
                        3 => (Value::Empty, false),
                        other => {
                            return Err(PdfError::Malformed(format!(
                                "a formula result of type {other} in '{name}'"
                            )));
                        }
                    }
                } else {
                    let mut raw = [0u8; 8];
                    raw.copy_from_slice(result);
                    (number_value(f64::from_le_bytes(raw)), false)
                };
                let tokens = formula_record_tokens(&record);
                pending.push(PendingFormula {
                    row: row as u32,
                    column: column as u32,
                    xf,
                    value,
                    tokens,
                    awaiting_string,
                });
            }
            STRING => {
                // The text result of the formula immediately before.
                if let Some(last) = pending.last_mut()
                    && last.awaiting_string
                {
                    last.awaiting_string = false;
                    if let Some(len) = u16_at(record.data, 0)
                        && let Some(&flags) = record.data.get(2)
                        && let Some((text, _)) = xls::read_string_body(
                            record.data.get(3..).unwrap_or(&[]),
                            len as usize,
                            flags,
                        )
                    {
                        last.value = match text.is_empty() {
                            true => Value::Empty,
                            false => Value::Text(text),
                        };
                    }
                }
            }
            SHRFMLA => {
                let shared_formula = parse_shared(&record)?;
                shared.push(shared_formula);
            }
            ARRAY => {
                if let Some(range) = parse_ref8(record.data, 0) {
                    arrays.push(ArrayFormula {
                        range,
                        tokens: array_tokens(&record),
                    });
                }
            }
            _ => {}
        }

        // Every formula so far is pending; a sheet's cells are bounded here
        // so a hostile stream cannot grow them without limit.
        if read.cells.len() + pending.len() > MAX_CELLS {
            return Err(PdfError::ResourceLimit(format!(
                "a worksheet of more than {MAX_CELLS} cells in '{name}'"
            )));
        }
    }

    read.hidden_rows = hidden_rows;
    read.hidden_rows.sort_unstable();
    read.hidden_rows.dedup();
    read.hidden_columns = hidden_columns;
    read.hidden_columns.sort_unstable();
    read.hidden_columns.dedup();

    // Decode the formulas now that every shared formula and array is known.
    let shared_map = shared_lookup(&shared)?;
    let decoding = Decoding {
        shared: &shared,
        shared_map: &shared_map,
        arrays: &arrays,
        context,
        globals,
        name_shapes,
        sheet: name,
    };
    for formula in pending {
        if let Some(cell) = formula_cell(formula, &decoding, notes)? {
            read.cells.push(cell);
        }
    }

    // Cells in reading order, with the last write to a position kept.
    read.cells.sort_by_key(|cell| (cell.row, cell.column));
    let mut unique: Vec<Cell> = Vec::with_capacity(read.cells.len());
    for cell in std::mem::take(&mut read.cells) {
        match unique.last_mut() {
            Some(last) if (last.row, last.column) == (cell.row, cell.column) => *last = cell,
            _ => unique.push(cell),
        }
    }
    read.cells = unique;

    // Looks. A row's format is its run when it has one, else the column's. A cell
    // that exists takes its own look. A cell that holds nothing is kept only when
    // its look differs from the one its row or column gives it.
    let mut row_runs: Vec<StyleRun> = Vec::new();
    let mut row_looks: BTreeMap<u32, u32> = BTreeMap::new();
    for (&row, &xf) in &row_xfs {
        let look = looks.look(xf, name, || format!("row {}", row + 1), notes);
        if look != 0 {
            row_looks.insert(row, look);
            row_runs.push(StyleRun {
                first: row,
                last: row,
                xf: look,
            });
        }
    }
    normalize(&mut row_runs);
    let mut column_looks = vec![0u32; MAX_COLUMNS as usize];
    for (column, &xf) in column_xfs.iter().enumerate() {
        if xf != 0 {
            let place = || format!("column {}", crate::sheet::column_name(column as u32));
            column_looks[column] = looks.look(xf, name, place, notes);
        }
    }
    let mut column_runs: Vec<StyleRun> = column_looks
        .iter()
        .enumerate()
        .filter(|(_, look)| **look != 0)
        .map(|(column, look)| StyleRun {
            first: column as u32,
            last: column as u32,
            xf: *look,
        })
        .collect();
    normalize(&mut column_runs);
    read.row_styles = row_runs;
    read.column_styles = column_runs;

    let mut settled: Vec<Cell> = Vec::with_capacity(read.cells.len());
    for mut cell in std::mem::take(&mut read.cells) {
        let at = || crate::sheet::a1(cell.row, cell.column);
        let own = looks.look(cell.style as u16, name, at, notes);
        let covering = match row_looks.get(&cell.row) {
            Some(look) => *look,
            None => column_looks.get(cell.column as usize).copied().unwrap_or(0),
        };
        cell.style = own;
        if cell.value.is_empty() && cell.formula.is_none() {
            if own == covering {
                continue;
            }
            if own == 0 {
                let at = crate::sheet::a1(cell.row, cell.column);
                notes.add(
                    name,
                    loss::RESET_CELLS,
                    &at,
                    format!("{name}!{at}: cell reset to the default inside a formatted row or column, not kept"),
                );
                continue;
            }
        }
        settled.push(cell);
    }
    read.cells = settled;
    Ok(read)
}

/// The tokens of a `FORMULA` record: the length word, then the tokens.
///
/// A formula the record cannot hold on its own is refused for that cell only.
fn formula_record_tokens(record: &xls::Record) -> Result<Vec<u8>, String> {
    let length = u16_at(record.data, 20).ok_or("a truncated formula")? as usize;
    match record.data.get(22..22 + length) {
        Some(tokens) => Ok(tokens.to_vec()),
        None if record.continuations.is_empty() => Err("a truncated formula".into()),
        None => Err("a formula continued across CONTINUE records".into()),
    }
}

/// The tokens of an `ARRAY` record. After the range come two option bytes, four
/// reserved bytes and the length word, so the tokens start at byte 14.
fn array_tokens(record: &xls::Record) -> Result<Vec<u8>, String> {
    let length = u16_at(record.data, 12).ok_or("a truncated array formula")? as usize;
    match record.data.get(14..14 + length) {
        Some(tokens) => Ok(tokens.to_vec()),
        None if record.continuations.is_empty() => Err("a truncated array formula".into()),
        None => Err("an array formula continued across CONTINUE records".into()),
    }
}

/// A `SHRFMLA` record: the block it covers, then its tokens.
fn parse_shared(record: &xls::Record) -> Result<SharedFormula, PdfError> {
    let range = parse_ref8(record.data, 0)
        .ok_or_else(|| PdfError::Malformed("a truncated shared formula".into()))?;
    // Six bytes of range, a use count, then the formula length and tokens.
    let length = u16_at(record.data, 8)
        .ok_or_else(|| PdfError::Malformed("a truncated shared formula".into()))?
        as usize;
    let tokens = record
        .data
        .get(10..10 + length)
        .ok_or_else(|| PdfError::Malformed("a shared formula longer than its record".into()))?
        .to_vec();
    Ok(SharedFormula {
        first_row: range.first_row,
        last_row: range.last_row,
        first_column: range.first_column,
        last_column: range.last_column,
        tokens,
    })
}

/// A range in the form BIFF8 writes most of them: two row words, then two
/// column bytes.
fn parse_ref8(data: &[u8], at: usize) -> Option<Range> {
    let first_row = u16_at(data, at)? as u32;
    let last_row = u16_at(data, at + 2)? as u32;
    let first_column = *data.get(at + 4)? as u32;
    let last_column = *data.get(at + 5)? as u32;
    if last_row < first_row || last_column < first_column || last_row >= MAX_ROWS {
        return None;
    }
    Some(Range {
        first_row,
        last_row,
        first_column,
        last_column,
    })
}

/// A `RefU` range: rows and columns both as 16-bit values, as the conditional
/// formats state them. A `Ref8` range has its columns as bytes, and reads a
/// column past 255 wrongly.
fn parse_ref_u(data: &[u8], at: usize) -> Option<Range> {
    let first_row = u16_at(data, at)? as u32;
    let last_row = u16_at(data, at + 2)? as u32;
    let first_column = u16_at(data, at + 4)? as u32;
    let last_column = u16_at(data, at + 6)? as u32;
    if last_row < first_row
        || last_column < first_column
        || last_row >= MAX_ROWS
        || last_column >= MAX_COLUMNS
    {
        return None;
    }
    Some(Range {
        first_row,
        last_row,
        first_column,
        last_column,
    })
}

/// Map every cell a shared formula covers to that formula's index.
///
/// Expanded cell by cell, which is bounded by the cell cap so that a block
/// claiming the whole grid, many times over, cannot grow it without limit.
fn shared_lookup(shared: &[SharedFormula]) -> Result<HashMap<(u32, u32), usize>, PdfError> {
    let mut map = HashMap::new();
    for (index, formula) in shared.iter().enumerate() {
        let cells = (formula.last_row - formula.first_row + 1) as usize
            * (formula.last_column - formula.first_column + 1) as usize;
        if map.len() + cells > MAX_CELLS {
            return Err(PdfError::ResourceLimit(format!(
                "shared formulas covering more than {MAX_CELLS} cells"
            )));
        }
        for row in formula.first_row..=formula.last_row {
            for column in formula.first_column..=formula.last_column {
                map.entry((row, column)).or_insert(index);
            }
        }
    }
    Ok(map)
}

/// What a sheet's formulas are decoded against.
struct Decoding<'a> {
    shared: &'a [SharedFormula],
    shared_map: &'a HashMap<(u32, u32), usize>,
    arrays: &'a [ArrayFormula],
    context: &'a Context<'a>,
    globals: &'a Globals,
    /// What each defined name stands for, by lowercased name.
    name_shapes: &'a HashMap<String, calc::NameShape>,
    sheet: &'a str,
}

impl Decoding<'_> {
    /// Whether a single-cell array formula, as decoded, may be kept as an
    /// ordinary formula here.
    fn is_ordinary(&self, formula: &str) -> bool {
        calc::array_formula_is_ordinary_with(formula, &|name| {
            self.name_shapes
                .get(&name.to_ascii_lowercase())
                .copied()
                .unwrap_or(calc::NameShape::Other)
        })
    }
}

/// Build the cell a pending formula stands for.
///
/// A formula that cannot be decoded keeps its cached value and no formula
/// text, and its reason goes into the notes. An array formula is handled by
/// [`array_cell`].
fn formula_cell(
    pending: PendingFormula,
    decoding: &Decoding<'_>,
    notes: &mut Notes,
) -> Result<Option<Cell>, PdfError> {
    let position = (pending.row, pending.column);

    if let Some(array) = decoding
        .arrays
        .iter()
        .find(|array| array.range.contains(pending.row, pending.column))
    {
        return Ok(Some(array_cell(pending, array, decoding, notes)));
    }

    let decoded = match pending.tokens {
        Err(reason) => Err(reason),
        Ok(tokens) => match tokens.first() {
            // A shared formula's cell holds only a PtgExp; the tokens are with
            // the block that covers it.
            Some(0x01) => match decoding.shared_map.get(&position) {
                Some(&index) => biff_formula::decode(
                    &decoding.shared[index].tokens,
                    Some(position),
                    decoding.context,
                ),
                None => Err("a shared formula that no SHRFMLA record covers".to_string()),
            },
            _ => biff_formula::decode(&tokens, Some(position), decoding.context),
        },
    };

    let number_format = format_for(pending.xf, decoding.globals);
    match decoded {
        Ok(text) => Ok(Some(Cell {
            style: u32::from(pending.xf),
            row: pending.row,
            column: pending.column,
            value: pending.value,
            formula: Some(text),
            number_format,
            href: None,
        })),
        Err(reason) => {
            let at = crate::sheet::a1(pending.row, pending.column);
            let kind = match reason.as_str() {
                "a data table (PtgTbl)" => {
                    "data-table formulas (PtgTbl) not read, cached values kept".to_string()
                }
                _ if reason.starts_with(OTHER_WORKBOOK) => {
                    "formulas refer into other workbooks, not read, cached values kept".to_string()
                }
                _ => format!("formulas not read ({reason}), cached values kept"),
            };
            notes.add(
                decoding.sheet,
                &kind,
                &at,
                format!(
                    "{}!{at}: the formula is not read ({reason}); its cached value is kept",
                    decoding.sheet
                ),
            );
            // A cell with no value is kept as a candidate for a style-only cell;
            // see the settling at the end of `read_sheet`.
            Ok(Some(Cell {
                style: u32::from(pending.xf),
                row: pending.row,
                column: pending.column,
                value: pending.value,
                formula: None,
                number_format,
                href: None,
            }))
        }
    }
}

// ============================================================================
// Cell values
// ============================================================================

/// The cell an array formula's first cell stands for.
///
/// A single-cell array formula is kept as an ordinary formula only when the
/// engine evaluates it to the same value ([`calc::array_formula_is_ordinary`]).
/// Otherwise, and for a range of several cells, the cell keeps the result the
/// file stored and the reason goes into the notes. Nothing is evaluated that
/// this build would evaluate differently.
fn array_cell(
    pending: PendingFormula,
    array: &ArrayFormula,
    decoding: &Decoding<'_>,
    notes: &mut Notes,
) -> Cell {
    let range = &array.range;
    let single = range.first_row == range.last_row && range.first_column == range.last_column;
    let at = crate::sheet::a1(pending.row, pending.column);
    let formula = match single {
        // Excel can give every cell of a matrix a formula record, so the note
        // is made once, for the matrix's first cell.
        false => {
            let first = (range.first_row, range.first_column);
            if (pending.row, pending.column) == first {
                notes.add(
                    decoding.sheet,
                    "multi-cell array formulas kept as values",
                    &range.reference(),
                    format!(
                        "{}!{}: array formula {} kept as values",
                        decoding.sheet,
                        range.reference(),
                        range.reference()
                    ),
                );
            }
            None
        }
        true => {
            let decoded = match &array.tokens {
                Ok(tokens) => {
                    let position = Some((pending.row, pending.column));
                    biff_formula::decode(tokens, position, decoding.context)
                }
                Err(reason) => Err(reason.clone()),
            };
            match decoded {
                Ok(text) if decoding.is_ordinary(&text) => Some(text),
                Ok(text) => {
                    notes.add(
                        decoding.sheet,
                        "array formulas kept as cached values; array evaluation is not modelled",
                        &at,
                        format!(
                            "{}!{at}: array formula {{={text}}} kept as its cached value; array evaluation is not modelled",
                            decoding.sheet
                        ),
                    );
                    None
                }
                Err(reason) => {
                    notes.add(
                        decoding.sheet,
                        &format!("array formulas not read ({reason}), cached values kept"),
                        &at,
                        format!(
                            "{}!{at}: the array formula is not read ({reason}); its cached value is kept",
                            decoding.sheet
                        ),
                    );
                    None
                }
            }
        }
    };
    let number_format = format_for(pending.xf, decoding.globals);
    Cell {
        style: u32::from(pending.xf),
        row: pending.row,
        column: pending.column,
        value: pending.value,
        formula,
        number_format,
        href: None,
    }
}

/// A number as the cell holds it. A date in a 1904 workbook keeps its serial
/// as written, as the xlsx reader does; the workbook's date system is in the
/// import notes.
fn number_value(number: f64) -> Value {
    Value::Number(number)
}

/// The error a BIFF error code stands for, refused when unknown.
fn error_value(code: u8, sheet: &str, row: u16, column: u16) -> Result<CellError, PdfError> {
    error_from_biff(code).ok_or_else(|| {
        PdfError::Malformed(format!(
            "the error code 0x{code:02X} at {} in '{sheet}' is not a known error",
            crate::sheet::a1(row as u32, column as u32)
        ))
    })
}

/// Push a cell, with the cell format it names in `style` until the sheet is
/// settled. A cell with no value is pushed too: it is kept only if its look
/// differs from its row or column (see the settling in `read_sheet`).
#[allow(clippy::too_many_arguments)]
fn push_cell(
    cells: &mut Vec<Cell>,
    sheet: &str,
    row: u32,
    column: u32,
    value: Value,
    formula: Option<String>,
    globals: &Globals,
    xf: u16,
) -> Result<(), PdfError> {
    if row >= MAX_ROWS || column >= MAX_COLUMNS {
        return Err(PdfError::Malformed(format!(
            "a cell at {} in '{sheet}' outside the BIFF8 grid",
            crate::sheet::a1(row, column)
        )));
    }
    let number_format = match value.is_empty() && formula.is_none() {
        true => None,
        false => format_for(xf, globals),
    };
    cells.push(Cell {
        style: u32::from(xf),
        row,
        column,
        value,
        formula,
        number_format,
        href: None,
    });
    Ok(())
}

/// The number-format code of an `XF`, with the rules of the `.xlsx` reader.
fn format_for(xf: u16, globals: &Globals) -> Option<String> {
    let &id = globals.xf_formats.get(xf as usize)?;
    crate::formats::stored_builtin_format(
        id as u32,
        globals.format_codes.get(&id).map(String::as_str),
    )
}

/// Attach each hyperlink to the cell it covers, where that cell holds content.
fn apply_links(cells: &mut [Cell], links: &[(u32, u32, String)]) {
    for (row, column, href) in links {
        if let Ok(at) = cells.binary_search_by_key(&(*row, *column), |cell| (cell.row, cell.column))
        {
            cells[at].href = Some(href.clone());
        }
    }
}

// ============================================================================
// Cell looks
// ============================================================================

/// Colour indices that mean "automatic": the system foreground and background
/// (64 and 65), the automatic colour some writers use (127), and the automatic
/// colour of a font (0x7FFF).
const AUTOMATIC_COLOURS: [u16; 4] = [64, 65, 127, 0x7FFF];

/// The palette a file's colour indices resolve against: the default 64 colours,
/// with the file's own `PALETTE` entries over indices 8 onwards.
fn palette_of(custom: &[[u8; 3]]) -> Vec<[u8; 3]> {
    let mut palette: Vec<[u8; 3]> = INDEXED_COLOURS
        .iter()
        .map(|hex| constant_rgb(hex))
        .collect();
    for (slot, rgb) in palette.iter_mut().skip(8).zip(custom) {
        *slot = *rgb;
    }
    palette
}

/// A palette index as a colour. Automatic indices, and indices past the palette,
/// are [`Color::Auto`]. Every other index is its RGB, as the `.xlsx` reader gives it.
fn colour_of(index: u16, palette: &[[u8; 3]]) -> Color {
    if AUTOMATIC_COLOURS.contains(&index) {
        return Color::Auto;
    }
    palette
        .get(usize::from(index))
        .map_or(Color::Auto, |rgb| Color::Rgb(*rgb))
}

/// The line style of a border edge, from its BIFF8 code.
fn border_style_of(code: u8) -> BorderStyle {
    match code {
        1 => BorderStyle::Thin,
        2 => BorderStyle::Medium,
        3 => BorderStyle::Dashed,
        4 => BorderStyle::Dotted,
        5 => BorderStyle::Thick,
        6 => BorderStyle::Double,
        7 => BorderStyle::Hair,
        8 => BorderStyle::MediumDashed,
        9 => BorderStyle::DashDot,
        10 => BorderStyle::MediumDashDot,
        11 => BorderStyle::DashDotDot,
        12 => BorderStyle::MediumDashDotDot,
        13 => BorderStyle::SlantDashDot,
        _ => BorderStyle::None,
    }
}

/// A font as the model holds it, and whether the file states an effect the model
/// does not keep.
fn font_of(record: &xls::FontRecord, palette: &[[u8; 3]]) -> (Font, bool) {
    let font = Font {
        name: (!record.name.is_empty()).then(|| record.name.clone()),
        size: record.twips.saturating_mul(5),
        bold: record.bold,
        italic: record.italic,
        underline: match record.underline {
            0 => Underline::None,
            2 | 0x22 => Underline::Double,
            _ => Underline::Single,
        },
        strike: record.strike,
        color: colour_of(record.colour, palette),
        script: match record.script {
            1 => Script::Superscript,
            2 => Script::Subscript,
            _ => Script::Baseline,
        },
    };
    (font, record.effects)
}

/// The look a cell format (`XF`) gives, and the losses it states. A record too
/// short to decode is the default look: it cannot say anything else.
fn look_of_xf(
    raw: &[u8],
    fonts: &[(Font, bool)],
    palette: &[[u8; 3]],
) -> (Style, Vec<&'static str>) {
    let Some(xf) = xls::decode_xf(raw) else {
        return (Style::default(), Vec::new());
    };
    let mut losses: Vec<&'static str> = Vec::new();
    // BIFF8 has no font at index 4: a font index above it counts from one lower,
    // so the records after the gap are at `index - 1`.
    let font_at = match xf.font {
        4 => None,
        index if index > 4 => fonts.get(usize::from(index) - 1),
        index => fonts.get(usize::from(index)),
    };
    let (font, effects) = font_at.cloned().unwrap_or_default();
    if effects {
        losses.push(loss::FONT_EFFECTS);
    }
    // A cell format that derives from a named style keeps its own look; the name
    // is not kept. This is the `.xlsx` rule (`xfId`).
    if !xf.style && xf.parent != 0 {
        losses.push(loss::NAMED_STYLES);
    }
    if !xf.locked || xf.hidden {
        losses.push(loss::CELL_PROTECTION);
    }
    if xf.quote_prefix || xf.justify_last || xf.shrink || xf.reading_order != 0 {
        losses.push(loss::CELL_OPTIONS);
    }
    let fill = match xf.fill_pattern {
        0 => Fill::default(),
        // A solid fill is its foreground. Its background is not drawn, so it is
        // automatic here, as in the `.xlsx` reader.
        1 => Fill {
            pattern: 1,
            fg: colour_of(xf.fill_fore, palette),
            bg: Color::Auto,
        },
        pattern => {
            losses.push(loss::PATTERN_FILL);
            Fill {
                pattern,
                fg: colour_of(xf.fill_fore, palette),
                bg: colour_of(xf.fill_back, palette),
            }
        }
    };
    let side = |(code, index): (u8, u16)| {
        let style = border_style_of(code);
        // A side with no line has no colour; the `.xlsx` reader gives it the automatic one.
        let color = match style {
            BorderStyle::None => Color::Auto,
            _ => colour_of(index, palette),
        };
        Side { style, color }
    };
    if xf.diagonal.0 != 0 {
        losses.push(loss::DIAGONAL_BORDER);
    }
    let [left, right, top, bottom] = xf.border;
    let border = Border {
        left: side(left),
        right: side(right),
        top: side(top),
        bottom: side(bottom),
    };
    let horizontal = match xf.horizontal {
        1 => HAlign::Left,
        2 => HAlign::Center,
        3 => HAlign::Right,
        4 => HAlign::Fill,
        5 => HAlign::Justify,
        6 => HAlign::CenterContinuous,
        7 => HAlign::Distributed,
        _ => HAlign::General,
    };
    let vertical = match xf.vertical {
        0 => VAlign::Top,
        1 => VAlign::Center,
        3 => VAlign::Justify,
        4 => VAlign::Distributed,
        _ => VAlign::Bottom,
    };
    let align = Align {
        horizontal,
        vertical,
        wrap: xf.wrap,
        indent: xf.indent,
        rotation: xf.rotation,
    };
    (
        Style {
            font,
            fill,
            border,
            align,
        },
        losses,
    )
}

/// The workbook's cell looks: each cell format resolved to a [`Style`] once, and
/// interned into the workbook's [`StyleTable`] the first time a cell or a row or
/// column uses it. An unused format costs nothing, and the cap is reached only by
/// looks in use. The losses a look states are noted once, where it is first used.
struct Looks {
    table: StyleTable,
    /// Each cell format's look and the losses it states, in `XF` order.
    resolved: Vec<(Style, Vec<&'static str>)>,
    /// The table index of each format once it is used; `None` before.
    mapped: Vec<Option<u32>>,
    /// The first font is not the one the writer assumes, so its face and size
    /// are not carried over.
    default_font_unusual: bool,
}

impl Looks {
    fn new(globals: &Globals) -> Looks {
        let palette = palette_of(&globals.palette);
        let mut fonts: Vec<(Font, bool)> = globals
            .fonts
            .iter()
            .map(|raw| match xls::decode_font(raw) {
                Some(record) => font_of(&record, &palette),
                None => (Font::default(), false),
            })
            .collect();
        // A font identical to the first is the default font, as in `.xlsx`.
        let mut default_font_unusual = false;
        if let Some(first) = fonts.first().map(|(font, _)| font.clone()) {
            default_font_unusual = first.name.as_deref() != Some("Calibri") || first.size != 1100;
            for (font, _) in fonts.iter_mut() {
                if *font == first {
                    *font = Font::default();
                }
            }
        }
        let resolved: Vec<(Style, Vec<&'static str>)> = globals
            .xf_records
            .iter()
            .map(|raw| look_of_xf(raw, &fonts, &palette))
            .collect();
        Looks {
            table: StyleTable::default(),
            mapped: vec![None; resolved.len()],
            resolved,
            default_font_unusual,
        }
    }

    /// The table index of cell format `xf`, interning it on first use. `0` for
    /// the default, for an index that does not exist, and for a look past the cap,
    /// which is noted once as a group.
    fn look(
        &mut self,
        xf: u16,
        sheet: &str,
        place: impl FnOnce() -> String,
        notes: &mut Notes,
    ) -> u32 {
        let index = usize::from(xf);
        let Some((style, losses)) = self.resolved.get(index) else {
            return 0;
        };
        if let Some(done) = self.mapped[index] {
            return done;
        }
        let (style, losses) = (style.clone(), losses.clone());
        let place = place();
        for loss in losses {
            let full = match sheet.is_empty() {
                true => format!("{loss} ({place})"),
                false => format!("{sheet}: {loss} ({place})"),
            };
            notes.add(sheet, loss, &place, full);
        }
        let look = match self.table.intern(&style) {
            Ok(look) => look,
            Err(_) => {
                notes.add(
                    "",
                    loss::STYLE_CAP,
                    &place,
                    format!(
                        "a cell format beyond the 65,535 kept is kept as the default ({place})"
                    ),
                );
                0
            }
        };
        self.mapped[index] = Some(look);
        look
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::{ImportNotes, name_loss, parse_workbook, supbook_file_name};
    use crate::cell_style::MAX_CELL_STYLES;

    const TYPES: &[u8] = include_bytes!("../../../tests/fixtures/lo/xls/types.xls");
    const FUNCTIONS: &[u8] = include_bytes!("../../../tests/fixtures/lo/xls/functions.xls");
    const DATE1904: &[u8] = include_bytes!("../../../tests/fixtures/lo/xls/date1904.xls");
    const BUILTINS: &[u8] = include_bytes!("../../../tests/fixtures/lo/xls/builtins.xls");

    /// The LibreOffice-written workbooks every test below damages.
    const FIXTURES: [&[u8]; 4] = [TYPES, FUNCTIONS, DATE1904, BUILTINS];

    /// A xorshift generator with a fixed seed, so a failure reproduces.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, bound: usize) -> usize {
            (self.next() % bound as u64) as usize
        }
    }

    /// Every prefix of every fixture is refused or read; none panics.
    #[test]
    fn every_truncation_is_refused_or_read_without_a_panic() {
        for bytes in FIXTURES {
            for len in 0..bytes.len() {
                let _ = parse_workbook(&bytes[..len]);
            }
        }
    }

    /// Random bytes overwritten across each fixture, many times over, are
    /// refused or read; none panics.
    #[test]
    fn corrupted_workbooks_are_refused_or_read_without_a_panic() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for bytes in FIXTURES {
            for _ in 0..1500 {
                let mut copy = bytes.to_vec();
                for _ in 0..1 + rng.below(8) {
                    let at = rng.below(copy.len());
                    copy[at] = rng.next() as u8;
                }
                let _ = parse_workbook(&copy);
            }
        }
    }

    /// A workbook that is not one at all is refused, not guessed at.
    #[test]
    fn a_stream_that_is_not_a_workbook_is_refused() {
        assert!(parse_workbook(b"").is_err());
        assert!(parse_workbook(&[0xD0, 0xCF, 0x11, 0xE0]).is_err());
        assert!(parse_workbook(b"PK\x03\x04 not an xls").is_err());
    }
    /// The file name of another workbook is read from its encoded path, past the
    /// folders, and a record that names this workbook or no path names none.
    #[test]
    fn a_supbook_names_the_other_workbook_by_its_file_name() {
        let path = "\u{1}\u{2}Users\u{3}someone\u{3}Book one.xls";
        let mut data = vec![0x04, 0x00];
        data.extend((path.len() as u16).to_le_bytes());
        data.push(0x00);
        data.extend(path.bytes());
        assert_eq!(supbook_file_name(&data), "Book one.xls");
        assert_eq!(supbook_file_name(&[0x04, 0x00, 0x01, 0x04]), "");
        assert_eq!(supbook_file_name(&[0x04, 0x00]), "");
    }

    /// Names for other workbooks are grouped, each with its name and its
    /// workbook's file name, and a name for an unnamed workbook has no file name.
    #[test]
    fn names_for_other_workbooks_are_grouped_with_their_file_names() {
        let mut notes = ImportNotes::new();
        name_loss(
            &mut notes,
            "xxxx",
            "a reference into another workbook (Book.xls)",
        );
        name_loss(
            &mut notes,
            "yyyy",
            "a reference into another workbook (Other.xls)",
        );
        assert_eq!(
            notes.into_lines(),
            vec![
                "2 defined names refer into other workbooks, not imported; first 'xxxx' (Book.xls), last 'yyyy' (Other.xls)"
                    .to_string()
            ]
        );
        let mut single = ImportNotes::new();
        name_loss(
            &mut single,
            "zzzz",
            "a reference into another workbook (Book.xls)",
        );
        assert_eq!(
            single.into_lines(),
            vec![
                "the name 'zzzz' refers into another workbook (Book.xls), not imported".to_string()
            ]
        );
    }

    /// A cell format record with the given fields. The layout is BIFF8's: the font
    /// index, the number format, the flags, the alignment byte, the rotation, the
    /// indent, the edges (four line styles and colours), the colour word (diagonal,
    /// pattern) and the fill colours.
    #[allow(clippy::too_many_arguments)]
    fn xf_record(
        font: u16,
        flags: u16,
        alignment: u8,
        rotation: u8,
        indent: u8,
        edges: u32,
        colours: u32,
        fills: u16,
    ) -> Vec<u8> {
        let mut data = Vec::with_capacity(20);
        data.extend(font.to_le_bytes());
        data.extend(0u16.to_le_bytes());
        data.extend(flags.to_le_bytes());
        data.extend([alignment, rotation, indent, 0]);
        data.extend(edges.to_le_bytes());
        data.extend(colours.to_le_bytes());
        data.extend(fills.to_le_bytes());
        data
    }

    /// A fill pattern and background, as the colour word and the fill word carry them.
    fn pattern_xf(pattern: u32, fore: u16, back: u16) -> Vec<u8> {
        xf_record(0, 0x0001, 0x20, 0, 0, 0, pattern << 26, fore | (back << 7))
    }

    #[test]
    fn a_pattern_fill_keeps_its_pattern_and_colours_and_is_noted() {
        let palette = palette_of(&[]);
        let (style, losses) = look_of_xf(&pattern_xf(3, 10, 9), &[], &palette);
        assert_eq!(style.fill.pattern, 3);
        assert_eq!(style.fill.fg, Color::Rgb([0xFF, 0x00, 0x00]));
        assert_eq!(style.fill.bg, Color::Rgb([0xFF, 0xFF, 0xFF]));
        assert_eq!(losses, vec![loss::PATTERN_FILL]);
    }

    #[test]
    fn a_solid_fill_keeps_its_foreground_and_is_not_noted() {
        let palette = palette_of(&[]);
        let (style, losses) = look_of_xf(&pattern_xf(1, 13, 64), &[], &palette);
        assert_eq!(style.fill.pattern, 1);
        assert_eq!(style.fill.fg, Color::Rgb([0xFF, 0xFF, 0x00]));
        assert_eq!(style.fill.bg, Color::Auto);
        assert!(losses.is_empty());
    }

    #[test]
    fn a_diagonal_border_is_noted_and_the_four_edges_are_kept() {
        let palette = palette_of(&[]);
        // Left thin in colour 10 (edges), top dashed in colour 12 (colour word),
        // and a thin diagonal (its style sits in the colour word too).
        let edges = 1 | (3 << 8) | (10 << 16);
        let colours = (1 << 21) | 12;
        let (style, losses) = look_of_xf(
            &xf_record(0, 0x0001, 0x20, 0, 0, edges, colours, 0),
            &[],
            &palette,
        );
        assert_eq!(style.border.left.style, BorderStyle::Thin);
        assert_eq!(style.border.left.color, Color::Rgb([0xFF, 0x00, 0x00]));
        assert_eq!(style.border.top.style, BorderStyle::Dashed);
        assert_eq!(style.border.top.color, Color::Rgb([0x00, 0x00, 0xFF]));
        assert_eq!(losses, vec![loss::DIAGONAL_BORDER]);
    }

    #[test]
    fn every_horizontal_and_vertical_alignment_code_maps_to_its_model_value() {
        let palette = palette_of(&[]);
        let horizontal = [
            HAlign::General,
            HAlign::Left,
            HAlign::Center,
            HAlign::Right,
            HAlign::Fill,
            HAlign::Justify,
            HAlign::CenterContinuous,
            HAlign::Distributed,
        ];
        for (code, expected) in horizontal.into_iter().enumerate() {
            let (style, _) = look_of_xf(&xf_record(0, 1, code as u8, 0, 0, 0, 0, 0), &[], &palette);
            assert_eq!(style.align.horizontal, expected, "horizontal code {code}");
        }
        let vertical = [
            VAlign::Top,
            VAlign::Center,
            VAlign::Bottom,
            VAlign::Justify,
            VAlign::Distributed,
        ];
        for (code, expected) in vertical.into_iter().enumerate() {
            let alignment = (code as u8) << 4;
            let (style, _) = look_of_xf(&xf_record(0, 1, alignment, 0, 0, 0, 0, 0), &[], &palette);
            assert_eq!(style.align.vertical, expected, "vertical code {code}");
        }
    }

    #[test]
    fn wrap_indent_rotation_and_the_options_they_state_are_read() {
        let palette = palette_of(&[]);
        // Wrap (bit 3), indent 3, stacked text.
        let (style, losses) = look_of_xf(
            &xf_record(0, 1, 0x08 | 0x20, 255, 3, 0, 0, 0),
            &[],
            &palette,
        );
        assert!(style.align.wrap);
        assert_eq!(style.align.indent, 3);
        assert_eq!(style.align.rotation, 255);
        assert!(losses.is_empty());
        // Shrink to fit and justify the last line are not kept, and are noted.
        let (_, losses) = look_of_xf(&xf_record(0, 1, 0x80, 0, 0x10, 0, 0, 0), &[], &palette);
        assert_eq!(losses, vec![loss::CELL_OPTIONS]);
    }

    #[test]
    fn protection_a_named_style_and_a_quote_prefix_are_noted() {
        let palette = palette_of(&[]);
        let (_, losses) = look_of_xf(&xf_record(0, 0, 0x20, 0, 0, 0, 0, 0), &[], &palette);
        assert_eq!(
            losses,
            vec![loss::CELL_PROTECTION],
            "unlocked is not the default"
        );
        let (_, losses) = look_of_xf(
            &xf_record(0, 0x0001 | (5 << 4), 0x20, 0, 0, 0, 0, 0),
            &[],
            &palette,
        );
        assert_eq!(losses, vec![loss::NAMED_STYLES]);
        let (_, losses) = look_of_xf(
            &xf_record(0, 0x0001 | 0x0008, 0x20, 0, 0, 0, 0, 0),
            &[],
            &palette,
        );
        assert_eq!(losses, vec![loss::CELL_OPTIONS]);
        // A style format's own parent is not a named style of a cell.
        let (_, losses) = look_of_xf(
            &xf_record(0, 0x0005 | (5 << 4), 0x20, 0, 0, 0, 0, 0),
            &[],
            &palette,
        );
        assert!(losses.is_empty());
    }

    #[test]
    fn a_font_index_past_the_gap_counts_from_one_lower() {
        let palette = palette_of(&[]);
        let font = |size: u16| Font {
            size,
            ..Font::default()
        };
        let fonts: Vec<(Font, bool)> = (0..6)
            .map(|index| (font(1000 + index * 100), false))
            .collect();
        // Index 3 is the fourth record; index 5 is the fifth (record 4), since
        // BIFF8 has no font at index 4.
        let at = |index: u16| {
            look_of_xf(&xf_record(index, 1, 0x20, 0, 0, 0, 0, 0), &fonts, &palette)
                .0
                .font
        };
        assert_eq!(at(3).size, 1300);
        assert_eq!(at(5).size, 1400);
        assert_eq!(at(4), Font::default(), "index 4 names no font");
    }

    #[test]
    fn a_record_too_short_to_be_a_format_is_the_default_look() {
        let (style, losses) = look_of_xf(&[1, 2, 3], &[], &palette_of(&[]));
        assert_eq!(style, Style::default());
        assert!(losses.is_empty());
    }

    #[test]
    fn a_font_record_reads_its_face_its_weight_its_script_and_its_colour() {
        let mut data = vec![0u8; 14];
        data[0..2].copy_from_slice(&220u16.to_le_bytes());
        data[2..4].copy_from_slice(&(0x0002u16 | 0x0008 | 0x0020).to_le_bytes());
        data[4..6].copy_from_slice(&10u16.to_le_bytes());
        data[6..8].copy_from_slice(&700u16.to_le_bytes());
        data[8..10].copy_from_slice(&1u16.to_le_bytes());
        data[10] = 0x21;
        data.extend([5, 0]);
        data.extend(b"Arial");
        let record = xls::decode_font(&data).expect("the font decodes");
        assert_eq!(record.name, "Arial");
        assert!(record.bold && record.italic && record.strike && record.effects);
        assert_eq!(
            (record.twips, record.colour, record.script, record.underline),
            (220, 10, 1, 0x21)
        );
        let (font, effects) = font_of(&record, &palette_of(&[]));
        assert_eq!(font.size, 1100);
        assert_eq!(font.color, Color::Rgb([0xFF, 0x00, 0x00]));
        assert_eq!(font.script, Script::Superscript);
        assert_eq!(font.underline, Underline::Single);
        assert!(effects);
    }

    #[test]
    fn a_palette_record_replaces_the_colours_from_index_eight() {
        let mut data = vec![2u8, 0];
        data.extend([1, 2, 3, 0, 4, 5, 6, 0]);
        let custom = xls::decode_palette(&data);
        assert_eq!(custom, vec![[1, 2, 3], [4, 5, 6]]);
        let palette = palette_of(&custom);
        assert_eq!(palette[0], [0, 0, 0]);
        assert_eq!(palette[8], [1, 2, 3]);
        assert_eq!(palette[9], [4, 5, 6]);
        assert_eq!(
            palette[10],
            [0xFF, 0x00, 0x00],
            "past the record, the default stands"
        );
        // A record that claims more entries than it holds keeps the ones it has.
        assert_eq!(xls::decode_palette(&[9, 0, 1, 2, 3, 0]), vec![[1, 2, 3]]);
    }

    #[test]
    fn a_row_record_gives_a_format_only_when_its_format_bit_is_set() {
        let mut row = vec![0u8; 16];
        row[14..16].copy_from_slice(&0x0020u16.to_le_bytes());
        assert_eq!(xls::decode_row_xf(&row), None, "no format bit, no format");
        row[12..14].copy_from_slice(&0x0180u16.to_le_bytes());
        assert_eq!(xls::decode_row_xf(&row), Some(0x0020));
    }

    /// Every prefix of each style record decodes or is refused; none panics. Then
    /// random bytes over a full record, many times, decode and resolve without a panic.
    #[test]
    fn style_records_cut_short_or_corrupted_do_not_panic() {
        let palette = palette_of(&[]);
        let mut font = vec![0u8; 14];
        font.extend([3, 1]);
        font.extend(b"Calibri");
        let fonts: [(Font, bool); 6] = std::array::from_fn(|_| (Font::default(), false));
        let mut row = [0u8; 16];
        row[12..14].copy_from_slice(&0x0180u16.to_le_bytes());
        let mut palette_record = vec![64u8, 0];
        palette_record.extend(std::iter::repeat_n(7u8, 256));
        let full = xf_record(
            5,
            0x0001 | 0x0004,
            0x3F,
            200,
            15,
            0x7FFF_FFFF,
            u32::MAX,
            u16::MAX,
        );
        for len in 0..=full.len() {
            let _ = xls::decode_xf(&full[..len]);
            let _ = look_of_xf(&full[..len], &fonts, &palette);
        }
        for len in 0..=font.len() {
            let _ = xls::decode_font(&font[..len]);
        }
        for len in 0..=palette_record.len() {
            let _ = xls::decode_palette(&palette_record[..len]);
        }
        for len in 0..=row.len() {
            let _ = xls::decode_row_xf(&row[..len]);
        }
        let mut state = 0x853C_49E6_748F_EA9Bu64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..4000 {
            let mut copy = full.clone();
            for _ in 0..1 + (next() % 6) as usize {
                let at = (next() % copy.len() as u64) as usize;
                copy[at] = next() as u8;
            }
            let _ = look_of_xf(&copy, &fonts, &palette);
            let mut font_copy = font.clone();
            let at = (next() % font_copy.len() as u64) as usize;
            font_copy[at] = next() as u8;
            let _ = xls::decode_font(&font_copy);
        }
    }

    /// A solid fill whose colour is `index`, so that each index is its own look.
    fn distinct_look(index: usize) -> Style {
        Style {
            fill: Fill {
                pattern: 1,
                fg: Color::Rgb([(index >> 16) as u8, (index >> 8) as u8, index as u8]),
                bg: Color::Auto,
            },
            ..Style::default()
        }
    }

    /// With the table full, a further distinct look is the default, and one grouped
    /// note says so; the same look seen again adds nothing. BIFF8 indexes formats
    /// with 16 bits, so the cap is reached here by filling the table directly.
    #[test]
    fn a_look_past_the_cap_is_the_default_and_noted_once() {
        let mut table = StyleTable::default();
        for index in 1..MAX_CELL_STYLES {
            table.intern(&distinct_look(index)).expect("below the cap");
        }
        assert_eq!(table.count(), MAX_CELL_STYLES);
        let mut looks = Looks {
            table,
            mapped: vec![None; 3],
            resolved: vec![
                (Style::default(), Vec::new()),
                (distinct_look(MAX_CELL_STYLES + 7), Vec::new()),
                (distinct_look(MAX_CELL_STYLES + 7), Vec::new()),
            ],
            default_font_unusual: false,
        };
        let mut notes = ImportNotes::new();
        assert_eq!(looks.look(1, "Sheet", || "A1".to_string(), &mut notes), 0);
        assert_eq!(looks.look(2, "Sheet", || "A2".to_string(), &mut notes), 0);
        assert_eq!(
            looks.table.count(),
            MAX_CELL_STYLES,
            "the table does not grow"
        );
        let lines = notes.into_lines();
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.contains("beyond 65,535"))
                .count(),
            1,
            "{lines:?}"
        );
    }
}
