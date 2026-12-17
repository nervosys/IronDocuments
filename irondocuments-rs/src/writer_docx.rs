// SPDX-License-Identifier: AGPL-3.0-or-later
//! DOCX output for the supported semantic prose subset.
use crate::{PdfError, doc::*};
use std::fmt::Write;

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PKG: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const WP: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const PIC: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
/// English Metric Units per point.
const EMU: f64 = 12_700.0;
/// Default US Letter body width (6.5 in) in points for clamping image extents.
const MAX_IMAGE_WIDTH_PT: f64 = 468.0;
fn fail(message: &str) -> PdfError {
    PdfError::ExportError(message.into())
}
fn xml(text: &str) -> Result<String, PdfError> {
    if text.chars().any(|c| {
        matches!(c, '\u{fffe}' | '\u{ffff}') || (c < ' ' && !matches!(c, '\t' | '\n' | '\r'))
    }) {
        return Err(fail("DOCX content contains an invalid XML character"));
    }
    Ok(text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;"))
}
fn color(rgb: [f64; 3]) -> Result<String, PdfError> {
    if rgb
        .iter()
        .any(|n| !n.is_finite() || !(0.0..=1.0).contains(n))
    {
        return Err(fail("DOCX color must be finite RGB in 0..1"));
    }
    Ok(rgb
        .iter()
        .map(|n| format!("{:02X}", (n * 255.0).round() as u8))
        .collect())
}
fn run(run: &Run, out: &mut String) -> Result<(), PdfError> {
    let s = &run.style;
    if s.superscript && s.subscript {
        return Err(fail("a run cannot be both superscript and subscript"));
    }
    out.push_str("<w:r><w:rPr>");
    for (enabled, tag) in [
        (s.bold, "b"),
        (s.italic, "i"),
        (s.strikethrough, "strike"),
        (s.hidden, "vanish"),
    ] {
        if enabled {
            write!(out, "<w:{tag}/>").unwrap();
        }
    }
    if s.underline {
        out.push_str("<w:u w:val=\"single\"/>");
    }
    if s.superscript || s.subscript {
        write!(
            out,
            "<w:vertAlign w:val=\"{}\"/>",
            if s.superscript {
                "superscript"
            } else {
                "subscript"
            }
        )
        .unwrap();
    }
    if let Some(font) = s
        .font
        .as_deref()
        .or(if s.code { Some("Courier New") } else { None })
    {
        write!(
            out,
            "<w:rFonts w:ascii=\"{0}\" w:hAnsi=\"{0}\"/>",
            xml(font)?
        )
        .unwrap();
    }
    if let Some(size) = s.size {
        if !size.is_finite() || !(1.0..=1638.0).contains(&size) {
            return Err(fail("DOCX font size is outside supported bounds"));
        }
        write!(out, "<w:sz w:val=\"{}\"/>", (size * 2.0).round() as u32).unwrap();
    }
    if let Some(rgb) = s.color {
        write!(out, "<w:color w:val=\"{}\"/>", color(rgb)?).unwrap();
    }
    if let Some(rgb) = s.background {
        write!(out, "<w:shd w:fill=\"{}\"/>", color(rgb)?).unwrap();
    }
    out.push_str("</w:rPr>");
    // Explicit break/tab elements are interoperable with Word and independent readers.
    let mut segment = String::new();
    for c in run.text.chars().filter(|c| *c != '\r') {
        if matches!(c, '\n' | '\t') {
            write!(out, "<w:t xml:space=\"preserve\">{}</w:t>", xml(&segment)?).unwrap();
            segment.clear();
            out.push_str(if c == '\n' { "<w:br/>" } else { "<w:tab/>" });
        } else {
            segment.push(c);
        }
    }
    write!(
        out,
        "<w:t xml:space=\"preserve\">{}</w:t></w:r>",
        xml(&segment)?
    )
    .unwrap();
    Ok(())
}
struct Writer<'a> {
    document: &'a SemanticDoc,
    body: String,
    links: Vec<String>,
    media: Vec<(String, String)>,
    numbering: String,
    instances: String,
    next_list: u32,
    next_drawing_id: u32,
}
impl<'a> Writer<'a> {
    fn new(document: &'a SemanticDoc) -> Self {
        Self {
            document,
            body: String::new(),
            links: Vec::new(),
            media: Vec::new(),
            numbering: String::new(),
            instances: String::new(),
            next_list: 0,
            next_drawing_id: 0,
        }
    }

