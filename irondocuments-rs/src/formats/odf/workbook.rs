// SPDX-License-Identifier: AGPL-3.0-or-later
//! Strict, bounded typed import of literal-cell ODS workbooks.
use super::cell_look::{self, CellStyle, Looks, MAX_STYLE_ONLY_CELLS, Piece};
use super::numbers::{Family, cell_style_child_reason, cell_style_reason};
use crate::{
    PdfError,
    cell_style::{StyleRun, normalize},
    container::zip::ZipArchive,
    doc::SemanticDoc,
    sheet::{
        CM_PER_CHAR_UNIT, CM_PER_INCH, CM_PER_POINT, Cell, CellError, DEFAULT_ROW_HEIGHT_POINTS,
        DEFAULT_ROW_HEIGHT_TOLERANCE_POINTS, MAX_IMPORT_NOTES, Sheet, Value, Workbook, loss,
    },
    sheet_edit::{MAX_COLUMNS, MAX_ROWS},
    xml::{Element, Event, Reader, local_name, ns},
};
use std::collections::{HashMap, HashSet};
/// Entries across the whole workbook in which row heights may be stored: one
/// sheet's worth of rows. A height on the last row of every sheet would otherwise
/// cost 8 MiB a sheet.
const MAX_ROW_HEIGHT_SLOTS: usize = 1_048_576;

fn refuse(why: &str) -> PdfError {
    PdfError::Unsupported(format!("typed ODS import: {why}"))
}
fn repeat(e: &Element, key: &str) -> Result<u32, PdfError> {
    match e.attr_local(key) {
        None => Ok(1),
        Some(s) => s
            .parse::<u32>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| refuse("invalid repeat count")),
    }
}
fn xml_ok(reader: &Reader<'_>) -> Result<(), PdfError> {
    if let Some(error) = reader.error() {
        Err(refuse(error))
    } else {
        Ok(())
    }
}
#[derive(Default)]
struct TableStyle {
    hidden: Option<bool>,
    parent: Option<String>,
    unsupported: bool,
}

/// Converts an ODF length such as `2.258cm`, `0.178in` or `12pt` into centimetres.
pub(super) fn length_in_cm(value: &str) -> Result<f64, PdfError> {
    let split = value
        .find(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(value.len());
    let (number, unit) = value.split_at(split);
    let number: f64 = number.parse().map_err(|_| refuse("invalid length"))?;
    let cm = match unit {
        "cm" => number,
        "mm" => number / 10.0,
        "in" => number * CM_PER_INCH,
        "pt" => number * CM_PER_POINT,
        _ => return Err(refuse("unsupported length unit")),
    };
    if !cm.is_finite() || cm < 0.0 {
        return Err(refuse("invalid length"));
    }
    Ok(cm)
}

/// Converts an ODF length into character units, the unit of column widths.
fn length_in_chars(value: &str) -> Result<f64, PdfError> {
    Ok(length_in_cm(value)? / CM_PER_CHAR_UNIT)
}

/// Converts an ODF length into points, the unit of row heights.
pub(super) fn length_in_points(value: &str) -> Result<f64, PdfError> {
    Ok(length_in_cm(value)? / CM_PER_POINT)
}

/// The height of a `table-row` style: `None` when it states no height. Only the
/// height, LibreOffice's optimal-height flag and `break-before="auto"` are
/// understood; any other property is refused.
fn row_height(e: &Element) -> Result<Option<f64>, PdfError> {
    let mut height = None;
    for (key, value) in &e.attrs {
        if key.starts_with("xmlns") {
            continue;
        }
        match key.rsplit(':').next() {
            Some("row-height") => {
                let points = length_in_points(value)?;
                // A zero height would hide the row, which this model cannot express.
                if points <= 0.0 {
                    return Err(refuse("zero row height is not implemented"));
                }
                height = Some(points);
            }
            Some("use-optimal-row-height") if matches!(value.as_str(), "true" | "false") => {}
            Some("break-before") if value == "auto" => {}
            _ => return Err(refuse("unsupported row styling")),
        }
    }
    Ok(height)
}
/// The named styles one workbook's worksheets resolve against.
#[derive(Default)]
struct Styles {
    tables: HashMap<String, TableStyle>,
    columns: HashMap<String, f64>,
    /// Row styles by name, each giving the row's stated height in points, if any.
    rows: HashMap<String, Option<f64>>,
    cells: HashMap<String, CellStyle>,
    /// Text styles, which a cell's span may name.
    spans: HashMap<String, CellStyle>,
}

/// The width of a `table-column` style. Only the width, LibreOffice's optimal-width
/// flag (which sets how the width was chosen, not its value) and its default
/// `break-before="auto"` are understood; any other property is refused.
fn column_width(e: &Element) -> Result<f64, PdfError> {
    let mut width = None;
    for (key, value) in &e.attrs {
        if key.starts_with("xmlns") {
            continue;
        }
        match key.rsplit(':').next() {
            Some("column-width") => width = Some(length_in_chars(value)?),
            Some("use-optimal-column-width") if matches!(value.as_str(), "true" | "false") => {}
            Some("break-before") if value == "auto" => {}
            _ => return Err(refuse("unsupported column styling")),
        }
    }
    width.ok_or_else(|| refuse("column style has no width"))
}
/// Reads table styles (visibility) and column styles (width, in character units)
/// from one XML part. Both maps are keyed by style name.
fn styles(
    bytes: &[u8],
    map: &mut HashMap<String, TableStyle>,
    columns: &mut HashMap<String, f64>,
    rows: &mut HashMap<String, Option<f64>>,
    cells: &mut HashMap<String, CellStyle>,
    spans: &mut HashMap<String, CellStyle>,
) -> Result<(), PdfError> {
    if bytes.len() > 64 * 1024 * 1024 {
        return Err(refuse("style XML exceeds 64 MiB"));
    }
    let mut reader = Reader::new(bytes);
    let mut current = None;
    let mut current_column: Option<String> = None;
    let mut current_cell: Option<String> = None;
    let mut current_row: Option<String> = None;
    // The text style whose properties are being read: a span's formatting.
    let mut current_text: Option<String> = None;
    while let Some(event) = reader.read_event() {
        match event {
            Event::Start(e)
                if e.is(ns::ODF_STYLE, "style") && e.attr_local("family") == Some("text") =>
            {
                current = None;
                current_column = None;
                current_cell = None;
                current_row = None;
                current_text = None;
                if let Some(name) = e.attr_local("name") {
                    spans.insert(
                        name.to_string(),
                        CellStyle::new(e.attr_local("parent-style-name").map(str::to_string), None),
                    );
                    current_text = Some(name.to_string());
                }
            }
            Event::Start(e) if e.is(ns::ODF_STYLE, "style") => {
                current = None;
                current_column = None;
                current_cell = None;
                current_row = None;
                current_text = None;
                if e.attr_local("family") == Some("table-cell") {
                    let name = e
                        .attr_local("name")
                        .ok_or_else(|| refuse("cell style has no name"))?
                        .to_string();
                    cells.insert(
                        name.clone(),
                        CellStyle::new(
                            e.attr_local("parent-style-name").map(str::to_string),
                            cell_style_reason(&e),
                        ),
                    );
                    if cells.len() > 4096 {
                        return Err(refuse("cell style count exceeds 4096"));
                    }
                    current_cell = Some(name);
                } else if e.attr_local("family") == Some("table-column") {
                    current_column = Some(
                        e.attr_local("name")
                            .ok_or_else(|| refuse("column style has no name"))?
                            .to_string(),
                    );
                } else if e.attr_local("family") == Some("table-row") {
                    let name = e
                        .attr_local("name")
                        .ok_or_else(|| refuse("row style has no name"))?
                        .to_string();
                    // A row style with a parent or any other attribute would
                    // inherit or change something this reader does not follow.
                    if e.attrs.iter().any(|(k, _)| {
                        !k.starts_with("xmlns")
                            && !matches!(k.rsplit(':').next(), Some("name" | "family"))
                    }) {
                        return Err(refuse("unsupported row style"));
                    }
                    current_row = Some(name);
                } else if e.attr_local("family") == Some("table") {
                    let name = e
                        .attr_local("name")
                        .ok_or_else(|| refuse("table style has no name"))?
                        .to_string();
                    map.insert(
                        name.clone(),
                        TableStyle {
                            parent: e.attr_local("parent-style-name").map(str::to_string),
                            ..Default::default()
                        },
                    );
                    if map.len() > 4096 {
                        return Err(refuse("table style count exceeds 4096"));
                    }
                    current = Some(name);
                }
            }
            Event::Start(e) if e.is(ns::ODF_STYLE, "table-properties") => {
                if let Some(name) = &current {
                    let style = map.get_mut(name).unwrap();
                    style.hidden = match e.attr_local("display") {
                        Some("false") => Some(true),
                        Some("true") => Some(false),
                        None => None,
                        _ => return Err(refuse("invalid table display style")),
                    };
                    // `lr-tb` is the default writing mode, so writing it out changes nothing.
                    style.unsupported = e.attrs.iter().any(|(k, v)| {
                        !k.starts_with("xmlns")
                            && match k.rsplit(':').next() {
                                Some("display") => false,
                                Some("writing-mode") => v != "lr-tb",
                                _ => true,
                            }
                    });
                }
            }
            Event::Start(e) if e.is(ns::ODF_STYLE, "table-column-properties") => {
                if let Some(name) = &current_column {
                    columns.insert(name.clone(), column_width(&e)?);
                    if columns.len() > 4096 {
                        return Err(refuse("column style count exceeds 4096"));
                    }
                }
            }
            Event::Start(e) if e.is(ns::ODF_STYLE, "table-row-properties") => {
                if let Some(name) = &current_row {
                    rows.insert(name.clone(), row_height(&e)?);
                    if rows.len() > 4096 {
                        return Err(refuse("row style count exceeds 4096"));
                    }
                }
            }
            // Presentation formatting in a cell style is ignored, as the xlsx reader
            // ignores fonts and fills. Anything else inside a cell style is a reason to
            // refuse the style where it is used.
            Event::Start(e) if current_text.is_some() => {
                if let Some(style) = current_text.as_ref().and_then(|name| spans.get_mut(name)) {
                    style.absorb(&e);
                }
            }
            Event::Start(e) if current_cell.is_some() => {
                if let Some(style) = current_cell.as_ref().and_then(|name| cells.get_mut(name)) {
                    if let Some(why) = cell_style_child_reason(&e) {
                        style.unsupported.get_or_insert(why);
                    }
                    style.absorb(&e);
                }
            }
            Event::End(name) if name.rsplit(':').next() == Some("style") => {
                current = None;
                current_column = None;
                current_cell = None;
                current_row = None;
                current_text = None;
            }
            _ => {}
        }
    }
    xml_ok(&reader)
}

/// Accepts a column or row default cell style only when it and its parents carry
/// nothing it cannot ignore. A number format is accepted: the cells that take the
/// default take it too, through [`cell`].
fn default_cell(style: &str, map: &HashMap<String, CellStyle>) -> Result<(), PdfError> {
    let mut current = Some(style);
    let mut seen = HashSet::new();
    while let Some(name) = current {
        if !seen.insert(name) || seen.len() > 64 {
            return Err(refuse("cyclic cell style inheritance"));
        }
        let value = map
            .get(name)
            .ok_or_else(|| refuse("unresolved default cell style"))?;
        if let Some(why) = &value.unsupported {
            return Err(refuse(&format!("default cell style '{name}' {why}")));
        }
        current = value.parent.as_deref();
    }
    Ok(())
}
fn visibility(style: Option<&str>, map: &HashMap<String, TableStyle>) -> Result<bool, PdfError> {
    let mut current = style;
    let mut seen = HashSet::new();
    let mut hidden = None;
    while let Some(name) = current {
        if !seen.insert(name) || seen.len() > 64 {
            return Err(refuse("cyclic table style inheritance"));
        }
        let value = map
            .get(name)
            .ok_or_else(|| refuse("unresolved table style"))?;
        if value.unsupported {
            return Err(refuse("unsupported table styling"));
        }
        if hidden.is_none() {
            hidden = value.hidden;
        }
        current = value.parent.as_deref();
    }
    Ok(hidden.unwrap_or(false))
}
fn hidden(e: &Element) -> Result<bool, PdfError> {
    match e.attr_local("visibility") {
        None | Some("visible") => Ok(false),
        Some("collapse" | "filter") => Ok(true),
        _ => Err(refuse("unknown visibility")),
    }
}
fn bytes(cell: &Cell) -> usize {
    (match &cell.value {
        Value::Text(text) => text.len(),
        _ => 0,
    }) + cell.href.as_ref().map_or(0, String::len)
}
fn allowed(e: &Element, names: &[&str]) -> Result<(), PdfError> {
    match e.attrs.iter().find(|(name, _)| {
        !name.starts_with("xmlns") && !names.contains(&name.rsplit(':').next().unwrap_or(name))
    }) {
        Some((name, _)) => Err(refuse(&format!(
            "unsupported authored attribute '{name}' on <{}>",
            e.qname
        ))),
        None => Ok(()),
    }
}
/// The stored number of a `float`, `percentage` or `currency` cell.
fn number_value(e: &Element) -> Result<f64, PdfError> {
    e.attr_local("value")
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|n| n.is_finite())
        .ok_or_else(|| refuse("invalid numeric value"))
}

