// SPDX-License-Identifier: AGPL-3.0-or-later
//! SpreadsheetML (`.xlsx`) reader.
//!
//! Each worksheet becomes one [`Section`] holding a single table, so sheet
//! boundaries survive into Markdown, chunk provenance and the structure tree.
//!
//! A worksheet is not a dense grid. Rows and cells are *sparse*: `<row r="7">`
//! may follow `<row r="2">`, and within a row `<c r="D3">` may follow
//! `<c r="A3">`. Reading cells in document order and appending them produces a
//! table whose columns do not line up with anything. This reader parses the
//! `r` reference on each cell and places it at its true coordinates, padding
//! the gaps — which is what makes a column of figures stay a column.
//!
//! Cell *values* are equally indirect. Most text is not in the worksheet at
//! all: `<c t="s"><v>4</v></c>` means "the string at index 4 of
//! `xl/sharedStrings.xml`", and a reader that prints the `<v>` verbatim emits
//! a spreadsheet full of integers.

use crate::PdfError;
use std::collections::HashMap;

use crate::container::zip::ZipArchive;
use crate::doc::{Block, Section, SemanticDoc, Table};
use crate::formats::SheetCell;
use crate::formats::ooxml::{Package, Rels, attr_i64, resolve_path, split_path};
use crate::sheet::{
    Cell, CellError, DefinedName, ImportNotes, Range, Sheet, Value, Workbook, loss,
};
use crate::xml::{Element, Event, Reader};

/// Cap on cells read per sheet, bounding a hostile or corrupt dimension.
const MAX_CELLS_PER_SHEET: usize = 2_000_000;
/// Cap on columns, so a stray reference like `XFD1` cannot allocate a huge row.
const MAX_COLUMNS: usize = 16_384;
/// Cap on rows, the worksheet bound of the format, so a stray `r` cannot size a height list.
const MAX_ROWS: usize = 1_048_576;

/// Parse a SpreadsheetML package.
pub fn parse(archive: &ZipArchive, package: &Package) -> Result<SemanticDoc, PdfError> {
    let workbook = archive.read(&package.main_part)?;
    let base = package.base();
    let shared = SharedStrings::read(archive, &base);
    let styles = CellStyles::read(archive, &base);

    let mut document = SemanticDoc::default();
    for sheet in read_sheet_list(&workbook) {
        // Sheets are located through relationships, not by convention: the
        // order in `workbook.xml` is the tab order, and the paths need not be
        // `sheet1.xml`, `sheet2.xml` at all.
        let Some(path) = package.main_rels.resolve(&base, &sheet.relationship) else {
            continue;
        };
        let Some(bytes) = archive.read_optional(&path) else {
            continue;
        };

        // A cell's hyperlink is stated away from the cell, at the end of the
        // sheet and through a relationship of the sheet's own -- so reading
        // the cells alone gave the link's text and lost where it points.
        let links = read_hyperlinks(&bytes, &Rels::for_part(archive, &path), &base);
        let grid = read_sheet(&bytes, &shared, &styles, &links);
        if grid.is_empty() {
            // An empty sheet still exists; recording it keeps sheet indices
            // aligned with the workbook a user is looking at.
            document.sections.push(Section {
                kind: crate::doc::SectionKind::Sheet,
                title: Some(sheet.name),
                ..Section::default()
            });
            continue;
        }

        let rows = crate::formats::sheet_rows(grid);

        document.sections.push(Section {
            kind: crate::doc::SectionKind::Sheet,
            title: Some(sheet.name),
            blocks: vec![Block::Table(Table {
                // Spreadsheets carry no header marker; the first row is one by
                // overwhelming convention, and a GFM table requires one.
                header_rows: 1.min(rows.len()),
                rows,
                ..Table::default()
            })],
            ..Section::default()
        });
    }

    if document.sections.is_empty() {
        return Err(PdfError::MissingPart("xlsx contains no worksheets".into()));
    }
    Ok(document)
}

/// A worksheet as named by the workbook.
struct SheetRef {
    name: String,
    relationship: String,
}

/// Read `<sheets>` from `xl/workbook.xml`, in tab order.
fn read_sheet_list(xml: &[u8]) -> Vec<SheetRef> {
    let mut sheets = Vec::new();
    let mut reader = Reader::new(xml);
    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        if element.local != "sheet" {
            continue;
        }
        // Hidden sheets are deliberately not shown to the reader of a workbook;
        // extracting them anyway would surface content the author concealed.
        if matches!(
            element.attr_local("state"),
            Some("hidden") | Some("veryHidden")
        ) {
            continue;
        }
        let Some(relationship) = element.attr_local("id") else {
            continue;
        };
        sheets.push(SheetRef {
            name: element
                .attr_local("name")
                .unwrap_or("Sheet")
                .trim()
                .to_string(),
            relationship: relationship.to_string(),
        });
    }
    sheets
}

