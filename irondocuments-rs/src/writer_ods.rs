// SPDX-License-Identifier: AGPL-3.0-or-later
//! Conservative literal-cell OpenDocument spreadsheet output.
use crate::{
    PdfError,
    cell_style::{BorderStyle, Color, Fill, HAlign, Script, Side, Style, Underline, VAlign},
    sheet::{CM_PER_CHAR_UNIT, CM_PER_POINT, Sheet, Value, Workbook},
    sheet_edit::{MAX_COLUMNS, MAX_ROWS},
};
use std::collections::HashSet;

/// Indent levels are written as this many points each, which is what the reader
/// divides by (LibreOffice's Excel-compatible width of one level).
const POINTS_PER_INDENT_LEVEL: f64 = 7.5;

/// The last column of a worksheet, which bounds the column declarations.
const LAST_COLUMN_COUNT: u32 = 16_384;

/// The name of the automatic cell style for a look and, optionally, the data style
/// (the number format's index) of the same cell. A look without a format is `X{xf}`.
fn look_style_name(xf: u32, format: Option<usize>) -> String {
    match format {
        None => format!("X{xf}"),
        Some(index) => format!("X{xf}F{index}"),
    }
}

/// Records that a look, with its data style, needs an automatic style. Each pair is
/// listed once, in first-use order, so the output is the same for the same workbook.
fn note_look(
    looks: &mut Vec<(u32, Option<usize>)>,
    ids: &mut HashSet<(u32, Option<usize>)>,
    xf: u32,
    format: Option<usize>,
) {
    if xf != 0 && ids.insert((xf, format)) {
        looks.push((xf, format));
    }
}

/// The automatic text style of a superscript or subscript span, if the script has one.
fn script_span(script: Script) -> Option<&'static str> {
    match script {
        Script::Baseline => None,
        Script::Superscript => Some("TSuper"),
        Script::Subscript => Some("TSub"),
    }
}

/// ` table:style-name="X{xf}"` for a look, or nothing for the default look.
fn look_attribute(xf: u32) -> String {
    match xf {
        0 => String::new(),
        xf => format!(" table:style-name=\"{}\"", look_style_name(xf, None)),
    }
}

/// An ODF `#rrggbb` colour. The automatic colour is `None`; an indexed colour is
/// its palette entry (the default palette, which is what a file without its own
/// palette means). The model keeps an indexed colour's index, so it is resolved here.
fn odf_colour(color: Color) -> Option<String> {
    let rgb = match color {
        Color::Auto => return None,
        Color::Rgb(rgb) | Color::Theme { rgb, .. } => rgb,
        Color::Indexed(index) => crate::formats::ooxml::xlsx::INDEXED_COLOURS
            .get(usize::from(index))
            .map(|hex| crate::formats::ooxml::xlsx::constant_rgb(hex))?,
    };
    Some(format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]))
}

/// The background colour of a fill. A pattern other than solid is written as its
/// foreground colour, solid: ODF has no pattern fills, so the pattern is not kept.
fn odf_background(fill: &Fill) -> Option<String> {
    match fill.pattern {
        0 => None,
        _ => odf_colour(fill.fg),
    }
}

/// One border edge as ODF writes it, `width style colour`. Styles ODF has no word
/// for are written as the nearest one (see the design document, section 6.7).
fn odf_side(side: &Side) -> String {
    let (width, kind) = match side.style {
        BorderStyle::None => return "none".into(),
        BorderStyle::Hair => ("0.1pt", "solid"),
        BorderStyle::Thin => ("0.75pt", "solid"),
        BorderStyle::Medium => ("1.5pt", "solid"),
        BorderStyle::Thick => ("2.5pt", "solid"),
        BorderStyle::Double => ("0.75pt", "double"),
        BorderStyle::Dotted | BorderStyle::DashDotDot => ("0.75pt", "dotted"),
        BorderStyle::Dashed | BorderStyle::DashDot | BorderStyle::SlantDashDot => {
            ("0.75pt", "dashed")
        }
        BorderStyle::MediumDashed | BorderStyle::MediumDashDot | BorderStyle::MediumDashDotDot => {
            ("1.5pt", "dashed")
        }
    };
    match odf_colour(side.color) {
        Some(colour) => format!("{width} {kind} {colour}"),
        None => format!("{width} {kind}"),
    }
}

/// The attributes of one `style:table-cell-properties` element for a look: fill,
/// borders, vertical alignment, wrapping and rotation.
fn cell_properties(style: &Style) -> String {
    let mut out = String::new();
    if let Some(colour) = odf_background(&style.fill) {
        out.push_str(&format!(" fo:background-color=\"{colour}\""));
    }
    let edges = [
        ("fo:border-left", &style.border.left),
        ("fo:border-right", &style.border.right),
        ("fo:border-top", &style.border.top),
        ("fo:border-bottom", &style.border.bottom),
    ];
    for (name, side) in edges {
        if side.style != BorderStyle::None {
            out.push_str(&format!(" {name}=\"{}\"", odf_side(side)));
        }
    }
    match style.align.vertical {
        VAlign::Top => out.push_str(" style:vertical-align=\"top\""),
        VAlign::Center => out.push_str(" style:vertical-align=\"middle\""),
        // Bottom is the default. Justify and distributed have no ODF word: not written.
        VAlign::Bottom | VAlign::Justify | VAlign::Distributed => {}
    }
    if style.align.wrap {
        out.push_str(" fo:wrap-option=\"wrap\"");
    }
    // ODF counts degrees anticlockwise; 91 to 180 clockwise is 450 minus the angle.
    // 255 (stacked text) has no ODF form and is not written.
    match style.align.rotation {
        1..=90 => out.push_str(&format!(
            " style:rotation-angle=\"{}\"",
            style.align.rotation
        )),
        91..=180 => out.push_str(&format!(
            " style:rotation-angle=\"{}\"",
            450 - u32::from(style.align.rotation)
        )),
        _ => {}
    }
    out
}

/// The attributes of one `style:paragraph-properties` element: horizontal alignment
/// and the indent, which the reader takes from the paragraph's margin.
fn paragraph_properties(style: &Style) -> String {
    let mut out = String::new();
    let align = match style.align.horizontal {
        HAlign::Left => Some("start"),
        HAlign::Right => Some("end"),
        HAlign::Center | HAlign::CenterContinuous => Some("center"),
        HAlign::Justify | HAlign::Distributed => Some("justify"),
        // General and fill have no ODF alignment of their own; not written.
        HAlign::General | HAlign::Fill => None,
    };
    if let Some(align) = align {
        out.push_str(&format!(
            " style:text-align-source=\"fix\" fo:text-align=\"{align}\""
        ));
    }
    if style.align.indent > 0 {
        out.push_str(&format!(
            " fo:margin-left=\"{}pt\"",
            f64::from(style.align.indent) * POINTS_PER_INDENT_LEVEL
        ));
    }
    out
}