/// A typed cell must carry a format of the kind its value is, or its reading is not
/// the one the file states.
fn require_family(
    family: Option<super::numbers::Family>,
    kind: &str,
    allowed: &[super::numbers::Family],
) -> Result<(), PdfError> {
    match family {
        Some(family) if allowed.contains(&family) => Ok(()),
        _ => Err(refuse(&format!(
            "{kind} cells need a matching number format"
        ))),
    }
}

/// The serial number Excel and OpenDocument share for an ISO date with an
/// optional time, counted from 1899-12-30 (1900 date system) or 1904-01-01
/// (when `date_1904` is true).
fn date_serial(value: Option<&str>, date_1904: bool) -> Result<f64, PdfError> {
    let invalid = || refuse("invalid date value");
    let value = value.ok_or_else(invalid)?;
    let (date, time) = match value.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (value, None),
    };
    let parts: Vec<&str> = date.split('-').collect();
    let [year, month, day] = parts.as_slice() else {
        return Err(invalid());
    };
    let year: i64 = year.parse().map_err(|_| invalid())?;
    let month: i64 = month.parse().map_err(|_| invalid())?;
    let day: i64 = day.parse().map_err(|_| invalid())?;
    if !(1900..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=days_in_month(year, month)).contains(&day)
    {
        return Err(invalid());
    }
    let epoch = if date_1904 {
        days_from_civil(1904, 1, 1)
    } else {
        days_from_civil(1899, 12, 30)
    };
    let days = days_from_civil(year, month, day) - epoch;
    let fraction = match time {
        Some(time) => time_of_day(time)?,
        None => 0.0,
    };
    let serial = days as f64 + fraction;
    if date_1904 {
        if serial < 0.0 {
            return Err(refuse(
                "dates before 1904-01-01 are not valid in the 1904 date system",
            ));
        }
    } else if serial < 61.0 {
        return Err(refuse("dates before 1900-03-01 are not implemented"));
    }
    Ok(serial)
}

/// The fraction of a day for `HH:MM` or `HH:MM:SS(.fraction)`.
fn time_of_day(time: &str) -> Result<f64, PdfError> {
    let invalid = || refuse("invalid time of day");
    let parts: Vec<&str> = time.split(':').collect();
    let [hours, minutes, seconds] = match parts.as_slice() {
        [hours, minutes] => [*hours, *minutes, "0"],
        [hours, minutes, seconds] => [*hours, *minutes, *seconds],
        _ => return Err(invalid()),
    };
    let hours: u32 = hours.parse().map_err(|_| invalid())?;
    let minutes: u32 = minutes.parse().map_err(|_| invalid())?;
    let seconds: f64 = seconds.parse().map_err(|_| invalid())?;
    if hours > 23 || minutes > 59 || !(0.0..60.0).contains(&seconds) {
        return Err(invalid());
    }
    Ok((f64::from(hours) * 3600.0 + f64::from(minutes) * 60.0 + seconds) / 86400.0)
}

/// The fraction of a day for an ISO 8601 duration `PT..H..M..S`, which is how a
/// `time` cell states its value.
fn time_fraction(value: Option<&str>) -> Result<f64, PdfError> {
    let invalid = || refuse("invalid time value");
    let rest = value
        .and_then(|v| v.strip_prefix("PT"))
        .ok_or_else(invalid)?;
    let mut seconds = 0.0;
    let mut number = String::new();
    // Units must appear once each and in order: hours, minutes, seconds.
    let mut last = 0u8;
    for c in rest.chars() {
        match c {
            '0'..='9' | '.' => number.push(c),
            'H' | 'M' | 'S' => {
                let rank = match c {
                    'H' => 1,
                    'M' => 2,
                    _ => 3,
                };
                if rank <= last || number.is_empty() {
                    return Err(invalid());
                }
                let amount: f64 = number.parse().map_err(|_| invalid())?;
                seconds += amount
                    * match c {
                        'H' => 3600.0,
                        'M' => 60.0,
                        _ => 1.0,
                    };
                number.clear();
                last = rank;
            }
            _ => return Err(invalid()),
        }
    }
    if !number.is_empty() || last == 0 {
        return Err(invalid());
    }
    Ok(seconds / 86400.0)
}

/// Days from 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let year_of_era = y - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// `fallback` is the default cell style of the row or column the cell sits in. A
/// cell with no style of its own takes its number format from it, as it does in
/// the spreadsheet that wrote the file.
/// A matrix (array) formula that its cell keeps as values, and why.
enum MatrixKept {
    /// A single cell whose formula the engine would not evaluate as an array
    /// would. The formula text is kept for the note.
    Formula(String),
    /// A range of `columns` by `rows` cells, kept as the values stored.
    Cells { columns: u32, rows: u32 },
}

/// The text formatting of one cell, as [`cell`] found it.
#[derive(Default)]
struct Styling {
    /// The text style that covers all of the cell's text, which is the cell's look.
    whole: Option<String>,
    /// Formatting that is not one whole-cell style. The text is kept; the formatting is not.
    rich: bool,
}

#[allow(clippy::too_many_arguments)]
fn cell(
    reader: &mut Reader<'_>,
    e: &Element,
    formats: &super::numbers::Catalog,
    fallback: Option<&str>,
    date_1904: bool,
    matrix: &mut Option<MatrixKept>,
    assumed: &mut Option<String>,
    styling: &mut Styling,
) -> Result<Option<Cell>, PdfError> {
    if e.attr_local("content-validation-name").is_some() {
        return Err(refuse("validation is not implemented"));
    }
    // LibreOffice states a cell's type twice: once for the document, and once in
    // calcext, where a cell showing an error is "error". Its stored text is then the
    // error's name, which is read when it is one this workbook model has.
    let is_error = e
        .attrs
        .iter()
        .any(|(k, v)| k.rsplit(':').next() == Some("value-type") && v == "error");
    let mut formula = match e.attr_local("formula") {
        Some(f) => Some(
            crate::odf_formula::from_odf(f)
                .ok_or_else(|| refuse("unsupported formula syntax or namespace"))?,
        ),
        None => None,
    };
    // A matrix (array) formula is stored on its first cell, with the size of the
    // matrix. The other cells of the matrix hold only their values.
    let is_matrix = [
        "number-matrix-columns-spanned",
        "number-matrix-rows-spanned",
    ]
    .iter()
    .any(|key| e.attr_local(key).is_some());
    if is_matrix {
        let Some(text) = formula.take() else {
            return Err(refuse("a matrix (array) cell without a formula"));
        };
        let columns = repeat(e, "number-matrix-columns-spanned")?;
        let rows = repeat(e, "number-matrix-rows-spanned")?;
        let single = columns == 1 && rows == 1;
        if single && crate::calc::array_formula_is_ordinary(&text) {
            formula = Some(text);
        } else {
            *matrix = Some(match single {
                true => MatrixKept::Formula(text),
                false => MatrixKept::Cells { columns, rows },
            });
        }
    }
    allowed(
        e,
        &[
            "value-type",
            "value",
            "boolean-value",
            "string-value",
            "formula",
            "number-columns-repeated",
            "number-columns-spanned",
            "number-rows-spanned",
            "number-matrix-columns-spanned",
            "number-matrix-rows-spanned",
            "style-name",
            "date-value",
            "time-value",
            "currency",
        ],
    )?;
    // A style with no number format reads as the cell's literal value does. A style
    // that cannot be expressed is refused here, with the reason the catalog recorded.
    let own_style = e.attr_local("style-name");
    let (format, noted) = match (own_style, fallback) {
        (Some(name), _) => formats.resolve_noted(name).map_err(|why| refuse(&why))?,
        (None, Some(name)) => formats.resolve_noted(name).map_err(|why| refuse(&why))?,
        (None, None) => (None, None),
    };
    *assumed = noted;
    let inherited = own_style.is_none();
    let family = format.as_ref().map(|(_, family)| *family);
    let number_format = format.map(|(code, _)| code);
    let mut text = String::new();
    let mut href = None;
    let mut paragraphs = 0;
    let mut explicit = false;
    let mut inside_p = false;
    let mut closed = false;
    let mut in_link = false;
    let mut outside = false;
    // Character formatting in a cell is a span. One that covers the whole text is the
    // cell's look; any other kind of span keeps the text and is noted.
    let mut span_names: Vec<Option<String>> = Vec::new();
    let mut span_start = 0usize;
    let mut span_bytes = 0usize;
    let mut in_span = false;
    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == e.qname => {
                closed = true;
                break;
            }
            Event::Start(child) if child.is(ns::ODF_TEXT, "p") => {
                if paragraphs > 0 {
                    text.push('\n');
                }
                if child.attr_local("style-name").is_some() {
                    return Err(refuse("styled cell paragraphs are not implemented"));
                }
                paragraphs += 1;
                inside_p = true;
                explicit = true;
            }
            Event::End(name) if name.rsplit(':').next() == Some("p") => inside_p = false,
            Event::Start(child) if child.is(ns::ODF_TEXT, "s") => {
                let count = repeat(&child, "c")?;
                if count > 1_048_576 {
                    return Err(refuse("text space expansion exceeds limit"));
                }
                if !in_link {
                    outside = true;
                }
                text.extend(std::iter::repeat_n(' ', count as usize));
            }
            Event::Start(child) if child.is(ns::ODF_TEXT, "tab") => {
                if !in_link {
                    outside = true;
                }
                text.push('\t');
            }
            Event::Start(child) if child.is(ns::ODF_TEXT, "line-break") => {
                if !in_link {
                    outside = true;
                }
                text.push('\n');
            }
            Event::Start(child) if child.is(ns::ODF_TEXT, "a") => {
                if href.is_some() || child.attr_local("style-name").is_some() {
                    return Err(refuse("multiple or styled cell links are not implemented"));
                }
                in_link = true;
                href = Some(
                    child
                        .attr_local("href")
                        .ok_or_else(|| refuse("cell link has no target"))?
                        .to_string(),
                );
            }
            Event::End(name) if name.rsplit(':').next() == Some("a") => in_link = false,
            Event::Start(child) if child.is(ns::ODF_TEXT, "span") => {
                if in_link {
                    return Err(refuse("styled text in a cell link is not implemented"));
                }
                span_names.push(child.attr_local("style-name").map(str::to_string));
                if !child.self_closing {
                    in_span = true;
                    span_start = text.len();
                }
            }
            Event::End(name) if in_span && name.rsplit(':').next() == Some("span") => {
                in_span = false;
                span_bytes += text.len() - span_start;
            }
            Event::Start(_) => return Err(refuse("unsupported cell content")),
            Event::Text(value) if inside_p => {
                if !in_link && !value.is_empty() {
                    outside = true;
                }
                text.push_str(&value);
            }
            _ => {}
        }
        if text.len() > 4 * 1024 * 1024 {
            return Err(refuse("cell text exceeds 4 MiB"));
        }
    }
    if !closed {
        return Err(refuse("truncated table cell"));
    }
    if span_names.iter().any(Option::is_some) {
        match span_names.as_slice() {
            [Some(name)] if paragraphs == 1 && span_bytes == text.len() => {
                styling.whole = Some(name.clone());
            }
            _ => styling.rich = true,
        }
    }
    if href.is_some() && outside {
        return Err(refuse("partially linked cell content is not implemented"));
    }
    let value = if is_error {
        match CellError::from_code(&text) {
            Some(code) => Value::Error(code),
            None => {
                return Err(refuse(&format!(
                    "error cell '{}' has no Excel equivalent",
                    text.trim()
                )));
            }
        }
    } else {
        match e.attr_local("value-type") {
            Some("float") => Value::Number(number_value(e)?),
            // A percentage stores its fraction, a currency its amount, and a date or time
            // its serial number. The format says how each reads, so it must be the kind
            // the value is: a percentage that shows as a date would be a different reading.
            Some("percentage") => {
                require_family(family, "percentage", &[Family::Percent])?;
                Value::Number(number_value(e)?)
            }
            Some("currency") => {
                require_family(family, "currency", &[Family::Number])?;
                Value::Number(number_value(e)?)
            }
            Some("date") => {
                require_family(family, "date", &[Family::Date, Family::Time])?;
                Value::Number(date_serial(e.attr_local("date-value"), date_1904)?)
            }
            Some("time") => {
                require_family(family, "time", &[Family::Time, Family::Date])?;
                Value::Number(time_fraction(e.attr_local("time-value"))?)
            }
            Some("boolean") => Value::Bool(match e.attr_local("boolean-value") {
                Some("true" | "1") => true,
                Some("false" | "0") => false,
                _ => return Err(refuse("invalid boolean value")),
            }),
            Some("string") => {
                Value::Text(e.attr_local("string-value").unwrap_or(&text).to_string())
            }
            None if !text.is_empty() => Value::Text(text),
            None => Value::Empty,
            _ => {
                return Err(refuse("unsupported cell value type"));
            }
        }
    };
    // A blank cell that only inherits a format from its row or column is not a cell:
    // the column's format does not make every position in it exist.
    if matches!(value, Value::Empty)
        && !explicit
        && href.is_none()
        && formula.is_none()
        && (number_format.is_none() || inherited)
    {
        return Ok(None);
    }
    let mut cell = match formula {
        Some(f) => Cell::computed(0, 0, f, value),
        None => Cell::new(0, 0, value),
    };
    cell.href = href;
    cell.number_format = number_format;
    Ok(Some(cell))
}
/// A defined name from a `named-expression` or `named-range` element, workbook
/// scope until the caller says otherwise.
fn defined_name(e: &Element) -> Result<crate::sheet::DefinedName, PdfError> {
    let name = e
        .attr_local("name")
        .filter(|n| !n.trim().is_empty())
        .ok_or_else(|| refuse("defined name has no name"))?;
    let refers_to = if let Some(expression) = e.attr_local("expression") {
        // LibreOffice writes a name whose target was deleted as the error itself,
        // `#ref!`, without the formula prefix. It is `#REF!` here too.
        if expression.eq_ignore_ascii_case("#REF!") {
            Some("#REF!".to_string())
        } else {
            crate::odf_formula::from_odf(expression)
        }
    } else if let Some(address) = e.attr_local("cell-range-address") {
        let address = if address.starts_with(['$', '.', '\'']) {
            address.to_string()
        } else {
            format!("${address}")
        };
        crate::odf_formula::from_odf(&format!("of:=[{address}]"))
    } else {
        None
    }
    .ok_or_else(|| refuse("unsupported defined-name expression"))?;
    Ok(crate::sheet::DefinedName {
        name: name.to_string(),
        refers_to,
        sheet: None,
    })
}