/// The hyperlink on each cell, by `(column, row)`.
///
/// `<hyperlink ref="B11" r:id="rId1"/>` sits after the cells and names a
/// relationship of the worksheet part, not of the workbook. A `location`
/// without a relationship is a reference within the workbook rather than a
/// URL, and is kept as a fragment so it is not mistaken for one.
fn read_hyperlinks(xml: &[u8], rels: &Rels, base: &str) -> HashMap<(usize, usize), String> {
    /// A sheet naming more links than it has cells is not a sheet.
    const MAX_LINKS: usize = 1 << 16;

    let mut links = HashMap::new();
    let mut reader = Reader::new(xml);

    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        if element.local != "hyperlink" || links.len() >= MAX_LINKS {
            continue;
        }
        let href = element
            .attr_local("id")
            .and_then(|id| rels.resolve(base, id))
            .or_else(|| {
                element
                    .attr_local("location")
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| format!("#{value}"))
            });
        let (Some(href), Some(reference)) = (href, element.attr_local("ref")) else {
            continue;
        };
        // The reference may be a range, and every cell in it carries the link.
        for (column, row) in reference_cells(reference) {
            if links.len() >= MAX_LINKS {
                break;
            }
            links.insert((column, row), href.clone());
        }
    }
    links
}

/// Every cell a reference names, whether it is one cell or a range.
fn reference_cells(reference: &str) -> Vec<(usize, usize)> {
    /// A range wider or taller than this is a whole-sheet link, and marking
    /// every cell of it says nothing.
    const MAX_SPAN: usize = 4096;

    let (from, to) = match reference.split_once(':') {
        Some((from, to)) => (from, to),
        None => (reference, reference),
    };
    let (Some(from), Some(to)) = (parse_reference(from), parse_reference(to)) else {
        return Vec::new();
    };
    let columns = from.0.min(to.0)..=from.0.max(to.0);
    let rows = from.1.min(to.1)..=from.1.max(to.1);
    if columns.clone().count() * rows.clone().count() > MAX_SPAN {
        return Vec::new();
    }
    rows.flat_map(|row| columns.clone().map(move |column| (column, row)))
        .collect()
}

/// Read a worksheet into a dense, rectangular grid of strings.
fn read_sheet(
    xml: &[u8],
    shared: &SharedStrings,
    styles: &CellStyles,
    links: &HashMap<(usize, usize), String>,
) -> Vec<Vec<SheetCell>> {
    let mut grid: Vec<Vec<SheetCell>> = Vec::new();
    let mut reader = Reader::new(xml);
    let mut cells_read = 0usize;
    let mut row_index = 0usize;
    // A hidden row or column is content the author chose not to show, and its
    // text is as extractable as any other -- the same reasoning that already
    // skips a hidden sheet, one division down. Columns are stated before the
    // rows and removed once the grid is built.
    let mut row_hidden = false;
    let mut hidden_columns: Vec<usize> = Vec::new();
    let mut hidden_rows: Vec<usize> = Vec::new();

    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        match element.local.as_str() {
            "col" => {
                if matches!(element.attr_local("hidden"), Some("1") | Some("true")) {
                    let first = attr_i64(&element, "min").unwrap_or(1).max(1) as usize;
                    let last = attr_i64(&element, "max").unwrap_or(0).max(1) as usize;
                    // The range is inclusive and 1-based, and may span the
                    // whole sheet, so it is bounded before being materialised.
                    for column in first..=last.min(MAX_COLUMNS) {
                        hidden_columns.push(column - 1);
                    }
                }
            }
            "row" => {
                // `r` is 1-based; a missing one means "the next row".
                row_index = attr_i64(&element, "r")
                    .map(|r| (r.max(1) as usize) - 1)
                    .unwrap_or(grid.len());
                row_hidden = matches!(element.attr_local("hidden"), Some("1") | Some("true"));
                if row_hidden {
                    hidden_rows.push(row_index);
                }
            }
            "c" => {
                if cells_read >= MAX_CELLS_PER_SHEET {
                    break;
                }
                cells_read += 1;
                if row_hidden {
                    continue;
                }

                let (column, row) = cell_position(&element, row_index, &grid);
                if column >= MAX_COLUMNS {
                    continue;
                }
                let value = read_cell_value(&mut reader, &element, shared, styles);
                if value.is_empty() {
                    continue;
                }

                if grid.len() <= row {
                    grid.resize(row + 1, Vec::new());
                }
                if grid[row].len() <= column {
                    grid[row].resize(column + 1, SheetCell::default());
                }
                grid[row][column] = SheetCell {
                    text: value,
                    href: links.get(&(column, row)).cloned(),
                };
            }
            _ => {}
        }
    }

    for row in &mut grid {
        for column in hidden_columns.iter().rev() {
            if *column < row.len() {
                row.remove(*column);
            }
        }
    }
    // Dropped outright rather than left blank: skipping only the cells would
    // leave a gap where the row was, and the other two readers of the same
    // workbook remove the row itself.
    let mut index = 0usize;
    grid.retain(|_| {
        let keep = !hidden_rows.contains(&index);
        index += 1;
        keep
    });

    crate::formats::square_grid(&mut grid);
    grid
}

