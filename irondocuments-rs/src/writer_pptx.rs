// SPDX-License-Identifier: AGPL-3.0-or-later
//! PPTX output for slides: titles, text, pictures, positioned frames and
//! speaker notes. Anything else is refused by name, never silently dropped.
//!
//! Text is written at the sizes the slide typesetter draws it, with no inset,
//! so a frame holds the same words in a slide program as in the reader. Content
//! that flows (an imported deck keeps no positions) is stacked from the top of
//! the slide's content area, at an estimated height per line.
use crate::{PdfError, doc::*};
use std::collections::BTreeMap;
use std::fmt::Write;

const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PKG: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const NS: &str = "xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"";
const CONTENT: &str = "application/vnd.openxmlformats-officedocument";
/// English Metric Units per point.
const EMU: f64 = 12_700.0;
/// The typesetter's sizes, so the exported text matches what the reader draws.
const BODY_SIZE: f64 = 11.0;
const HEADING_SIZES: [f64; 6] = [22.0, 17.0, 14.0, 12.0, 11.0, 10.0];
const CODE_SIZE: f64 = 9.5;
const LIST_INDENT: f64 = 18.0;

fn fail(message: &str) -> PdfError {
    PdfError::ExportError(message.into())
}

fn xml(text: &str) -> Result<String, PdfError> {
    if text.chars().any(|c| {
        matches!(c, '\u{fffe}' | '\u{ffff}') || (c < ' ' && !matches!(c, '\t' | '\n' | '\r'))
    }) {
        return Err(fail("PPTX content contains an invalid XML character"));
    }
    Ok(text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;"))
}

fn emu(points: f64) -> i64 {
    (points * EMU).round() as i64
}

#[derive(Clone, Copy)]
struct Area {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Area {
    fn transform(&self, tag: &str) -> String {
        format!(
            "<{tag}><a:off x=\"{}\" y=\"{}\"/><a:ext cx=\"{}\" cy=\"{}\"/></{tag}>",
            emu(self.x),
            emu(self.y),
            emu(self.width),
            emu(self.height)
        )
    }
}

/// One slide or notes page being written: its shapes and relationships.
struct Part<'a> {
    document: &'a SemanticDoc,
    shapes: String,
    relations: String,
    relation_count: u32,
    shape_count: u32,
}

impl<'a> Part<'a> {
    fn new(document: &'a SemanticDoc) -> Part<'a> {
        Part {
            document,
            shapes: String::new(),
            relations: String::new(),
            relation_count: 0,
            shape_count: 1,
        }
    }

    fn relate(&mut self, kind: &str, target: &str, external: bool) -> String {
        self.relation_count += 1;
        let id = format!("rId{}", self.relation_count);
        let mode = if external {
            " TargetMode=\"External\""
        } else {
            ""
        };
        write!(
            self.relations,
            "<Relationship Id=\"{id}\" Type=\"{R}/{kind}\" Target=\"{target}\"{mode}/>"
        )
        .unwrap();
        id
    }

    fn next_shape(&mut self) -> u32 {
        self.shape_count += 1;
        self.shape_count
    }

    /// A shape holding `paragraphs`: a placeholder of the given type, or a
    /// plain text box.
    fn text_shape(&mut self, placeholder: Option<&str>, area: Option<Area>, paragraphs: &str) {
        self.named_text_shape(placeholder, None, area, paragraphs);
    }

    fn named_text_shape(
        &mut self,
        placeholder: Option<&str>,
        custom_name: Option<&str>,
        area: Option<Area>,
        paragraphs: &str,
    ) {
        let id = self.next_shape();
        let (default_name, locks, role) = match placeholder {
            Some(kind) => (
                "Placeholder",
                "<p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr>",
                match kind {
                    "title" => "<p:ph type=\"title\"/>",
                    _ => "<p:ph type=\"body\" idx=\"1\"/>",
                },
            ),
            None => ("Text Box", "<p:cNvSpPr txBox=\"1\"/>", ""),
        };
        let name = custom_name.unwrap_or(default_name);
        let properties = area.map_or_else(
            || "<p:spPr/>".to_string(),
            |area| {
                format!(
                    "<p:spPr>{}<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr>",
                    area.transform("a:xfrm")
                )
            },
        );
        let paragraphs = if paragraphs.is_empty() {
            "<a:p/>"
        } else {
            paragraphs
        };
        write!(
            self.shapes,
            "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"{name} {id}\"/>{locks}<p:nvPr>{role}</p:nvPr></p:nvSpPr>{properties}<p:txBody><a:bodyPr wrap=\"square\" lIns=\"0\" tIns=\"0\" rIns=\"0\" bIns=\"0\"><a:noAutofit/></a:bodyPr><a:lstStyle/>{paragraphs}</p:txBody></p:sp>"
        )
        .unwrap();
    }

    fn caption_shape(
        &mut self,
        role_name: &str,
        area: Area,
        caption: &str,
    ) -> Result<(), PdfError> {
        let mut paragraph = String::new();
        let content = [Inline::Run(Run::styled(
            caption,
            TextStyle {
                italic: true,
                ..TextStyle::default()
            },
        ))];
        self.paragraph(
            &content,
            "<a:pPr algn=\"ctr\"><a:buNone/></a:pPr>",
            BODY_SIZE - 1.0,
            false,
            &mut paragraph,
        )?;
        self.named_text_shape(None, Some(role_name), Some(area), &paragraph);
        Ok(())
    }

    fn cell_blocks(
        &mut self,
        blocks: &[Block],
        bold: bool,
        width: f64,
        out: &mut String,
    ) -> Result<f64, PdfError> {
        let mut height = 0.0;
        for block in blocks {
            match block {
                Block::Paragraph {
                    content,
                    align,
                    indent,
                } => {
                    if !indent.is_finite() || !(0.0..=4000.0).contains(indent) {
                        return Err(fail("PPTX paragraph indent is outside supported bounds"));
                    }
                    let align = match align {
                        Align::Left => "l",
                        Align::Center => "ctr",
                        Align::Right => "r",
                        Align::Justify => "just",
                    };
                    let properties = format!(
                        "<a:pPr marL=\"{}\" indent=\"0\" algn=\"{align}\"><a:buNone/></a:pPr>",
                        emu(*indent)
                    );
                    self.paragraph(content, &properties, BODY_SIZE, bold, out)?;
                    height += lines(&inline_text(content), BODY_SIZE, (width - indent).max(24.0))
                        * BODY_SIZE
                        * 1.4;
                }
                Block::Heading { level, content } => {
                    let size = HEADING_SIZES[usize::from((*level).clamp(1, 6)) - 1].min(14.0);
                    self.paragraph(content, "<a:pPr><a:buNone/></a:pPr>", size, true, out)?;
                    height += lines(&inline_text(content), size, width.max(24.0)) * size * 1.4;
                }
                Block::Code { text, .. } => {
                    let content = [Inline::Run(Run::styled(
                        text.trim_end(),
                        TextStyle {
                            code: true,
                            ..TextStyle::default()
                        },
                    ))];
                    self.paragraph(&content, "<a:pPr><a:buNone/></a:pPr>", CODE_SIZE, bold, out)?;
                    height += lines(text, CODE_SIZE, width.max(24.0)) * CODE_SIZE * 1.4;
                }
                Block::List(list) => {
                    self.list(list, 0, out)?;
                    height += (list.items.len().max(1) as f64) * BODY_SIZE * 1.5;
                }
                _ => {
                    return Err(fail(
                        "PPTX table cells hold paragraphs, headings, lists, and code only",
                    ));
                }
            }
        }
        if out.is_empty() {
            out.push_str("<a:p/>");
        }
        Ok(height.max(BODY_SIZE * 1.6))
    }

    /// Emit a native DrawingML `<a:tbl>` inside `<p:graphicFrame>`, returning
    /// its total height in points.
    fn table_frame(&mut self, table: &Table, area: Area) -> Result<f64, PdfError> {
        if table.rows.is_empty() {
            return Err(fail("PPTX table must have at least one row"));
        }
        if table.header_rows > table.rows.len() {
            return Err(fail("PPTX table header row count exceeds table size"));
        }
        // First pass: measure grid column count accounting for col_span and row_span.
        let mut measure_covered: BTreeMap<(usize, usize), bool> = BTreeMap::new();
        let mut columns = table.column_widths.len();
        for (r_idx, row) in table.rows.iter().enumerate() {
            let mut cursor = 0usize;
            for cell in &row.cells {
                while measure_covered.contains_key(&(r_idx, cursor)) {
                    cursor += 1;
                }
                if cell.col_span == 0
                    || cell.col_span > 256
                    || cell.row_span == 0
                    || cell.row_span > 256
                {
                    return Err(fail("PPTX table cell span is outside supported bounds"));
                }
                for dr in 0..cell.row_span {
                    for dc in 0..cell.col_span {
                        if dr == 0 && dc == 0 {
                            continue;
                        }
                        if measure_covered
                            .insert((r_idx + dr, cursor + dc), true)
                            .is_some()
                        {
                            return Err(fail("PPTX table spans overlap"));
                        }
                    }
                }
                cursor += cell.col_span;
            }
            while measure_covered.contains_key(&(r_idx, cursor)) {
                cursor += 1;
            }
            columns = columns.max(cursor);
        }
        if columns == 0 || columns > 256 {
            return Err(fail("PPTX table column count is outside supported bounds"));
        }

        let col_widths: Vec<f64> = if table.column_widths.len() == columns
            && table
                .column_widths
                .iter()
                .all(|w| w.is_finite() && *w > 0.0)
        {
            let total: f64 = table.column_widths.iter().sum();
            if total > area.width && total > 0.0 {
                let scale = area.width / total;
                table.column_widths.iter().map(|w| w * scale).collect()
            } else {
                table.column_widths.clone()
            }
        } else {
            vec![area.width / columns as f64; columns]
        };

        let mut grid_xml = String::from("<a:tblGrid>");
        for w in &col_widths {
            write!(grid_xml, "<a:gridCol w=\"{}\"/>", emu(*w).max(12_700)).unwrap();
        }
        grid_xml.push_str("</a:tblGrid>");

        // Second pass: emit rows and exact `columns` `<a:tc>` slots per row.
        let mut covered: BTreeMap<(usize, usize), bool> = BTreeMap::new();
        let mut rows_xml = String::new();
        let mut total_height = 0.0;

        for (r_idx, row) in table.rows.iter().enumerate() {
            let is_header = r_idx < table.header_rows;
            let mut row_cells_xml = String::new();
            let mut row_height: f64 = 24.0;
            let mut cursor = 0usize;

            for cell in &row.cells {
                while let Some(&is_vmerge) = covered.get(&(r_idx, cursor)) {
                    let attr = if is_vmerge {
                        "vMerge=\"1\""
                    } else {
                        "hMerge=\"1\""
                    };
                    write!(
                        row_cells_xml,
                        "<a:tc {attr}><a:txBody><a:bodyPr/><a:lstStyle/><a:p/></a:txBody><a:tcPr/></a:tc>"
                    )
                    .unwrap();
                    cursor += 1;
                }
                let cs = cell.col_span.max(1);
                let rs = cell.row_span.max(1);
                if cursor + cs > columns {
                    return Err(fail("PPTX table row exceeds grid column count"));
                }
                let span_width: f64 = col_widths[cursor..cursor + cs].iter().sum();
                let mut cell_paras = String::new();
                let cell_h =
                    self.cell_blocks(&cell.blocks, is_header, span_width, &mut cell_paras)?;
                row_height = row_height.max(cell_h + 8.0);

                let mut attrs = String::new();
                if cs > 1 {
                    write!(attrs, " gridSpan=\"{cs}\"").unwrap();
                }
                if rs > 1 {
                    write!(attrs, " rowSpan=\"{rs}\"").unwrap();
                }
                write!(
                    row_cells_xml,
                    "<a:tc{attrs}><a:txBody><a:bodyPr/><a:lstStyle/>{cell_paras}</a:txBody><a:tcPr/></a:tc>"
                )
                .unwrap();

                for dr in 0..rs {
                    for dc in 0..cs {
                        if dr == 0 && dc == 0 {
                            continue;
                        }
                        // Vertical continuations (`dr > 0`) use `vMerge`, same-row continuations use `hMerge`.
                        covered.insert((r_idx + dr, cursor + dc), dr > 0);
                    }
                }
                for dc in 1..cs {
                    let _ = dc;
                    row_cells_xml.push_str(
                        "<a:tc hMerge=\"1\"><a:txBody><a:bodyPr/><a:lstStyle/><a:p/></a:txBody><a:tcPr/></a:tc>",
                    );
                }
                cursor += cs;
            }
            while cursor < columns {
                if let Some(&is_vmerge) = covered.get(&(r_idx, cursor)) {
                    let attr = if is_vmerge {
                        "vMerge=\"1\""
                    } else {
                        "hMerge=\"1\""
                    };
                    write!(
                        row_cells_xml,
                        "<a:tc {attr}><a:txBody><a:bodyPr/><a:lstStyle/><a:p/></a:txBody><a:tcPr/></a:tc>"
                    )
                    .unwrap();
                } else {
                    row_cells_xml.push_str(
                        "<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p/></a:txBody><a:tcPr/></a:tc>",
                    );
                }
                cursor += 1;
            }
            write!(
                rows_xml,
                "<a:tr h=\"{}\">{row_cells_xml}</a:tr>",
                emu(row_height).max(12_700)
            )
            .unwrap();
            total_height += row_height;
        }

        let frame_height = if area.height > 0.0 {
            area.height.max(total_height)
        } else {
            total_height
        };
        let table_area = Area {
            x: area.x,
            y: area.y,
            width: col_widths.iter().sum::<f64>().max(24.0),
            height: frame_height,
        };
        let first_row = if table.header_rows > 0 { "1" } else { "0" };
        let id = self.next_shape();
        write!(
            self.shapes,
            "<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id=\"{id}\" name=\"Table {id}\"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp=\"1\"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr>{}<a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/table\"><a:tbl><a:tblPr firstRow=\"{first_row}\" bandRow=\"1\"/>{grid_xml}{rows_xml}</a:tbl></a:graphicData></a:graphic></p:graphicFrame>",
            table_area.transform("p:xfrm")
        )
        .unwrap();
        Ok(frame_height)
    }

    fn run(
        &mut self,
        run: &Run,
        size: f64,
        bold: bool,
        link: Option<&str>,
        out: &mut String,
    ) -> Result<(), PdfError> {
        let style = &run.style;
        if style.hidden {
            return Err(fail("PPTX export does not write hidden text"));
        }
        if style.background.is_some() {
            return Err(fail("PPTX export does not write text highlighting"));
        }
        let size = style
            .size
            .unwrap_or(if style.code { CODE_SIZE } else { size });
        if !size.is_finite() || !(1.0..=4000.0).contains(&size) {
            return Err(fail("PPTX font size is outside supported bounds"));
        }
        let mut properties = format!("lang=\"en-US\" sz=\"{}\"", (size * 100.0).round() as u32);
        if bold || style.bold {
            properties.push_str(" b=\"1\"");
        }
        if style.italic {
            properties.push_str(" i=\"1\"");
        }
        if style.underline {
            properties.push_str(" u=\"sng\"");
        }
        if style.strikethrough {
            properties.push_str(" strike=\"sngStrike\"");
        }
        match (style.superscript, style.subscript) {
            (true, true) => return Err(fail("a run cannot be both superscript and subscript")),
            (true, false) => properties.push_str(" baseline=\"30000\""),
            (false, true) => properties.push_str(" baseline=\"-25000\""),
            (false, false) => {}
        }
        let mut children = String::new();
        if let Some(rgb) = style.color {
            if rgb
                .iter()
                .any(|n| !n.is_finite() || !(0.0..=1.0).contains(n))
            {
                return Err(fail("PPTX color must be finite RGB in 0..1"));
            }
            let hex: String = rgb
                .iter()
                .map(|n| format!("{:02X}", (n * 255.0).round() as u8))
                .collect();
            write!(
                children,
                "<a:solidFill><a:srgbClr val=\"{hex}\"/></a:solidFill>"
            )
            .unwrap();
        }
        if let Some(font) = style
            .font
            .as_deref()
            .or(style.code.then_some("Courier New"))
        {
            write!(children, "<a:latin typeface=\"{}\"/>", xml(font)?).unwrap();
        }
        if let Some(href) = link {
            if href.starts_with('#') {
                return Err(fail("PPTX export does not write links within the document"));
            }
            let target = xml(href)?;
            let id = self.relate("hyperlink", &target, true);
            write!(children, "<a:hlinkClick r:id=\"{id}\"/>").unwrap();
        }
        let properties = format!("<a:rPr {properties}>{children}</a:rPr>");
        let text = run.text.replace('\r', "");
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                out.push_str("<a:br/>");
            }
            if !line.is_empty() {
                write!(out, "<a:r>{properties}<a:t>{}</a:t></a:r>", xml(line)?).unwrap();
            }
        }
        Ok(())
    }

    fn paragraph(
        &mut self,
        content: &[Inline],
        properties: &str,
        size: f64,
        bold: bool,
        out: &mut String,
    ) -> Result<(), PdfError> {
        write!(out, "<a:p>{properties}").unwrap();
        for inline in content {
            match inline {
                Inline::Run(run) => self.run(run, size, bold, None, out)?,
                Inline::Break => out.push_str("<a:br/>"),
                Inline::Link { href, runs } => {
                    for run in runs {
                        self.run(run, size, bold, Some(href), out)?;
                    }
                }
                Inline::Image(_) | Inline::FootnoteRef { .. } => {
                    return Err(fail(
                        "PPTX export does not write pictures or footnotes inside text",
                    ));
                }
            }
        }
        out.push_str("</a:p>");
        Ok(())
    }

    fn list(&mut self, list: &List, level: usize, out: &mut String) -> Result<(), PdfError> {
        if level > 8 {
            return Err(fail("PPTX lists nest at most nine levels"));
        }
        for (index, item) in list.items.iter().enumerate() {
            let bullet = match item.checked {
                Some(true) => "<a:buChar char=\"\u{2611}\"/>".to_string(),
                Some(false) => "<a:buChar char=\"\u{2610}\"/>".to_string(),
                None if list.ordered => format!(
                    "<a:buAutoNum type=\"arabicPeriod\" startAt=\"{}\"/>",
                    list.start.saturating_add(index as u64).clamp(1, 32_767)
                ),
                None => "<a:buChar char=\"\u{2022}\"/>".to_string(),
            };
            let properties = format!(
                "<a:pPr marL=\"{}\" lvl=\"{level}\" indent=\"{}\">{bullet}</a:pPr>",
                emu(LIST_INDENT * (level as f64 + 1.0)),
                -emu(LIST_INDENT)
            );
            let mut marked = false;
            for block in &item.blocks {
                match block {
                    Block::Paragraph { content, .. } if !marked => {
                        marked = true;
                        self.paragraph(content, &properties, BODY_SIZE, false, out)?;
                    }
                    Block::List(inner) => self.list(inner, level + 1, out)?,
                    _ => {
                        return Err(fail(
                            "PPTX list items hold one line of text and nested lists only",
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// The paragraphs of one block of text. `width` is the room for it, used
    /// to estimate the height returned in points.
    fn text(&mut self, block: &Block, width: f64, out: &mut String) -> Result<f64, PdfError> {
        match block {
            Block::Heading { level, content } => {
                let size = HEADING_SIZES[usize::from((*level).clamp(1, 6)) - 1];
                self.paragraph(content, "<a:pPr><a:buNone/></a:pPr>", size, true, out)?;
                Ok(lines(&inline_text(content), size, width) * size * 1.5)
            }
            Block::Paragraph {
                content,
                align,
                indent,
            } => {
                if !indent.is_finite() || !(0.0..=4000.0).contains(indent) {
                    return Err(fail("PPTX paragraph indent is outside supported bounds"));
                }
                let align = match align {
                    Align::Left => "l",
                    Align::Center => "ctr",
                    Align::Right => "r",
                    Align::Justify => "just",
                };
                let properties = format!(
                    "<a:pPr marL=\"{}\" indent=\"0\" algn=\"{align}\"><a:buNone/></a:pPr>",
                    emu(*indent)
                );
                self.paragraph(content, &properties, BODY_SIZE, false, out)?;
                Ok(lines(&inline_text(content), BODY_SIZE, width - indent) * BODY_SIZE * 1.5)
            }
            Block::Code { text, .. } => {
                let content = [Inline::Run(Run::styled(
                    text.trim_end(),
                    TextStyle {
                        code: true,
                        ..TextStyle::default()
                    },
                ))];
                self.paragraph(
                    &content,
                    "<a:pPr><a:buNone/></a:pPr>",
                    CODE_SIZE,
                    false,
                    out,
                )?;
                Ok(lines(text, CODE_SIZE, width) * CODE_SIZE * 1.5)
            }
            Block::List(list) => {
                self.list(list, 0, out)?;
                let mut text = String::new();
                for item in &list.items {
                    for block in &item.blocks {
                        if let Block::Paragraph { content, .. } = block {
                            text.push_str(&inline_text(content));
                        }
                        text.push('\n');
                    }
                }
                Ok(lines(text.trim_end(), BODY_SIZE, width - LIST_INDENT) * BODY_SIZE * 1.5)
            }
            Block::Table(_) => Err(fail("PPTX export cannot put a table inside a text box")),
            Block::Quote { .. } => Err(fail("PPTX export does not write block quotes")),
            Block::Divider => Err(fail("PPTX export does not write dividers")),
            Block::PageBreak => Err(fail("PPTX export does not write page breaks")),
            Block::Figure { .. } | Block::Frame(_) => Err(fail(
                "PPTX export cannot put a picture or frame inside text",
            )),
        }
    }

    fn picture(
        &mut self,
        image: &ImageRef,
        area: Area,
        media: &mut Vec<(String, String)>,
    ) -> Result<(), PdfError> {
        let asset = self
            .document
            .asset(&image.asset_id)
            .ok_or_else(|| fail("a picture on a slide has no stored image"))?;
        let extension = match asset.media_type.as_str() {
            "image/png" => "png",
            "image/jpeg" => "jpeg",
            "image/gif" => "gif",
            "image/bmp" => "bmp",
            "image/tiff" => "tiff",
            _ => {
                return Err(fail(
                    "PPTX export writes PNG, JPEG, GIF, BMP and TIFF pictures only",
                ));
            }
        };
        let found = media.iter().position(|(id, _)| *id == asset.id);
        let name = match found {
            Some(index) => media[index].1.clone(),
            None => {
                let name = format!("image{}.{extension}", media.len() + 1);
                media.push((asset.id.clone(), name.clone()));
                name
            }
        };
        let relation = self.relate("image", &format!("../media/{name}"), false);
        let id = self.next_shape();
        let alt = xml(image.alt.as_deref().unwrap_or(""))?;
        write!(
            self.shapes,
            "<p:pic><p:nvPicPr><p:cNvPr id=\"{id}\" name=\"Picture {id}\" descr=\"{alt}\"/><p:cNvPicPr><a:picLocks noChangeAspect=\"1\"/></p:cNvPicPr><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed=\"{relation}\"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr>{}<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr></p:pic>",
            area.transform("a:xfrm")
        )
        .unwrap();
        Ok(())
    }

    /// The size a flowing picture takes: as stated, else from its pixels, never
    /// wider than the room it has.
    fn picture_size(&self, image: &ImageRef, room: f64) -> (f64, f64) {
        let (pixels_wide, pixels_high) = self
            .document
            .asset(&image.asset_id)
            .map_or((0, 0), |asset| (asset.width, asset.height));
        let aspect = if pixels_wide > 0 && pixels_high > 0 {
            f64::from(pixels_high) / f64::from(pixels_wide)
        } else {
            0.75
        };
        let usable = |v: &f64| v.is_finite() && *v > 0.0;
        let width = image
            .width
            .filter(usable)
            .or((pixels_wide > 0).then(|| f64::from(pixels_wide) * 0.75))
            .unwrap_or(room)
            .min(room);
        let height = match (image.width.filter(usable), image.height.filter(usable)) {
            (Some(stated), Some(height)) => height * width / stated,
            _ => width * aspect,
        };
        (width, height)
    }

    fn frame(&mut self, frame: &Frame, media: &mut Vec<(String, String)>) -> Result<(), PdfError> {
        if let Some(why) = frame.problem() {
            return Err(fail(why));
        }
        let area = Area {
            x: frame.x,
            y: frame.y,
            width: frame.width,
            height: frame.height,
        };
        match frame.blocks.as_slice() {
            [Block::Figure { image, caption }] => {
                let caption = caption.as_deref().map(str::trim).filter(|c| !c.is_empty());
                if let Some(caption) = caption {
                    let cap_h = (lines(caption, BODY_SIZE - 1.0, area.width) * BODY_SIZE * 1.4)
                        .min(area.height * 0.35)
                        .max(14.0);
                    let pic_h = (area.height - cap_h - 4.0).max(12.0);
                    self.picture(
                        image,
                        Area {
                            x: area.x,
                            y: area.y,
                            width: area.width,
                            height: pic_h,
                        },
                        media,
                    )?;
                    self.caption_shape(
                        "Figure Caption",
                        Area {
                            x: area.x,
                            y: area.y + pic_h + 4.0,
                            width: area.width,
                            height: cap_h,
                        },
                        caption,
                    )
                } else {
                    self.picture(image, area, media)
                }
            }
            [Block::Table(table)] => {
                let mut table_area = area;
                if let Some(caption) = table
                    .caption
                    .as_deref()
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
                {
                    let cap_h = (lines(caption, BODY_SIZE - 1.0, area.width) * BODY_SIZE * 1.4)
                        .min(area.height * 0.3)
                        .max(14.0);
                    self.caption_shape(
                        "Table Caption",
                        Area {
                            x: area.x,
                            y: area.y,
                            width: area.width,
                            height: cap_h,
                        },
                        caption,
                    )?;
                    table_area.y += cap_h + 4.0;
                    table_area.height = (area.height - cap_h - 4.0).max(24.0);
                }
                self.table_frame(table, table_area)?;
                Ok(())
            }
            blocks => {
                let mut paragraphs = String::new();
                for block in blocks {
                    if matches!(block, Block::Figure { .. } | Block::Table(_)) {
                        return Err(fail(
                            "a PPTX frame holds text, one picture, or one table, not a mix",
                        ));
                    }
                    self.text(block, area.width, &mut paragraphs)?;
                }
                self.text_shape(None, Some(area), &paragraphs);
                Ok(())
            }
        }
    }

    fn slide(
        &mut self,
        section: &Section,
        page: PageSize,
        media: &mut Vec<(String, String)>,
    ) -> Result<(), PdfError> {
        let width = page.content_width().max(24.0);
        let mut top = page.margin_top;
        if let Some(title) = section
            .title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
        {
            let size = HEADING_SIZES[1];
            let height = lines(title, size, width) * size * 1.5;
            let mut paragraph = String::new();
            let content = [Inline::Run(Run::plain(title))];
            self.paragraph(&content, "", size, true, &mut paragraph)?;
            self.text_shape(
                Some("title"),
                Some(Area {
                    x: page.margin_left,
                    y: top,
                    width,
                    height,
                }),
                &paragraph,
            );
            top += height + BODY_SIZE;
        }

        // Flowing content: runs of text share a box; pictures and tables get their own frames.
        let mut paragraphs = String::new();
        let mut text_height = 0.0;
        for block in &section.blocks {
            match block {
                Block::Frame(_) => {}
                Block::Table(table) => {
                    if !paragraphs.is_empty() {
                        let area = Area {
                            x: page.margin_left,
                            y: top,
                            width,
                            height: text_height,
                        };
                        self.text_shape(None, Some(area), &paragraphs);
                        top += text_height + BODY_SIZE * 0.4;
                        paragraphs.clear();
                        text_height = 0.0;
                    }
                    if let Some(caption) = table
                        .caption
                        .as_deref()
                        .map(str::trim)
                        .filter(|c| !c.is_empty())
                    {
                        let cap_h =
                            (lines(caption, BODY_SIZE - 1.0, width) * BODY_SIZE * 1.4).max(16.0);
                        self.caption_shape(
                            "Table Caption",
                            Area {
                                x: page.margin_left,
                                y: top,
                                width,
                                height: cap_h,
                            },
                            caption,
                        )?;
                        top += cap_h + 4.0;
                    }
                    let used = self.table_frame(
                        table,
                        Area {
                            x: page.margin_left,
                            y: top,
                            width,
                            height: 0.0,
                        },
                    )?;
                    top += used + BODY_SIZE * 0.5;
                }
                Block::Figure { image, caption } => {
                    if !paragraphs.is_empty() {
                        let area = Area {
                            x: page.margin_left,
                            y: top,
                            width,
                            height: text_height,
                        };
                        self.text_shape(None, Some(area), &paragraphs);
                        top += text_height;
                        paragraphs.clear();
                        text_height = 0.0;
                    }
                    let (wide, high) = self.picture_size(image, width);
                    let area = Area {
                        x: page.margin_left,
                        y: top,
                        width: wide,
                        height: high,
                    };
                    self.picture(image, area, media)?;
                    top += high + 4.0;
                    if let Some(caption) =
                        caption.as_deref().map(str::trim).filter(|c| !c.is_empty())
                    {
                        let cap_h =
                            (lines(caption, BODY_SIZE - 1.0, width) * BODY_SIZE * 1.4).max(16.0);
                        self.caption_shape(
                            "Figure Caption",
                            Area {
                                x: page.margin_left,
                                y: top,
                                width: wide.max(width * 0.5),
                                height: cap_h,
                            },
                            caption,
                        )?;
                        top += cap_h;
                    }
                    top += BODY_SIZE * 0.5;
                }
                other => text_height += self.text(other, width, &mut paragraphs)?,
            }
        }
        if !paragraphs.is_empty() {
            let area = Area {
                x: page.margin_left,
                y: top,
                width,
                height: text_height,
            };
            self.text_shape(None, Some(area), &paragraphs);
        }

        // Later shapes are drawn over earlier ones, which is what `z` says.
        let mut frames: Vec<&Frame> = section
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::Frame(frame) => Some(frame),
                _ => None,
            })
            .collect();
        frames.sort_by_key(|frame| frame.z);
        for frame in frames {
            self.frame(frame, media)?;
        }
        Ok(())
    }

    fn finish(&self, root: &str, tail: &str) -> Vec<u8> {
        format!(
            "<p:{root} {NS}><p:cSld>{}</p:cSld>{tail}</p:{root}>",
            tree(&self.shapes)
        )
        .into_bytes()
    }

    fn rels(&self) -> Vec<u8> {
        format!(
            "<Relationships xmlns=\"{PKG}\">{}</Relationships>",
            self.relations
        )
        .into_bytes()
    }
}

/// How many lines `text` takes, at an average glyph half as wide as it is tall.
fn lines(text: &str, size: f64, width: f64) -> f64 {
    let per_line = (width / (size * 0.5)).floor().max(1.0);
    text.split('\n')
        .map(|line| (line.chars().count() as f64 / per_line).ceil().max(1.0))
        .sum()
}

fn tree(shapes: &str) -> String {
    format!(
        "<p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{shapes}</p:spTree>"
    )
}

const COLOR_MAP: &str = "bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"";

/// A plain theme: every list a theme must hold, with nothing decorative in it.
fn theme() -> Vec<u8> {
    let mut colors = String::new();
    for (name, value) in [
        ("dk1", "000000"),
        ("lt1", "FFFFFF"),
        ("dk2", "1F2937"),
        ("lt2", "F3F4F6"),
        ("accent1", "2563EB"),
        ("accent2", "DC2626"),
        ("accent3", "16A34A"),
        ("accent4", "9333EA"),
        ("accent5", "0891B2"),
        ("accent6", "EA580C"),
        ("hlink", "1D4ED8"),
        ("folHlink", "6D28D9"),
    ] {
        write!(colors, "<a:{name}><a:srgbClr val=\"{value}\"/></a:{name}>").unwrap();
    }
    let font = "<a:latin typeface=\"Arial\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/>";
    let fill = "<a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>".repeat(3);
    let line =
        "<a:ln w=\"9525\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln>".repeat(3);
    let effect = "<a:effectStyle><a:effectLst/></a:effectStyle>".repeat(3);
    format!(
        "<a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" name=\"Plain\"><a:themeElements><a:clrScheme name=\"Plain\">{colors}</a:clrScheme><a:fontScheme name=\"Plain\"><a:majorFont>{font}</a:majorFont><a:minorFont>{font}</a:minorFont></a:fontScheme><a:fmtScheme name=\"Plain\"><a:fillStyleLst>{fill}</a:fillStyleLst><a:lnStyleLst>{line}</a:lnStyleLst><a:effectStyleLst>{effect}</a:effectStyleLst><a:bgFillStyleLst>{fill}</a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"
    )
    .into_bytes()
}

fn relations(entries: &[(&str, &str, String)]) -> Vec<u8> {
    let mut out = format!("<Relationships xmlns=\"{PKG}\">");
    for (id, kind, target) in entries {
        write!(
            out,
            "<Relationship Id=\"{id}\" Type=\"{R}/{kind}\" Target=\"{target}\"/>"
        )
        .unwrap();
    }
    out.push_str("</Relationships>");
    out.into_bytes()
}

/// Write a deck. Every section must be a slide of one size.
pub fn pptx(document: &SemanticDoc) -> Result<Vec<u8>, PdfError> {
    if document.sections.is_empty()
        || document
            .sections
            .iter()
            .any(|section| section.kind != SectionKind::Slide)
    {
        return Err(fail(
            "PPTX export takes a presentation: every section must be a slide",
        ));
    }
    if !document.footnotes.is_empty() {
        return Err(fail("PPTX export does not write footnotes"));
    }
    let widescreen = PageSize {
        width: 960.0,
        height: 540.0,
        margin_left: 36.0,
        margin_right: 36.0,
        margin_top: 36.0,
        margin_bottom: 36.0,
    };
    // A slide added in the editor states no size and takes the deck's.
    let page = document
        .sections
        .iter()
        .find_map(|s| s.page_size)
        .unwrap_or(widescreen);
    if document
        .sections
        .iter()
        .filter_map(|s| s.page_size)
        .any(|other| (other.width, other.height) != (page.width, page.height))
    {
        return Err(fail("PPTX has one slide size, and these slides differ"));
    }
    // PresentationML bounds a slide to 1 to 56 inches.
    if ![page.width, page.height]
        .iter()
        .all(|v| (72.0..=4032.0).contains(v))
    {
        return Err(fail("the slide size is outside what PPTX allows"));
    }

    let mut parts: Vec<(String, Vec<u8>)> = Vec::new();
    let mut overrides = String::new();
    let declare = |name: &str, kind: &str, overrides: &mut String| {
        write!(
            overrides,
            "<Override PartName=\"/{name}\" ContentType=\"{CONTENT}.{kind}+xml\"/>"
        )
        .unwrap();
    };
    let mut media: Vec<(String, String)> = Vec::new();
    let mut slide_ids = String::new();
    let mut presentation_rels = vec![
        (
            "master".to_string(),
            "slideMaster",
            "slideMasters/slideMaster1.xml".to_string(),
        ),
        (
            "notesMaster".to_string(),
            "notesMaster",
            "notesMasters/notesMaster1.xml".to_string(),
        ),
        ("theme".to_string(), "theme", "theme/theme1.xml".to_string()),
    ];

    for (index, section) in document.sections.iter().enumerate() {
        let number = index + 1;
        let mut slide = Part::new(document);
        slide.relate("slideLayout", "../slideLayouts/slideLayout1.xml", false);
        slide.slide(section, page, &mut media)?;

        if !section.notes.is_empty() {
            let mut notes = Part::new(document);
            notes.relate("notesMaster", "../notesMasters/notesMaster1.xml", false);
            notes.relate("slide", &format!("../slides/slide{number}.xml"), false);
            let mut paragraphs = String::new();
            for block in &section.notes {
                notes.text(block, 400.0, &mut paragraphs)?;
            }
            notes.text_shape(Some("body"), None, &paragraphs);
            slide.relate(
                "notesSlide",
                &format!("../notesSlides/notesSlide{number}.xml"),
                false,
            );
            let name = format!("ppt/notesSlides/notesSlide{number}.xml");
            declare(&name, "presentationml.notesSlide", &mut overrides);
            parts.push((name, notes.finish("notes", "")));
            parts.push((
                format!("ppt/notesSlides/_rels/notesSlide{number}.xml.rels"),
                notes.rels(),
            ));
        }

        let name = format!("ppt/slides/slide{number}.xml");
        declare(&name, "presentationml.slide", &mut overrides);
        parts.push((name, slide.finish("sld", "")));
        parts.push((
            format!("ppt/slides/_rels/slide{number}.xml.rels"),
            slide.rels(),
        ));
        write!(
            slide_ids,
            "<p:sldId id=\"{}\" r:id=\"slide{number}\"/>",
            255 + number
        )
        .unwrap();
        presentation_rels.push((
            format!("slide{number}"),
            "slide",
            format!("slides/slide{number}.xml"),
        ));
    }

    for (asset, name) in &media {
        let bytes = document
            .asset(asset)
            .map(|a| a.bytes.clone())
            .unwrap_or_default();
        parts.push((format!("ppt/media/{name}"), bytes));
    }

    let size = format!("cx=\"{}\" cy=\"{}\"", emu(page.width), emu(page.height));
    let presentation = format!(
        "<p:presentation {NS}><p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"master\"/></p:sldMasterIdLst><p:notesMasterIdLst><p:notesMasterId r:id=\"notesMaster\"/></p:notesMasterIdLst><p:sldIdLst>{slide_ids}</p:sldIdLst><p:sldSz {size}/><p:notesSz cx=\"6858000\" cy=\"9144000\"/></p:presentation>"
    );
    let presentation_rels: Vec<(&str, &str, String)> = presentation_rels
        .iter()
        .map(|(id, kind, target)| (id.as_str(), *kind, target.clone()))
        .collect();
    parts.push(("ppt/presentation.xml".into(), presentation.into_bytes()));
    parts.push((
        "ppt/_rels/presentation.xml.rels".into(),
        relations(&presentation_rels),
    ));

    let master = format!(
        "<p:sldMaster {NS}><p:cSld>{}</p:cSld><p:clrMap {COLOR_MAP}/><p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"layout\"/></p:sldLayoutIdLst></p:sldMaster>",
        tree("")
    );
    let layout = format!(
        "<p:sldLayout {NS} type=\"obj\"><p:cSld name=\"Title and Content\">{}</p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>",
        tree("")
    );
    let notes_master = format!(
        "<p:notesMaster {NS}><p:cSld>{}</p:cSld><p:clrMap {COLOR_MAP}/></p:notesMaster>",
        tree("")
    );
    parts.push((
        "ppt/slideMasters/slideMaster1.xml".into(),
        master.into_bytes(),
    ));
    parts.push((
        "ppt/slideMasters/_rels/slideMaster1.xml.rels".into(),
        relations(&[
            (
                "layout",
                "slideLayout",
                "../slideLayouts/slideLayout1.xml".into(),
            ),
            ("theme", "theme", "../theme/theme1.xml".into()),
        ]),
    ));
    parts.push((
        "ppt/slideLayouts/slideLayout1.xml".into(),
        layout.into_bytes(),
    ));
    parts.push((
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels".into(),
        relations(&[(
            "master",
            "slideMaster",
            "../slideMasters/slideMaster1.xml".into(),
        )]),
    ));
    parts.push((
        "ppt/notesMasters/notesMaster1.xml".into(),
        notes_master.into_bytes(),
    ));
    parts.push((
        "ppt/notesMasters/_rels/notesMaster1.xml.rels".into(),
        relations(&[("theme", "theme", "../theme/theme2.xml".into())]),
    ));
    parts.push(("ppt/theme/theme1.xml".into(), theme()));
    parts.push(("ppt/theme/theme2.xml".into(), theme()));
    for (name, kind) in [
        ("ppt/presentation.xml", "presentationml.presentation.main"),
        (
            "ppt/slideMasters/slideMaster1.xml",
            "presentationml.slideMaster",
        ),
        (
            "ppt/slideLayouts/slideLayout1.xml",
            "presentationml.slideLayout",
        ),
        (
            "ppt/notesMasters/notesMaster1.xml",
            "presentationml.notesMaster",
        ),
        ("ppt/theme/theme1.xml", "theme"),
        ("ppt/theme/theme2.xml", "theme"),
    ] {
        declare(name, kind, &mut overrides);
    }

    let mut core = String::from(
        "<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\">",
    );
    for (tag, value) in [
        ("dc:title", &document.title),
        ("dc:creator", &document.author),
        ("dc:subject", &document.subject),
    ] {
        if let Some(value) = value {
            write!(core, "<{tag}>{}</{tag}>", xml(value)?).unwrap();
        }
    }
    core.push_str("</cp:coreProperties>");
    parts.push(("docProps/core.xml".into(), core.into_bytes()));
    parts.push((
        "_rels/.rels".into(),
        format!("<Relationships xmlns=\"{PKG}\"><Relationship Id=\"document\" Type=\"{R}/officeDocument\" Target=\"ppt/presentation.xml\"/><Relationship Id=\"core\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>").into_bytes(),
    ));
    let mut types = String::from(
        "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/>",
    );
    for extension in ["png", "jpeg", "gif", "bmp", "tiff"] {
        write!(
            types,
            "<Default Extension=\"{extension}\" ContentType=\"image/{extension}\"/>"
        )
        .unwrap();
    }
    write!(types, "<Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>{overrides}</Types>").unwrap();
    parts.insert(0, ("[Content_Types].xml".into(), types.into_bytes()));
    crate::container::zip_write::write(&parts)
}
