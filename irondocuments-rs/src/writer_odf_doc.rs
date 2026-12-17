// SPDX-License-Identifier: AGPL-3.0-or-later
//! Pure-Rust OpenDocument 1.3 Text (`.odt`) and Presentation (`.odp`) writers.
//!
//! Emits standard-compliant OpenDocument 1.3 ZIP archives (uncompressed
//! `mimetype` first entry, `META-INF/manifest.xml`, `meta.xml`, `styles.xml`,
//! `content.xml`, and deduplicated `Pictures/<asset>` binary assets) using zero
//! external dependencies beyond the crate's built-in `zip_write` module.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use crate::PdfError;
use crate::doc::{
    Align, Asset, Block, Frame, ImageRef, Inline, List, PageSize, Run, Section, SemanticDoc, Table,
    TextStyle,
};

const ODT_MIME: &str = "application/vnd.oasis.opendocument.text";
const ODP_MIME: &str = "application/vnd.oasis.opendocument.presentation";

const MAX_XML_BYTES: usize = 64 * 1024 * 1024;
const MAX_NESTING: usize = 32;

/// Write a [`SemanticDoc`] as an OpenDocument 1.3 Text (`.odt`) archive.
pub fn odt(doc: &SemanticDoc) -> Result<Vec<u8>, PdfError> {
    let mut ctx = OdfBuild::new(doc);
    let mut body = String::with_capacity(4096);

    let sections: Vec<&Section> = if doc.sections.is_empty() {
        Vec::new()
    } else {
        doc.sections.iter().collect()
    };

    for (idx, section) in sections.iter().enumerate() {
        if idx > 0 {
            let p_style = ctx.para_style(Align::Left, 0.0, true, false);
            let _ = write!(body, "<text:p text:style-name=\"{p_style}\"/>");
        }
        if let Some(title) = section.title.as_deref().filter(|t| !t.trim().is_empty()) {
            body.push_str("<text:h text:outline-level=\"1\" text:style-name=\"Heading_20_1\">");
            push_xml_text(&mut body, title);
            body.push_str("</text:h>");
        }
        for block in &section.blocks {
            emit_block(block, &mut ctx, &mut body, 0, false)?;
            check_size(&body)?;
        }
        if !section.notes.is_empty() {
            let p_style = ctx.para_style(Align::Left, 18.0, false, true);
            for note in &section.notes {
                emit_block_in_note(note, &p_style, &mut ctx, &mut body)?;
            }
        }
    }

    let page_size = doc
        .sections
        .first()
        .and_then(|s| s.page_size)
        .unwrap_or_default();

    let content_xml = build_content_xml(
        &ctx.auto_styles_xml(),
        &format!("<office:text>{body}</office:text>"),
        false,
    );
    let styles_xml = build_styles_xml(page_size, false);
    let meta_xml = build_meta_xml(doc);
    pack_odf(ODT_MIME, content_xml, styles_xml, meta_xml, &ctx.pictures)
}