/// Resolve a cell's `(column, row)` from its `r` reference.
fn cell_position(element: &Element, row_index: usize, grid: &[Vec<SheetCell>]) -> (usize, usize) {
    match element.attr_local("r").and_then(parse_reference) {
        Some((column, row)) => (column, row),
        // Without a reference, the cell follows the previous one in its row.
        None => (grid.get(row_index).map_or(0, Vec::len), row_index),
    }
}

/// Parse an A1-style reference into zero-based `(column, row)`.
fn parse_reference(reference: &str) -> Option<(usize, usize)> {
    let letters: String = reference
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    let digits = &reference[letters.len()..];
    if letters.is_empty() || digits.is_empty() {
        return None;
    }

    // Column letters are bijective base-26: A=1, Z=26, AA=27.
    let mut column = 0usize;
    for ch in letters.chars() {
        let value = (ch.to_ascii_uppercase() as u8).checked_sub(b'A')? as usize + 1;
        column = column.checked_mul(26)?.checked_add(value)?;
    }
    let row: usize = digits.parse().ok()?;
    Some((column.checked_sub(1)?, row.checked_sub(1)?))
}

/// Read one `<c>`'s value, resolving its type.
fn read_cell_value(
    reader: &mut Reader,
    start: &Element,
    shared: &SharedStrings,
    styles: &CellStyles,
) -> String {
    let cell_type = start.attr_local("t").unwrap_or("n").to_string();
    let style_index = attr_i64(start, "s").and_then(|v| usize::try_from(v).ok());
    let mut value = String::new();
    let mut inline = String::new();

    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == start.qname => break,
            Event::Start(element) => match element.local.as_str() {
                // `<v>` is the stored value: a number, a boolean, an error, or
                // an index into the shared string table.
                "v" => value = crate::xml::text_of(reader, &element.qname),
                // `<is>` holds a string stored inline rather than shared.
                "is" | "t" => {
                    let text = crate::xml::text_of(reader, &element.qname);
                    if !text.is_empty() {
                        inline.push_str(&text);
                    }
                }
                // `<f>` is the formula source; the cached result in `<v>` is
                // what a reader wants, so the formula itself is skipped.
                "f" => {
                    let _ = crate::xml::text_of(reader, &element.qname);
                }
                _ => {}
            },
            _ => {}
        }
    }

    match cell_type.as_str() {
        "s" => value
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|index| shared.get(index))
            .unwrap_or_default(),
        "inlineStr" => inline.trim().to_string(),
        "b" => match value.trim() {
            "1" => "TRUE".to_string(),
            "0" => "FALSE".to_string(),
            other => other.to_string(),
        },
        // A number, which is also the default when `t` is absent. Excel
        // writes seventeen significant digits so the double round-trips, so
        // the stored text is not the text the cell shows.
        "n" => {
            let text = match inline.trim().is_empty() {
                false => inline.trim(),
                true => value.trim(),
            };
            // A date is a number with a format that says otherwise.
            match styles.shows_a_date(style_index) {
                true => text
                    .parse::<f64>()
                    .ok()
                    .and_then(crate::formats::format_date_serial)
                    .unwrap_or_else(|| crate::formats::format_number_text(text)),
                false => crate::formats::format_number_text(text),
            }
        }
        // "str" is a formula's string result; "e" is an error code such as
        // #DIV/0!. Both are already text, and neither is a number to reformat.
        _ => {
            if !inline.trim().is_empty() {
                inline.trim().to_string()
            } else {
                value.trim().to_string()
            }
        }
    }
}

/// Which cell styles show a date.
///
/// A `<c>` carries `s="N"`, an index into `<cellXfs>`; that entry names a
/// number format; and the format decides whether the stored number is a
/// quantity or a moment. Without reading the chain a date cell reports its
/// serial -- `46095` for 2026-03-14 -- which is the truth of the file and not
/// the answer to the question.
#[derive(Debug, Default)]
struct CellStyles {
    /// Style index -> number format id, in `<cellXfs>` order.
    formats: Vec<u32>,
    /// Custom format id -> its code, for anything at 164 or above.
    codes: HashMap<u32, String>,
}

impl CellStyles {
    fn read(archive: &ZipArchive, base: &str) -> CellStyles {
        let mut styles = CellStyles::default();
        let Some(bytes) = archive.read_optional(&resolve_path(base, "styles.xml")) else {
            return styles;
        };
        let mut reader = Reader::new(&bytes);
        // `<cellStyleXfs>` holds named-style definitions and `<cellXfs>` the
        // per-cell ones; only the latter is what `s` indexes.
        let mut in_cell_xfs = false;
        while let Some(event) = reader.read_event() {
            match event {
                // A self-closing element arrives as a Start followed by an
                // End, so matching Start alone reaches `<xf .../>` too.
                Event::Start(element) => match element.local.as_str() {
                    "cellXfs" => in_cell_xfs = true,
                    "xf" if in_cell_xfs => {
                        styles
                            .formats
                            .push(attr_i64(&element, "numFmtId").unwrap_or(0).max(0) as u32);
                    }
                    "numFmt" => {
                        if let (Some(id), Some(code)) = (
                            attr_i64(&element, "numFmtId"),
                            element.attr_local("formatCode"),
                        ) {
                            styles.codes.insert(id.max(0) as u32, code.to_string());
                        }
                    }
                    _ => {}
                },
                Event::End(name) if name.ends_with("cellXfs") => in_cell_xfs = false,
                _ => {}
            }
        }
        styles
    }