/// The attributes of one `style:text-properties` element: the font.
fn text_properties(style: &Style) -> Result<String, PdfError> {
    let font = &style.font;
    let mut out = String::new();
    if let Some(name) = &font.name {
        out.push_str(&format!(" style:font-name=\"{}\"", escaped(name)?));
    }
    if font.size > 0 {
        out.push_str(&format!(
            " fo:font-size=\"{}pt\"",
            f64::from(font.size) / 100.0
        ));
    }
    if font.bold {
        out.push_str(" fo:font-weight=\"bold\"");
    }
    if font.italic {
        out.push_str(" fo:font-style=\"italic\"");
    }
    match font.underline {
        Underline::None => {}
        Underline::Single => out.push_str(
            " style:text-underline-style=\"solid\" style:text-underline-width=\"auto\" style:text-underline-color=\"font-color\"",
        ),
        Underline::Double => out.push_str(
            " style:text-underline-style=\"solid\" style:text-underline-type=\"double\" style:text-underline-width=\"auto\" style:text-underline-color=\"font-color\"",
        ),
    }
    if font.strike {
        out.push_str(" style:text-line-through-style=\"solid\"");
    }
    if let Some(colour) = odf_colour(font.color) {
        out.push_str(&format!(" fo:color=\"{colour}\""));
    }
    match font.script {
        Script::Baseline => {}
        Script::Superscript => out.push_str(" style:text-position=\"super 58%\""),
        Script::Subscript => out.push_str(" style:text-position=\"sub 58%\""),
    }
    Ok(out)
}

/// One automatic `table-cell` style for a look, with its data style when it has a
/// number format. It has no parent: ODF then starts from the default cell style,
/// and every property the look states is written here.
fn look_style(name: &str, style: &Style, data_style: Option<usize>) -> Result<String, PdfError> {
    let data = data_style.map_or(String::new(), |index| {
        format!(" style:data-style-name=\"N{index}\"")
    });
    let mut out = format!("<style:style style:name=\"{name}\" style:family=\"table-cell\"{data}>");
    let cell = cell_properties(style);
    if !cell.is_empty() {
        out.push_str(&format!("<style:table-cell-properties{cell}/>"));
    }
    let text = text_properties(style)?;
    if !text.is_empty() {
        out.push_str(&format!("<style:text-properties{text}/>"));
    }
    let paragraph = paragraph_properties(style);
    if !paragraph.is_empty() {
        out.push_str(&format!("<style:paragraph-properties{paragraph}/>"));
    }
    out.push_str("</style:style>");
    Ok(out)
}

const MIME: &str = "application/vnd.oasis.opendocument.spreadsheet";
fn escaped(text: &str) -> Result<String, PdfError> {
    if text.chars().any(|c| {
        !(matches!(c, '\t' | '\n' | '\r')
            || ('\u{20}'..='\u{d7ff}').contains(&c)
            || ('\u{e000}'..='\u{fffd}').contains(&c)
            || ('\u{10000}'..='\u{10ffff}').contains(&c))
    }) {
        return Err(PdfError::ExportError(
            "ODS text contains invalid XML characters".into(),
        ));
    }
    Ok(text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
        .replace('\t', "&#9;")
        .replace('\n', "&#10;")
        .replace('\r', "&#13;"))
}
fn paragraph(text: &str) -> Result<String, PdfError> {
    let mut result = String::new();
    for c in text.chars() {
        match c {
            ' ' => result.push_str("<text:s/>"),
            '\t' => result.push_str("<text:tab/>"),
            '\n' => result.push_str("<text:line-break/>"),
            _ => result.push_str(&escaped(&c.to_string())?),
        }
    }
    Ok(result)
}

/// The Excel-style code a cell's number format is written from. A `builtin:N` id is
/// the code of its built-in format; an id with no code here is refused by name, since
/// its meaning depends on the locale the workbook was written in.
fn ods_format_code(format: &str) -> Result<String, String> {
    let Some(id) = format.strip_prefix("builtin:") else {
        return Ok(format.to_string());
    };
    id.parse::<u32>()
        .ok()
        .and_then(crate::formats::builtin_format_code)
        .map(str::to_string)
        .ok_or_else(|| {
            format!("ODS number format '{format}' is refused: built-in format {id} is locale-specific and has no code here")
        })
}

/// The OpenDocument length for a column width in character units, as `X.XXXcm`.
fn column_length(width: f64) -> String {
    format!("{:.3}cm", width * CM_PER_CHAR_UNIT)
}
/// The OpenDocument length for a row height in points, as centimetres. Written in
/// full precision, so that the height reads back as the same number.
fn row_length(height: f64) -> String {
    format!("{}cm", height * CM_PER_POINT)
}

/// The frozen pane of a worksheet as `(rows, columns)`, when it freezes anything.
fn pane(sheet: &Sheet) -> Option<(u32, u32)> {
    sheet
        .frozen
        .filter(|(rows, columns)| *rows > 0 || *columns > 0)
}

/// The `settings.xml` that carries frozen panes, as LibreOffice writes them: one
/// view, whose tables give each worksheet's fixed splits. A fixed split is mode 2,
/// with the frozen counts as its positions, and the unfrozen position the same
/// (the panes are not scrolled). `None` when no worksheet has a frozen pane.
fn view_settings(workbook: &Workbook) -> Result<Option<String>, PdfError> {
    if workbook.sheets.iter().all(|sheet| pane(sheet).is_none()) {
        return Ok(None);
    }
    let mut tables = String::new();
    for sheet in &workbook.sheets {
        let (rows, columns) = pane(sheet).unwrap_or((0, 0));
        let mode = |frozen: u32| if frozen > 0 { 2 } else { 0 };
        // The pane the cursor is in: bottom-right when both are frozen, as LibreOffice does.
        let active = match (columns > 0, rows > 0) {
            (true, true) => 3,
            (false, true) => 2,
            (true, false) => 1,
            (false, false) => 2,
        };
        tables.push_str(&format!(
            "<config:config-item-map-entry config:name=\"{name}\"><config:config-item config:name=\"HorizontalSplitMode\" config:type=\"short\">{hm}</config:config-item><config:config-item config:name=\"VerticalSplitMode\" config:type=\"short\">{vm}</config:config-item><config:config-item config:name=\"HorizontalSplitPosition\" config:type=\"int\">{columns}</config:config-item><config:config-item config:name=\"VerticalSplitPosition\" config:type=\"int\">{rows}</config:config-item><config:config-item config:name=\"ActiveSplitRange\" config:type=\"short\">{active}</config:config-item><config:config-item config:name=\"PositionLeft\" config:type=\"int\">0</config:config-item><config:config-item config:name=\"PositionRight\" config:type=\"int\">{columns}</config:config-item><config:config-item config:name=\"PositionTop\" config:type=\"int\">0</config:config-item><config:config-item config:name=\"PositionBottom\" config:type=\"int\">{rows}</config:config-item></config:config-item-map-entry>",
            name = escaped(&sheet.name)?,
            hm = mode(columns),
            vm = mode(rows),
        ));
    }
    // The first visible worksheet is the one the view opens on; the workbook has one.
    let active = workbook
        .sheets
        .iter()
        .find(|sheet| !sheet.hidden)
        .map_or("", |sheet| sheet.name.as_str());
    Ok(Some(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><office:document-settings xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" xmlns:ooo=\"http://openoffice.org/2004/office\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" xmlns:config=\"urn:oasis:names:tc:opendocument:xmlns:config:1.0\" office:version=\"1.3\"><office:settings><config:config-item-set config:name=\"ooo:view-settings\"><config:config-item-map-indexed config:name=\"Views\"><config:config-item-map-entry><config:config-item config:name=\"ViewId\" config:type=\"string\">view1</config:config-item><config:config-item-map-named config:name=\"Tables\">{tables}</config:config-item-map-named><config:config-item config:name=\"ActiveTable\" config:type=\"string\">{active}</config:config-item></config:config-item-map-entry></config:config-item-map-indexed></config:config-item-set></office:settings></office:document-settings>",
        active = escaped(active)?,
    )))
}