    fn drawing(&mut self, image: &ImageRef) -> Result<String, PdfError> {
        let asset = self
            .document
            .asset(&image.asset_id)
            .ok_or_else(|| fail("DOCX figure references a missing image asset"))?;
        let extension = match asset.media_type.as_str() {
            "image/png" => "png",
            "image/jpeg" | "image/jpg" => "jpeg",
            "image/gif" => "gif",
            "image/bmp" => "bmp",
            "image/tiff" => "tiff",
            _ => {
                return Err(fail(
                    "DOCX export writes PNG, JPEG, GIF, BMP and TIFF pictures only",
                ));
            }
        };
        let index = match self.media.iter().position(|(id, _)| id == &asset.id) {
            Some(found) => found,
            None => {
                let name = format!("image{}.{extension}", self.media.len() + 1);
                self.media.push((asset.id.clone(), name));
                self.media.len() - 1
            }
        };
        let rel_id = format!("img{}", index + 1);
        let usable = |v: &f64| v.is_finite() && *v > 0.0;
        let aspect = if asset.width > 0 && asset.height > 0 {
            f64::from(asset.height) / f64::from(asset.width)
        } else {
            0.75
        };
        let raw_w = image
            .width
            .filter(usable)
            .or((asset.width > 0).then(|| f64::from(asset.width) * 0.75))
            .unwrap_or(240.0);
        let w = raw_w.clamp(1.0, MAX_IMAGE_WIDTH_PT);
        let h = match (image.width.filter(usable), image.height.filter(usable)) {
            (Some(stated), Some(height)) => (height * w / stated).max(1.0),
            _ => (w * aspect).max(1.0),
        };
        let cx = (w * EMU).round().max(EMU) as u64;
        let cy = (h * EMU).round().max(EMU) as u64;
        self.next_drawing_id += 1;
        let id = self.next_drawing_id;
        let alt = xml(image.alt.as_deref().unwrap_or(""))?;
        Ok(format!(
            "<w:r><w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\"><wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:effectExtent l=\"0\" t=\"0\" r=\"0\" b=\"0\"/><wp:docPr id=\"{id}\" name=\"Picture {id}\" descr=\"{alt}\"/><wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect=\"1\"/></wp:cNvGraphicFramePr><a:graphic><a:graphicData uri=\"{PIC}\"><pic:pic><pic:nvPicPr><pic:cNvPr id=\"{id}\" name=\"Picture {id}\" descr=\"{alt}\"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed=\"{rel_id}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"
        ))
    }

    fn paragraph(&mut self, content: &[Inline], properties: &str) -> Result<(), PdfError> {
        write!(self.body, "<w:p><w:pPr>{properties}</w:pPr>").unwrap();
        for inline in content {
            match inline {
                Inline::Run(r) => run(r, &mut self.body)?,
                Inline::Break => self.body.push_str("<w:r><w:br/></w:r>"),
                Inline::Link { href, runs } => {
                    if let Some(anchor) = href.strip_prefix('#') {
                        write!(self.body, "<w:hyperlink w:anchor=\"{}\">", xml(anchor)?).unwrap();
                    } else {
                        self.links.push(href.clone());
                        write!(self.body, "<w:hyperlink r:id=\"link{}\">", self.links.len())
                            .unwrap();
                    }
                    for r in runs {
                        run(r, &mut self.body)?;
                    }
                    self.body.push_str("</w:hyperlink>");
                }
                Inline::Image(image) => {
                    let drawing = self.drawing(image)?;
                    self.body.push_str(&drawing);
                }
                Inline::FootnoteRef { .. } => {
                    return Err(fail("DOCX footnotes are not implemented; export refused"));
                }
            }
        }
        self.body.push_str("</w:p>");
        Ok(())
    }