    /// The number-format code for a style, when it has a non-default one.
    ///
    /// `General` is the absence of a format rather than a format, so it is
    /// reported as `None`; storing it would put a meaningless string on the
    /// majority of cells in every workbook.
    fn format_code(&self, style_index: Option<usize>) -> Option<String> {
        let id = style_index.and_then(|at| self.formats.get(at).copied())?;
        crate::formats::stored_builtin_format(id, self.codes.get(&id).map(String::as_str))
    }

    fn shows_a_date(&self, style_index: Option<usize>) -> bool {
        let Some(id) = style_index.and_then(|at| self.formats.get(at).copied()) else {
            return false;
        };
        crate::formats::is_date_format(id, self.codes.get(&id).map(String::as_str))
    }
}

/// The workbook's shared string table.
#[derive(Debug, Default)]
struct SharedStrings {
    entries: Vec<String>,
    /// Whether each entry is made of formatted runs, by index into `entries`.
    rich: Vec<bool>,
}

impl SharedStrings {
    /// Whether the entry at `index` is rich text, whose formatting is not kept.
    fn is_rich(&self, index: usize) -> bool {
        self.rich.get(index).copied().unwrap_or(false)
    }

    fn read(archive: &ZipArchive, base: &str) -> SharedStrings {
        let Some(bytes) = archive.read_optional(&resolve_path(base, "sharedStrings.xml")) else {
            return SharedStrings::default();
        };

        let mut entries = Vec::new();
        let mut rich = Vec::new();
        let mut reader = Reader::new(&bytes);
        while let Some(event) = reader.read_event() {
            let Event::Start(element) = event else {
                continue;
            };
            if element.local != "si" {
                continue;
            }
            // An `<si>` may be a single `<t>` or a sequence of `<r><t>` runs
            // with different formatting; the text is the concatenation either
            // way.
            let mut text = String::new();
            let mut runs = 0usize;
            let mut depth = 1usize;
            while let Some(event) = reader.read_event() {
                match event {
                    Event::End(name) if name == element.qname => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    Event::Start(inner) if inner.qname == element.qname => depth += 1,
                    Event::Start(inner) if inner.local == "r" => runs += 1,
                    Event::Start(inner) if inner.local == "t" => {
                        text.push_str(&crate::xml::text_of(&mut reader, &inner.qname));
                    }
                    // `<rPh>` holds phonetic guides for CJK text, which are an
                    // annotation rather than content.
                    Event::Start(inner) if inner.local == "rPh" => {
                        let _ = crate::xml::text_of(&mut reader, &inner.qname);
                    }
                    _ => {}
                }
            }
            entries.push(text);
            rich.push(runs > 0);
        }
        SharedStrings { entries, rich }
    }

    fn get(&self, index: usize) -> Option<String> {
        self.entries.get(index).cloned()
    }
}

// ---------------------------------------------------------------------------
// The cell reader
//
// `parse` above answers "what does this spreadsheet say?" and throws away
// everything that is not text. This half answers "what is this spreadsheet?"
// and keeps the parts a conversion has to carry: the type of each value, the
// formula behind it, the format that decides whether a number is a date, and
// the rows the author hid.
// ---------------------------------------------------------------------------

/// Parse a SpreadsheetML package into the cell model.
pub fn parse_workbook(archive: &ZipArchive, package: &Package) -> Result<Workbook, PdfError> {
    let workbook_xml = archive.read(&package.main_part)?;
    let base = package.base();
    let shared = SharedStrings::read(archive, &base);
    let styles = CellStyles::read(archive, &base);
    let mut notes = ImportNotes::new();

    let mut workbook = Workbook {
        defined_names: read_defined_names(&workbook_xml),
        ..Workbook::default()
    };
    // LibreOffice writes an empty `workbookProtection` when nothing is locked, so
    // the element alone says nothing; `lockStructure` is what locks the structure.
    let locked = attribute_of_each(&workbook_xml, "workbookProtection", "lockStructure")
        .iter()
        .any(|value| value == "1" || value == "true");
    if locked {
        notes.add(
            "",
            loss::PROTECTION,
            "workbook",
            "workbook protection not imported; the structure opens unlocked".to_string(),
        );
    }

    for sheet in read_sheet_list_including_hidden(&workbook_xml) {
        let Some(path) = package.main_rels.resolve(&base, &sheet.relationship) else {
            continue;
        };
        let Some(bytes) = archive.read_optional(&path) else {
            continue;
        };

        let rels = Rels::for_part(archive, &path);
        let links = read_hyperlinks(&bytes, &rels, &base);
        let mut parsed = read_cells(&bytes, &shared, &styles, &links, &sheet.name, &mut notes);
        note_related_parts(archive, &path, &rels, &sheet.name, &mut notes);
        parsed.name = sheet.name;
        parsed.hidden = sheet.hidden;
        workbook.sheets.push(parsed);
    }

    if workbook.sheets.is_empty() {
        return Err(PdfError::MissingPart("xlsx contains no worksheets".into()));
    }
    workbook.import_notes = notes.into_lines();
    Ok(workbook)
}