/// One `table:table-column` declaration: columns `start..end` with one width and visibility.
struct ColumnRun {
    start: u32,
    end: u32,
    width: Option<f64>,
    hidden: bool,
}

/// The default cell style of column `column`, from the sorted runs of `column_defaults`.
fn column_default_at(runs: &[(u32, u32, String)], column: u32) -> Option<&str> {
    let index = runs.partition_point(|(_, end, _)| *end <= column);
    runs.get(index)
        .filter(|(start, _, _)| *start <= column)
        .map(|(_, _, style)| style.as_str())
}

/// Expands the column declarations into the sheet's column widths and hidden columns.
///
/// LibreOffice styles every column it does not otherwise style, so the run that reaches
/// the last column carries the file's default width. That width is not stored past the
/// last used column (a cell or a merge); there a column reads as unstated, which the
/// model takes as the default. Every other width is stored, so a width the author set is
/// never dropped, and widths in the used area are stored whatever their value. Hidden
/// columns are stored as declared. A sheet whose trailing columns all share the default
/// therefore stores only its used columns.
fn materialize_columns(sheet: &mut Sheet, runs: &[ColumnRun]) {
    let used = sheet
        .cells
        .iter()
        .filter(|cell| !cell.is_style_only())
        .map(|cell| cell.column + 1)
        .chain(sheet.merges.iter().map(|m| m.last_column + 1))
        .max()
        .unwrap_or(0);
    let default = runs
        .last()
        .filter(|run| run.end == 16384)
        .and_then(|run| run.width);
    for run in runs {
        if run.hidden {
            sheet.hidden_columns.extend(run.start..run.end);
        }
        let Some(width) = run.width else { continue };
        let end = if Some(width) == default {
            run.end.min(used.max(run.start))
        } else {
            run.end
        };
        if end > run.start {
            if sheet.column_widths.len() < end as usize {
                sheet.column_widths.resize(end as usize, 0.0);
            }
            sheet.column_widths[run.start as usize..end as usize].fill(width);
        }
    }
}