/// One `table:named-expressions` element holding `names`, as expressions in ODF
/// formula syntax. The base address anchors relative references: it is the A1 of
/// `base_sheet`, the scope of the names or, for workbook names, the first sheet.
fn named_expressions(
    body: &mut String,
    names: &[&crate::sheet::DefinedName],
    base_sheet: &str,
) -> Result<(), PdfError> {
    let base =
        if base_sheet.chars().all(|c| c.is_alphanumeric() || c == '_') && !base_sheet.is_empty() {
            format!("${base_sheet}.$A$1")
        } else {
            format!("$'{}'.$A$1", base_sheet.replace('\'', "''"))
        };
    body.push_str("<table:named-expressions>");
    for name in names {
        body.push_str(&format!(
            "<table:named-expression table:name=\"{}\" table:expression=\"{}\" table:base-cell-address=\"{}\"/>",
            escaped(&name.name)?,
            escaped(&crate::odf_formula::to_odf(&name.refers_to))?,
            escaped(&base)?
        ));
    }
    body.push_str("</table:named-expressions>");
    Ok(())
}

/// Writes literals, visibility, column widths, row heights and frozen panes. Unsupported fields are refused before packaging.
pub fn ods(workbook: &Workbook) -> Result<Vec<u8>, PdfError> {
    let fail = |why: &str| PdfError::ExportError(why.into());
    if workbook.sheets.is_empty() || workbook.sheets.iter().all(|s| s.hidden) {
        return Err(fail("ODS requires a visible worksheet"));
    }
    if workbook
        .defined_names
        .iter()
        .any(|n| n.sheet.is_some_and(|s| s as usize >= workbook.sheets.len()))
    {
        return Err(fail("a defined name is scoped to a missing sheet"));
    }
    if workbook
        .defined_names
        .iter()
        .any(|n| n.name.trim().is_empty())
    {
        return Err(fail("a defined name is empty"));
    }
    if workbook.sheets.len() > 128 {
        return Err(fail("ODS writer supports at most 128 sheets"));
    }
    // Each distinct format code, parsed into the pieces its data style is made of.
    let mut formats = Vec::<Vec<crate::formats::odf::numbers::Section>>::new();
    let mut format_index = std::collections::HashMap::<String, usize>::new();
    // A formula with no number format of its own gets an explicit General style when
    // the workbook needs one. Without it LibreOffice gives the formula the format of the
    // cells it refers to (a percentage of a percentage), which the original never showed.
    let mut uses_general = false;
    let mut column_styles = Vec::<String>::new();
    let mut row_styles = Vec::<String>::new();
    let mut text_bytes = 0usize;
    let mut positions = 0u64;
    let mut names = std::collections::HashSet::new();
    let mut extents = Vec::new();
    let mut merge_maps = Vec::new();
    // The looks that need an automatic style: each cell look with its number format
    // (as its index), and each look a row or column default gives.
    let mut looks = Vec::<(u32, Option<usize>)>::new();
    let mut look_ids = HashSet::<(u32, Option<usize>)>::new();
    for sheet in &workbook.sheets {
        for run in sheet.row_styles.iter().chain(&sheet.column_styles) {
            note_look(&mut looks, &mut look_ids, run.xf, None);
        }
        if sheet.name.trim().is_empty() || !names.insert(sheet.name.to_lowercase()) {
            return Err(fail("invalid or duplicate ODS worksheet name"));
        }
        text_bytes = text_bytes.saturating_add(sheet.name.len());
        if text_bytes > 4 * 1024 * 1024 {
            return Err(fail("ODS text budget exceeds 4 MiB"));
        }
        escaped(&sheet.name)?;
        if sheet
            .frozen
            .is_some_and(|(rows, columns)| rows > MAX_ROWS || columns > MAX_COLUMNS)
        {
            return Err(fail("ODS frozen pane is outside worksheet bounds"));
        }
        if sheet
            .column_widths
            .iter()
            .any(|w| !w.is_finite() || *w < 0.0)
        {
            return Err(fail("invalid ODS column width"));
        }
        if sheet.column_widths.len() > 16_384 {
            return Err(fail("ODS column widths exceed 16384 columns"));
        }
        // A width of zero means no width was stated, so it gets no style.
        for width in sheet.column_widths.iter().copied().filter(|w| *w > 0.0) {
            let length = column_length(width);
            if !column_styles.contains(&length) {
                column_styles.push(length);
            }
        }
        if !sheet.cells.is_strictly_sorted() {
            return Err(fail("ODS cells must be unique and sorted"));
        }
        if sheet
            .cells
            .iter()
            .any(|cell| cell.row >= 4096 || cell.column >= 1024)
        {
            return Err(fail("ODS cell exceeds literal writer bounds"));
        }
        let merge_map = crate::ods_merges::positions(sheet)?;
        let (mut rows, mut columns) = sheet.extent();
        // A styled cell with no content is written too, so it extends the grid. Unstyled
        // empty cells do not, as before, which keeps an unstyled workbook's output the same.
        for cell in sheet.cells.iter().filter(|cell| cell.style != 0) {
            rows = rows.max(cell.row.saturating_add(1));
            columns = columns.max(cell.column.saturating_add(1));
        }
        for m in &sheet.merges {
            rows = rows.max(m.last_row + 1);
            columns = columns.max(m.last_column + 1);
        }
        for &row in &sheet.hidden_rows {
            rows = rows.max(row.saturating_add(1));
        }
        for &column in &sheet.hidden_columns {
            columns = columns.max(column.saturating_add(1));
        }
        if sheet.row_heights.iter().any(|h| !h.is_finite() || *h < 0.0) {
            return Err(fail("invalid ODS row height"));
        }
        // A stated height keeps its row in the grid even when the row holds no cell.
        if let Some(last) = sheet.row_heights.iter().rposition(|h| *h > 0.0) {
            rows = rows.max(u32::try_from(last + 1).unwrap_or(u32::MAX));
        }
        rows = rows.max(1);
        columns = columns.max(1);
        if rows > 4096 || columns > 1024 || u64::from(rows) * u64::from(columns) > 250_000 {
            return Err(fail(
                "ODS literal writer is limited to 4096 rows, 1024 columns and 250000 grid positions per sheet",
            ));
        }
        // Bounded by the grid check above, so the styles collected here are few.
        // A height of zero is no height, and gets no style.
        for height in sheet.row_heights.iter().copied().filter(|h| *h > 0.0) {
            let length = row_length(height);
            if !row_styles.contains(&length) {
                row_styles.push(length);
            }
        }
        positions = positions.saturating_add(u64::from(rows) * u64::from(columns));
        if positions > 1_000_000 {
            return Err(fail("ODS writer exceeds one million total grid positions"));
        }
        for cell in &sheet.cells {
            if cell.number_format.is_none() && cell.formula.is_some() {
                uses_general = true;
            }
            if let Some(format) = &cell.number_format
                && !format_index.contains_key(format)
            {
                let code = ods_format_code(format).map_err(|why| fail(&why))?;
                let sections =
                    crate::formats::odf::numbers::parse_sections(&code).map_err(|why| {
                        fail(&format!("ODS number format '{format}' is refused: {why}"))
                    })?;
                format_index.insert(format.clone(), formats.len());
                formats.push(sections);
            }
            if cell.style != 0 {
                if workbook.style_at(cell.style).is_none() {
                    return Err(fail("a cell names a style the workbook does not hold"));
                }
                let format = cell
                    .number_format
                    .as_ref()
                    .and_then(|format| format_index.get(format).copied());
                note_look(&mut looks, &mut look_ids, cell.style, format);
            }
            if matches!(cell.value,Value::Number(n) if !n.is_finite()) {
                return Err(fail("ODS literal writer requires finite numbers"));
            }
            if let Value::Text(text) = &cell.value {
                text_bytes = text_bytes.saturating_add(text.len());
                if text_bytes > 4 * 1024 * 1024 {
                    return Err(fail("ODS text budget exceeds 4 MiB"));
                }
                escaped(text)?;
            }
            if let Some(href) = &cell.href {
                text_bytes = text_bytes.saturating_add(href.len());
                if text_bytes > 4 * 1024 * 1024 {
                    return Err(fail("ODS text budget exceeds 4 MiB"));
                }
                escaped(href)?;
            }
        }
        if text_bytes > 4 * 1024 * 1024 {
            return Err(fail("ODS text budget exceeds 4 MiB"));
        }
        extents.push((rows, columns));
        merge_maps.push(merge_map);
    }
    // The calculation settings are written out, and they are the ones the
    // formula engine computes with: text comparison and the search criteria
    // ignore case, use wildcards and match whole cells, with no regular
    // expressions. A file that omits them is read by LibreOffice with its own
    // defaults (case-sensitive, regular expressions), where the same formulas
    // give different answers.
    let calc_settings = if workbook.date_1904 {
        "<table:calculation-settings table:case-sensitive=\"false\" table:automatic-find-labels=\"false\" table:use-regular-expressions=\"false\" table:use-wildcards=\"true\" table:search-criteria-must-apply-to-whole-cell=\"true\" table:null-year=\"1950\"><table:null-date table:date-value=\"1904-01-01\"/></table:calculation-settings>"
    } else {
        "<table:calculation-settings table:case-sensitive=\"false\" table:automatic-find-labels=\"false\" table:use-regular-expressions=\"false\" table:use-wildcards=\"true\" table:search-criteria-must-apply-to-whole-cell=\"true\" table:null-year=\"1950\"/>"
    };
    let mut body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" xmlns:number=\"urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" xmlns:of=\"urn:oasis:names:tc:opendocument:xmlns:of:1.2\" xmlns:calcext=\"urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0\" xmlns:loext=\"urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0\" office:version=\"1.3\"><office:automatic-styles><style:style style:name=\"HiddenSheet\" style:family=\"table\"><style:table-properties table:display=\"false\"/></style:style></office:automatic-styles><office:body><office:spreadsheet>{calc_settings}"
    );
    let mut number_styles = String::new();
    for (index, sections) in formats.iter().enumerate() {
        let data_style =
            crate::formats::odf::numbers::ods_sections_xml(&format!("N{index}"), sections)
                .map_err(|why| fail(&why))?;
        number_styles.push_str(&data_style);
        number_styles.push_str(&format!("<style:style style:name=\"C{index}\" style:family=\"table-cell\" style:data-style-name=\"N{index}\"/>"));
    }
    if uses_general {
        number_styles.push_str("");
        number_styles.push_str("<style:style style:name=\"CG\" style:family=\"table-cell\"/>");
    }
    for (index, length) in column_styles.iter().enumerate() {
        number_styles.push_str(&format!("<style:style style:name=\"co{index}\" style:family=\"table-column\"><style:table-column-properties style:column-width=\"{length}\"/></style:style>"));
    }
    // Not optimal: a stated height is kept, rather than recomputed from the content.
    for (index, length) in row_styles.iter().enumerate() {
        number_styles.push_str(&format!("<style:style style:name=\"ro{index}\" style:family=\"table-row\"><style:table-row-properties style:row-height=\"{length}\" style:use-optimal-row-height=\"false\"/></style:style>"));
    }
    // The looks of cells, and of row and column defaults. Only the looks in use are
    // written, so a workbook without looks has none of these.
    let mut scripts = HashSet::new();
    // The font faces the looks name, declared as ODF requires: LibreOffice does not bind a
    // `style:font-name` that no face declares.
    let mut faces = Vec::<String>::new();
    for &(xf, format) in &looks {
        let style = workbook
            .style_at(xf)
            .ok_or_else(|| fail("a cell style is not in the workbook's table"))?;
        scripts.insert(style.font.script);
        if let Some(name) = &style.font.name
            && !faces.contains(name)
        {
            faces.push(name.clone());
        }
        number_styles.push_str(&look_style(&look_style_name(xf, format), &style, format)?);
    }
    // The text styles of the superscript and subscript spans, for the looks that use them.
    for script in [Script::Superscript, Script::Subscript] {
        if let (true, Some(name)) = (scripts.contains(&script), script_span(script)) {
            let position = match script {
                Script::Subscript => "sub 58%",
                _ => "super 58%",
            };
            number_styles.push_str(&format!(
                "<style:style style:name=\"{name}\" style:family=\"text\"><style:text-properties style:text-position=\"{position}\"/></style:style>"
            ));
        }
    }
    body = body.replace(
        "</office:automatic-styles>",
        &format!("{number_styles}</office:automatic-styles>"),
    );
    if !faces.is_empty() {
        // Each face names its family in `svg:font-family`, which needs the SVG namespace.
        // The namespace is declared only here, so a workbook without fonts is unchanged.
        body = body.replacen(
            "xmlns:loext=",
            "xmlns:svg=\"urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0\" xmlns:loext=",
            1,
        );
        let mut decls = String::new();
        for face in &faces {
            let name = escaped(face)?;
            decls.push_str(&format!(
                "<style:font-face style:name=\"{name}\" svg:font-family=\"&apos;{name}&apos;\"/>"
            ));
        }
        body = body.replacen(
            "<office:automatic-styles>",
            &format!(
                "<office:font-face-decls>{decls}</office:font-face-decls><office:automatic-styles>"
            ),
            1,
        );
    }
    for (index, ((sheet, (rows, columns)), merge_map)) in workbook
        .sheets
        .iter()
        .zip(extents)
        .zip(merge_maps)
        .enumerate()
    {
        body.push_str(&format!(
            "<table:table table:name=\"{}\"{}>",
            escaped(&sheet.name)?,
            if sheet.hidden {
                " table:style-name=\"HiddenSheet\""
            } else {
                ""
            }
        ));
        // Adjacent columns that share a width and visibility become one repeated element.
        // A column's key: its width, whether it is hidden, and its default look.
        let column_key = |column: u32| {
            let width = sheet
                .column_widths
                .get(column as usize)
                .copied()
                .filter(|w| *w > 0.0)
                .map(column_length);
            (
                width,
                sheet.hidden_columns.contains(&column),
                sheet.column_style(column),
            )
        };
        // Widths past the grid are declared without cells, so they cost no grid positions.
        // So are column looks, which LibreOffice carries to the edge of the sheet.
        let run_end = sheet
            .column_styles
            .last()
            .map_or(0, |run| run.last.saturating_add(1));
        let table_columns = columns
            .max(u32::try_from(sheet.column_widths.len()).unwrap_or(u32::MAX))
            .max(run_end)
            .min(LAST_COLUMN_COUNT);
        let mut column = 0;
        while column < table_columns {
            let key = column_key(column);
            let mut end = column + 1;
            while end < table_columns && column_key(end) == key {
                end += 1;
            }
            let style = key
                .0
                .as_ref()
                .and_then(|length| column_styles.iter().position(|s| s == length))
                .map(|i| format!(" table:style-name=\"co{i}\""))
                .unwrap_or_default();
            let visibility = if key.1 {
                " table:visibility=\"collapse\""
            } else {
                ""
            };
            let default_look = match key.2 {
                0 => String::new(),
                xf => format!(
                    " table:default-cell-style-name=\"{}\"",
                    look_style_name(xf, None)
                ),
            };
            let repeat = if end - column > 1 {
                format!(" table:number-columns-repeated=\"{}\"", end - column)
            } else {
                String::new()
            };
            body.push_str(&format!(
                "<table:table-column{style}{visibility}{default_look}{repeat}/>"
            ));
            column = end;
        }
        let column_run_end = sheet
            .column_styles
            .last()
            .map_or(0, |run| run.last.saturating_add(1));
        for row in 0..rows {
            let mut attributes = String::new();
            let height = sheet
                .row_heights
                .get(row as usize)
                .copied()
                .filter(|h| *h > 0.0);
            if let Some(index) =
                height.and_then(|h| row_styles.iter().position(|s| *s == row_length(h)))
            {
                attributes.push_str(&format!(" table:style-name=\"ro{index}\""));
            }
            if sheet.hidden_rows.contains(&row) {
                attributes.push_str(" table:visibility=\"collapse\"");
            }
            if sheet.row_style(row) != 0 {
                attributes.push_str(&format!(
                    " table:default-cell-style-name=\"{}\"",
                    look_style_name(sheet.row_style(row), None)
                ));
            }
            body.push_str(&format!("<table:table-row{attributes}>"));
            // A row with a look states it in every column, since LibreOffice does not
            // take a row's default cell style for the cells the row does not store.
            // The cells of a row run to the last column a column look reaches, for the same
            // reason: LibreOffice does not apply a column default to a row that stores nothing.
            let end_column = match sheet.row_style(row) {
                0 => columns.max(column_run_end),
                _ => LAST_COLUMN_COUNT,
            };
            let mut column = 0;
            while column < end_column {
                let merge = merge_map.get(&(row, column)).map(|i| &sheet.merges[*i]);
                if merge.is_some_and(|m| (row, column) != (m.first_row, m.first_column)) {
                    body.push_str("<table:covered-table-cell/>");
                    column += 1;
                    continue;
                }
                let span = merge
                    .map(|m| {
                        format!(
                            " table:number-columns-spanned=\"{}\" table:number-rows-spanned=\"{}\"",
                            m.last_column - m.first_column + 1,
                            m.last_row - m.first_row + 1
                        )
                    })
                    .unwrap_or_default();
                if merge.is_some() && sheet.cell(row, column).is_none() {
                    // A merge whose top-left cell holds nothing still spans its cells.
                    let look = look_attribute(sheet.resolved_style(row, column));
                    body.push_str(&format!("<table:table-cell{look}{span}/>"));
                    column += 1;
                    continue;
                }
                let Some(cell) = sheet.cell(row, column) else {
                    // A position with no cell shows the look its row or column gives it.
                    // Runs of one look share an element; a position is one or the other.
                    let look = sheet.resolved_style(row, column);
                    let start = column;
                    column += 1;
                    while column < end_column
                        && sheet.cell(row, column).is_none()
                        && !merge_map.contains_key(&(row, column))
                        && sheet.resolved_style(row, column) == look
                    {
                        column += 1;
                    }
                    body.push_str(&format!(
                        "<table:table-cell{} table:number-columns-repeated=\"{}\"/>",
                        look_attribute(look),
                        column - start
                    ));
                    continue;
                };
                let attrs = match &cell.value {
                    Value::Empty => String::new(),
                    Value::Number(n) => {
                        format!(" office:value-type=\"float\" office:value=\"{n}\"")
                    }
                    Value::Bool(b) => {
                        format!(" office:value-type=\"boolean\" office:boolean-value=\"{b}\"")
                    }
                    Value::Text(t) => format!(
                        " office:value-type=\"string\" office:string-value=\"{}\"",
                        escaped(t)?
                    ),
                    // The error's name is the cell's text, as LibreOffice writes it.
                    Value::Error(_) => {
                        " office:value-type=\"string\" office:string-value=\"\" calcext:value-type=\"error\"".to_string()
                    }
                };
                let attrs = match &cell.formula {
                    Some(f) => {
                        let f = crate::calc::strip_implicit_intersection(f)
                            .map_err(|why| PdfError::ExportError(why.into()))?;
                        format!(
                            " table:formula=\"{}\"{attrs}",
                            escaped(&crate::odf_formula::to_odf(&f))?
                        )
                    }
                    None => attrs,
                };
                let style = match (&cell.number_format, &cell.formula) {
                    // A look names its own automatic style, with the cell's format.
                    _ if cell.style != 0 => {
                        let format = cell
                            .number_format
                            .as_ref()
                            .and_then(|format| format_index.get(format).copied());
                        format!(
                            " table:style-name=\"{}\"",
                            look_style_name(cell.style, format)
                        )
                    }
                    (Some(format), _) => format_index
                        .get(format)
                        .map(|i| format!(" table:style-name=\"C{i}\""))
                        .unwrap_or_default(),
                    (None, Some(_)) if uses_general => " table:style-name=\"CG\"".to_string(),
                    _ => String::new(),
                };
                body.push_str(&format!("<table:table-cell{attrs}{style}{span}><text:p>"));
                if let Some(href) = &cell.href {
                    body.push_str(&format!(
                        "<text:a xlink:type=\"simple\" xlink:href=\"{}\">",
                        escaped(href)?
                    ));
                }
                // LibreOffice takes a cell's script position from a span of its text, not from
                // the cell style, so the text is spanned when it has one. The cell style keeps
                // it too, which is what the reader takes.
                let text = paragraph(&cell.value.to_text())?;
                let span = match cell.style {
                    0 => None,
                    xf => workbook
                        .style_at(xf)
                        .and_then(|style| script_span(style.font.script)),
                };
                match span {
                    Some(name) if !text.is_empty() => {
                        body.push_str(&format!(
                            "<text:span text:style-name=\"{name}\">{text}</text:span>"
                        ));
                    }
                    _ => body.push_str(&text),
                }
                if cell.href.is_some() {
                    body.push_str("</text:a>");
                }
                body.push_str("</text:p></table:table-cell>");
                column += 1;
            }
            body.push_str("</table:table-row>");
            if body.len() > 64 * 1024 * 1024 {
                return Err(fail("ODS content exceeds 64 MiB"));
            }
        }
        // Rows past the grid that a row look reaches carry no cells: one empty row
        // element repeats each run of rows that share a look. The grid bound does not
        // count them, since they hold no positions.
        // A column look runs to the last row of the grid, so the tail reaches it when there
        // is one. Each run of rows is one element, so this costs the same at any height.
        let row_run_end = sheet
            .row_styles
            .last()
            .map_or(0, |run| run.last.saturating_add(1));
        let run_end = match column_run_end {
            0 => row_run_end,
            _ => row_run_end.max(MAX_ROWS),
        };
        let mut row = rows;
        while row < run_end {
            let look = sheet.row_style(row);
            let mut end = row + 1;
            while end < run_end && sheet.row_style(end) == look {
                end += 1;
            }
            match look {
                0 if column_run_end == 0 => body.push_str(&format!(
                    "<table:table-row table:number-rows-repeated=\"{}\"/>",
                    end - row
                )),
                0 => {
                    // Column looks are stated in each row, as the rows within the grid state them.
                    let mut cells = String::new();
                    let mut column = 0;
                    while column < column_run_end {
                        let look = sheet.column_style(column);
                        let mut next = column + 1;
                        while next < column_run_end && sheet.column_style(next) == look {
                            next += 1;
                        }
                        cells.push_str(&format!(
                            "<table:table-cell{} table:number-columns-repeated=\"{}\"/>",
                            look_attribute(look),
                            next - column
                        ));
                        column = next;
                    }
                    body.push_str(&format!(
                        "<table:table-row table:number-rows-repeated=\"{}\">{cells}</table:table-row>",
                        end - row
                    ));
                }
                xf => body.push_str(&format!(
                    "<table:table-row table:default-cell-style-name=\"{}\" table:number-rows-repeated=\"{}\"><table:table-cell{} table:number-columns-repeated=\"{LAST_COLUMN_COUNT}\"/></table:table-row>",
                    look_style_name(xf, None),
                    end - row,
                    look_attribute(xf)
                )),
            }
            row = end;
        }
        // Names scoped to this sheet sit inside its table, as LibreOffice writes them.
        let scoped: Vec<&crate::sheet::DefinedName> = workbook
            .defined_names
            .iter()
            .filter(|n| n.sheet == Some(index as u32))
            .collect();
        if !scoped.is_empty() {
            named_expressions(&mut body, &scoped, &sheet.name)?;
        }
        body.push_str("</table:table>");
    }
    // Workbook-scoped names. Their base is the first sheet's A1.
    let global: Vec<&crate::sheet::DefinedName> = workbook
        .defined_names
        .iter()
        .filter(|n| n.sheet.is_none())
        .collect();
    if !global.is_empty() {
        let first = workbook.sheets.first().map_or("", |s| s.name.as_str());
        named_expressions(&mut body, &global, first)?;
    }
    body.push_str("</office:spreadsheet></office:body></office:document-content>");
    let settings = view_settings(workbook)?;
    let settings_entry = if settings.is_some() {
        "<manifest:file-entry manifest:full-path=\"settings.xml\" manifest:media-type=\"text/xml\"/>"
    } else {
        ""
    };
    let manifest = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><manifest:manifest xmlns:manifest=\"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0\" manifest:version=\"1.3\"><manifest:file-entry manifest:full-path=\"/\" manifest:version=\"1.3\" manifest:media-type=\"{MIME}\"/><manifest:file-entry manifest:full-path=\"content.xml\" manifest:media-type=\"text/xml\"/>{settings_entry}</manifest:manifest>"
    );
    let mut parts: Vec<(String, Vec<u8>)> = vec![
        ("mimetype".into(), MIME.as_bytes().to_vec()),
        ("content.xml".into(), body.into_bytes()),
    ];
    if let Some(settings) = settings {
        parts.push(("settings.xml".into(), settings.into_bytes()));
    }
    parts.push(("META-INF/manifest.xml".into(), manifest.into_bytes()));
    crate::container::zip_write::write(&parts)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::{Cell, Sheet};
    #[test]
    fn literals_and_hidden_content_are_packaged_and_visible_readback_is_filtered() {
        let mut sheet = Sheet::new("Values & text");
        sheet.set(Cell::new(
            0,
            0,
            Value::Text("001  spaced\ttext\n<&>".into()),
        ));
        sheet.set(Cell::new(0, 1, Value::Number(4.5)));
        sheet.set(Cell::new(1, 0, Value::Bool(true)));
        sheet.set(Cell::new(0, 2, Value::Text("hidden column".into())));
        sheet.hidden_columns = vec![2];
        sheet.set(Cell::new(2, 0, Value::Text("hidden row".into())));
        sheet.hidden_rows = vec![2];
        let mut hidden = Sheet::new("Hidden");
        hidden.hidden = true;
        hidden.set(Cell::new(0, 0, Value::Text("hidden sheet".into())));
        let book = Workbook {
            sheets: vec![sheet, hidden],
            ..Default::default()
        };
        let bytes = ods(&book).unwrap();
        assert_eq!(&bytes[30..38], b"mimetype");
        assert_eq!(u16::from_le_bytes([bytes[8], bytes[9]]), 0);
        let doc = crate::document::Document::open(&bytes).unwrap();
        let text = doc.extract_text();
        assert!(text.contains("4.5"));
        assert!(text.contains("001"));
        assert!(!text.contains("hidden row"));
        assert!(!text.contains("hidden column"));
        assert!(!text.contains("hidden sheet"));
    }
    #[test]
    fn column_widths_and_visibility_round_trip_through_ods() {
        let mut sheet = Sheet::new("Widths");
        sheet.set(Cell::new(0, 6, Value::Number(1.0)));
        sheet.column_widths = vec![10.0, 0.0, 12.5, 12.5, 12.5];
        sheet.hidden_columns = vec![4];
        let book = Workbook {
            sheets: vec![sheet],
            ..Default::default()
        };
        let bytes = ods(&book).unwrap();
        let (read, _) = crate::formats::odf::workbook::parse(&bytes).unwrap();
        let sheet = &read.sheets[0];
        assert_eq!(sheet.column_widths.len(), 5);
        let want = [10.0, 0.0, 12.5, 12.5, 12.5];
        for (got, want) in sheet.column_widths.iter().zip(want) {
            assert!((got - want).abs() < 0.01, "{got} != {want}");
        }
        assert_eq!(sheet.hidden_columns, vec![4]);
        assert_eq!(sheet.cell(0, 6).unwrap().value, Value::Number(1.0));
        // Writing what was read gives the same widths again.
        let again = ods(&read).unwrap();
        let (reread, _) = crate::formats::odf::workbook::parse(&again).unwrap();
        assert_eq!(reread.sheets[0].column_widths.len(), 5);
        for (a, b) in reread.sheets[0]
            .column_widths
            .iter()
            .zip(&sheet.column_widths)
        {
            assert!((a - b).abs() < 1e-9);
        }
    }
    #[test]
    fn frozen_panes_round_trip_through_ods() {
        let mut both = Sheet::new("Both");
        both.set(Cell::new(0, 0, Value::Number(1.0)));
        both.frozen = Some((2, 1));
        let mut rows = Sheet::new("Rows");
        rows.set(Cell::new(0, 0, Value::Number(2.0)));
        rows.frozen = Some((1, 0));
        // The name carries an ampersand, which the settings must escape and read back.
        let mut columns = Sheet::new("Columns & more");
        columns.set(Cell::new(0, 0, Value::Number(3.0)));
        columns.frozen = Some((0, 3));
        let mut plain = Sheet::new("Plain");
        plain.set(Cell::new(0, 0, Value::Number(4.0)));
        let book = Workbook {
            sheets: vec![both, rows, columns, plain],
            ..Default::default()
        };
        let bytes = ods(&book).unwrap();
        let (read, _) = crate::formats::odf::workbook::parse(&bytes).unwrap();
        let panes: Vec<_> = read.sheets.iter().map(|s| s.frozen).collect();
        assert_eq!(panes, vec![Some((2, 1)), Some((1, 0)), Some((0, 3)), None]);
        // Writing what was read gives the same panes again.
        let again = ods(&read).unwrap();
        let (reread, _) = crate::formats::odf::workbook::parse(&again).unwrap();
        assert_eq!(
            reread.sheets.iter().map(|s| s.frozen).collect::<Vec<_>>(),
            panes
        );
    }

    #[test]
    fn a_workbook_without_frozen_panes_has_no_settings_part() {
        let mut sheet = Sheet::new("Plain");
        sheet.set(Cell::new(0, 0, Value::Number(1.0)));
        let mut book = Workbook {
            sheets: vec![sheet],
            ..Default::default()
        };
        let bytes = ods(&book).unwrap();
        let archive = crate::container::zip::ZipArchive::open(&bytes).unwrap();
        assert!(archive.read_optional("settings.xml").is_none());

        book.sheets[0].frozen = Some((1, 0));
        let bytes = ods(&book).unwrap();
        let archive = crate::container::zip::ZipArchive::open(&bytes).unwrap();
        let settings = String::from_utf8(archive.read_optional("settings.xml").unwrap()).unwrap();
        assert!(settings.contains(
            "<config:config-item config:name=\"VerticalSplitPosition\" config:type=\"int\">1</config:config-item>"
        ));
        let manifest = String::from_utf8(archive.read("META-INF/manifest.xml").unwrap()).unwrap();
        assert!(manifest.contains("manifest:full-path=\"settings.xml\""));
    }

    #[test]
    fn the_written_calculation_settings_are_the_ones_the_engine_computes_with() {
        let mut sheet = Sheet::new("Calc");
        sheet.set(Cell::new(0, 0, Value::Text("apple".into())));
        let book = Workbook {
            sheets: vec![sheet],
            ..Default::default()
        };
        let bytes = ods(&book).unwrap();
        let archive = crate::container::zip::ZipArchive::open(&bytes).unwrap();
        let content = String::from_utf8(archive.read("content.xml").unwrap()).unwrap();
        assert!(content.contains(
            "<table:calculation-settings table:case-sensitive=\"false\" table:automatic-find-labels=\"false\" table:use-regular-expressions=\"false\" table:use-wildcards=\"true\" table:search-criteria-must-apply-to-whole-cell=\"true\" table:null-year=\"1950\"/>"
        ));
        // The reader takes its own output back: these are the values it accepts.
        assert!(crate::formats::odf::workbook::parse(&bytes).is_ok());
    }

    #[test]
    fn row_heights_round_trip_through_ods() {
        let mut sheet = Sheet::new("Heights");
        sheet.set(Cell::new(0, 0, Value::Number(1.0)));
        sheet.set(Cell::new(3, 0, Value::Number(2.0)));
        // Row 1 states no height. Row 5 has a height and no cell, so it must still be written.
        sheet.row_heights = vec![18.0, 0.0, 9.5, 0.0, 0.0, 30.0];
        sheet.hidden_rows = vec![2];
        let book = Workbook {
            sheets: vec![sheet],
            ..Default::default()
        };
        let bytes = ods(&book).unwrap();
        let (read, _) = crate::formats::odf::workbook::parse(&bytes).unwrap();
        let sheet = &read.sheets[0];
        assert_eq!(sheet.row_heights.len(), 6);
        for (got, want) in sheet.row_heights.iter().zip(&book.sheets[0].row_heights) {
            assert!((got - want).abs() < 1e-9, "{got} != {want}");
        }
        assert_eq!(sheet.hidden_rows, vec![2]);
        assert_eq!(sheet.cell(3, 0).unwrap().value, Value::Number(2.0));
        // Writing what was read gives the same heights again.
        let (reread, _) = crate::formats::odf::workbook::parse(&ods(&read).unwrap()).unwrap();
        for (a, b) in reread.sheets[0].row_heights.iter().zip(&sheet.row_heights) {
            assert!((a - b).abs() < 1e-9);
        }
    }

    #[test]
    fn shared_conversion_uses_the_writer_and_preserves_typed_reimport() {
        let mut sheet = Sheet::new("Literal");
        sheet.set(Cell::new(0, 0, Value::Number(3.0)));
        let book = Workbook {
            sheets: vec![sheet],
            ..Default::default()
        };
        let source = crate::adf::write::AdfWriter::new().write_workbook(
            &book,
            &crate::doc::SemanticDoc::default(),
            "adf",
        );
        let document = crate::document::Document::open(&source).unwrap();
        let exported = crate::agent_ops::convert(&document, "input.adf", "ods").unwrap();
        assert_eq!(exported, ods(&book).unwrap());
        let reopened = crate::document::Document::open(&exported).unwrap();
        assert!(reopened.extract_text().contains('3'));
        let restored = crate::agent_ops::workbook_of(&exported, &reopened).unwrap();
        assert_eq!(
            serde_json::to_value(restored).unwrap(),
            serde_json::to_value(book).unwrap()
        );
    }

    #[test]
    fn fixed_decimal_formats_round_trip_and_unknown_styles_are_refused() {
        for format in ["0", "0.0", "0.00", "0.000000"] {
            let mut sheet = Sheet::new("Formatted");
            let mut cell = Cell::new(0, 0, Value::Number(1.25));
            cell.number_format = Some(format.into());
            sheet.set(cell);
            let mut empty = Cell::new(1, 0, Value::Empty);
            empty.number_format = Some(format.into());
            sheet.set(empty);
            let book = Workbook {
                sheets: vec![sheet],
                ..Default::default()
            };
            let bytes = ods(&book).unwrap();
            let doc = crate::document::Document::open(&bytes).unwrap();
            let restored = crate::agent_ops::workbook_of(&bytes, &doc).unwrap();
            assert_eq!(
                serde_json::to_value(&restored).unwrap(),
                serde_json::to_value(&book).unwrap()
            );
        }
        for format in ["0.0000000", "General", "[Red]0.00", "0.00E+00%"] {
            assert!(crate::formats::odf::numbers::parse_code(format).is_err());
        }
    }

    /// A formula with no format of its own is written with an explicit General style.
    /// LibreOffice otherwise gives it the format of the cells it refers to, so a formula
    /// over a percentage shows as a percentage although the original cell showed a number.
    #[test]
    fn a_formula_with_no_format_is_written_general() {
        let mut sheet = Sheet::new("Formula");
        let mut percent = Cell::new(0, 0, Value::Number(0.5));
        percent.number_format = Some("0%".into());
        sheet.set(percent);
        let mut plain = Cell::new(0, 1, Value::Number(0.5));
        plain.formula = Some("A1".into());
        sheet.set(plain);
        let book = Workbook {
            sheets: vec![sheet],
            ..Default::default()
        };
        let bytes = ods(&book).unwrap();
        let archive = crate::container::zip::ZipArchive::open(&bytes).unwrap();
        let content = String::from_utf8(archive.read("content.xml").unwrap()).unwrap();
        assert!(content.contains("table:formula=\"of:=[.A1]\""), "{content}");
        assert!(content.contains("table:style-name=\"CG\""), "{content}");
        assert!(content.contains("<style:style style:name=\"CG\" style:family=\"table-cell\"/>"));
        let doc = crate::document::Document::open(&bytes).unwrap();
        let restored = crate::agent_ops::workbook_of(&bytes, &doc).unwrap();
        assert_eq!(restored.sheets[0].cell(0, 1).unwrap().number_format, None);
        assert_eq!(
            restored.sheets[0]
                .cell(0, 0)
                .unwrap()
                .number_format
                .as_deref(),
            Some("0%")
        );
    }

    #[test]
    fn number_formats_round_trip_through_ods() {
        let formats = [
            "0",
            "0.00",
            "0.000000",
            "00",
            "#,##0",
            "#,##0.00",
            "0%",
            "0.00%",
            "#,##0%",
            "\"€\"#,##0.00",
            "#,##0.00\" kg\"",
            "yyyy-mm-dd",
            "dd/mm/yyyy",
            "d mmm yyyy",
            "dddd\", \"mmmm d\", \"yyyy",
            "hh:mm:ss",
            "h:mm AM/PM",
            "mm:ss",
            "yyyy-mm-dd hh:mm",
            "@",
            "\"Total: \"@",
            "0.00E+00",
            "0.0E+0",
            "##0.0E+0",
            "0.0E-00",
            "#",
            "#.00",
            "#,##0_)",
            "$#,##0_)",
            "0.00_-",
            "_)0.00",
            "0.00_)\"kg\"",
            "# ?/?",
            "# ??/??",
            "?/?",
            "??/??",
            "# ?/8",
            "# ?/16",
            "0/100",
            "0 ?/?",
            "??0.00",
            "???.??",
            "0.0??",
            "0.??",
            "*-#,##0",
            "#,##0* ",
            "_(* #,##0_)",
            "_(* -??_)",
        ];
        let mut sheet = Sheet::new("Formats");
        for (row, format) in formats.iter().enumerate() {
            let mut cell = Cell::new(row as u32, 0, Value::Number(46095.5 + row as f64));
            cell.number_format = Some((*format).into());
            sheet.set(cell);
        }
        let book = Workbook {
            sheets: vec![sheet],
            ..Default::default()
        };
        let bytes = ods(&book).unwrap();
        let doc = crate::document::Document::open(&bytes).unwrap();
        let restored = crate::agent_ops::workbook_of(&bytes, &doc).unwrap();
        assert_eq!(
            serde_json::to_value(&restored).unwrap(),
            serde_json::to_value(&book).unwrap()
        );
    }

    #[test]
    fn merge_ranges_round_trip_without_creating_covered_values() {
        let mut sheet = Sheet::new("Merged");
        sheet.set(Cell::new(0, 0, Value::Text("Anchor".into())));
        sheet.set(Cell::new(1, 2, Value::Number(7.0)));
        sheet.merges = vec![crate::sheet::Range::parse("A1:B2").unwrap()];
        let book = Workbook {
            sheets: vec![sheet],
            ..Default::default()
        };
        let bytes = ods(&book).unwrap();
        let doc = crate::document::Document::open(&bytes).unwrap();
        let restored = crate::agent_ops::workbook_of(&bytes, &doc).unwrap();
        assert_eq!(
            serde_json::to_value(restored).unwrap(),
            serde_json::to_value(book).unwrap()
        );
    }
    #[test]
    fn a_merge_whose_top_left_cell_is_empty_still_exports_as_a_merge() {
        let mut sheet = Sheet::new("Merged");
        sheet.set(Cell::new(1, 2, Value::Number(7.0)));
        sheet.merges = vec![crate::sheet::Range::parse("A1:B2").unwrap()];
        let book = Workbook {
            sheets: vec![sheet],
            ..Default::default()
        };
        let bytes = ods(&book).unwrap();
        let doc = crate::document::Document::open(&bytes).unwrap();
        let restored = crate::agent_ops::workbook_of(&bytes, &doc).unwrap();
        assert_eq!(restored.sheets[0].merges, book.sheets[0].merges);
        assert_eq!(restored.sheets[0].cell(1, 2), book.sheets[0].cell(1, 2));
    }

    #[test]
    fn merge_overlap_and_covered_data_are_refused() {
        let base = || {
            let mut sheet = Sheet::new("Merged");
            sheet.set(Cell::new(0, 0, Value::Text("Anchor".into())));
            sheet.merges = vec![crate::sheet::Range::parse("A1:B2").unwrap()];
            Workbook {
                sheets: vec![sheet],
                ..Default::default()
            }
        };
        let mut book = base();
        book.sheets[0].set(Cell::new(1, 1, Value::Text("Do not lose".into())));
        assert!(ods(&book).is_err());
        let mut book = base();
        book.sheets[0]
            .merges
            .push(crate::sheet::Range::parse("A1:C3").unwrap());
        assert!(ods(&book).is_err());
        let mut book = base();
        book.sheets[0].merges[0].last_row = u32::MAX;
        assert!(ods(&book).is_err());
    }

    #[test]
    fn unsupported_fields_and_invalid_content_are_refused() {
        let base = || Workbook {
            sheets: vec![Sheet::new("Sheet")],
            ..Default::default()
        };
        let mut book = base();
        book.sheets[0].set(Cell::new(0, 0, Value::Number(f64::NAN)));
        assert!(ods(&book).is_err());
        let mut book = base();
        let mut cell = Cell::new(0, 0, Value::Number(1.0));
        cell.number_format = Some("# ???/?????".into());
        book.sheets[0].set(cell);
        assert!(ods(&book).is_err());
        let mut book = base();
        book.sheets[0].set(Cell::new(4096, 0, Value::Number(1.0)));
        assert!(ods(&book).is_err());
        let mut book = base();
        book.sheets[0].set(Cell::new(0, 0, Value::Text("bad\u{0}".into())));
        assert!(ods(&book).is_err());
        let mut book = base();
        book.sheets[0].column_widths = vec![f64::NAN];
        assert!(ods(&book).is_err());
        let mut book = base();
        book.sheets[0].column_widths = vec![-1.0];
        assert!(ods(&book).is_err());
        let mut book = base();
        // Widths past the 1024-column grid are declared without cells, up to 16384.
        book.sheets[0].column_widths = vec![1.0; 1025];
        assert!(ods(&book).is_ok());
        book.sheets[0].column_widths = vec![1.0; 16385];
        assert!(ods(&book).is_err());
        let mut book = base();
        book.sheets[0].row_heights = vec![f64::NAN];
        assert!(ods(&book).is_err());
        let mut book = base();
        book.sheets[0].row_heights = vec![-2.0];
        assert!(ods(&book).is_err());
        // A height on row 4097 would need a grid past the writer's row bound.
        let mut book = base();
        let mut heights = vec![0.0; 4096];
        heights.push(5.0);
        book.sheets[0].row_heights = heights;
        assert!(ods(&book).is_err());
        let mut book = base();
        book.sheets[0].frozen = Some((MAX_ROWS + 1, 1));
        assert!(ods(&book).is_err());
        let mut book = base();
        book.sheets[0].frozen = Some((1, MAX_COLUMNS + 1));
        assert!(ods(&book).is_err());
        let mut book = base();
        book.sheets[0].name = "\u{0}".into();
        assert!(ods(&book).is_err());
        let mut book = base();
        book.sheets[0].set(Cell::new(u32::MAX, u32::MAX, Value::Number(1.0)));
        assert!(ods(&book).is_err());
        let mut book = base();
        book.sheets[0].set(Cell::new(0, 0, Value::Text("x".repeat(4 * 1024 * 1024))));
        assert!(ods(&book).is_err());
        let mut book = base();
        book.sheets.push(Sheet::new("sheet"));
        assert!(ods(&book).is_err());
        let mut book = base();
        book.sheets[0].hidden = true;
        assert!(ods(&book).is_err());
    }
}