/// A worksheet as named by the workbook, hidden ones included.
struct SheetEntry {
    name: String,
    relationship: String,
    hidden: bool,
}

/// Like [`read_sheet_list`], but keeps hidden sheets and says which they are.
///
/// The text reader drops them; a conversion cannot, or the workbook it writes
/// is missing sheets that were in the one it read.
fn read_sheet_list_including_hidden(xml: &[u8]) -> Vec<SheetEntry> {
    let mut sheets = Vec::new();
    let mut reader = Reader::new(xml);
    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        if element.local != "sheet" {
            continue;
        }
        let Some(relationship) = element.attr_local("id") else {
            continue;
        };
        sheets.push(SheetEntry {
            name: element
                .attr_local("name")
                .unwrap_or("Sheet")
                .trim()
                .to_string(),
            relationship: relationship.to_string(),
            hidden: matches!(
                element.attr_local("state"),
                Some("hidden") | Some("veryHidden")
            ),
        });
    }
    sheets
}

/// Workbook-level names, such as `Tax_Rate` standing for `Rates!$A$1`.
fn read_defined_names(xml: &[u8]) -> Vec<DefinedName> {
    /// A workbook naming more ranges than this is not one a person wrote.
    const MAX_NAMES: usize = 1 << 14;

    let mut names = Vec::new();
    let mut reader = Reader::new(xml);
    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        if element.local != "definedName" || names.len() >= MAX_NAMES {
            continue;
        }
        let Some(name) = element.attr_local("name").map(str::to_string) else {
            continue;
        };
        // `localSheetId` is what scopes a name to one sheet; without it the
        // name belongs to the workbook.
        let sheet = attr_i64(&element, "localSheetId").and_then(|id| u32::try_from(id).ok());
        let refers_to = crate::xml::text_of(&mut reader, &element.qname);
        if refers_to.trim().is_empty() {
            continue;
        }
        names.push(DefinedName {
            name,
            refers_to: refers_to.trim().to_string(),
            sheet,
        });
    }
    names
}