/// The import note for a matrix (array) formula kept as values. `row` and
/// `column` are the position of the matrix's first cell.
fn matrix_note(sheet: &str, row: u32, column: u32, kept: &MatrixKept) -> String {
    let first = crate::sheet::a1(row, column);
    match kept {
        MatrixKept::Formula(text) => format!(
            "{sheet}!{first}: array formula {{={text}}} kept as its cached value; array evaluation is not modelled"
        ),
        MatrixKept::Cells { columns, rows } => {
            let last = crate::sheet::a1(
                row.saturating_add(rows - 1),
                column.saturating_add(columns - 1),
            );
            format!("{sheet}!{first}:{last}: array formula {first}:{last} kept as values")
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn worksheet(
    reader: &mut Reader<'_>,
    e: &Element,
    styles: &Styles,
    stored: &mut usize,
    text_budget: &mut usize,
    height_slots: &mut usize,
    formats: &super::numbers::Catalog,
    date_1904: bool,
    scoped: &mut Vec<crate::sheet::DefinedName>,
    notes: &mut Vec<String>,
    assumed_styles: &mut HashSet<String>,
    looks: &mut Looks<'_>,
) -> Result<Sheet, PdfError> {
    allowed(e, &["name", "style-name"])?;
    let name = e
        .attr_local("name")
        .filter(|n| !n.trim().is_empty())
        .ok_or_else(|| refuse("worksheet has no name"))?;
    let mut sheet = Sheet::new(name);
    sheet.hidden = visibility(e.attr_local("style-name"), &styles.tables)?;
    let mut covered = HashSet::new();
    let mut row = 0u32;
    let mut column_definition = 0u32;
    // The column declarations as runs, so a sheet that styles every column costs no
    // per-column storage; `materialize_columns` expands the ones it keeps.
    let mut column_runs: Vec<ColumnRun> = Vec::new();
    // The default cell style of each column run, as `(start, end, style)`, sorted.
    let mut column_defaults: Vec<(u32, u32, String)> = Vec::new();
    // The looks of column and row defaults, as style runs (see `cell_style.rs`).
    let mut column_look_runs: Vec<StyleRun> = Vec::new();
    let mut row_look_runs: Vec<StyleRun> = Vec::new();
    let mut closed = false;
    let mut in_names = false;
    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == e.qname => {
                closed = true;
                break;
            }
            // Names scoped to this sheet, which LibreOffice writes inside the table.
            Event::Start(names) if names.is(ns::ODF_TABLE, "named-expressions") => {
                in_names = !names.self_closing;
            }
            Event::End(name)
                if in_names && name.rsplit(':').next() == Some("named-expressions") =>
            {
                in_names = false;
            }
            Event::Start(named)
                if in_names
                    && (named.is(ns::ODF_TABLE, "named-expression")
                        || named.is(ns::ODF_TABLE, "named-range")) =>
            {
                if scoped.len() >= 4096 {
                    return Err(refuse("defined name count exceeds 4096"));
                }
                scoped.push(defined_name(&named)?);
            }
            Event::Start(column) if column.is(ns::ODF_TABLE, "table-column") => {
                allowed(
                    &column,
                    &[
                        "number-columns-repeated",
                        "visibility",
                        "style-name",
                        "default-cell-style-name",
                    ],
                )?;
                let count = repeat(&column, "number-columns-repeated")?;
                let end = column_definition
                    .checked_add(count)
                    .filter(|n| *n <= 16384)
                    .ok_or_else(|| refuse("column declarations exceed worksheet bounds"))?;
                if let Some(style) = column.attr_local("default-cell-style-name") {
                    default_cell(style, &styles.cells)?;
                    formats.resolve(style).map_err(|why| refuse(&why))?;
                    column_defaults.push((column_definition, end, style.to_string()));
                    let look = looks.resolve(Some(style)).map_err(|why| refuse(&why))?;
                    if look.xf != 0 {
                        column_look_runs.push(StyleRun {
                            first: column_definition,
                            last: end - 1,
                            xf: look.xf,
                        });
                    }
                    if look.xf != 0 || look.capped {
                        looks.note(name, &crate::sheet::a1(0, column_definition), &look);
                    }
                }
                let width = match column.attr_local("style-name") {
                    Some(style) => Some(
                        *styles
                            .columns
                            .get(style)
                            .ok_or_else(|| refuse("unresolved column style"))?,
                    ),
                    None => None,
                };
                column_runs.push(ColumnRun {
                    start: column_definition,
                    end,
                    width,
                    hidden: hidden(&column)?,
                });
                column_definition = end;
            }
            Event::Start(start) if start.is(ns::ODF_TABLE, "table-row") => {
                allowed(
                    &start,
                    &[
                        "number-rows-repeated",
                        "visibility",
                        "style-name",
                        "default-cell-style-name",
                    ],
                )?;
                let height = match start.attr_local("style-name") {
                    Some(style) => *styles
                        .rows
                        .get(style)
                        .ok_or_else(|| refuse("unresolved row style"))?,
                    None => None,
                };
                let row_default = start
                    .attr_local("default-cell-style-name")
                    .map(str::to_string);
                if let Some(style) = &row_default {
                    default_cell(style, &styles.cells)?;
                    formats.resolve(style).map_err(|why| refuse(&why))?;
                }
                let row_look = match &row_default {
                    Some(style) => Some(looks.resolve(Some(style)).map_err(|why| refuse(&why))?),
                    None => None,
                };
                let rows = repeat(&start, "number-rows-repeated")?;
                let end = row
                    .checked_add(rows)
                    .filter(|n| *n <= 1048576)
                    .ok_or_else(|| refuse("row repeats exceed worksheet bounds"))?;
                // What each column range of this row holds, in order, before the row is settled.
                let mut pieces: Vec<Piece> = Vec::new();
                let mut row_bytes = 0usize;
                let mut column = 0u32;
                let mut row_closed = false;
                while let Some(event) = reader.read_event() {
                    match event {
                        Event::End(name) if name == start.qname => {
                            row_closed = true;
                            break;
                        }
                        Event::Start(e) if e.is(ns::ODF_TABLE, "covered-table-cell") => {
                            // A covered cell holds nothing and shows nothing. Its own
                            // formatting is not kept, and is noted when it would have shown one.
                            allowed(&e, &["number-columns-repeated", "style-name"])?;
                            if !e.self_closing || rows != 1 {
                                return Err(refuse(
                                    "nonempty or repeated covered cells are not implemented",
                                ));
                            }
                            let count = repeat(&e, "number-columns-repeated")?;
                            let next = column
                                .checked_add(count)
                                .filter(|n| *n <= 16384)
                                .ok_or_else(|| refuse("covered cells exceed bounds"))?;
                            if covered.len() + count as usize > 250000 {
                                return Err(refuse("covered area exceeds limit"));
                            }
                            for c in column..next {
                                covered.insert((row, c));
                            }
                            // A style this reader cannot resolve is ignored here, as it always was.
                            if let Some(style) = e.attr_local("style-name")
                                && let Ok(look) = looks.resolve(Some(style))
                                && look.xf != 0
                            {
                                looks.kind(name, loss::ODS_COVERED, &crate::sheet::a1(row, column));
                            }
                            column = next;
                        }
                        Event::Start(start_cell) if start_cell.is(ns::ODF_TABLE, "table-cell") => {
                            let count = repeat(&start_cell, "number-columns-repeated")?;
                            let next = column
                                .checked_add(count)
                                .filter(|n| *n <= 16384)
                                .ok_or_else(|| refuse("cell repeats exceed worksheet bounds"))?;
                            let width = repeat(&start_cell, "number-columns-spanned")?;
                            let height = repeat(&start_cell, "number-rows-spanned")?;
                            let merged = width > 1 || height > 1;
                            if merged {
                                if count != 1 || rows != 1 {
                                    return Err(refuse(
                                        "repeated merged anchors are not implemented",
                                    ));
                                }
                                sheet.merges.push(crate::sheet::Range {
                                    first_row: row,
                                    first_column: column,
                                    last_row: row
                                        .checked_add(height - 1)
                                        .ok_or_else(|| refuse("merge row overflow"))?,
                                    last_column: column
                                        .checked_add(width - 1)
                                        .ok_or_else(|| refuse("merge column overflow"))?,
                                });
                            }
                            let own_name = start_cell.attr_local("style-name");
                            let fallback = match &row_default {
                                Some(style) => Some(style.as_str()),
                                None => column_default_at(&column_defaults, column),
                            };
                            let mut matrix = None;
                            let mut assumed = None;
                            let mut styling = Styling::default();
                            let parsed = cell(
                                reader,
                                &start_cell,
                                formats,
                                fallback,
                                date_1904,
                                &mut matrix,
                                &mut assumed,
                                &mut styling,
                            )?;
                            let kept = parsed.is_some();
                            let value =
                                parsed.or_else(|| merged.then(|| Cell::new(0, 0, Value::Empty)));
                            // One note per data style, at the first cell that shows it.
                            if let Some(style) = assumed.filter(|_| kept)
                                && notes.len() < MAX_IMPORT_NOTES
                                && assumed_styles.insert(style)
                            {
                                notes.push(format!(
                                    "{name}!{}: {}",
                                    crate::sheet::a1(row, column),
                                    super::numbers::ASSUMED_SYMBOL_NOTE
                                ));
                            }
                            if let Some(kept) = matrix
                                && notes.len() < MAX_IMPORT_NOTES
                            {
                                notes.push(matrix_note(name, row, column, &kept));
                            }
                            // A repeated cell with content takes the default of its first column,
                            // so refuse it where its other columns would read it differently.
                            let content = value
                                .as_ref()
                                .is_some_and(|c| c.formula.is_some() || !c.value.is_empty());
                            if count > 1
                                && content
                                && row_default.is_none()
                                && own_name.is_none()
                                && (column + 1..next)
                                    .any(|c| column_default_at(&column_defaults, c) != fallback)
                            {
                                return Err(refuse(
                                    "a repeated cell with content across columns of different default cell styles is not implemented",
                                ));
                            }
                            match value {
                                Some(template) => {
                                    row_bytes = row_bytes.saturating_add(
                                        bytes(&template).saturating_mul(count as usize),
                                    );
                                    if row_bytes > 16 * 1024 * 1024 {
                                        return Err(refuse("row text expansion exceeds 16 MiB"));
                                    }
                                    let target = own_name.or(fallback);
                                    let span = styling
                                        .whole
                                        .as_deref()
                                        .filter(|span| looks.has_span(span));
                                    if styling.rich || (styling.whole.is_some() && span.is_none()) {
                                        looks.kind(
                                            name,
                                            loss::RICH_TEXT,
                                            &crate::sheet::a1(row, column),
                                        );
                                    }
                                    let look = match span {
                                        Some(span) => looks.resolve_span(target, span),
                                        None => looks.resolve(target),
                                    }
                                    .map_err(|why| refuse(&why))?;
                                    pieces.push(Piece::Content {
                                        first: column,
                                        next,
                                        cell: template,
                                        look,
                                    });
                                }
                                None => {
                                    // Blank cells with no look of their own take the row's or the
                                    // column's default; they need a cell only where that differs.
                                    let own = match own_name {
                                        Some(style) => Some(
                                            looks
                                                .resolve(Some(style))
                                                .map_err(|why| refuse(&why))?,
                                        ),
                                        None => None,
                                    };
                                    pieces.push(Piece::Blank {
                                        first: column,
                                        next,
                                        own,
                                    });
                                }
                            }
                            column = next;
                        }
                        Event::Start(_) => return Err(refuse("unsupported row structure")),
                        _ => {}
                    }
                }
                if !row_closed {
                    return Err(refuse("truncated table row"));
                }
                // Settle the row: its run, and the empty cells the run does not cover.
                let (row_run, plans) =
                    cell_look::plan_row(&pieces, row_look.as_ref(), &column_look_runs);
                match (&row_run, &row_look) {
                    (Some(look), _) => {
                        looks.note(name, &crate::sheet::a1(row, 0), look);
                        row_look_runs.push(StyleRun {
                            first: row,
                            last: end - 1,
                            xf: look.xf,
                        });
                    }
                    (None, Some(look)) if look.capped => {
                        looks.note(name, &crate::sheet::a1(row, 0), look);
                    }
                    _ => {}
                }
                // The cells this row stores: its content, and the empty cells whose look
                // the row or column run does not give them.
                let style_per_row: usize = plans
                    .iter()
                    .flatten()
                    .filter(|(_, _, xf)| *xf != 0)
                    .map(|(first, last, _)| (last - first + 1) as usize)
                    .sum();
                let keep_style = looks
                    .style_cells
                    .saturating_add(style_per_row.saturating_mul(rows as usize))
                    <= MAX_STYLE_ONLY_CELLS;
                let mut row_cells: Vec<Cell> = Vec::new();
                let mut content_per_row = 0usize;
                let mut style_kept = 0usize;
                for (piece, segments) in pieces.iter().zip(plans) {
                    match piece {
                        Piece::Content {
                            first,
                            next,
                            cell,
                            look,
                        } => {
                            looks.note(name, &crate::sheet::a1(row, *first), look);
                            for c in *first..*next {
                                let mut value = cell.clone();
                                value.column = c;
                                value.style = look.xf;
                                row_cells.push(value);
                            }
                            content_per_row += (next - first) as usize;
                        }
                        Piece::Blank { first, own, .. } => {
                            if let Some(look) = own
                                && look.capped
                            {
                                looks.kind(name, loss::STYLE_CAP, &crate::sheet::a1(row, *first));
                            }
                            for (from, to, xf) in segments {
                                let place = crate::sheet::a1(row, from);
                                if xf == 0 {
                                    looks.kind(name, loss::RESET_CELLS, &place);
                                    continue;
                                }
                                if !keep_style {
                                    looks.kind(name, loss::ODS_EMPTY_CAP, &place);
                                    continue;
                                }
                                if let Some(look) = own
                                    && look.xf == xf
                                {
                                    looks.note(name, &place, look);
                                }
                                for c in from..=to {
                                    row_cells.push(cell_look::style_only_cell(c, xf));
                                }
                                style_kept += (to - from + 1) as usize;
                            }
                        }
                    }
                }
                if hidden(&start)? {
                    if sheet.hidden_rows.len() + rows as usize > 100000 {
                        return Err(refuse("hidden row metadata exceeds limit"));
                    }
                    sheet.hidden_rows.extend(row..end);
                }
                // A row at the default height displays the same as a row that states
                // none, so only other heights are stored. That keeps a sheet where
                // every row carries LibreOffice's default from costing an entry per row.
                if let Some(height) = height.filter(|h| {
                    (h - DEFAULT_ROW_HEIGHT_POINTS).abs() > DEFAULT_ROW_HEIGHT_TOLERANCE_POINTS
                }) {
                    let grown = (end as usize).saturating_sub(sheet.row_heights.len());
                    *height_slots = height_slots.saturating_add(grown);
                    if *height_slots > MAX_ROW_HEIGHT_SLOTS {
                        return Err(refuse("row height metadata exceeds limit"));
                    }
                    if sheet.row_heights.len() < end as usize {
                        sheet.row_heights.resize(end as usize, 0.0);
                    }
                    sheet.row_heights[row as usize..end as usize].fill(height);
                }
                let added = content_per_row
                    .checked_mul(rows as usize)
                    .ok_or_else(|| refuse("cell expansion exceeds limit"))?;
                if stored.saturating_add(added) > 250000 {
                    return Err(refuse("workbook cell expansion exceeds 250000 cells"));
                }
                *stored += added;
                looks.style_cells = looks
                    .style_cells
                    .saturating_add(style_kept.saturating_mul(rows as usize));
                *text_budget = text_budget.saturating_add(row_bytes.saturating_mul(rows as usize));
                if *text_budget > 16 * 1024 * 1024 {
                    return Err(refuse("workbook text expansion exceeds 16 MiB"));
                }
                if row_cells.is_empty() {
                    row = end;
                    continue;
                }
                for r in row..end {
                    for c in &row_cells {
                        let mut c = c.clone();
                        c.row = r;
                        sheet.cells.push(c);
                    }
                }
                row = end;
            }
            // An empty forms container is what LibreOffice writes for a sheet with no controls.
            Event::Start(forms) if forms.is(ns::ODF_OFFICE, "forms") => {
                if !forms.self_closing {
                    return Err(refuse("form controls are not implemented"));
                }
            }
            Event::Start(_) => return Err(refuse("unsupported worksheet structure")),
            _ => {}
        }
    }
    if !closed {
        return Err(refuse("truncated worksheet"));
    }
    materialize_columns(&mut sheet, &column_runs);
    normalize(&mut column_look_runs);
    normalize(&mut row_look_runs);
    sheet.column_styles = column_look_runs;
    sheet.row_styles = row_look_runs;
    let positions = crate::ods_merges::positions(&sheet)?;
    let expected: HashSet<_> = positions
        .iter()
        .filter_map(|(pos, index)| {
            let m = &sheet.merges[*index];
            (*pos != (m.first_row, m.first_column)).then_some(*pos)
        })
        .collect();
    if expected != covered {
        return Err(refuse("covered-cell markers do not match merge ranges"));
    }
    Ok(sheet)
}

/// LibreOffice's default calculation settings, which it writes for every workbook.
/// Another value changes how formulas evaluate, which the model does not carry,
/// so it is refused rather than dropped.
fn calculation_settings(e: &Element) -> Result<(), PdfError> {
    const DEFAULTS: [(&str, &str); 6] = [
        ("case-sensitive", "false"),
        ("automatic-find-labels", "false"),
        ("use-regular-expressions", "false"),
        ("use-wildcards", "true"),
        ("search-criteria-must-apply-to-whole-cell", "true"),
        ("null-year", "1950"),
    ];
    for (key, value) in &e.attrs {
        if key.starts_with("xmlns") {
            continue;
        }
        let local = key.rsplit(':').next().unwrap_or(key);
        if !DEFAULTS
            .iter()
            .any(|(name, default)| *name == local && *default == value)
        {
            return Err(refuse(
                "calculation settings other than LibreOffice's defaults are not implemented",
            ));
        }
    }
    Ok(())
}

/// The OpenDocument config namespace, in which `settings.xml` is written.
const ODF_CONFIG: &str = "urn:oasis:names:tc:opendocument:xmlns:config:1.0";

/// The config items of a worksheet's view settings that a frozen pane is read from.
const PANE_ITEMS: [&str; 4] = [
    "HorizontalSplitMode",
    "VerticalSplitMode",
    "HorizontalSplitPosition",
    "VerticalSplitPosition",
];

/// The split mode of a fixed split, which is what a frozen pane is. Mode 1 is a
/// movable split: a window division, which the model does not express.
const FIXED_SPLIT: &str = "2";

/// The frozen pane of one worksheet, from one view's items, as `(rows, columns)`.
///
/// An axis contributes only when its split is fixed. LibreOffice leaves a stale
/// position behind a split that is off, so that position is ignored.
fn pane(items: &HashMap<&'static str, String>) -> Result<Option<(u32, u32)>, PdfError> {
    let axis = |mode: &str, position: &str, limit: u32| -> Result<u32, PdfError> {
        if items.get(mode).map(|m| m.trim()) != Some(FIXED_SPLIT) {
            return Ok(0);
        }
        items
            .get(position)
            .and_then(|p| p.trim().parse::<u32>().ok())
            .filter(|n| *n <= limit)
            .ok_or_else(|| refuse("invalid frozen pane position"))
    };
    let columns = axis(
        "HorizontalSplitMode",
        "HorizontalSplitPosition",
        MAX_COLUMNS,
    )?;
    let rows = axis("VerticalSplitMode", "VerticalSplitPosition", MAX_ROWS)?;
    Ok((rows > 0 || columns > 0).then_some((rows, columns)))
}

/// The frozen pane of each named worksheet, read from a `settings.xml`.
///
/// Only the fixed splits of the view settings are read; every other config item
/// is tolerated and ignored, since it is view state. Views that disagree about a
/// worksheet's pane are refused, because the workbook cannot say which it has.
fn frozen_panes(bytes: &[u8], sheets: &[&str]) -> Result<HashMap<String, (u32, u32)>, PdfError> {
    if bytes.len() > 64 * 1024 * 1024 {
        return Err(refuse("settings XML exceeds 64 MiB"));
    }
    // One entry per view: worksheet name to the pane items it states.
    let mut views: Vec<HashMap<String, HashMap<&'static str, String>>> = Vec::new();
    let mut reader = Reader::new(bytes);
    let mut in_view_settings = false;
    let mut in_views = false;
    let mut in_tables = false;
    let mut table: Option<(String, HashMap<&'static str, String>)> = None;
    let mut item: Option<(&'static str, String)> = None;
    while let Some(event) = reader.read_event() {
        match event {
            Event::Start(e) if e.is(ODF_CONFIG, "config-item-set") => {
                in_view_settings = e.attr_local("name") == Some("ooo:view-settings");
            }
            Event::Start(e) if in_view_settings && e.is(ODF_CONFIG, "config-item-map-indexed") => {
                in_views = e.attr_local("name") == Some("Views");
            }
            Event::Start(e) if in_views && e.is(ODF_CONFIG, "config-item-map-named") => {
                in_tables = e.attr_local("name") == Some("Tables");
            }
            Event::Start(e) if in_tables && e.is(ODF_CONFIG, "config-item-map-entry") => {
                let name = e
                    .attr_local("name")
                    .ok_or_else(|| refuse("view settings entry has no name"))?;
                table = Some((name.to_string(), HashMap::new()));
            }
            Event::Start(e) if in_views && e.is(ODF_CONFIG, "config-item-map-entry") => {
                views.push(HashMap::new());
            }
            Event::Start(e) if in_tables && table.is_some() && e.is(ODF_CONFIG, "config-item") => {
                item = e
                    .attr_local("name")
                    .and_then(|name| PANE_ITEMS.iter().find(|key| **key == name))
                    .map(|key| (*key, String::new()));
            }
            Event::Text(text) => {
                if let Some((_, value)) = item.as_mut() {
                    value.push_str(&text);
                }
            }
            Event::End(name) => match local_name(&name) {
                "config-item" => {
                    if let (Some((key, value)), Some((_, items))) = (item.take(), table.as_mut()) {
                        items.insert(key, value);
                    }
                }
                "config-item-map-entry" => {
                    if let Some((name, items)) = table.take() {
                        let view = views
                            .last_mut()
                            .ok_or_else(|| refuse("view settings table outside a view"))?;
                        view.insert(name, items);
                    }
                }
                "config-item-map-named" => in_tables = false,
                "config-item-map-indexed" => in_views = false,
                "config-item-set" => {
                    in_view_settings = false;
                    in_views = false;
                    in_tables = false;
                }
                _ => {}
            },
            _ => {}
        }
    }
    xml_ok(&reader)?;

    let mut first: Option<Vec<Option<(u32, u32)>>> = None;
    for view in &views {
        let mut current = Vec::with_capacity(sheets.len());
        for name in sheets {
            current.push(match view.get(*name) {
                Some(items) => pane(items)?,
                None => None,
            });
        }
        match &first {
            None => first = Some(current),
            Some(earlier) if *earlier != current => {
                return Err(refuse("views disagree about a frozen pane"));
            }
            Some(_) => {}
        }
    }
    Ok(sheets
        .iter()
        .zip(first.unwrap_or_default())
        .filter_map(|(name, pane)| pane.map(|pane| (name.to_string(), pane)))
        .collect())
}

pub fn parse(data: &[u8]) -> Result<(Workbook, SemanticDoc), PdfError> {
    parse_with_limits(data, &crate::limits::ResourceLimits::default())
}

pub fn parse_with_limits(
    data: &[u8],
    limits: &crate::limits::ResourceLimits,
) -> Result<(Workbook, SemanticDoc), PdfError> {
    let archive = ZipArchive::open_with_limits(data, limits)?;
    let content = archive.read("content.xml")?;
    if content.len() > 64 * 1024 * 1024 {
        return Err(refuse("content XML exceeds 64 MiB"));
    }
    std::str::from_utf8(&content).map_err(|_| refuse("content XML must be UTF-8"))?;
    let mut formats = super::numbers::Catalog::default();
    if let Some(bytes) = archive.read_optional("styles.xml") {
        formats.read(&bytes);
    }
    formats.read(&content);
    let mut table_styles = HashMap::new();
    let mut column_styles = HashMap::new();
    let mut row_styles = HashMap::new();
    let mut cell_styles = HashMap::new();
    let mut span_styles = HashMap::new();
    if let Some(bytes) = archive.read_optional("styles.xml") {
        styles(
            &bytes,
            &mut table_styles,
            &mut column_styles,
            &mut row_styles,
            &mut cell_styles,
            &mut span_styles,
        )?;
    }
    styles(
        &content,
        &mut table_styles,
        &mut column_styles,
        &mut row_styles,
        &mut cell_styles,
        &mut span_styles,
    )?;
    let resolved = Styles {
        tables: table_styles,
        columns: column_styles,
        rows: row_styles,
        cells: cell_styles,
        spans: span_styles,
    };
    let mut reader = Reader::new(&content);
    let mut book = Workbook::default();
    let mut looks = Looks::new(&mut book.styles, &resolved.cells, &resolved.spans);
    let mut notes: Vec<String> = Vec::new();
    let mut assumed_styles = HashSet::new();
    let mut stored = 0;
    let mut text_budget = 0;
    let mut height_slots = 0;
    let mut root_closed = false;
    let mut names = HashSet::new();
    let mut spreadsheet = false;
    let mut in_spreadsheet = false;
    while let Some(event) = reader.read_event() {
        if let Event::End(ref name) = event {
            match name.rsplit(':').next() {
                Some("document-content") => root_closed = true,
                Some("spreadsheet") => in_spreadsheet = false,
                _ => {}
            }
        }
        if let Event::Start(e) = event {
            if e.is(ns::ODF_OFFICE, "spreadsheet") {
                spreadsheet = true;
                in_spreadsheet = true;
                continue;
            }
            if in_spreadsheet && e.is(ns::ODF_TABLE, "named-expressions") {
                continue;
            }
            if in_spreadsheet && e.is(ns::ODF_TABLE, "calculation-settings") {
                calculation_settings(&e)?;
                continue;
            }
            if in_spreadsheet && e.is(ns::ODF_TABLE, "null-date") {
                match e.attr_local("date-value") {
                    Some("1899-12-30") => book.date_1904 = false,
                    Some("1904-01-01") => book.date_1904 = true,
                    _ => {
                        return Err(refuse(
                            "unsupported table:null-date value (only 1899-12-30 and 1904-01-01 are supported)",
                        ));
                    }
                }
                continue;
            }
            if in_spreadsheet
                && (e.is(ns::ODF_TABLE, "named-expression") || e.is(ns::ODF_TABLE, "named-range"))
            {
                if book.defined_names.len() >= 4096 {
                    return Err(refuse("defined name count exceeds 4096"));
                }
                book.defined_names.push(defined_name(&e)?);
                continue;
            }
            if e.is(ns::ODF_TABLE, "table") && spreadsheet {
                if book.sheets.len() >= 128 {
                    return Err(refuse("worksheet count exceeds 128"));
                }
                let mut scoped = Vec::new();
                let sheet = worksheet(
                    &mut reader,
                    &e,
                    &resolved,
                    &mut stored,
                    &mut text_budget,
                    &mut height_slots,
                    &formats,
                    book.date_1904,
                    &mut scoped,
                    &mut notes,
                    &mut assumed_styles,
                    &mut looks,
                )?;
                if !names.insert(sheet.name.to_lowercase()) {
                    return Err(refuse("duplicate worksheet name"));
                }
                // Names a sheet holds are scoped to it, as `localSheetId` scopes an xlsx name.
                if book.defined_names.len() + scoped.len() > 4096 {
                    return Err(refuse("defined name count exceeds 4096"));
                }
                let index = book.sheets.len() as u32;
                book.defined_names.extend(scoped.into_iter().map(|name| {
                    crate::sheet::DefinedName {
                        sheet: Some(index),
                        ..name
                    }
                }));
                book.sheets.push(sheet);
            } else if in_spreadsheet {
                return Err(refuse("unsupported spreadsheet-level content"));
            }
        }
    }
    xml_ok(&reader)?;
    if !root_closed || !spreadsheet || book.sheets.is_empty() {
        return Err(refuse("no worksheets found"));
    }
    if let Some(bytes) = archive.read_optional("settings.xml") {
        let names: Vec<&str> = book.sheets.iter().map(|s| s.name.as_str()).collect();
        let panes = frozen_panes(&bytes, &names)?;
        for sheet in &mut book.sheets {
            if let Some(pane) = panes.get(&sheet.name) {
                sheet.frozen = Some(*pane);
            }
        }
    }
    let mut view_positions = 0usize;
    for sheet in &book.sheets {
        let used_rows = sheet.rows().count();
        let (_, columns) = sheet.extent();
        view_positions = view_positions.saturating_add(used_rows.saturating_mul(columns as usize));
        if view_positions > 1_000_000 {
            return Err(refuse(
                "document view expansion exceeds one million positions",
            ));
        }
    }
    // Legacy notes first, then the grouped style notes, within the cap on lines.
    let style_lines = std::mem::take(&mut looks.notes).into_lines();
    drop(looks);
    notes.extend(style_lines);
    if notes.len() > MAX_IMPORT_NOTES {
        notes.truncate(MAX_IMPORT_NOTES - 1);
        notes.push("further import notes omitted".to_string());
    }
    book.import_notes = notes;
    let mut semantic = super::read_metadata(&archive);
    semantic.sections = book
        .sheets
        .iter()
        .filter(|s| !s.hidden)
        .map(Sheet::to_section)
        .collect();
    archive.check_limit_breach()?;
    Ok((book, semantic))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn package(styles: &str, table: &str) -> Vec<u8> {
        package_with_settings(styles, table, None)
    }

    fn package_with_settings(styles: &str, table: &str, settings: Option<&str>) -> Vec<u8> {
        let content = format!(
            "<office:document-content xmlns:office=\"{office}\" xmlns:table=\"{table_ns}\" xmlns:text=\"{text}\" xmlns:style=\"{style}\" xmlns:xlink=\"{link}\" xmlns:number=\"urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0\"><office:automatic-styles>{styles}</office:automatic-styles><office:body><office:spreadsheet>{table}</office:spreadsheet></office:body></office:document-content>",
            office = ns::ODF_OFFICE,
            table_ns = ns::ODF_TABLE,
            text = ns::ODF_TEXT,
            style = ns::ODF_STYLE,
            link = ns::XLINK
        );
        let mut parts: Vec<(String, Vec<u8>)> = vec![
            (
                "mimetype".into(),
                b"application/vnd.oasis.opendocument.spreadsheet".to_vec(),
            ),
            ("content.xml".into(), content.into_bytes()),
        ];
        if let Some(settings) = settings {
            parts.push(("settings.xml".into(), settings.as_bytes().to_vec()));
        }
        crate::container::zip_write::write(&parts).unwrap()
    }
    #[test]
    fn repeats_preserve_sparse_addresses_types_and_hidden_metadata() {
        let data = package(
            "",
            r#"<table:table table:name="Typed"><table:table-column table:number-columns-repeated="2" table:visibility="collapse"/><table:table-row table:number-rows-repeated="3"/><table:table-row table:visibility="collapse"><table:table-cell table:number-columns-repeated="2"/><table:table-cell office:value-type="string"><text:p>001<text:s text:c="2"/> x<text:tab/>y<text:line-break/>z</text:p></table:table-cell><table:table-cell office:value-type="boolean" office:boolean-value="true"/></table:table-row><table:table-row><table:table-cell office:value-type="float" office:value="2.5" table:number-columns-repeated="2"/></table:table-row></table:table>"#,
        );
        let (book, _) = parse(&data).unwrap();
        let sheet = &book.sheets[0];
        assert_eq!(sheet.hidden_columns, vec![0, 1]);
        assert_eq!(sheet.hidden_rows, vec![3]);
        assert_eq!(sheet.cells.len(), 4);
        assert_eq!(
            sheet.cell(3, 2).unwrap().value,
            Value::Text("001   x\ty\nz".into())
        );
        assert_eq!(sheet.cell(3, 3).unwrap().value, Value::Bool(true));
        assert_eq!(sheet.cell(4, 1).unwrap().value, Value::Number(2.5));
    }
    #[test]
    fn style_inheritance_respects_child_visibility_and_detects_cycles() {
        let data = package(
            r#"<style:style style:name="Parent" style:family="table"><style:table-properties table:display="false"/></style:style><style:style style:name="Child" style:family="table" style:parent-style-name="Parent"><style:table-properties table:display="true"/></style:style>"#,
            r#"<table:table table:name="Hidden" table:style-name="Parent"/><table:table table:name="Shown" table:style-name="Child"/>"#,
        );
        let (book, _) = parse(&data).unwrap();
        assert!(book.sheets[0].hidden);
        assert!(!book.sheets[1].hidden);
        let cyclic = package(
            r#"<style:style style:name="Cycle" style:family="table" style:parent-style-name="Cycle"/>"#,
            r#"<table:table table:name="Cycle" table:style-name="Cycle"/>"#,
        );
        assert!(parse(&cyclic).is_err());
    }
    #[test]
    fn trailing_columns_at_the_default_width_are_not_stored() {
        // LibreOffice styles every column to the end with its default width; only the used
        // area (column A here) keeps a width.
        let data = package(
            r#"<style:style style:name="co1" style:family="table-column"><style:table-column-properties style:column-width="1.905cm"/></style:style>"#,
            r#"<table:table table:name="D"><table:table-column table:style-name="co1" table:number-columns-repeated="3"/><table:table-column table:style-name="co1" table:number-columns-repeated="16381"/><table:table-row><table:table-cell office:value-type="float" office:value="1"/></table:table-row></table:table>"#,
        );
        let (book, _) = parse(&data).unwrap();
        let widths = &book.sheets[0].column_widths;
        assert_eq!(widths.len(), 1, "only the used column is stored");
        assert!((widths[0] - 1.905 / CM_PER_CHAR_UNIT).abs() < 1e-9);
    }

    #[test]
    fn a_trailing_width_that_differs_from_the_default_is_kept() {
        // Columns 1 to 16382 take the default (2.54 cm, the run that reaches the end);
        // columns 16000 to 16382 were set to 1.905 cm, so they are kept.
        let data = package(
            r#"<style:style style:name="co1" style:family="table-column"><style:table-column-properties style:column-width="1.905cm"/></style:style><style:style style:name="co2" style:family="table-column"><style:table-column-properties style:column-width="2.54cm"/></style:style>"#,
            r#"<table:table table:name="K"><table:table-column table:style-name="co2" table:number-columns-repeated="16000"/><table:table-column table:style-name="co1" table:number-columns-repeated="383"/><table:table-column table:style-name="co2" table:number-columns-repeated="1"/><table:table-row><table:table-cell office:value-type="float" office:value="1"/></table:table-row></table:table>"#,
        );
        let (book, _) = parse(&data).unwrap();
        let widths = &book.sheets[0].column_widths;
        assert_eq!(
            widths.len(),
            16383,
            "the non-default run is stored up to its end"
        );
        assert!((widths[16382] - 1.905 / CM_PER_CHAR_UNIT).abs() < 1e-9);
        assert!((widths[16000] - 1.905 / CM_PER_CHAR_UNIT).abs() < 1e-9);
        assert_eq!(
            widths[5], 0.0,
            "a default-width column before the used area is unstated"
        );
    }

    #[test]
    fn a_hidden_trailing_column_is_kept_at_the_default_width() {
        let data = package(
            r#"<style:style style:name="co1" style:family="table-column"><style:table-column-properties style:column-width="1.905cm"/></style:style>"#,
            r#"<table:table table:name="H"><table:table-column table:style-name="co1" table:number-columns-repeated="16383"/><table:table-column table:style-name="co1" table:visibility="collapse"/><table:table-row><table:table-cell office:value-type="float" office:value="1"/></table:table-row></table:table>"#,
        );
        let (book, _) = parse(&data).unwrap();
        assert_eq!(book.sheets[0].hidden_columns, vec![16383]);
    }

    #[test]
    fn column_styles_read_as_widths_in_character_units() {
        let data = package(
            r#"<style:style style:name="co1" style:family="table-column"><style:table-column-properties xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" fo:break-before="auto" style:column-width="1.905cm"/></style:style><style:style style:name="co2" style:family="table-column"><style:table-column-properties style:column-width="0.5in"/></style:style>"#,
            r#"<table:table table:name="W"><table:table-column table:style-name="co1" table:number-columns-repeated="2"/><table:table-column table:style-name="co2" table:visibility="collapse"/><table:table-column/></table:table>"#,
        );
        let (book, _) = parse(&data).unwrap();
        let sheet = &book.sheets[0];
        assert_eq!(sheet.column_widths.len(), 3);
        assert!((sheet.column_widths[0] - 10.0).abs() < 1e-9);
        assert!((sheet.column_widths[1] - 10.0).abs() < 1e-9);
        assert!((sheet.column_widths[2] - 1.27 / CM_PER_CHAR_UNIT).abs() < 1e-9);
        assert_eq!(sheet.hidden_columns, vec![2]);
        // Column styles that the reader cannot express are refused, not dropped.
        let unresolved = package(
            "",
            r#"<table:table table:name="U"><table:table-column table:style-name="missing"/></table:table>"#,
        );
        assert!(parse(&unresolved).is_err());
        // LibreOffice's optimal-width flag says how the width was chosen, so it is read.
        let optimal = package(
            r#"<style:style style:name="opt" style:family="table-column"><style:table-column-properties style:column-width="1cm" style:use-optimal-column-width="true"/></style:style>"#,
            r#"<table:table table:name="O"><table:table-column table:style-name="opt"/></table:table>"#,
        );
        let (book, _) = parse(&optimal).unwrap();
        assert!((book.sheets[0].column_widths[0] - 1.0 / CM_PER_CHAR_UNIT).abs() < 1e-9);
        for style in [
            r#"<style:table-column-properties style:column-width="10px"/>"#,
            r#"<style:table-column-properties style:column-width="1cm" style:rel-column-width="1*"/>"#,
            r#"<style:table-column-properties style:column-width="-1cm"/>"#,
            r#"<style:table-column-properties style:column-width="1cm" style:use-optimal-column-width="maybe"/>"#,
        ] {
            let data = package(
                &format!(
                    r#"<style:style style:name="bad" style:family="table-column">{style}</style:style>"#
                ),
                r#"<table:table table:name="U"><table:table-column table:style-name="bad"/></table:table>"#,
            );
            assert!(parse(&data).is_err(), "{style}");
        }
    }
    #[test]
    fn default_writing_mode_is_accepted_and_other_table_styling_is_refused() {
        let data = package(
            r#"<style:style style:name="ta1" style:family="table" style:master-page-name="Default"><style:table-properties table:display="true" style:writing-mode="lr-tb"/></style:style>"#,
            r#"<table:table table:name="Default" table:style-name="ta1"/>"#,
        );
        let (book, _) = parse(&data).unwrap();
        assert!(!book.sheets[0].hidden);
        let right_to_left = package(
            r#"<style:style style:name="rl" style:family="table"><style:table-properties style:writing-mode="rl-tb"/></style:style>"#,
            r#"<table:table table:name="Rtl" table:style-name="rl"/>"#,
        );
        assert!(parse(&right_to_left).is_err());
    }

    #[test]
    fn plain_default_cell_styles_are_accepted_and_formatted_ones_refused() {
        // LibreOffice's empty "Default" cell style, reached directly and through a parent.
        let plain = package(
            r#"<style:style style:name="Default" style:family="table-cell"/><style:style style:name="Child" style:family="table-cell" style:parent-style-name="Default"/>"#,
            r#"<table:table table:name="P"><table:table-column table:default-cell-style-name="Default" table:number-columns-repeated="2"/><table:table-column table:default-cell-style-name="Child"/><table:table-row table:default-cell-style-name="Default"><table:table-cell office:value-type="float" office:value="1"/></table:table-row></table:table>"#,
        );
        let (book, _) = parse(&plain).unwrap();
        assert_eq!(book.sheets[0].cell(0, 0).unwrap().value, Value::Number(1.0));
        // A number format is taken by the cells that have no style of their own, and a
        // parent's format is inherited by its child: a percentage column reads as one.
        let percent = r#"<number:percentage-style style:name="N1" xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0"><number:number number:decimal-places="0" number:min-integer-digits="1"/><number:text>%</number:text></number:percentage-style><style:style style:name="N" style:family="table-cell" style:data-style-name="N1"/><style:style style:name="Parent" style:family="table-cell" style:data-style-name="N1"/><style:style style:name="Child" style:family="table-cell" style:parent-style-name="Parent"/>"#;
        let formatted = package(
            percent,
            r#"<table:table table:name="F"><table:table-column table:default-cell-style-name="N"/><table:table-column table:default-cell-style-name="Child"/><table:table-column/><table:table-row><table:table-cell office:value-type="float" office:value="0.5"/><table:table-cell office:value-type="float" office:value="0.25"/><table:table-cell office:value-type="float" office:value="0.75"/></table:table-row></table:table>"#,
        );
        let (book, _) = parse(&formatted).unwrap();
        let sheet = &book.sheets[0];
        assert!(sheet.cell(0, 0).unwrap().number_format.is_some());
        assert_eq!(
            sheet.cell(0, 1).unwrap().number_format,
            sheet.cell(0, 0).unwrap().number_format
        );
        assert_eq!(sheet.cell(0, 2).unwrap().number_format, None);
        // LibreOffice writes repeat-content="false" on its cell styles, which is the default
        // and changes nothing; "true" is not a value the reader can express.
        let repeat = |value: &str| {
            package(
                &format!(
                    r#"<style:style style:name="Rc" style:family="table-cell"><style:table-cell-properties style:repeat-content="{value}"/></style:style>"#
                ),
                r#"<table:table table:name="RC"><table:table-column table:default-cell-style-name="Rc"/></table:table>"#,
            )
        };
        assert!(parse(&repeat("false")).is_ok());
        assert!(parse(&repeat("true")).is_err());
        // A property the reader does not list is refused, not dropped.
        let unlisted = r#"<style:style style:name="Bg" style:family="table-cell"><style:table-cell-properties style:writing-mode="tb-rl"/></style:style>"#;
        let data = package(
            unlisted,
            r#"<table:table table:name="R"><table:table-column table:default-cell-style-name="Bg"/></table:table>"#,
        );
        assert!(parse(&data).is_err());
        let unresolved = package(
            "",
            r#"<table:table table:name="U"><table:table-row table:default-cell-style-name="missing"/></table:table>"#,
        );
        assert!(parse(&unresolved).is_err());
    }

    #[test]
    fn row_styles_read_as_heights_and_the_default_height_is_not_stored() {
        const FO: &str = "xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\"";
        // LibreOffice's row style, on every row of a sheet: the default height, so nothing is stored.
        let libreoffice = package(
            &format!(
                r#"<style:style style:name="ro1" style:family="table-row"><style:table-row-properties {FO} style:row-height="0.178in" fo:break-before="auto" style:use-optimal-row-height="true"/></style:style>"#
            ),
            r#"<table:table table:name="Sales"><table:table-row table:style-name="ro1" table:number-rows-repeated="1048576"/></table:table>"#,
        );
        let (book, _) = parse(&libreoffice).unwrap();
        assert!(book.sheets[0].row_heights.is_empty());
        // Other heights are stored by row, repeats included. A row with no style has none.
        let data = package(
            &format!(
                r#"<style:style style:name="ro1" style:family="table-row"><style:table-row-properties {FO} style:row-height="0.178in" fo:break-before="auto" style:use-optimal-row-height="true"/></style:style><style:style style:name="ro2" style:family="table-row"><style:table-row-properties {FO} style:row-height="1cm" style:use-optimal-row-height="false"/></style:style><style:style style:name="ro3" style:family="table-row"><style:table-row-properties style:row-height="0.5in"/></style:style>"#
            ),
            r#"<table:table table:name="Heights"><table:table-row table:style-name="ro2" table:number-rows-repeated="2"/><table:table-row/><table:table-row table:style-name="ro1"/><table:table-row table:style-name="ro3"><table:table-cell office:value-type="float" office:value="4"/></table:table-row></table:table>"#,
        );
        let (book, _) = parse(&data).unwrap();
        // Rows 0 and 1 are 1 cm, row 2 has no style, row 3 is the default height,
        // and row 4 is 0.5 in and holds a cell.
        let heights = &book.sheets[0].row_heights;
        assert_eq!(heights.len(), 5);
        assert!((heights[0] - 1.0 / CM_PER_POINT).abs() < 1e-9);
        assert!((heights[1] - 1.0 / CM_PER_POINT).abs() < 1e-9);
        assert_eq!(heights[2], 0.0);
        assert_eq!(heights[3], 0.0);
        assert!((heights[4] - 36.0).abs() < 1e-9);
        assert_eq!(book.sheets[0].cell(4, 0).unwrap().value, Value::Number(4.0));
        // Heights across the whole workbook are bounded, so a height on every
        // sheet's last row cannot cost memory without limit.
        let style = format!(
            r#"<style:style style:name="ro2" style:family="table-row"><style:table-row-properties {FO} style:row-height="1cm"/></style:style>"#
        );
        let sheet = |name: &str| {
            format!(
                r#"<table:table table:name="{name}"><table:table-row table:style-name="ro2" table:number-rows-repeated="1048576"/></table:table>"#
            )
        };
        let two = package(&style, &format!("{}{}", sheet("A"), sheet("B")));
        assert!(parse(&two).is_err());
    }

    #[test]
    fn row_styles_the_reader_cannot_express_are_refused() {
        const FO: &str = "xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\"";
        let row = |props: &str| {
            package(
                &format!(
                    r#"<style:style style:name="bad" style:family="table-row">{props}</style:style>"#
                ),
                r#"<table:table table:name="U"><table:table-row table:style-name="bad"/></table:table>"#,
            )
        };
        for props in [
            // Background colour, a zero height, a height in pixels, and a bad flag.
            format!(r##"<style:table-row-properties {FO} style:row-height="1cm" fo:background-color="#ff0000"/>"##),
            r#"<style:table-row-properties style:row-height="0cm"/>"#.to_string(),
            r#"<style:table-row-properties style:row-height="10px"/>"#.to_string(),
            r#"<style:table-row-properties style:row-height="1cm" style:use-optimal-row-height="maybe"/>"#.to_string(),
        ] {
            assert!(parse(&row(&props)).is_err(), "{props}");
        }
        let parented = package(
            r#"<style:style style:name="bad" style:family="table-row" style:parent-style-name="ro1"><style:table-row-properties style:row-height="1cm"/></style:style>"#,
            r#"<table:table table:name="U"><table:table-row table:style-name="bad"/></table:table>"#,
        );
        assert!(parse(&parented).is_err());
        let unresolved = package(
            "",
            r#"<table:table table:name="U"><table:table-row table:style-name="missing"/></table:table>"#,
        );
        assert!(parse(&unresolved).is_err());
    }

    #[test]
    fn boolean_and_inherited_cell_styles_are_read_and_other_formatting_is_refused() {
        const DATA: &str = "xmlns:number=\"urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0\"";
        // A boolean style and a plain child of a plain parent change nothing about the value.
        let data = package(
            &format!(
                r#"<number:boolean-style {DATA} style:name="N99"><number:boolean/></number:boolean-style><style:style style:name="Default" style:family="table-cell"/><style:style style:name="ce1" style:family="table-cell" style:parent-style-name="Default" style:data-style-name="N99"/><style:style style:name="ce2" style:family="table-cell" style:parent-style-name="Default"/>"#
            ),
            r#"<table:table table:name="B"><table:table-row><table:table-cell table:style-name="ce1" office:value-type="boolean" office:boolean-value="true"/><table:table-cell table:style-name="ce2" office:value-type="float" office:value="2"/></table:table-row></table:table>"#,
        );
        let (book, _) = parse(&data).unwrap();
        let sheet = &book.sheets[0];
        assert_eq!(sheet.cell(0, 0).unwrap().value, Value::Bool(true));
        assert_eq!(sheet.cell(0, 0).unwrap().number_format, None);
        assert_eq!(sheet.cell(0, 1).unwrap().value, Value::Number(2.0));
        // Bold is presentation formatting: it is ignored, as the xlsx reader ignores fonts.
        let bold = package(
            r#"<style:style style:name="Bold" style:family="table-cell"><style:text-properties fo:font-weight="bold"/></style:style>"#,
            r#"<table:table table:name="B"><table:table-row><table:table-cell table:style-name="Bold" office:value-type="float" office:value="2"/></table:table-row></table:table>"#,
        );
        let (book, _) = parse(&bold).unwrap();
        assert_eq!(book.sheets[0].cell(0, 0).unwrap().value, Value::Number(2.0));
    }

    #[test]
    fn presentation_formatting_in_cell_styles_is_ignored() {
        // Each group of presentation properties, on a cell style, and on a column's
        // default cell style. None changes the value, so each reads as the number 1.
        let groups = [
            r##"<style:text-properties style:font-name="Calibri" fo:font-size="11pt" fo:font-weight="bold" fo:font-style="italic" style:font-name-asian="Yu Gothic" style:font-name-complex="Arial" fo:color="#ff0000" style:text-underline-style="solid"/>"##,
            r##"<style:table-cell-properties fo:background-color="#ffffcc"/>"##,
            r##"<style:table-cell-properties fo:border="0.74pt solid #808080" fo:border-top="none" style:diagonal-bl-tr="none"/>"##,
            r##"<style:table-cell-properties style:vertical-align="middle" fo:wrap-option="wrap" style:shrink-to-fit="false" fo:padding="0.1cm" fo:padding-left="0.2cm" style:rotation-angle="90" style:rotation-align="none" style:direction="ltr"/>"##,
            r##"<style:paragraph-properties fo:text-align="center" fo:margin-left="0.1in" style:justify-single-word="false"/>"##,
            r##"<style:table-cell-properties style:cell-protect="formula-hidden" style:print-content="true"/>"##,
            r##"<style:text-properties fo:language="en" fo:country="US" style:language-asian="zh" style:country-asian="CN"/>"##,
            // LibreOffice's theme colour for complex-script text, as its default styles write it.
            r##"<style:text-properties fo:font-weight="bold" style:text-outline="false"><loext:char-complex-color xmlns:loext="urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0" loext:theme-type="dark1" loext:color-type="theme"/></style:text-properties>"##,
        ];
        for group in groups {
            let styles = format!(
                r##"<style:style style:name="P" style:family="table-cell">{group}</style:style>"##
            );
            let cell = package(
                &styles,
                r#"<table:table table:name="P"><table:table-column table:default-cell-style-name="P"/><table:table-row><table:table-cell table:style-name="P" office:value-type="float" office:value="1"/></table:table-row></table:table>"#,
            );
            let (book, _) = parse(&cell).unwrap_or_else(|e| panic!("{group}: {e:?}"));
            assert_eq!(
                book.sheets[0].cell(0, 0).unwrap().value,
                Value::Number(1.0),
                "{group}"
            );
        }
        // The same formatting inherited through a parent is ignored too.
        let inherited = package(
            r##"<style:style style:name="Head" style:family="table-cell"><style:table-cell-properties fo:background-color="#cccccc" style:vertical-align="bottom"/><style:text-properties fo:font-weight="bold"/></style:style><style:style style:name="Child" style:family="table-cell" style:parent-style-name="Head"/>"##,
            r#"<table:table table:name="I"><table:table-row><table:table-cell table:style-name="Child" office:value-type="float" office:value="3"/></table:table-row></table:table>"#,
        );
        let (book, _) = parse(&inherited).unwrap();
        assert_eq!(book.sheets[0].cell(0, 0).unwrap().value, Value::Number(3.0));
    }

    #[test]
    fn cell_style_properties_the_reader_does_not_list_are_refused_with_their_name() {
        // Conditional formatting changes values by condition, so it is refused.
        let conditional = r#"<style:style style:name="C" style:family="table-cell"><style:map style:condition="value()&gt;0" style:apply-style-name="P1"/></style:style>"#;
        // A property that is not listed is refused: the reader cannot know it is harmless.
        let unlisted = r#"<style:style style:name="U" style:family="table-cell"><style:table-cell-properties style:writing-mode="tb-rl"/></style:style>"#;
        let unlisted_text = r#"<style:style style:name="T" style:family="table-cell"><style:text-properties style:text-blink="true"/></style:style>"#;
        let unknown_child = r#"<style:style style:name="K" style:family="table-cell"><loext:something xmlns:loext="urn:example" a="1"/></style:style>"#;
        let cases = [
            (conditional, "C", "conditional formatting"),
            (unlisted, "U", "'style:writing-mode'"),
            (unlisted_text, "T", "'style:text-blink'"),
            (unknown_child, "K", "<loext:something>"),
        ];
        for (styles, name, reason) in cases {
            let data = package(
                styles,
                &format!(
                    r#"<table:table table:name="R"><table:table-row><table:table-cell table:style-name="{name}" office:value-type="float" office:value="1"/></table:table-row></table:table>"#
                ),
            );
            let why = match parse(&data) {
                Err(crate::PdfError::Unsupported(message)) => message,
                other => panic!("{name}: expected a refusal, got {:?}", other.map(|_| ())),
            };
            assert!(why.contains(reason), "{name}: {why}");
            assert!(why.contains(&format!("cell style '{name}'")), "{why}");
        }
        // Where a column uses such a style as its default, the refusal names it too.
        let column = package(
            unlisted,
            r#"<table:table table:name="R"><table:table-column table:default-cell-style-name="U"/></table:table>"#,
        );
        let why = match parse(&column) {
            Err(crate::PdfError::Unsupported(message)) => message,
            other => panic!("expected a refusal, got {:?}", other.map(|_| ())),
        };
        assert!(why.contains("default cell style 'U'"), "{why}");
    }

    #[test]
    fn missing_and_orphan_covered_markers_are_refused() {
        for body in [
            r#"<table:table-row><table:table-cell table:number-columns-spanned="2"/><table:table-cell/></table:table-row>"#,
            r#"<table:table-row><table:covered-table-cell/></table:table-row>"#,
        ] {
            let data = package(
                "",
                &format!("<table:table table:name=\"Malformed\">{body}</table:table>"),
            );
            assert!(parse(&data).is_err());
        }
    }

    /// LibreOffice styles the covered cells of a merge (borders, fills). A covered
    /// cell holds nothing, so its style is accepted and the merge is read.
    #[test]
    fn a_styled_covered_cell_is_accepted_and_the_merge_is_read() {
        let data = package(
            "",
            r#"<table:table table:name="M"><table:table-row><table:table-cell table:number-columns-spanned="2" office:value-type="string"><text:p>Title</text:p></table:table-cell><table:covered-table-cell table:style-name="ce1"/></table:table-row></table:table>"#,
        );
        let (book, _) = parse(&data).unwrap();
        let merges: Vec<_> = book.sheets[0]
            .merges
            .iter()
            .map(|m| m.reference())
            .collect();
        assert_eq!(merges, ["A1:B1"]);
        assert!(
            book.sheets[0].cell(0, 1).is_none(),
            "a covered cell is not a value"
        );
    }

    /// A matrix (array) formula over several cells keeps the values the file
    /// stored, and says so in a note, rather than refusing the workbook.
    #[test]
    fn a_matrix_over_several_cells_is_kept_as_values() {
        let data = package(
            "",
            r#"<table:table table:name="X"><table:table-row><table:table-cell table:formula="of:=[.A1:.A2]*2" table:number-matrix-columns-spanned="1" table:number-matrix-rows-spanned="2" office:value-type="float" office:value="2"><text:p>2</text:p></table:table-cell></table:table-row><table:table-row><table:table-cell office:value-type="float" office:value="4"/></table:table-row></table:table>"#,
        );
        let (book, _) = parse(&data).unwrap();
        let sheet = &book.sheets[0];
        let anchor = sheet.cell(0, 0).unwrap();
        assert_eq!(anchor.value, Value::Number(2.0));
        assert_eq!(anchor.formula, None);
        assert_eq!(sheet.cell(1, 0).unwrap().value, Value::Number(4.0));
        assert_eq!(
            book.import_notes,
            vec!["X!A1:A2: array formula A1:A2 kept as values".to_string()]
        );
    }

    /// A single cell is kept as a formula only when the engine evaluates it as
    /// an array formula would. An array product is kept as its value and noted.
    #[test]
    fn a_single_cell_matrix_is_a_formula_only_when_it_is_ordinary() {
        let data = package(
            "",
            r#"<table:table table:name="X"><table:table-row><table:table-cell table:formula="of:=SUM([.A1:.A2])" table:number-matrix-columns-spanned="1" table:number-matrix-rows-spanned="1" office:value-type="float" office:value="3"/><table:table-cell table:formula="of:=SUM([.A1:.A2]*[.A1:.A2])" table:number-matrix-columns-spanned="1" table:number-matrix-rows-spanned="1" office:value-type="float" office:value="5"/></table:table-row></table:table>"#,
        );
        let (book, _) = parse(&data).unwrap();
        let sheet = &book.sheets[0];
        assert_eq!(
            sheet.cell(0, 0).unwrap().formula.as_deref(),
            Some("SUM(A1:A2)")
        );
        let kept = sheet.cell(0, 1).unwrap();
        assert_eq!(kept.formula, None);
        assert_eq!(kept.value, Value::Number(5.0));
        assert_eq!(book.import_notes.len(), 1, "{:?}", book.import_notes);
        assert!(
            book.import_notes[0]
                .starts_with("X!B1: array formula {=SUM(A1:A2*A1:A2)} kept as its cached value"),
            "{:?}",
            book.import_notes
        );
    }

    /// A currency symbol the file does not store reads as `$`, and is noted once per data
    /// style, at the first cell that shows it.
    #[test]
    fn an_assumed_currency_symbol_is_noted_once_per_data_style() {
        let styles = r#"<number:currency-style style:name="N1"><number:currency-symbol/><number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1" number:grouping="true"/></number:currency-style><style:style style:name="C1" style:family="table-cell" style:data-style-name="N1"/>"#;
        let data = package(
            styles,
            r#"<table:table table:name="X"><table:table-row><table:table-cell table:style-name="C1" office:value-type="float" office:value="1"/><table:table-cell table:style-name="C1" office:value-type="float" office:value="2"/></table:table-row><table:table-row><table:table-cell table:style-name="C1" office:value-type="float" office:value="3"/></table:table-row></table:table>"#,
        );
        let (book, _) = parse(&data).unwrap();
        let sheet = &book.sheets[0];
        assert_eq!(
            sheet.cell(1, 0).unwrap().number_format.as_deref(),
            Some("$#,##0.00")
        );
        assert_eq!(
            book.import_notes,
            vec!["X!A1: currency symbol not stored in the file; assumed $".to_string()]
        );
    }

    #[test]
    fn formulas_are_read_into_engine_syntax_with_their_cached_value() {
        let data = package(
            "",
            r#"<table:table table:name="F"><table:table-row><table:table-cell office:value-type="float" office:value="3"/><table:table-cell table:formula="of:=SUM([.A1:.A1];[$Other.B2])" office:value-type="float" office:value="3"><text:p>3</text:p></table:table-cell></table:table-row></table:table>"#,
        );
        let (book, _) = parse(&data).unwrap();
        let cell = book.sheets[0].cell(0, 1).unwrap();
        assert_eq!(cell.formula.as_deref(), Some("SUM(A1:A1,Other!B2)"));
        assert_eq!(cell.value, Value::Number(3.0));
    }

    /// The view settings LibreOffice wrote for `Data` with one frozen column and
    /// two frozen rows, and `Rows Only` with one frozen row. Trimmed to the items
    /// the reader acts on. `Stale` has a position under a split that is off, and
    /// `Movable` a movable column split beside a fixed row split.
    const LIBREOFFICE_VIEW: &str = r#"<?xml version="1.0" encoding="UTF-8"?><office:document-settings xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:ooo="http://openoffice.org/2004/office" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:config="urn:oasis:names:tc:opendocument:xmlns:config:1.0" office:version="1.4"><office:settings><config:config-item-set config:name="ooo:view-settings"><config:config-item config:name="VisibleAreaTop" config:type="int">0</config:config-item><config:config-item-map-indexed config:name="Views"><config:config-item-map-entry><config:config-item config:name="ViewId" config:type="string">view1</config:config-item><config:config-item-map-named config:name="Tables"><config:config-item-map-entry config:name="Data"><config:config-item config:name="CursorPositionX" config:type="int">0</config:config-item><config:config-item config:name="HorizontalSplitMode" config:type="short">2</config:config-item><config:config-item config:name="VerticalSplitMode" config:type="short">2</config:config-item><config:config-item config:name="HorizontalSplitPosition" config:type="int">1</config:config-item><config:config-item config:name="VerticalSplitPosition" config:type="int">2</config:config-item><config:config-item config:name="ActiveSplitRange" config:type="short">3</config:config-item><config:config-item config:name="PositionRight" config:type="int">1</config:config-item><config:config-item config:name="PositionBottom" config:type="int">2</config:config-item></config:config-item-map-entry><config:config-item-map-entry config:name="Plain"><config:config-item config:name="ActiveSplitRange" config:type="short">2</config:config-item><config:config-item config:name="PositionRight" config:type="int">0</config:config-item></config:config-item-map-entry><config:config-item-map-entry config:name="Rows Only"><config:config-item config:name="HorizontalSplitMode" config:type="short">0</config:config-item><config:config-item config:name="VerticalSplitMode" config:type="short">2</config:config-item><config:config-item config:name="HorizontalSplitPosition" config:type="int">0</config:config-item><config:config-item config:name="VerticalSplitPosition" config:type="int">1</config:config-item></config:config-item-map-entry><config:config-item-map-entry config:name="Stale"><config:config-item config:name="HorizontalSplitMode" config:type="short">0</config:config-item><config:config-item config:name="HorizontalSplitPosition" config:type="int">36</config:config-item><config:config-item config:name="VerticalSplitMode" config:type="short">0</config:config-item><config:config-item config:name="VerticalSplitPosition" config:type="int">5</config:config-item></config:config-item-map-entry><config:config-item-map-entry config:name="Movable"><config:config-item config:name="HorizontalSplitMode" config:type="short">1</config:config-item><config:config-item config:name="HorizontalSplitPosition" config:type="int">30</config:config-item><config:config-item config:name="VerticalSplitMode" config:type="short">2</config:config-item><config:config-item config:name="VerticalSplitPosition" config:type="int">4</config:config-item></config:config-item-map-entry></config:config-item-map-named><config:config-item config:name="ActiveTable" config:type="string">Rows Only</config:config-item></config:config-item-map-entry></config:config-item-map-indexed></config:config-item-set></office:settings></office:document-settings>"#;

    /// One worksheet's entry in a view, with its fixed-split items as given.
    fn table(name: &str, h_mode: &str, h_pos: &str, v_mode: &str, v_pos: &str) -> String {
        format!(
            r#"<config:config-item-map-entry config:name="{name}"><config:config-item config:name="HorizontalSplitMode" config:type="short">{h_mode}</config:config-item><config:config-item config:name="HorizontalSplitPosition" config:type="int">{h_pos}</config:config-item><config:config-item config:name="VerticalSplitMode" config:type="short">{v_mode}</config:config-item><config:config-item config:name="VerticalSplitPosition" config:type="int">{v_pos}</config:config-item></config:config-item-map-entry>"#
        )
    }

    /// A `settings.xml` with one view per list of worksheet entries.
    fn views(views: &[Vec<String>]) -> String {
        let entries: String = views
            .iter()
            .map(|tables| {
                format!(
                    r#"<config:config-item-map-entry><config:config-item-map-named config:name="Tables">{}</config:config-item-map-named></config:config-item-map-entry>"#,
                    tables.concat()
                )
            })
            .collect();
        format!(
            r#"<office:document-settings xmlns:office="{office}" xmlns:config="{config}" office:version="1.3"><office:settings><config:config-item-set config:name="ooo:view-settings"><config:config-item-map-indexed config:name="Views">{entries}</config:config-item-map-indexed></config:config-item-set></office:settings></office:document-settings>"#,
            office = ns::ODF_OFFICE,
            config = ODF_CONFIG,
        )
    }

    #[test]
    fn frozen_panes_are_read_from_libreoffice_settings() {
        let names = ["Data", "Plain", "Rows Only", "Stale", "Movable", "Absent"];
        let panes = frozen_panes(LIBREOFFICE_VIEW.as_bytes(), &names).unwrap();
        assert_eq!(panes.get("Data"), Some(&(2, 1)), "one column and two rows");
        assert_eq!(panes.get("Rows Only"), Some(&(1, 0)), "rows only");
        assert!(!panes.contains_key("Plain"), "no split is no pane");
        assert!(
            !panes.contains_key("Stale"),
            "a stale position under a split that is off"
        );
        assert_eq!(
            panes.get("Movable"),
            Some(&(4, 0)),
            "the movable column split is ignored, the fixed row split is not"
        );
        assert!(!panes.contains_key("Absent"), "a worksheet with no entry");
        assert_eq!(panes.len(), 3);
    }

    #[test]
    fn a_frozen_pane_in_settings_is_applied_to_its_worksheet() {
        let data = package_with_settings(
            "",
            r#"<table:table table:name="Data"><table:table-row><table:table-cell office:value-type="float" office:value="1"/></table:table-row></table:table><table:table table:name="Rows Only"/><table:table table:name="Plain"/>"#,
            Some(LIBREOFFICE_VIEW),
        );
        let (book, _) = parse(&data).unwrap();
        let frozen: Vec<_> = book.sheets.iter().map(|s| s.frozen).collect();
        assert_eq!(frozen, vec![Some((2, 1)), Some((1, 0)), None]);
    }

    #[test]
    fn libreoffice_defaults_and_empty_forms_are_accepted_and_the_rest_refused() {
        let sheet = r#"<table:table table:name="Data"><office:forms/><table:table-row><table:table-cell office:value-type="float" office:value="1"/></table:table-row></table:table>"#;
        let calc = r#"<table:calculation-settings table:case-sensitive="false" table:automatic-find-labels="false" table:use-regular-expressions="false" table:use-wildcards="true" table:null-year="1950"/>"#;
        let (book, _) = parse(&package("", &format!("{calc}{sheet}"))).unwrap();
        assert_eq!(book.sheets[0].cell(0, 0).unwrap().value, Value::Number(1.0));

        let changed = r#"<table:calculation-settings table:use-wildcards="false"/>"#;
        assert!(
            parse(&package("", &format!("{changed}{sheet}"))).is_err(),
            "changed calculation"
        );
        // Whole-cell matching is LibreOffice's default; iteration changes the results of
        // circular formulas, so it is refused.
        let whole_cell = r#"<table:calculation-settings table:search-criteria-must-apply-to-whole-cell="true"/>"#;
        assert!(parse(&package("", &format!("{whole_cell}{sheet}"))).is_ok());
        let iterate = r#"<table:calculation-settings><table:iteration table:maximum-difference="0.0001"/></table:calculation-settings>"#;
        assert!(
            parse(&package("", &format!("{iterate}{sheet}"))).is_err(),
            "iteration"
        );
        let controls = r#"<table:table table:name="Data"><office:forms><form:form/></office:forms></table:table>"#;
        assert!(parse(&package("", controls)).is_err(), "form controls");
    }

    #[test]
    fn each_search_and_case_setting_is_accepted_only_at_the_value_the_engine_computes_with() {
        // The engine matches text whole-cell, ignoring case, with wildcards and no
        // regular expressions. Each of these flips one of those, so each would
        // make a formula evaluate differently from its stored result. They are
        // refused, not dropped.
        let sheet = r#"<table:table table:name="Data"><office:forms/><table:table-row><table:table-cell office:value-type="float" office:value="1"/></table:table-row></table:table>"#;
        for changed in [
            r#"table:case-sensitive="true""#,
            r#"table:use-wildcards="false""#,
            r#"table:use-regular-expressions="true""#,
            r#"table:search-criteria-must-apply-to-whole-cell="false""#,
            r#"table:automatic-find-labels="true""#,
            r#"table:null-year="1900""#,
        ] {
            let calc = format!("<table:calculation-settings {changed}/>");
            assert!(
                parse(&package("", &format!("{calc}{sheet}"))).is_err(),
                "{changed} must be refused"
            );
        }
        // The values the engine computes with are accepted, together.
        let accepted = r#"<table:calculation-settings table:case-sensitive="false" table:automatic-find-labels="false" table:use-regular-expressions="false" table:use-wildcards="true" table:search-criteria-must-apply-to-whole-cell="true" table:null-year="1950"/>"#;
        assert!(parse(&package("", &format!("{accepted}{sheet}"))).is_ok());
    }

    #[test]
    fn settings_with_agreeing_views_are_read_and_disagreeing_ones_are_refused() {
        let frozen = |settings: String| frozen_panes(settings.as_bytes(), &["Data"]);
        let fixed = table("Data", "2", "1", "2", "2");
        let unfrozen = table("Data", "0", "0", "0", "0");
        let agree = views(&[vec![fixed.clone()], vec![fixed.clone()]]);
        assert_eq!(frozen(agree).unwrap().get("Data"), Some(&(2, 1)));
        assert!(frozen(views(&[vec![fixed.clone()], vec![unfrozen.clone()]])).is_err());
        assert!(
            frozen(views(&[vec![fixed], vec![]])).is_err(),
            "a view with no entry"
        );
    }

    #[test]
    fn a_fixed_split_with_a_bad_position_is_refused() {
        let frozen = |settings: String| frozen_panes(settings.as_bytes(), &["Data"]);
        assert!(
            frozen(views(&[vec![table("Data", "2", "", "0", "0")]])).is_err(),
            "no column position"
        );
        assert!(
            frozen(views(&[vec![table("Data", "2", "x", "0", "0")]])).is_err(),
            "not a number"
        );
        assert!(
            frozen(views(&[vec![table("Data", "2", "16385", "0", "0")]])).is_err(),
            "past the column bound"
        );
        assert!(
            frozen(views(&[vec![table("Data", "0", "", "2", "1048577")]])).is_err(),
            "past the row bound"
        );
        // The same bad position under a split that is off is ignored.
        assert!(
            frozen(views(&[vec![table("Data", "0", "x", "0", "")]]))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn unsupported_and_expanding_content_is_refused() {
        for cell in [
            r#"<table:table-cell office:value-type="float" office:value="NaN"/>"#,
            r#"<table:table-cell table:formula="oooc:=1+2" office:value-type="float" office:value="3"/>"#,
            r#"<table:table-cell table:style-name="Unknown"/>"#,
            r#"<table:table-cell table:number-columns-repeated="0"/>"#,
            r#"<table:table-cell table:number-matrix-columns-spanned="2"/>"#,
            r#"<table:table-cell office:value-type="date" office:date-value="2026-01-01"/>"#,
            r#"<table:table-cell><text:p>partial<text:a xlink:href="https://example.com">link</text:a></text:p></table:table-cell>"#,
        ] {
            let data = package(
                "",
                &format!(
                    "<table:table table:name=\"Test\"><table:table-row>{cell}</table:table-row></table:table>"
                ),
            );
            assert!(parse(&data).is_err(), "{cell}");
        }
        let data = package(
            "",
            r#"<table:table table:name="Repeat"><table:table-row table:number-rows-repeated="1048576"><table:table-cell office:value-type="string" office:string-value="large"/></table:table-row></table:table>"#,
        );
        assert!(parse(&data).is_err());
        let truncated =
            crate::container::zip_write::write(&[("content.xml".into(), b"<root/>".to_vec())])
                .unwrap();
        assert!(parse(&truncated).is_err());
    }
}