    fn quote_blocks(&mut self, blocks: &[Block], depth: usize) -> Result<(), PdfError> {
        if depth > 64 {
            return Err(fail("DOCX nested content exceeds 64 levels"));
        }
        for block in blocks {
            match block {
                Block::Paragraph {
                    content,
                    align,
                    indent,
                } => {
                    if !indent.is_finite() || indent.abs() > 100_000.0 {
                        return Err(fail("DOCX paragraph indent is outside supported bounds"));
                    }
                    let align = match align {
                        Align::Left => "left",
                        Align::Center => "center",
                        Align::Right => "right",
                        Align::Justify => "both",
                    };
                    let extra_indent = if *indent > 0.0 {
                        format!(
                            "<w:ind w:left=\"{}\"/>",
                            ((36.0 + indent) * 20.0).round() as i64
                        )
                    } else {
                        String::new()
                    };
                    self.paragraph(
                        content,
                        &format!(
                            "<w:pStyle w:val=\"Quote\"/><w:jc w:val=\"{align}\"/>{extra_indent}"
                        ),
                    )?;
                }
                Block::Quote { blocks: inner } => self.quote_blocks(inner, depth + 1)?,
                other => self.blocks(std::slice::from_ref(other), depth + 1)?,
            }
        }
        Ok(())
    }
    fn blocks(&mut self, blocks: &[Block], depth: usize) -> Result<(), PdfError> {
        if depth > 64 {
            return Err(fail("DOCX nested content exceeds 64 levels"));
        }
        for block in blocks {
            match block {
                Block::Heading { level, content } => {
                    if !(1..=6).contains(level) {
                        return Err(fail("heading level must be 1..6"));
                    }
                    self.paragraph(
                        content,
                        &format!(
                            "<w:pStyle w:val=\"Heading{level}\"/><w:outlineLvl w:val=\"{}\"/>",
                            level - 1
                        ),
                    )?;
                }
                Block::Paragraph {
                    content,
                    align,
                    indent,
                } => {
                    if !indent.is_finite() || indent.abs() > 100_000.0 {
                        return Err(fail("DOCX paragraph indent is outside supported bounds"));
                    }
                    let align = match align {
                        Align::Left => "left",
                        Align::Center => "center",
                        Align::Right => "right",
                        Align::Justify => "both",
                    };
                    self.paragraph(
                        content,
                        &format!(
                            "<w:jc w:val=\"{align}\"/><w:ind w:left=\"{}\"/>",
                            (indent * 20.0).round() as i64
                        ),
                    )?;
                }
                Block::List(list) => {
                    if list.start == 0 || list.start > i32::MAX as u64 {
                        return Err(fail("DOCX list start is outside supported bounds"));
                    }
                    self.next_list += 1;
                    let id = self.next_list;
                    write!(self.numbering,"<w:abstractNum w:abstractNumId=\"{id}\"><w:multiLevelType w:val=\"singleLevel\"/><w:lvl w:ilvl=\"0\"><w:start w:val=\"{}\"/><w:numFmt w:val=\"{}\"/><w:lvlText w:val=\"{}\"/></w:lvl></w:abstractNum>",list.start,if list.ordered {"decimal"} else {"bullet"},if list.ordered {"%1."} else {"•"}).unwrap();
                    write!(
                        self.instances,
                        "<w:num w:numId=\"{id}\"><w:abstractNumId w:val=\"{id}\"/></w:num>"
                    )
                    .unwrap();
                    for item in &list.items {
                        if item.checked.is_some() || item.blocks.len() != 1 {
                            return Err(fail(
                                "DOCX task or multi-block list items are not implemented",
                            ));
                        }
                        let Block::Paragraph {
                            content,
                            align,
                            indent,
                        } = &item.blocks[0]
                        else {
                            return Err(fail("DOCX list items must be paragraphs"));
                        };
                        if *align != Align::Left || *indent != 0.0 {
                            return Err(fail(
                                "DOCX list paragraph alignment and indentation are not implemented",
                            ));
                        }
                        self.paragraph(
                            content,
                            &format!(
                                "<w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"{id}\"/></w:numPr>"
                            ),
                        )?;
                    }
                }
                Block::Table(table) => {
                    if table.header_rows > table.rows.len() {
                        return Err(fail("table header row count exceeds table size"));
                    }
                    let caption = table
                        .caption
                        .as_deref()
                        .map(str::trim)
                        .filter(|c| !c.is_empty());
                    if let Some(caption) = caption {
                        write!(
                            self.body,
                            "<w:p><w:pPr><w:pStyle w:val=\"Caption\"/><w:keepNext/></w:pPr><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
                            xml(caption)?
                        )
                        .unwrap();
                    }
                    self.body.push_str("<w:tbl><w:tblPr>");
                    if let Some(caption) = caption {
                        write!(self.body, "<w:tblCaption w:val=\"{}\"/>", xml(caption)?).unwrap();
                    }
                    self.body.push_str("</w:tblPr><w:tblGrid>");
                    let columns = table
                        .rows
                        .first()
                        .map_or(Some(0), |row| {
                            row.cells
                                .iter()
                                .try_fold(0_usize, |sum, cell| sum.checked_add(cell.col_span))
                        })
                        .ok_or_else(|| fail("table column count overflow"))?;
                    if columns == 0
                        || columns > 16384
                        || table.rows.iter().any(|row| {
                            row.cells
                                .iter()
                                .try_fold(0_usize, |sum, cell| sum.checked_add(cell.col_span))
                                != Some(columns)
                        })
                    {
                        return Err(fail(
                            "DOCX table rows must have consistent, bounded column spans",
                        ));
                    }
                    if !table.column_widths.is_empty() && table.column_widths.len() != columns {
                        return Err(fail("table widths must match the column grid"));
                    }
                    let defaults = vec![72.0; columns];
                    let widths = if table.column_widths.is_empty() {
                        &defaults
                    } else {
                        &table.column_widths
                    };
                    for width in widths {
                        if !width.is_finite() || *width <= 0.0 || *width > 100_000.0 {
                            return Err(fail("invalid DOCX table column width"));
                        }
                        write!(
                            self.body,
                            "<w:gridCol w:w=\"{}\"/>",
                            (width * 20.0).round() as u64
                        )
                        .unwrap();
                    }
                    self.body.push_str("</w:tblGrid>");
                    for (index, row) in table.rows.iter().enumerate() {
                        self.body.push_str("<w:tr>");
                        if index < table.header_rows {
                            self.body.push_str("<w:trPr><w:tblHeader/></w:trPr>");
                        }
                        for cell in &row.cells {
                            if cell.row_span != 1 || cell.col_span == 0 || cell.col_span > 16384 {
                                return Err(fail(
                                    "DOCX vertical table merges are not implemented or column span is invalid",
                                ));
                            }
                            write!(
                                self.body,
                                "<w:tc><w:tcPr><w:gridSpan w:val=\"{}\"/></w:tcPr>",
                                cell.col_span
                            )
                            .unwrap();
                            self.blocks(&cell.blocks, depth + 1)?;
                            // Word requires every cell to end with a paragraph.
                            if !matches!(
                                cell.blocks.last(),
                                Some(
                                    Block::Paragraph { .. }
                                        | Block::Heading { .. }
                                        | Block::List(_)
                                        | Block::Code { .. }
                                        | Block::PageBreak
                                        | Block::Figure { .. }
                                        | Block::Quote { .. }
                                )
                            ) {
                                self.body.push_str("<w:p/>");
                            }
                            self.body.push_str("</w:tc>");
                        }
                        self.body.push_str("</w:tr>");
                    }
                    self.body.push_str("</w:tbl>");
                }
                Block::Code { text, .. } => self.paragraph(
                    &[Inline::Run(Run::styled(
                        text,
                        TextStyle {
                            code: true,
                            ..Default::default()
                        },
                    ))],
                    "",
                )?,
                Block::PageBreak => self
                    .body
                    .push_str("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>"),
                // A word processor flows its text: the box's content is kept
                // and its position on the slide is not.
                Block::Frame(frame) => self.blocks(&frame.blocks, depth + 1)?,
                Block::Quote { blocks: inner } => self.quote_blocks(inner, depth + 1)?,
                Block::Figure { image, caption } => {
                    let drawing = self.drawing(image)?;
                    write!(
                        self.body,
                        "<w:p><w:pPr><w:jc w:val=\"center\"/></w:pPr>{drawing}</w:p>"
                    )
                    .unwrap();
                    if let Some(cap) = caption.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
                        write!(
                            self.body,
                            "<w:p><w:pPr><w:pStyle w:val=\"Caption\"/><w:jc w:val=\"center\"/></w:pPr><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
                            xml(cap)?
                        )
                        .unwrap();
                    }
                }
                Block::Divider => {
                    return Err(fail("DOCX dividers are not implemented; export refused"));
                }
            }
        }
        Ok(())
    }
}
/// Write modeled prose. Unimplemented content is refused, never silently dropped.
pub fn docx(document: &SemanticDoc) -> Result<Vec<u8>, PdfError> {
    if !document.footnotes.is_empty() {
        return Err(fail("DOCX footnotes are not implemented"));
    }
    let mut writer = Writer::new(document);
    for (index, section) in document.sections.iter().enumerate() {
        if section.kind != SectionKind::Flow || !section.notes.is_empty() || section.title.is_some()
        {
            return Err(fail(
                "DOCX requires prose sections without slide notes or section titles",
            ));
        }
        if index > 0 {
            writer
                .body
                .push_str("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>");
        }
        writer.blocks(&section.blocks, 0)?;
        if section.page_size.is_some() {
            return Err(fail("DOCX authored page geometry is not implemented"));
        }
    }
    let mut rels = format!(
        "<Relationships xmlns=\"{PKG}\"><Relationship Id=\"numbering\" Type=\"{R}/numbering\" Target=\"numbering.xml\"/>"
    );
    for (i, href) in writer.links.iter().enumerate() {
        write!(
            rels,
            "<Relationship Id=\"link{}\" Type=\"{R}/hyperlink\" Target=\"{}\" TargetMode=\"External\"/>",
            i + 1,
            xml(href)?
        )
        .unwrap();
    }
    for (i, (_, filename)) in writer.media.iter().enumerate() {
        write!(
            rels,
            "<Relationship Id=\"img{}\" Type=\"{R}/image\" Target=\"media/{filename}\"/>",
            i + 1
        )
        .unwrap();
    }
    write!(
        rels,
        "<Relationship Id=\"styles\" Type=\"{R}/styles\" Target=\"styles.xml\"/></Relationships>"
    )
    .unwrap();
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
    let mut content_types = String::from(
        "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/>",
    );
    for extension in ["png", "jpeg", "gif", "bmp", "tiff"] {
        write!(
            content_types,
            "<Default Extension=\"{extension}\" ContentType=\"image/{extension}\"/>"
        )
        .unwrap();
    }
    content_types.push_str("<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/><Override PartName=\"/word/numbering.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml\"/><Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/><Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/></Types>");
    let mut parts = vec![
        ("[Content_Types].xml".into(), content_types.into_bytes()),
        (
            "_rels/.rels".into(),
            format!(
                "<Relationships xmlns=\"{PKG}\"><Relationship Id=\"document\" Type=\"{R}/officeDocument\" Target=\"word/document.xml\"/><Relationship Id=\"core\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>"
            )
            .into_bytes(),
        ),
        (
            "word/document.xml".into(),
            format!(
                "<w:document xmlns:w=\"{W}\" xmlns:r=\"{R}\" xmlns:wp=\"{WP}\" xmlns:a=\"{A}\" xmlns:pic=\"{PIC}\"><w:body>{}</w:body></w:document>",
                writer.body
            )
            .into_bytes(),
        ),
        (
            "word/numbering.xml".into(),
            format!(
                "<w:numbering xmlns:w=\"{W}\">{}{}</w:numbering>",
                writer.numbering, writer.instances
            )
            .into_bytes(),
        ),
        ("word/_rels/document.xml.rels".into(), rels.into_bytes()),
        ("docProps/core.xml".into(), core.into_bytes()),
    ];
    let mut styles = format!(
        "<w:styles xmlns:w=\"{W}\"><w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/></w:style>"
    );
    for level in 1..=6 {
        write!(
            styles,
            "<w:style w:type=\"paragraph\" w:styleId=\"Heading{level}\"><w:name w:val=\"heading {level}\"/><w:basedOn w:val=\"Normal\"/><w:pPr><w:keepNext/><w:outlineLvl w:val=\"{}\"/></w:pPr><w:rPr><w:b/></w:rPr></w:style>",
            level - 1
        )
        .unwrap();
    }
    styles.push_str("<w:style w:type=\"paragraph\" w:styleId=\"Quote\"><w:name w:val=\"Quote\"/><w:basedOn w:val=\"Normal\"/><w:pPr><w:ind w:left=\"720\"/></w:pPr><w:rPr><w:i/></w:rPr></w:style>");
    styles.push_str("<w:style w:type=\"paragraph\" w:styleId=\"Caption\"><w:name w:val=\"caption\"/><w:basedOn w:val=\"Normal\"/><w:rPr><w:i/><w:sz w:val=\"20\"/></w:rPr></w:style>");
    styles.push_str("</w:styles>");
    parts.push(("word/styles.xml".into(), styles.into_bytes()));
    for (asset_id, filename) in &writer.media {
        let bytes = document
            .asset(asset_id)
            .map(|a| a.bytes.clone())
            .unwrap_or_default();
        parts.push((format!("word/media/{filename}"), bytes));
    }
    crate::container::zip_write::write(&parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn docx_preserves_prose_structure_styles_links_and_hidden_runs() {
        let mut doc = SemanticDoc::new();
        doc.title = Some("Report & review".into());
        doc.author = Some("IronDocuments".into());
        doc.push(Block::heading(2, "Résumé 文書"));
        doc.push(Block::Paragraph {
            content: vec![
                Inline::Run(Run::styled(
                    "Styled & visible",
                    TextStyle {
                        bold: true,
                        italic: true,
                        underline: true,
                        size: Some(14.0),
                        color: Some([1.0, 0.0, 0.0]),
                        ..Default::default()
                    },
                )),
                Inline::Break,
                Inline::Link {
                    href: "https://example.com/?a=1&b=2".into(),
                    runs: vec![Run::plain("Reference")],
                },
                Inline::Run(Run::styled(
                    "hidden evidence",
                    TextStyle {
                        hidden: true,
                        ..Default::default()
                    },
                )),
            ],
            align: Align::Center,
            indent: 12.0,
        });
        doc.push(Block::List(List {
            ordered: true,
            start: 3,
            items: vec![
                ListItem {
                    blocks: vec![Block::paragraph("First item")],
                    checked: None,
                },
                ListItem {
                    blocks: vec![Block::paragraph("Second item")],
                    checked: None,
                },
            ],
        }));
        doc.push(Block::Table(Table {
            caption: Some("Financial Summary".into()),
            header_rows: 1,
            rows: vec![
                Row {
                    cells: vec![Cell::text("Name"), Cell::text("Value")],
                },
                Row {
                    cells: vec![Cell::text("Revenue"), Cell::text("12.5")],
                },
            ],
            ..Default::default()
        }));
        let bytes = docx(&doc).unwrap();
        let reopened = crate::document::Document::open(&bytes).unwrap();
        let semantic = reopened.semantic_view();
        assert_eq!(semantic.title, doc.title);
        assert_eq!(semantic.author, doc.author);
        assert!(matches!(
            semantic.sections[0].blocks[0],
            Block::Heading { level: 2, .. }
        ));
        assert!(semantic.text().contains("Résumé 文書"));
        assert!(semantic.text().contains("Reference"));
        assert!(
            semantic
                .hidden_text()
                .iter()
                .any(|(_, text)| text.contains("hidden evidence"))
        );
        assert!(
            semantic.sections[0]
                .blocks
                .iter()
                .any(|b| matches!(b,Block::List(l) if l.ordered && l.items.len()==2))
        );
        assert!(semantic.sections[0].blocks.iter().any(|b| matches!(
            b,
            Block::Table(t)
                if t.rows.len() == 2 && t.caption.as_deref() == Some("Financial Summary")
        )));
        if let Ok(path) = std::env::var("IRONDOCUMENTS_DOCX_FIXTURE") {
            std::fs::write(path, bytes).unwrap();
        }
    }
    #[test]
    fn docx_round_trips_figures_captions_quotes_and_inline_images() {
        let mut doc = SemanticDoc::new();
        doc.title = Some("Visual Report".into());
        let png: Vec<u8> = vec![
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248, 207,
            192, 240, 31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
            96, 130,
        ];
        let mut image = doc.add_asset("image/png", png.clone());
        image.alt = Some("Pipeline chart".into());
        image.width = Some(180.0);
        image.height = Some(120.0);

        doc.push(Block::Quote {
            blocks: vec![Block::paragraph("Formats are adapters, never truth.")],
        });
        doc.push(Block::Figure {
            image: image.clone(),
            caption: Some("Figure 1: Local pipeline".into()),
        });
        doc.push(Block::Paragraph {
            content: vec![
                Inline::Run(Run::plain("Inline badge: ")),
                Inline::Image(image),
            ],
            align: Align::Left,
            indent: 0.0,
        });

        let bytes = docx(&doc).unwrap();
        // Image reused twice must be packaged once under word/media/image1.png.
        let archive = crate::container::zip::ZipArchive::open(&bytes).unwrap();
        assert_eq!(archive.read("word/media/image1.png").unwrap(), png);
        assert!(archive.read("word/media/image2.png").is_err());

        let reopened = crate::document::Document::open(&bytes).unwrap();
        let sem = reopened.semantic_view();
        assert_eq!(sem.assets.len(), 1);
        assert!(
            sem.sections[0]
                .blocks
                .iter()
                .any(|b| matches!(b, Block::Quote { .. })),
            "quote must round-trip: {:?}",
            sem.sections[0].blocks
        );
        assert!(
            sem.sections[0].blocks.iter().any(|b| matches!(
                b,
                Block::Figure { image, caption: Some(cap) }
                    if cap == "Figure 1: Local pipeline"
                        && image.alt.as_deref() == Some("Pipeline chart")
            )),
            "figure with caption and alt text must round-trip: {:?}",
            sem.sections[0].blocks
        );
        assert!(sem.text().contains("Formats are adapters, never truth."));
        assert!(sem.text().contains("Inline badge:"));
    }
    #[test]
    fn docx_refuses_unsupported_content_and_invalid_values() {
        let mut doc = SemanticDoc::new();
        // Missing image asset is refused.
        doc.push(Block::Figure {
            image: ImageRef::default(),
            caption: None,
        });
        assert!(docx(&doc).is_err());
        // Dividers remain explicitly refused.
        doc.sections[0].blocks = vec![Block::Divider];
        assert!(docx(&doc).unwrap_err().to_string().contains("dividers"));
        doc.sections[0].blocks = vec![Block::paragraph("invalid\u{0001}")];
        assert!(docx(&doc).is_err());
        doc.sections[0].blocks = vec![Block::Paragraph {
            content: vec![],
            align: Align::Left,
            indent: f64::NAN,
        }];
        assert!(docx(&doc).is_err());
        doc.sections[0].blocks.clear();
        doc.sections[0].kind = SectionKind::Sheet;
        assert!(docx(&doc).is_err());
    }
}