/// Read one worksheet into cells, keeping types, formulas and formats.
fn read_cells(
    xml: &[u8],
    shared: &SharedStrings,
    styles: &CellStyles,
    links: &HashMap<(usize, usize), String>,
    sheet_name: &str,
    notes: &mut ImportNotes,
) -> Sheet {
    let mut sheet = Sheet::default();
    let mut reader = Reader::new(xml);
    let mut cells_read = 0usize;
    let mut row_index = 0usize;
    let mut last_column = 0usize;
    // The range of the conditional-format block being read, and whether it is an
    // extension (`x14:`) block, whose rules have no range of their own.
    let mut cf_range = String::new();
    let mut cf_extension = false;
    let mut sparkline_groups = 0usize;

    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        match element.local.as_str() {
            // `<pane>` states the split; only a frozen one is a frozen pane,
            // a split pane is a scrolling convenience with no such meaning.
            "pane" => {
                if matches!(
                    element.attr_local("state"),
                    Some("frozen") | Some("frozenSplit")
                ) {
                    let columns = attr_i64(&element, "xSplit").unwrap_or(0).max(0) as u32;
                    let rows = attr_i64(&element, "ySplit").unwrap_or(0).max(0) as u32;
                    if rows > 0 || columns > 0 {
                        sheet.frozen = Some((rows, columns));
                    }
                }
            }
            "col" => {
                let first = attr_i64(&element, "min").unwrap_or(1).max(1) as usize;
                let last = attr_i64(&element, "max").unwrap_or(0).max(1) as usize;
                let hidden = matches!(element.attr_local("hidden"), Some("1") | Some("true"));
                let width = element
                    .attr_local("width")
                    .and_then(|w| w.parse::<f64>().ok());
                for column in first..=last.min(MAX_COLUMNS) {
                    let index = column - 1;
                    if hidden {
                        sheet.hidden_columns.push(index as u32);
                    }
                    if let Some(width) = width {
                        if sheet.column_widths.len() <= index {
                            sheet.column_widths.resize(index + 1, 0.0);
                        }
                        sheet.column_widths[index] = width;
                    }
                }
                if attr_i64(&element, "outlineLevel").unwrap_or(0) > 0 {
                    let place = format!("column {}", crate::sheet::column_name((first - 1) as u32));
                    notes.add(
                        sheet_name,
                        loss::OUTLINE,
                        &place,
                        format!("{sheet_name}: {place} is grouped, grouping not imported"),
                    );
                }
            }
            "conditionalFormatting" => {
                cf_range = element.attr_local("sqref").unwrap_or_default().to_string();
                cf_extension = element.qname.contains(':');
            }
            "cfRule" => {
                let kind = element.attr_local("type").unwrap_or("unknown");
                let place = match cf_extension {
                    true => format!("extension rule ({kind})"),
                    false => format!("range {cf_range} ({kind})"),
                };
                notes.add(
                    sheet_name,
                    loss::CONDITIONAL_FORMAT,
                    &place,
                    format!("{sheet_name}: conditional-format rule not imported, {place}"),
                );
            }
            "dataValidation" => {
                let kind = element.attr_local("type").unwrap_or("any");
                // An extension rule (a list drawn from another sheet) states its
                // range as a child element, not an attribute.
                let place = match element.attr_local("sqref") {
                    Some(range) => format!("range {range} ({kind})"),
                    None => format!("extension rule ({kind})"),
                };
                notes.add(
                    sheet_name,
                    loss::VALIDATION,
                    &place,
                    format!("{sheet_name}: data-validation rule not imported, {place}"),
                );
            }
            "autoFilter" => {
                let range = element.attr_local("ref").unwrap_or_default();
                let place = format!("range {range}");
                notes.add(
                    sheet_name,
                    loss::AUTOFILTER,
                    &place,
                    format!(
                        "{sheet_name}: autofilter not imported, {place}; the rows it hides stay hidden"
                    ),
                );
            }
            "sheetProtection" => notes.add(
                sheet_name,
                loss::PROTECTION,
                "sheet",
                format!("{sheet_name}: sheet protection not imported; the sheet opens unprotected"),
            ),
            "sparklineGroup" => {
                sparkline_groups += 1;
                let place = format!("group {sparkline_groups}");
                notes.add(
                    sheet_name,
                    loss::SPARKLINES,
                    &place,
                    format!("{sheet_name}: sparkline {place} not imported"),
                );
            }
            "row" => {
                row_index = attr_i64(&element, "r")
                    .map(|r| (r.max(1) as usize) - 1)
                    .unwrap_or(row_index + 1);
                last_column = 0;
                if matches!(element.attr_local("hidden"), Some("1") | Some("true")) {
                    sheet.hidden_rows.push(row_index as u32);
                }
                if attr_i64(&element, "outlineLevel").unwrap_or(0) > 0 {
                    let place = format!("row {}", row_index + 1);
                    notes.add(
                        sheet_name,
                        loss::OUTLINE,
                        &place,
                        format!("{sheet_name}: {place} is grouped, grouping not imported"),
                    );
                }
                // `ht` is the height in points. A height that is missing, zero or
                // not a number is no height at all.
                let height = element
                    .attr_local("ht")
                    .and_then(|h| h.parse::<f64>().ok())
                    .filter(|h| h.is_finite() && *h > 0.0);
                if let Some(height) = height.filter(|_| row_index < MAX_ROWS) {
                    if sheet.row_heights.len() <= row_index {
                        sheet.row_heights.resize(row_index + 1, 0.0);
                    }
                    sheet.row_heights[row_index] = height;
                }
            }
            "mergeCell" => {
                if let Some(range) = element.attr_local("ref").and_then(Range::parse) {
                    sheet.merges.push(range);
                }
            }
            "c" => {
                if cells_read >= MAX_CELLS_PER_SHEET {
                    break;
                }
                cells_read += 1;

                let (column, row) = match element.attr_local("r").and_then(parse_reference) {
                    Some(position) => position,
                    // Without a reference the cell follows the previous one in
                    // its row, which is how a sheet written without `r` is
                    // meant to be read.
                    None => (last_column, row_index),
                };
                last_column = column + 1;
                if column >= MAX_COLUMNS {
                    continue;
                }

                let style = attr_i64(&element, "s").and_then(|v| usize::try_from(v).ok());
                let (value, formula, array, rich) =
                    read_typed_cell(&mut reader, &element, shared);
                let formula = match array {
                    None => formula,
                    Some(reference) => {
                        let at = crate::sheet::a1(row as u32, column as u32);
                        array_formula(&reference, formula, sheet_name, &at, notes)
                    }
                };

                // A cell with nothing in it and no formula is not a cell. One
                // that is empty but computed is: the formula is the content.
                if value.is_empty() && formula.is_none() {
                    continue;
                }
                if rich {
                    let at = crate::sheet::a1(row as u32, column as u32);
                    notes.add(
                        sheet_name,
                        loss::RICH_TEXT,
                        &at,
                        format!(
                            "{sheet_name}!{at}: rich-text cell kept as plain text, its run formatting is not imported"
                        ),
                    );
                }

                sheet.set(Cell {
                    style: 0,
                    row: row as u32,
                    column: column as u32,
                    value,
                    formula,
                    number_format: styles.format_code(style),
                    href: links.get(&(column, row)).cloned(),
                });
            }
            _ => {}
        }
    }

    sheet.hidden_rows.sort_unstable();
    sheet.hidden_rows.dedup();
    sheet.hidden_columns.sort_unstable();
    sheet.hidden_columns.dedup();
    crate::sheet::trim_row_heights(&mut sheet.row_heights);
    sheet
}