/// Write a [`SemanticDoc`] as an OpenDocument 1.3 Presentation (`.odp`) archive.
pub fn odp(doc: &SemanticDoc) -> Result<Vec<u8>, PdfError> {
    let mut ctx = OdfBuild::new(doc);
    let mut slides_xml = String::with_capacity(4096);

    let default_slide_size = PageSize {
        width: 720.0,
        height: 405.0,
        margin_left: 36.0,
        margin_right: 36.0,
        margin_top: 28.0,
        margin_bottom: 28.0,
    };

    let page_size = doc
        .sections
        .first()
        .and_then(|s| s.page_size)
        .filter(|ps| ps.width > 0.0 && ps.height > 0.0)
        .unwrap_or(default_slide_size);

    let sections: Vec<Section> = if doc.sections.is_empty() {
        vec![Section {
            page_size: Some(page_size),
            ..Section::default()
        }]
    } else {
        doc.sections.clone()
    };

    for (idx, section) in sections.iter().enumerate() {
        let slide_num = idx + 1;
        let _ = write!(
            slides_xml,
            "<draw:page draw:name=\"Slide {slide_num}\" draw:master-page-name=\"Default\">"
        );

        let sec_size = section.page_size.unwrap_or(page_size);
        let w = if sec_size.width > 0.0 {
            sec_size.width
        } else {
            page_size.width
        };
        let h = if sec_size.height > 0.0 {
            sec_size.height
        } else {
            page_size.height
        };
        let margin_x = (w * 0.06).clamp(24.0, 54.0);
        let content_w = (w - margin_x * 2.0).max(120.0);

        let mut cursor_y = (h * 0.07).clamp(20.0, 48.0);
        if let Some(title) = section.title.as_deref().filter(|t| !t.trim().is_empty()) {
            let title_h = (h * 0.16).clamp(44.0, 72.0);
            let _ = write!(
                slides_xml,
                "<draw:frame presentation:class=\"title\" svg:x=\"{margin_x:.2}pt\" svg:y=\"{cursor_y:.2}pt\" svg:width=\"{content_w:.2}pt\" svg:height=\"{title_h:.2}pt\"><draw:text-box><text:p text:style-name=\"Heading_20_1\">"
            );
            push_xml_text(&mut slides_xml, title);
            slides_xml.push_str("</text:p></draw:text-box></draw:frame>");
            cursor_y += title_h + 12.0;
        }

        // Partition explicit positioned frames from flowed body blocks.
        let mut flowed = Vec::new();
        let mut frames: Vec<&Frame> = Vec::new();
        let mut standalone_figures: Vec<(&ImageRef, Option<&str>)> = Vec::new();
        let mut standalone_tables: Vec<&Table> = Vec::new();

        for block in &section.blocks {
            match block {
                Block::Frame(frame) => frames.push(frame),
                Block::Figure { image, caption } => {
                    standalone_figures.push((image, caption.as_deref()));
                }
                Block::Table(table) => standalone_tables.push(table),
                other => flowed.push(other),
            }
        }

        if !flowed.is_empty() {
            let body_h = (h - cursor_y - 28.0).max(80.0);
            let mut inner = String::new();
            for block in flowed {
                emit_block(block, &mut ctx, &mut inner, 0, false)?;
            }
            if !inner.is_empty() {
                let _ = write!(
                    slides_xml,
                    "<draw:frame presentation:class=\"outline\" svg:x=\"{margin_x:.2}pt\" svg:y=\"{cursor_y:.2}pt\" svg:width=\"{content_w:.2}pt\" svg:height=\"{body_h:.2}pt\"><draw:text-box>{inner}</draw:text-box></draw:frame>"
                );
                cursor_y += (body_h * 0.45).min(140.0);
            }
        }

        for table in standalone_tables {
            if let Some(caption) = table.caption.as_deref().filter(|c| !c.trim().is_empty()) {
                let _ = write!(
                    slides_xml,
                    "<draw:frame svg:x=\"{margin_x:.2}pt\" svg:y=\"{cursor_y:.2}pt\" svg:width=\"{content_w:.2}pt\" svg:height=\"22pt\"><draw:text-box><text:p text:style-name=\"Table\">"
                );
                push_xml_text(&mut slides_xml, caption);
                slides_xml.push_str("</text:p></draw:text-box></draw:frame>");
                cursor_y += 26.0;
            }
            let mut tbl_xml = String::new();
            emit_table(table, &mut ctx, &mut tbl_xml, 0, false)?;
            let tbl_h = (h - cursor_y - 24.0).max(72.0);
            let _ = write!(
                slides_xml,
                "<draw:frame svg:x=\"{margin_x:.2}pt\" svg:y=\"{cursor_y:.2}pt\" svg:width=\"{content_w:.2}pt\" svg:height=\"{tbl_h:.2}pt\">{tbl_xml}</draw:frame>"
            );
            cursor_y += 90.0;
        }

        for (image, caption) in standalone_figures {
            emit_slide_image_frame(
                image,
                caption,
                margin_x,
                cursor_y,
                content_w,
                (h - cursor_y - 24.0).max(80.0),
                &mut ctx,
                &mut slides_xml,
            );
            cursor_y += 100.0;
        }

        frames.sort_by_key(|f| f.z);
        for frame in frames {
            emit_positioned_frame(frame, &mut ctx, &mut slides_xml)?;
        }

        if !section.notes.is_empty() {
            let mut notes_body = String::new();
            for block in &section.notes {
                emit_block(block, &mut ctx, &mut notes_body, 0, false)?;
            }
            if !notes_body.is_empty() {
                let _ = write!(
                    slides_xml,
                    "<presentation:notes><draw:frame presentation:class=\"notes\" svg:x=\"36pt\" svg:y=\"36pt\" svg:width=\"540pt\" svg:height=\"320pt\"><draw:text-box>{notes_body}</draw:text-box></draw:frame></presentation:notes>"
                );
            }
        }

        slides_xml.push_str("</draw:page>");
        check_size(&slides_xml)?;
    }

    let content_xml = build_content_xml(
        &ctx.auto_styles_xml(),
        &format!("<office:presentation>{slides_xml}</office:presentation>"),
        true,
    );
    let styles_xml = build_styles_xml(page_size, true);
    let meta_xml = build_meta_xml(doc);
    pack_odf(ODP_MIME, content_xml, styles_xml, meta_xml, &ctx.pictures)
}

// ============================================================================
// Style & Asset Registry
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TextStyleKey {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    code: bool,
    hidden: bool,
    font: Option<String>,
    size_tenths: Option<u32>,
    color: Option<[u8; 3]>,
    background: Option<[u8; 3]>,
}