/// What an array formula's `<f t="array" ref="...">` becomes in the cell model.
///
/// A single cell whose formula the engine evaluates the same way as an ordinary
/// one keeps that formula. Any other array formula keeps the value the file
/// stored, and the reason goes into the notes: a range of several cells, or an
/// expression the engine would evaluate as one value where Excel evaluates it
/// element by element (`SUM(A1:A3*B1:B3)`).
fn array_formula(
    reference: &str,
    text: Option<String>,
    sheet_name: &str,
    at: &str,
    notes: &mut ImportNotes,
) -> Option<String> {
    let ends: Vec<&str> = reference.split(':').collect();
    let single = match ends.as_slice() {
        [_] => true,
        [first, last] => crate::sheet::parse_a1(first) == crate::sheet::parse_a1(last),
        _ => false,
    };
    if !single {
        notes.add(
            sheet_name,
            loss::ARRAY_VALUES,
            reference,
            format!("{sheet_name}!{reference}: array formula {reference} kept as values"),
        );
        return None;
    }
    let text = text?;
    if crate::calc::array_formula_is_ordinary(&text) {
        return Some(text);
    }
    notes.add(
        sheet_name,
        loss::ARRAY_CACHED,
        at,
        format!(
            "{sheet_name}!{at}: array formula {{={text}}} kept as its cached value; array evaluation is not modelled"
        ),
    );
    None
}

/// Notes for the parts a worksheet reaches through its relationships, which the
/// cell reader does not open: comments, drawings (pictures, charts, shapes),
/// tables and pivot tables. Each is named, counted and placed; none is read.
fn note_related_parts(
    archive: &ZipArchive,
    path: &str,
    rels: &Rels,
    sheet_name: &str,
    notes: &mut ImportNotes,
) {
    let folder = split_path(path).0;
    let part = |target: &str| archive.read_optional(&resolve_path(&folder, target));

    for rel in rels.all("comments") {
        let Some(bytes) = part(&rel.target) else {
            continue;
        };
        for reference in attribute_of_each(&bytes, "comment", "ref") {
            notes.add(
                sheet_name,
                loss::COMMENTS,
                &reference,
                format!("{sheet_name}: cell comment at {reference} not imported"),
            );
        }
    }
    for rel in rels.all("drawing") {
        let Some(bytes) = part(&rel.target) else {
            continue;
        };
        for (index, anchor) in drawing_anchors(&bytes).into_iter().enumerate() {
            let place = match anchor {
                Some((column, row)) => crate::sheet::a1(row, column),
                None => format!("object {}", index + 1),
            };
            notes.add(
                sheet_name,
                loss::DRAWINGS,
                &place,
                format!("{sheet_name}: drawing object not imported ({place})"),
            );
        }
    }
    for rel in rels.all("table") {
        let Some(bytes) = part(&rel.target) else {
            continue;
        };
        for reference in attribute_of_each(&bytes, "table", "ref") {
            notes.add(
                sheet_name,
                loss::TABLES,
                &reference,
                format!("{sheet_name}: table at {reference} is kept as its cells, not as a table"),
            );
        }
    }
    for rel in rels.all("pivotTable") {
        let Some(bytes) = part(&rel.target) else {
            continue;
        };
        for reference in attribute_of_each(&bytes, "location", "ref") {
            notes.add(
                sheet_name,
                loss::PIVOTS,
                &reference,
                format!("{sheet_name}: pivot table at {reference} is kept as its cached values"),
            );
        }
    }
}

/// The `attr` of every element named `local`, in document order.
fn attribute_of_each(xml: &[u8], local: &str, attr: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut reader = Reader::new(xml);
    while let Some(event) = reader.read_event() {
        if let Event::Start(element) = event
            && element.local == local
        {
            values.push(element.attr_local(attr).unwrap_or_default().to_string());
        }
    }
    values
}

/// The top-left cell of each object a drawing part anchors, `None` for an
/// anchor that states no cell (an absolute one).
fn drawing_anchors(xml: &[u8]) -> Vec<Option<(u32, u32)>> {
    let mut anchors: Vec<Option<(u32, u32)>> = Vec::new();
    let mut reader = Reader::new(xml);
    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        match element.local.as_str() {
            "twoCellAnchor" | "oneCellAnchor" | "absoluteAnchor" => anchors.push(None),
            "from" => {
                if let Some(cell) = read_anchor_cell(&mut reader, &element)
                    && let Some(last) = anchors.last_mut()
                {
                    *last = Some(cell);
                }
            }
            _ => {}
        }
    }
    anchors
}