impl TextStyleKey {
    fn from_style(style: &TextStyle) -> Option<Self> {
        let key = Self {
            bold: style.bold,
            italic: style.italic,
            underline: style.underline,
            strike: style.strikethrough,
            code: style.code,
            hidden: style.hidden,
            font: style.font.clone().filter(|f| !f.trim().is_empty()),
            size_tenths: style
                .size
                .filter(|s| s.is_finite() && *s > 0.0)
                .map(|s| (s * 10.0).round() as u32),
            color: style.color.map(rgb_to_u8),
            background: style.background.map(rgb_to_u8),
        };
        let is_plain = !key.bold
            && !key.italic
            && !key.underline
            && !key.strike
            && !key.code
            && !key.hidden
            && key.font.is_none()
            && key.size_tenths.is_none()
            && key.color.is_none()
            && key.background.is_none();
        if is_plain { None } else { Some(key) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ParaStyleKey {
    align: u8,
    indent_tenths: u32,
    break_before: bool,
    quote: bool,
}

struct PictureEntry {
    path: String,
    media_type: String,
    bytes: Vec<u8>,
}

struct OdfBuild<'a> {
    doc: &'a SemanticDoc,
    text_style_map: HashMap<TextStyleKey, String>,
    text_styles: Vec<(String, TextStyleKey)>,
    para_style_map: HashMap<ParaStyleKey, String>,
    para_styles: Vec<(String, ParaStyleKey)>,
    asset_paths: HashMap<String, String>,
    pictures: Vec<PictureEntry>,
    table_count: usize,
    note_count: usize,
}

impl<'a> OdfBuild<'a> {
    fn new(doc: &'a SemanticDoc) -> Self {
        Self {
            doc,
            text_style_map: HashMap::new(),
            text_styles: Vec::new(),
            para_style_map: HashMap::new(),
            para_styles: Vec::new(),
            asset_paths: HashMap::new(),
            pictures: Vec::new(),
            table_count: 0,
            note_count: 0,
        }
    }

    fn text_style(&mut self, style: &TextStyle) -> Option<String> {
        let key = TextStyleKey::from_style(style)?;
        if let Some(existing) = self.text_style_map.get(&key) {
            return Some(existing.clone());
        }
        let name = format!("T{}", self.text_styles.len() + 1);
        self.text_style_map.insert(key.clone(), name.clone());
        self.text_styles.push((name.clone(), key));
        Some(name)
    }

    fn para_style(&mut self, align: Align, indent: f64, break_before: bool, quote: bool) -> String {
        let align_code = match align {
            Align::Left => 0,
            Align::Center => 1,
            Align::Right => 2,
            Align::Justify => 3,
        };
        let indent_tenths = if indent.is_finite() && indent > 0.0 {
            (indent * 10.0).round() as u32
        } else {
            0
        };
        let key = ParaStyleKey {
            align: align_code,
            indent_tenths,
            break_before,
            quote,
        };
        if let Some(existing) = self.para_style_map.get(&key) {
            return existing.clone();
        }
        let name = format!("P{}", self.para_styles.len() + 1);
        self.para_style_map.insert(key.clone(), name.clone());
        self.para_styles.push((name.clone(), key));
        name
    }

    fn register_asset(&mut self, asset_id: &str) -> Option<String> {
        if let Some(existing) = self.asset_paths.get(asset_id) {
            return Some(existing.clone());
        }
        let asset: &Asset = self.doc.asset(asset_id)?;
        if asset.bytes.is_empty() {
            return None;
        }
        let ext = extension_for_media_type(&asset.media_type);
        let path = format!("Pictures/img{}.{ext}", self.pictures.len() + 1);
        self.pictures.push(PictureEntry {
            path: path.clone(),
            media_type: if asset.media_type.trim().is_empty() {
                "application/octet-stream".into()
            } else {
                asset.media_type.clone()
            },
            bytes: asset.bytes.clone(),
        });
        self.asset_paths.insert(asset_id.to_string(), path.clone());
        Some(path)
    }

    fn auto_styles_xml(&self) -> String {
        let mut out = String::new();
        for (name, key) in &self.para_styles {
            let parent = if key.quote { "Quotations" } else { "Standard" };
            let _ = write!(
                out,
                "<style:style style:name=\"{name}\" style:family=\"paragraph\" style:parent-style-name=\"{parent}\"><style:paragraph-properties"
            );
            match key.align {
                1 => out.push_str(" fo:text-align=\"center\""),
                2 => out.push_str(" fo:text-align=\"end\""),
                3 => out.push_str(" fo:text-align=\"justify\""),
                _ => {}
            }
            if key.indent_tenths > 0 {
                let _ = write!(
                    out,
                    " fo:margin-left=\"{:.1}pt\"",
                    key.indent_tenths as f64 / 10.0
                );
            }
            if key.break_before {
                out.push_str(" fo:break-before=\"page\"");
            }
            out.push_str("/></style:style>");
        }
        for (name, key) in &self.text_styles {
            let _ = write!(
                out,
                "<style:style style:name=\"{name}\" style:family=\"text\"><style:text-properties"
            );
            if key.bold {
                out.push_str(" fo:font-weight=\"bold\"");
            }
            if key.italic {
                out.push_str(" fo:font-style=\"italic\"");
            }
            if key.underline {
                out.push_str(
                    " style:text-underline-style=\"solid\" style:text-underline-width=\"auto\"",
                );
            }
            if key.strike {
                out.push_str(" style:text-line-through-style=\"solid\"");
            }
            if key.hidden {
                out.push_str(" text:display=\"none\"");
            }
            if let Some(font) = &key.font {
                out.push_str(" fo:font-family=\"");
                push_xml_attr(&mut out, font);
                out.push('"');
            } else if key.code {
                out.push_str(" fo:font-family=\"Courier New\" style:font-pitch=\"fixed\"");
            }
            if let Some(tenths) = key.size_tenths {
                let _ = write!(out, " fo:font-size=\"{:.1}pt\"", tenths as f64 / 10.0);
            }
            if let Some([r, g, b]) = key.color {
                let _ = write!(out, " fo:color=\"#{r:02x}{g:02x}{b:02x}\"");
            }
            if let Some([r, g, b]) = key.background {
                let _ = write!(out, " fo:background-color=\"#{r:02x}{g:02x}{b:02x}\"");
            }
            out.push_str("/></style:style>");
        }
        out
    }
}

// ============================================================================
// Block & Inline Emitters
// ============================================================================

fn emit_block(
    block: &Block,
    ctx: &mut OdfBuild<'_>,
    out: &mut String,
    depth: usize,
    in_quote: bool,
) -> Result<(), PdfError> {
    if depth > MAX_NESTING {
        return Err(PdfError::Unsupported(
            "document nesting exceeds OpenDocument writer limit".into(),
        ));
    }

    match block {
        Block::Heading { level, content } => {
            let lvl = (*level).clamp(1, 6);
            let _ = write!(
                out,
                "<text:h text:outline-level=\"{lvl}\" text:style-name=\"Heading_20_{lvl}\">"
            );
            emit_inlines(content, ctx, out)?;
            out.push_str("</text:h>");
        }
        Block::Paragraph {
            content,
            align,
            indent,
        } => {
            let style_name = if *align != Align::Left || *indent > 0.0 || in_quote {
                ctx.para_style(*align, *indent, false, in_quote)
            } else {
                "Standard".to_string()
            };
            let _ = write!(out, "<text:p text:style-name=\"{style_name}\">");
            emit_inlines(content, ctx, out)?;
            out.push_str("</text:p>");
        }
        Block::List(list) => {
            emit_list(list, ctx, out, depth)?;
        }
        Block::Table(table) => {
            emit_table(table, ctx, out, depth, true)?;
        }
        Block::Quote { blocks } => {
            for child in blocks {
                emit_block(child, ctx, out, depth + 1, true)?;
            }
        }
        Block::Code { text, .. } => {
            for line in text.split('\n') {
                out.push_str("<text:p text:style-name=\"Preformatted_20_Text\">");
                push_odf_runs_text(out, line);
                out.push_str("</text:p>");
            }
        }
        Block::Figure { image, caption } => {
            emit_figure_block(image, caption.as_deref(), ctx, out);
        }
        Block::Divider => {
            out.push_str("<text:p text:style-name=\"Horizontal_20_Line\"/>");
        }
        Block::PageBreak => {
            let style = ctx.para_style(Align::Left, 0.0, true, false);
            let _ = write!(out, "<text:p text:style-name=\"{style}\"/>");
        }
        Block::Frame(frame) => {
            emit_positioned_frame(frame, ctx, out)?;
        }
    }
    Ok(())
}

fn emit_block_in_note(
    block: &Block,
    p_style: &str,
    ctx: &mut OdfBuild<'_>,
    out: &mut String,
) -> Result<(), PdfError> {
    if let Block::Paragraph { content, .. } = block {
        let _ = write!(out, "<text:p text:style-name=\"{p_style}\">");
        emit_inlines(content, ctx, out)?;
        out.push_str("</text:p>");
        Ok(())
    } else {
        emit_block(block, ctx, out, 1, true)
    }
}

fn emit_list(
    list: &List,
    ctx: &mut OdfBuild<'_>,
    out: &mut String,
    depth: usize,
) -> Result<(), PdfError> {
    let style = if list.ordered { "LNumber" } else { "LBullet" };
    let _ = write!(out, "<text:list text:style-name=\"{style}\">");
    for item in &list.items {
        out.push_str("<text:list-item>");
        if let Some(checked) = item.checked {
            let prefix = if checked { "[x] " } else { "[ ] " };
            if let Some(Block::Paragraph {
                content,
                align,
                indent,
            }) = item.blocks.first()
            {
                let mut prefixed = Vec::with_capacity(content.len() + 1);
                prefixed.push(Inline::Run(Run::plain(prefix)));
                prefixed.extend(content.iter().cloned());
                emit_block(
                    &Block::Paragraph {
                        content: prefixed,
                        align: *align,
                        indent: *indent,
                    },
                    ctx,
                    out,
                    depth + 1,
                    false,
                )?;
                for extra in item.blocks.iter().skip(1) {
                    emit_block(extra, ctx, out, depth + 1, false)?;
                }
            } else {
                out.push_str("<text:p text:style-name=\"Standard\">");
                push_xml_text(out, prefix.trim_end());
                out.push_str("</text:p>");
                for child in &item.blocks {
                    emit_block(child, ctx, out, depth + 1, false)?;
                }
            }
        } else if item.blocks.is_empty() {
            out.push_str("<text:p text:style-name=\"Standard\"/>");
        } else {
            for child in &item.blocks {
                emit_block(child, ctx, out, depth + 1, false)?;
            }
        }
        out.push_str("</text:list-item>");
    }
    out.push_str("</text:list>");
    Ok(())
}

fn emit_table(
    table: &Table,
    ctx: &mut OdfBuild<'_>,
    out: &mut String,
    depth: usize,
    emit_caption_paragraph: bool,
) -> Result<(), PdfError> {
    if emit_caption_paragraph
        && let Some(caption) = table.caption.as_deref().filter(|c| !c.trim().is_empty())
    {
        out.push_str("<text:p text:style-name=\"Table\">");
        push_xml_text(out, caption);
        out.push_str("</text:p>");
    }

    ctx.table_count += 1;
    let table_name = format!("Table{}", ctx.table_count);

    // Determine maximum column count accounting for col_span.
    let mut max_cols = table.column_widths.len();
    for row in &table.rows {
        let cols: usize = row.cells.iter().map(|c| c.col_span.max(1)).sum();
        max_cols = max_cols.max(cols);
    }
    let max_cols = max_cols.max(1);

    let _ = write!(out, "<table:table table:name=\"{table_name}\">");
    if max_cols == 1 {
        out.push_str("<table:table-column/>");
    } else {
        let _ = write!(
            out,
            "<table:table-column table:number-columns-repeated=\"{max_cols}\"/>"
        );
    }

    // Track cells covered by vertical row spans from earlier rows:
    // map (row_index, col_index) -> true.
    let mut covered: BTreeMap<(usize, usize), bool> = BTreeMap::new();
    let header_rows = table.header_rows.min(table.rows.len());

    if header_rows > 0 {
        out.push_str("<table:table-header-rows>");
    }

    for (r_idx, row) in table.rows.iter().enumerate() {
        if header_rows > 0 && r_idx == header_rows {
            out.push_str("</table:table-header-rows>");
        }
        out.push_str("<table:table-row>");
        let mut col_cursor = 0usize;
        for cell in &row.cells {
            while covered.contains_key(&(r_idx, col_cursor)) {
                out.push_str("<table:covered-table-cell/>");
                col_cursor += 1;
            }
            let cs = cell.col_span.max(1);
            let rs = cell.row_span.max(1);
            out.push_str("<table:table-cell office:value-type=\"string\"");
            if cs > 1 {
                let _ = write!(out, " table:number-columns-spanned=\"{cs}\"");
            }
            if rs > 1 {
                let _ = write!(out, " table:number-rows-spanned=\"{rs}\"");
            }
            out.push('>');
            if cell.blocks.is_empty() {
                out.push_str("<text:p text:style-name=\"Standard\"/>");
            } else {
                for block in &cell.blocks {
                    emit_block(block, ctx, out, depth + 1, false)?;
                }
            }
            out.push_str("</table:table-cell>");

            for dr in 0..rs {
                for dc in 0..cs {
                    if dr == 0 && dc == 0 {
                        continue;
                    }
                    covered.insert((r_idx + dr, col_cursor + dc), true);
                }
            }
            for _ in 1..cs {
                out.push_str("<table:covered-table-cell/>");
            }
            col_cursor += cs;
        }
        while col_cursor < max_cols {
            if covered.contains_key(&(r_idx, col_cursor)) {
                out.push_str("<table:covered-table-cell/>");
            } else {
                out.push_str(
                    "<table:table-cell><text:p text:style-name=\"Standard\"/></table:table-cell>",
                );
            }
            col_cursor += 1;
        }
        out.push_str("</table:table-row>");
    }

    if header_rows > 0 && header_rows == table.rows.len() {
        out.push_str("</table:table-header-rows>");
    }
    out.push_str("</table:table>");
    Ok(())
}

fn emit_figure_block(
    image: &ImageRef,
    caption: Option<&str>,
    ctx: &mut OdfBuild<'_>,
    out: &mut String,
) {
    if let Some(href) = ctx.register_asset(&image.asset_id) {
        let w = image
            .width
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(240.0);
        let h = image
            .height
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(160.0);
        out.push_str("<text:p text:style-name=\"Standard\">");
        let _ = write!(
            out,
            "<draw:frame draw:name=\"{}\" text:anchor-type=\"as-char\" svg:width=\"{w:.2}pt\" svg:height=\"{h:.2}pt\">",
            xml_attr_string(image.alt.as_deref().unwrap_or(&image.asset_id))
        );
        let _ = write!(
            out,
            "<draw:image xlink:href=\"{href}\" xlink:type=\"simple\" xlink:show=\"embed\" xlink:actuate=\"onLoad\"/>"
        );
        if let Some(alt) = image.alt.as_deref().filter(|a| !a.trim().is_empty()) {
            out.push_str("<svg:desc>");
            push_xml_text(out, alt);
            out.push_str("</svg:desc>");
        }
        out.push_str("</draw:frame></text:p>");
    } else if let Some(alt) = image.alt.as_deref().filter(|a| !a.trim().is_empty()) {
        out.push_str("<text:p text:style-name=\"Standard\">");
        push_xml_text(out, alt);
        out.push_str("</text:p>");
    }
    if let Some(cap) = caption.filter(|c| !c.trim().is_empty()) {
        out.push_str("<text:p text:style-name=\"Illustration\">");
        push_xml_text(out, cap);
        out.push_str("</text:p>");
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_slide_image_frame(
    image: &ImageRef,
    caption: Option<&str>,
    x: f64,
    y: f64,
    max_w: f64,
    max_h: f64,
    ctx: &mut OdfBuild<'_>,
    out: &mut String,
) {
    let w = image
        .width
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(240.0)
        .min(max_w);
    let h = image
        .height
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(150.0)
        .min(max_h);
    if let Some(href) = ctx.register_asset(&image.asset_id) {
        let _ = write!(
            out,
            "<draw:frame draw:name=\"{}\" svg:x=\"{x:.2}pt\" svg:y=\"{y:.2}pt\" svg:width=\"{w:.2}pt\" svg:height=\"{h:.2}pt\"><draw:image xlink:href=\"{href}\" xlink:type=\"simple\" xlink:show=\"embed\" xlink:actuate=\"onLoad\"/>",
            xml_attr_string(image.alt.as_deref().unwrap_or(&image.asset_id))
        );
        if let Some(alt) = image.alt.as_deref().filter(|a| !a.trim().is_empty()) {
            out.push_str("<svg:desc>");
            push_xml_text(out, alt);
            out.push_str("</svg:desc>");
        }
        out.push_str("</draw:frame>");
    }
    if let Some(cap) = caption.filter(|c| !c.trim().is_empty()) {
        let cap_y = y + h + 6.0;
        let _ = write!(
            out,
            "<draw:frame svg:x=\"{x:.2}pt\" svg:y=\"{cap_y:.2}pt\" svg:width=\"{max_w:.2}pt\" svg:height=\"24pt\"><draw:text-box><text:p text:style-name=\"Illustration\">"
        );
        push_xml_text(out, cap);
        out.push_str("</text:p></draw:text-box></draw:frame>");
    }
}

fn emit_positioned_frame(
    frame: &Frame,
    ctx: &mut OdfBuild<'_>,
    out: &mut String,
) -> Result<(), PdfError> {
    let x = if frame.x.is_finite() { frame.x } else { 36.0 };
    let y = if frame.y.is_finite() { frame.y } else { 36.0 };
    let w = if frame.width.is_finite() && frame.width > 0.0 {
        frame.width
    } else {
        240.0
    };
    let h = if frame.height.is_finite() && frame.height > 0.0 {
        frame.height
    } else {
        100.0
    };

    if frame.blocks.len() == 1
        && let Block::Figure {
            image,
            caption: None,
        } = &frame.blocks[0]
        && let Some(href) = ctx.register_asset(&image.asset_id)
    {
        let _ = write!(
            out,
            "<draw:frame draw:name=\"{}\" draw:z-index=\"{}\" svg:x=\"{x:.2}pt\" svg:y=\"{y:.2}pt\" svg:width=\"{w:.2}pt\" svg:height=\"{h:.2}pt\"><draw:image xlink:href=\"{href}\" xlink:type=\"simple\" xlink:show=\"embed\" xlink:actuate=\"onLoad\"/>",
            xml_attr_string(image.alt.as_deref().unwrap_or(&image.asset_id)),
            frame.z
        );
        if let Some(alt) = image.alt.as_deref().filter(|a| !a.trim().is_empty()) {
            out.push_str("<svg:desc>");
            push_xml_text(out, alt);
            out.push_str("</svg:desc>");
        }
        out.push_str("</draw:frame>");
        return Ok(());
    }

    let mut inner = String::new();
    for child in &frame.blocks {
        emit_block(child, ctx, &mut inner, 1, false)?;
    }
    let _ = write!(
        out,
        "<draw:frame draw:z-index=\"{}\" svg:x=\"{x:.2}pt\" svg:y=\"{y:.2}pt\" svg:width=\"{w:.2}pt\" svg:height=\"{h:.2}pt\"><draw:text-box>{inner}</draw:text-box></draw:frame>",
        frame.z
    );
    Ok(())
}

fn emit_inlines(
    inlines: &[Inline],
    ctx: &mut OdfBuild<'_>,
    out: &mut String,
) -> Result<(), PdfError> {
    for inline in inlines {
        match inline {
            Inline::Run(run) => emit_run(run, ctx, out),
            Inline::Link { href, runs } => {
                out.push_str("<text:a xlink:type=\"simple\" xlink:href=\"");
                push_xml_attr(out, href);
                out.push_str("\">");
                for run in runs {
                    emit_run(run, ctx, out);
                }
                out.push_str("</text:a>");
            }
            Inline::Image(image) => {
                if let Some(href) = ctx.register_asset(&image.asset_id) {
                    let w = image
                        .width
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .unwrap_or(120.0);
                    let h = image
                        .height
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .unwrap_or(80.0);
                    let _ = write!(
                        out,
                        "<draw:frame draw:name=\"{}\" text:anchor-type=\"as-char\" svg:width=\"{w:.2}pt\" svg:height=\"{h:.2}pt\"><draw:image xlink:href=\"{href}\" xlink:type=\"simple\" xlink:show=\"embed\" xlink:actuate=\"onLoad\"/>",
                        xml_attr_string(image.alt.as_deref().unwrap_or(&image.asset_id))
                    );
                    if let Some(alt) = image.alt.as_deref().filter(|a| !a.trim().is_empty()) {
                        out.push_str("<svg:desc>");
                        push_xml_text(out, alt);
                        out.push_str("</svg:desc>");
                    }
                    out.push_str("</draw:frame>");
                }
            }
            Inline::FootnoteRef { index } => {
                if let Some(footnote) = ctx.doc.footnotes.get(*index) {
                    ctx.note_count += 1;
                    let note_id = format!("ftn{}", ctx.note_count);
                    let default_label = ctx.note_count.to_string();
                    let label = footnote.label.as_deref().unwrap_or(&default_label);
                    let _ = write!(
                        out,
                        "<text:note text:id=\"{note_id}\" text:note-class=\"footnote\"><text:note-citation>"
                    );
                    push_xml_text(out, label);
                    out.push_str("</text:note-citation><text:note-body>");
                    for block in &footnote.blocks {
                        emit_block(block, ctx, out, 1, false)?;
                    }
                    out.push_str("</text:note-body></text:note>");
                }
            }
            Inline::Break => out.push_str("<text:line-break/>"),
        }
    }
    Ok(())
}

fn emit_run(run: &Run, ctx: &mut OdfBuild<'_>, out: &mut String) {
    if run.text.is_empty() {
        return;
    }
    if let Some(style_name) = ctx.text_style(&run.style) {
        let _ = write!(out, "<text:span text:style-name=\"{style_name}\">");
        push_odf_runs_text(out, &run.text);
        out.push_str("</text:span>");
    } else {
        push_odf_runs_text(out, &run.text);
    }
}

/// Emit text inside `<text:p>` / `<text:span>` preserving runs of spaces (`<text:s>`),
/// tabs (`<text:tab/>`), and explicit newlines (`<text:line-break/>`) per ODF 1.3.
fn push_odf_runs_text(out: &mut String, text: &str) {
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\n' => out.push_str("<text:line-break/>"),
            '\r' => {}
            '\t' => out.push_str("<text:tab/>"),
            ' ' => {
                let mut count = 1usize;
                while chars.peek() == Some(&' ') {
                    chars.next();
                    count += 1;
                }
                out.push(' ');
                if count > 1 {
                    let extra = count - 1;
                    if extra == 1 {
                        out.push_str("<text:s/>");
                    } else {
                        let _ = write!(out, "<text:s text:c=\"{extra}\"/>");
                    }
                }
            }
            other => push_xml_char(out, other),
        }
    }
}

// ============================================================================
// ODF Package Assembly (`content.xml`, `styles.xml`, `meta.xml`, `manifest.xml`)
// ============================================================================

fn build_content_xml(auto_styles: &str, body_inner: &str, is_presentation: bool) -> String {
    let pres_ns = if is_presentation {
        " xmlns:presentation=\"urn:oasis:names:tc:opendocument:xmlns:presentation:1.0\""
    } else {
        ""
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
<office:document-content \
xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" \
xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" \
xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
xmlns:draw=\"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0\" \
xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" \
xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
xmlns:svg=\"urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0\"\
{pres_ns} \
office:version=\"1.3\">\
<office:automatic-styles>{auto_styles}</office:automatic-styles>\
<office:body>{body_inner}</office:body>\
</office:document-content>"
    )
}

fn build_styles_xml(page: PageSize, is_presentation: bool) -> String {
    let w = if page.width.is_finite() && page.width > 0.0 {
        page.width
    } else if is_presentation {
        720.0
    } else {
        612.0
    };
    let h = if page.height.is_finite() && page.height > 0.0 {
        page.height
    } else if is_presentation {
        405.0
    } else {
        792.0
    };
    let ml = page.margin_left.max(0.0);
    let mr = page.margin_right.max(0.0);
    let mt = page.margin_top.max(0.0);
    let mb = page.margin_bottom.max(0.0);

    let mut headings = String::new();
    for lvl in 1..=6u8 {
        let size = match lvl {
            1 => 20,
            2 => 16,
            3 => 14,
            4 => 12,
            _ => 11,
        };
        let _ = write!(
            headings,
            "<style:style style:name=\"Heading_20_{lvl}\" style:display-name=\"Heading {lvl}\" style:family=\"paragraph\" style:parent-style-name=\"Heading\" style:default-outline-level=\"{lvl}\"><style:text-properties fo:font-weight=\"bold\" fo:font-size=\"{size}pt\"/></style:style>"
        );
    }

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
<office:document-styles \
xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" \
xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" \
xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" \
office:version=\"1.3\">\
<office:styles>\
<style:style style:name=\"Standard\" style:family=\"paragraph\"><style:text-properties fo:font-family=\"Liberation Sans\" fo:font-size=\"11pt\"/></style:style>\
<style:style style:name=\"Heading\" style:family=\"paragraph\" style:parent-style-name=\"Standard\"><style:text-properties fo:font-weight=\"bold\"/></style:style>\
{headings}\
<style:style style:name=\"Quotations\" style:family=\"paragraph\" style:parent-style-name=\"Standard\"><style:paragraph-properties fo:margin-left=\"24pt\"/><style:text-properties fo:font-style=\"italic\"/></style:style>\
<style:style style:name=\"Preformatted_20_Text\" style:display-name=\"Preformatted Text\" style:family=\"paragraph\" style:parent-style-name=\"Standard\"><style:text-properties fo:font-family=\"Courier New\" style:font-pitch=\"fixed\" fo:font-size=\"10pt\"/></style:style>\
<style:style style:name=\"Caption\" style:family=\"paragraph\" style:parent-style-name=\"Standard\"><style:text-properties fo:font-style=\"italic\" fo:font-size=\"10pt\"/></style:style>\
<style:style style:name=\"Illustration\" style:family=\"paragraph\" style:parent-style-name=\"Caption\"/>\
<style:style style:name=\"Table\" style:family=\"paragraph\" style:parent-style-name=\"Caption\"/>\
<style:style style:name=\"Horizontal_20_Line\" style:display-name=\"Horizontal Line\" style:family=\"paragraph\" style:parent-style-name=\"Standard\"><style:paragraph-properties fo:border-bottom=\"0.75pt solid #888888\"/></style:style>\
<text:list-style style:name=\"LBullet\"><text:list-level-style-bullet text:level=\"1\" text:bullet-char=\"•\"/><text:list-level-style-bullet text:level=\"2\" text:bullet-char=\"◦\"/></text:list-style>\
<text:list-style style:name=\"LNumber\"><text:list-level-style-number text:level=\"1\" style:num-suffix=\".\" style:num-format=\"1\"/><text:list-level-style-number text:level=\"2\" style:num-suffix=\".\" style:num-format=\"a\"/></text:list-style>\
</office:styles>\
<office:automatic-styles>\
<style:page-layout style:name=\"PM1\"><style:page-layout-properties fo:page-width=\"{w:.2}pt\" fo:page-height=\"{h:.2}pt\" fo:margin-top=\"{mt:.2}pt\" fo:margin-bottom=\"{mb:.2}pt\" fo:margin-left=\"{ml:.2}pt\" fo:margin-right=\"{mr:.2}pt\"/></style:page-layout>\
</office:automatic-styles>\
<office:master-styles>\
<style:master-page style:name=\"Default\" style:page-layout-name=\"PM1\"/>\
</office:master-styles>\
</office:document-styles>"
    )
}

fn build_meta_xml(doc: &SemanticDoc) -> String {
    let mut fields = String::new();
    if let Some(title) = doc.title.as_deref().filter(|s| !s.trim().is_empty()) {
        fields.push_str("<dc:title>");
        push_xml_text(&mut fields, title);
        fields.push_str("</dc:title>");
    }
    if let Some(author) = doc.author.as_deref().filter(|s| !s.trim().is_empty()) {
        fields.push_str("<dc:creator>");
        push_xml_text(&mut fields, author);
        fields.push_str("</dc:creator>");
    }
    if let Some(subject) = doc.subject.as_deref().filter(|s| !s.trim().is_empty()) {
        fields.push_str("<dc:subject>");
        push_xml_text(&mut fields, subject);
        fields.push_str("</dc:subject>");
    }
    if let Some(created) = doc.created.as_deref().filter(|s| !s.trim().is_empty()) {
        fields.push_str("<meta:creation-date>");
        push_xml_text(&mut fields, created);
        fields.push_str("</meta:creation-date>");
    }
    if let Some(modified) = doc.modified.as_deref().filter(|s| !s.trim().is_empty()) {
        fields.push_str("<dc:date>");
        push_xml_text(&mut fields, modified);
        fields.push_str("</dc:date>");
    }
    let creator = doc.creator.as_deref().unwrap_or("IronDocuments");
    fields.push_str("<meta:initial-creator>");
    push_xml_text(&mut fields, creator);
    fields.push_str(
        "</meta:initial-creator><meta:generator>IronDocuments ODF 1.3 Writer</meta:generator>",
    );

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
<office:document-meta \
xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
xmlns:meta=\"urn:oasis:names:tc:opendocument:xmlns:meta:1.0\" \
office:version=\"1.3\">\
<office:meta>{fields}</office:meta>\
</office:document-meta>"
    )
}

fn pack_odf(
    mime: &str,
    content_xml: String,
    styles_xml: String,
    meta_xml: String,
    pictures: &[PictureEntry],
) -> Result<Vec<u8>, PdfError> {
    let mut pic_manifest = String::new();
    for pic in pictures {
        let _ = write!(
            pic_manifest,
            "<manifest:file-entry manifest:full-path=\"{}\" manifest:media-type=\"{}\"/>",
            xml_attr_string(&pic.path),
            xml_attr_string(&pic.media_type)
        );
    }
    let manifest_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
<manifest:manifest xmlns:manifest=\"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0\" manifest:version=\"1.3\">\
<manifest:file-entry manifest:full-path=\"/\" manifest:version=\"1.3\" manifest:media-type=\"{mime}\"/>\
<manifest:file-entry manifest:full-path=\"content.xml\" manifest:media-type=\"text/xml\"/>\
<manifest:file-entry manifest:full-path=\"styles.xml\" manifest:media-type=\"text/xml\"/>\
<manifest:file-entry manifest:full-path=\"meta.xml\" manifest:media-type=\"text/xml\"/>\
{pic_manifest}\
</manifest:manifest>"
    );

    let mut parts: Vec<(String, Vec<u8>)> = Vec::with_capacity(5 + pictures.len());
    // Per OpenDocument 1.3 Part 2 §3.3, `mimetype` MUST be the first ZIP entry.
    parts.push(("mimetype".into(), mime.as_bytes().to_vec()));
    parts.push(("content.xml".into(), content_xml.into_bytes()));
    parts.push(("styles.xml".into(), styles_xml.into_bytes()));
    parts.push(("meta.xml".into(), meta_xml.into_bytes()));
    for pic in pictures {
        parts.push((pic.path.clone(), pic.bytes.clone()));
    }
    parts.push(("META-INF/manifest.xml".into(), manifest_xml.into_bytes()));
    crate::container::zip_write::write(&parts)
}

// ============================================================================
// Utilities
// ============================================================================

fn check_size(xml: &str) -> Result<(), PdfError> {
    if xml.len() > MAX_XML_BYTES {
        return Err(PdfError::Unsupported(
            "OpenDocument XML exceeds 64 MiB output limit".into(),
        ));
    }
    Ok(())
}

fn rgb_to_u8(rgb: [f64; 3]) -> [u8; 3] {
    [
        (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

fn extension_for_media_type(media_type: &str) -> &'static str {
    match media_type.trim().to_ascii_lowercase().as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        _ => "bin",
    }
}

fn is_valid_xml_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
    )
}

fn push_xml_char(out: &mut String, ch: char) {
    if !is_valid_xml_char(ch) {
        return;
    }
    match ch {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        _ => out.push(ch),
    }
}

fn push_xml_text(out: &mut String, text: &str) {
    for ch in text.chars() {
        push_xml_char(out, ch);
    }
}

fn push_xml_attr(out: &mut String, text: &str) {
    for ch in text.chars() {
        if !is_valid_xml_char(ch) {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
}

fn xml_attr_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    push_xml_attr(&mut out, text);
    out
}