/// The `col` and `row` of an anchor's `from`, both zero-based.
fn read_anchor_cell(reader: &mut Reader, start: &Element) -> Option<(u32, u32)> {
    let (mut column, mut row) = (None, None);
    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == start.qname => break,
            Event::Start(child) if child.local == "col" => {
                column = crate::xml::text_of(reader, &child.qname).trim().parse::<u32>().ok();
            }
            Event::Start(child) if child.local == "row" => {
                row = crate::xml::text_of(reader, &child.qname).trim().parse::<u32>().ok();
            }
            _ => {}
        }
    }
    Some((column?, row?))
}

/// The text of an inline string (`<is>`), and how many formatted runs (`<r>`) it
/// is made of. The runs are the formatting this model does not keep.
fn inline_text(reader: &mut Reader, start: &Element) -> (String, usize) {
    let mut text = String::new();
    let mut runs = 0usize;
    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == start.qname => break,
            Event::Start(child) if child.local == "r" => runs += 1,
            Event::Start(child) if child.local == "t" => {
                text.push_str(&crate::xml::text_of(reader, &child.qname));
            }
            _ => {}
        }
    }
    (text, runs)
}

/// Read one `<c>` as a typed value, its formula, and the range of an array
/// formula (`ref`) when the formula is one.
///
/// The difference from [`read_cell_value`] is what is kept rather than how it
/// is found: the type stays a type instead of becoming its rendering, and the
/// `<f>` element is read instead of skipped.
fn read_typed_cell(
    reader: &mut Reader,
    start: &Element,
    shared: &SharedStrings,
) -> (Value, Option<String>, Option<String>, bool) {
    let cell_type = start.attr_local("t").unwrap_or("n").to_string();
    let mut stored = String::new();
    let mut inline = String::new();
    let mut inline_runs = 0usize;
    let mut formula = None;
    let mut array = None;

    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == start.qname => break,
            Event::Start(element) => match element.local.as_str() {
                "v" => stored = crate::xml::text_of(reader, &element.qname),
                "is" => {
                    let (text, runs) = inline_text(reader, &element);
                    inline.push_str(&text);
                    inline_runs += runs;
                }
                "t" => {
                    let text = crate::xml::text_of(reader, &element.qname);
                    if !text.is_empty() {
                        inline.push_str(&text);
                    }
                }
                "f" => {
                    // An array formula names its range; a single cell is the
                    // cell itself when the range is left out.
                    if element.attr_local("t") == Some("array") {
                        let range = element
                            .attr_local("ref")
                            .or_else(|| start.attr_local("r"))
                            .unwrap_or_default();
                        array = Some(range.to_string());
                    }
                    let text = crate::xml::text_of(reader, &element.qname);
                    // A shared formula is stated once and referenced by the
                    // cells that reuse it; those arrive with an empty `<f>`,
                    // and an empty string is not a formula.
                    if !text.trim().is_empty() {
                        // Excel spells SINGLE, the `@` operator, with a prefix.
                        formula = Some(crate::calc::rename_calls(
                            text.trim(),
                            "_xlfn.SINGLE",
                            "SINGLE",
                        ));
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    let stored = stored.trim();
    let inline = inline.trim();
    let rich = match cell_type.as_str() {
        "s" => stored
            .parse::<usize>()
            .ok()
            .is_some_and(|index| shared.is_rich(index)),
        "inlineStr" => inline_runs > 0,
        _ => false,
    };

    let value = match cell_type.as_str() {
        "s" => stored
            .parse::<usize>()
            .ok()
            .and_then(|index| shared.get(index))
            .map(Value::Text)
            .unwrap_or_default(),
        "inlineStr" => match inline.is_empty() {
            true => Value::Empty,
            false => Value::Text(inline.to_string()),
        },
        // A formula's string result, already text.
        "str" => match stored.is_empty() {
            true => Value::Empty,
            false => Value::Text(stored.to_string()),
        },
        "b" => match stored {
            "1" => Value::Bool(true),
            "0" => Value::Bool(false),
            _ => Value::Empty,
        },
        "e" => match CellError::from_code(stored) {
            Some(error) => Value::Error(error),
            // An error code this build does not know is kept as what the file
            // said rather than guessed at.
            None if !stored.is_empty() => Value::Text(stored.to_string()),
            None => Value::Empty,
        },
        // A number, and the default when `t` is absent. A date stays the number
        // it is stored as; the format code on the cell is what says otherwise,
        // and turning it into text here would be the same flattening this model
        // exists to avoid.
        _ => {
            let text = match inline.is_empty() {
                false => inline,
                true => stored,
            };
            match text.parse::<f64>() {
                Ok(number) => Value::Number(number),
                Err(_) if text.is_empty() => Value::Empty,
                Err(_) => Value::Text(text.to_string()),
            }
        }
    };

    (value, formula, array, rich)
}
