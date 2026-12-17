// SPDX-License-Identifier: AGPL-3.0-or-later
//! PresentationML (`.pptx`) reader.
//!
//! Each slide becomes one [`Section`], with its title placeholder promoted to
//! the section title and its speaker notes kept separately. That structure is
//! what makes a deck useful to an agent: "which slide said this" survives into
//! Markdown, chunk provenance and the structure tree.
//!
//! Two details drive the shape of this reader:
//!
//! - **Slide order comes from `<p:sldIdLst>`, not from part names.** Reordering
//!   slides in PowerPoint rewrites that list and leaves `slide1.xml`,
//!   `slide2.xml` where they are, so reading parts by name gives the *original*
//!   order rather than the current one.
//! - **A slide's text is in DrawingML, not PresentationML.** The shapes are
//!   `<p:sp>` but the text inside them is `<a:t>` in the drawing namespace —
//!   the same namespace a chart or a diagram uses. Matching local names alone
//!   would confuse `<a:t>` with `<w:t>`, which is why the reader matches on
//!   resolved namespaces.
//!
//! Unlike a word processor document, a slide carries real geometry: shapes have
//! explicit positions and the deck has a page size. Those are read here so the
//! typesetter can honour them rather than reflowing a layout the author placed
//! by hand.

use std::collections::HashMap;

use crate::PdfError;
use crate::container::zip::ZipArchive;
use crate::doc::{
    Align, Block, Cell, ImageRef, Inline, List, ListItem, PageSize, Row, Run, Section, SectionKind,
    SemanticDoc, Table, TextStyle, image_media_type, inline_text,
};
use crate::formats::ooxml::{Package, Rels, attr_i64, emu_to_points, rel_id};
use crate::formats::{CaptionRole, caption_style_role, link_captions};
use crate::xml::{Element, Event, Reader, ns};

/// Cap on slides read, bounding a corrupt slide list.
const MAX_SLIDES: usize = 5_000;

/// Parse a PresentationML package.
pub fn parse(archive: &ZipArchive, package: &Package) -> Result<SemanticDoc, PdfError> {
    let presentation = archive.read(&package.main_part)?;
    let base = package.base();

    let (slide_ids, page_size) = read_presentation(&presentation);
    let mut document = SemanticDoc::default();
    let mut images: HashMap<String, String> = HashMap::new();
    // One part for the whole presentation, so it is read once rather than
    // per slide.
    let table_styles = read_table_styles(archive, &base);

    for relationship in slide_ids.into_iter().take(MAX_SLIDES) {
        let Some(path) = package.main_rels.resolve(&base, &relationship) else {
            continue;
        };
        let Some(bytes) = archive.read_optional(&path) else {
            continue;
        };

        let slide_rels = Rels::for_part(archive, &path);
        let slide_base = crate::formats::ooxml::split_path(&path).0;

        let mut slide = SlideReader {
            archive,
            rels: &slide_rels,
            base: slide_base,
            document: &mut document,
            images: &mut images,
            table_styles: &table_styles,
        };
        let (title, blocks) = slide.read_slide(&bytes, false);

        // Notes live in a separate part, reachable only through this slide's
        // own relationships.
        let notes = slide_rels
            .find("notesSlide")
            .and_then(|rel| {
                let notes_path = crate::formats::ooxml::resolve_path(&slide.base, &rel.target);
                archive.read_optional(&notes_path)
            })
            .map(|bytes| {
                let mut reader = SlideReader {
                    archive,
                    rels: &slide_rels,
                    base: crate::formats::ooxml::split_path(&path).0,
                    document: &mut document,
                    images: &mut images,
                    table_styles: &table_styles,
                };
                reader.read_slide(&bytes, true).1
            })
            .unwrap_or_default();

        document.sections.push(Section {
            kind: SectionKind::Slide,
            title,
            blocks,
            notes,
            page_size,
        });
    }

    if document.sections.is_empty() {
        return Err(PdfError::MissingPart("pptx contains no slides".into()));
    }
    Ok(document)
}

/// Read the slide list and page size from `ppt/presentation.xml`.
fn read_presentation(xml: &[u8]) -> (Vec<String>, Option<PageSize>) {
    let mut slides = Vec::new();
    let mut page_size = None;

    let mut reader = Reader::new(xml);
    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        match element.local.as_str() {
            // The presentation order, which need not match the part names.
            "sldId" => {
                if let Some(relationship) = rel_id(&element) {
                    slides.push(relationship.to_string());
                }
            }
            "sldSz" => {
                let width = attr_i64(&element, "cx").map(emu_to_points).unwrap_or(720.0);
                let height = attr_i64(&element, "cy").map(emu_to_points).unwrap_or(540.0);
                // PowerPoint positions each shape absolutely, but the semantic
                // model keeps a slide's reading order rather than its shape
                // coordinates, so the typesetter flows the content instead.
                // Flowed content needs an inset: PowerPoint's own content
                // placeholders sit about 5% in from each edge, and without one
                // the first line would touch the very top of the slide.
                let inset = (width.min(height) * 0.05).max(18.0);
                page_size = Some(PageSize {
                    width,
                    height,
                    margin_left: inset,
                    margin_right: inset,
                    margin_top: inset,
                    margin_bottom: inset,
                });
            }
            _ => {}
        }
    }
    (slides, page_size)
}

struct SlideReader<'a> {
    archive: &'a ZipArchive<'a>,
    rels: &'a Rels,
    base: String,
    document: &'a mut SemanticDoc,
    images: &'a mut HashMap<String, String>,
    /// The presentation's table styles, by the id a table names.
    table_styles: &'a HashMap<String, TableStyle>,
}

/// The character formatting a DrawingML table style states, by position.
///
/// The same idea as WordprocessingML's `<w:tblStylePr>`: a header row and a
/// first column are formatted by the style rather than on the runs. PowerPoint
/// resolves it when it writes the binary format, so the .ppt of a deck reported
/// a bold header where the .pptx of the same deck reported none.
///
/// Only what maps to a run's own properties is read. A cell's fill and borders
/// have nowhere to go in this model, and the text colour is a theme reference
/// rather than a value, which would need the theme part to resolve.
#[derive(Debug, Default, Clone)]
struct TableStyle {
    whole: TextStyle,
    first_row: TextStyle,
    last_row: TextStyle,
    first_column: TextStyle,
    last_column: TextStyle,
}

/// Which of a table style's parts a table asks for, from `<a:tblPr>`.
#[derive(Debug, Default, Clone, Copy)]
struct TableParts {
    first_row: bool,
    last_row: bool,
    first_column: bool,
    last_column: bool,
}

/// Read `ppt/tableStyles.xml`, which every deck with a table carries.
fn read_table_styles(archive: &ZipArchive, base: &str) -> HashMap<String, TableStyle> {
    let mut styles: HashMap<String, TableStyle> = HashMap::new();
    let Some(bytes) = archive.read_optional(&format!("{base}tableStyles.xml")) else {
        return styles;
    };

    let mut reader = Reader::new(&bytes);
    let mut current: Option<String> = None;
    // Which part of the style the walk is inside. The parts are siblings, so
    // each one's start replaces the last.
    let mut part: Option<String> = None;

    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        if !element.in_ns(ns::A) {
            continue;
        }
        match element.local.as_str() {
            "tblStyle" => {
                current = element.attr_local("styleId").map(str::to_string);
                part = None;
            }
            "wholeTbl" | "firstRow" | "lastRow" | "firstCol" | "lastCol" | "band1H" | "band2H"
            | "band1V" | "band2V" | "seCell" | "swCell" | "neCell" | "nwCell" => {
                part = Some(element.local.clone());
            }
            "tcTxStyle" => {
                let (Some(id), Some(part)) = (&current, &part) else {
                    continue;
                };
                let style = TextStyle {
                    bold: on(element.attr_local("b")),
                    italic: on(element.attr_local("i")),
                    underline: on(element.attr_local("u")),
                    ..TextStyle::default()
                };
                let entry = styles.entry(id.clone()).or_default();
                match part.as_str() {
                    "wholeTbl" => entry.whole = style,
                    "firstRow" => entry.first_row = style,
                    "lastRow" => entry.last_row = style,
                    "firstCol" => entry.first_column = style,
                    "lastCol" => entry.last_column = style,
                    // Banding and the corner cells state fills rather than
                    // text in every built-in style, so nothing here reads them.
                    _ => {}
                }
            }
            _ => {}
        }
    }
    styles
}

/// `ST_OnOffStyleType`, which is "on" or "off" rather than the usual 1 or 0.
fn on(value: Option<&str>) -> bool {
    matches!(value, Some("on") | Some("1") | Some("true"))
}

/// Lay a table style's formatting under the runs a table already holds.
///
/// Applied once the table is built rather than while reading it, because the
/// last row is not knowable until the rows have been counted.
fn apply_table_style(table: &mut Table, style: &TableStyle, parts: TableParts) {
    let rows = table.rows.len();
    for (row_index, row) in table.rows.iter_mut().enumerate() {
        let columns = row.cells.len();
        for (column, cell) in row.cells.iter_mut().enumerate() {
            let mut base = style.whole.clone();
            // Weakest first, so a header row beats the column it crosses.
            for (applies, layer) in [
                (parts.first_column && column == 0, &style.first_column),
                (
                    parts.last_column && columns > 0 && column + 1 == columns,
                    &style.last_column,
                ),
                (parts.first_row && row_index == 0, &style.first_row),
                (
                    parts.last_row && rows > 0 && row_index + 1 == rows,
                    &style.last_row,
                ),
            ] {
                if applies {
                    base = crate::doc::layer_style(&base, layer);
                }
            }
            crate::doc::walk_runs_mut(&mut cell.blocks, &mut |run| {
                run.style = crate::doc::layer_style(&base, &run.style);
            });
        }
    }
}

impl SlideReader<'_> {
    /// Read one slide part, returning its title and body blocks.
    ///
    /// `notes` selects the notes-page reading: its paragraphs are prose rather
    /// than the bulleted lists a slide body is.
    fn read_slide(&mut self, xml: &[u8], notes: bool) -> (Option<String>, Vec<Block>) {
        let mut reader = Reader::new(xml);
        let mut title: Option<String> = None;
        let mut blocks: Vec<(Block, CaptionRole)> = Vec::new();
        // A slide dropped from the show is still in the file, and everything on
        // it is still extractable. `<p:sld show="0">` is PowerPoint saying so.
        let mut slide_hidden = false;

        while let Some(event) = reader.read_event() {
            let Event::Start(element) = event else {
                continue;
            };
            match (element.ns.as_str(), element.local.as_str()) {
                (ns::P, "sld") => {
                    slide_hidden = matches!(element.attr_local("show"), Some("0") | Some("false"));
                }
                (ns::P, "sp") => {
                    let mut shape = self.read_shape(&mut reader, &element, notes);
                    if shape.blocks.is_empty() || shape.is_furniture {
                        continue;
                    }
                    if shape.is_hidden {
                        crate::doc::mark_hidden(&mut shape.blocks);
                    }
                    // The title placeholder names the slide; everything else is
                    // body content.
                    // A hidden slide's title is hidden text too, and a
                    // title becomes a plain string with nowhere to say so. It
                    // stays a paragraph instead, where the flag survives.
                    if shape.is_title && title.is_none() && !slide_hidden && !shape.is_hidden {
                        let text = shape
                            .blocks
                            .iter()
                            .filter_map(|block| match block {
                                Block::Paragraph { content, .. }
                                | Block::Heading { content, .. } => Some(inline_text(content)),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join(" ");
                        if !text.trim().is_empty() {
                            title = Some(text.trim().to_string());
                            continue;
                        }
                    }
                    let caption_role = if !shape.is_hidden && shape.blocks.len() == 1 {
                        shape.caption
                    } else {
                        CaptionRole::None
                    };
                    for block in shape.blocks {
                        let role = match &block {
                            Block::Paragraph { .. } => caption_role,
                            _ => CaptionRole::None,
                        };
                        blocks.push((block, role));
                    }
                }
                // A table lives inside a `<p:graphicFrame>` rather than a
                // shape, so a walk that knows only `<p:sp>` and `<p:pic>` drops
                // it silently -- a slide of figures came back empty.
                (ns::P, "graphicFrame") => {
                    if let Some(table) = self.read_graphic_frame(&mut reader, &element) {
                        blocks.push((Block::Table(table), CaptionRole::None));
                    }
                }
                (ns::P, "pic") => {
                    if let Some(image) = self.read_picture(&mut reader, &element) {
                        blocks.push((
                            Block::Figure {
                                image,
                                caption: None,
                            },
                            CaptionRole::None,
                        ));
                    }
                }
                _ => {}
            }
        }
        let mut blocks = link_captions(blocks);
        if slide_hidden {
            crate::doc::mark_hidden(&mut blocks);
        }
        (title, blocks)
    }

    /// Read one `<p:sp>` shape.
    fn read_shape(&mut self, reader: &mut Reader, start: &Element, notes: bool) -> Shape {
        let mut shape = Shape::default();
        let mut depth = 1usize;

        while let Some(event) = reader.read_event() {
            match event {
                Event::End(name) if name == start.qname => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                Event::Start(element) if element.qname == start.qname => depth += 1,
                Event::Start(element) => match (element.ns.as_str(), element.local.as_str()) {
                    // PowerPoint's selection pane hides a shape here, and
                    // its text is as extractable as any other.
                    (ns::P, "cNvPr") => {
                        shape.is_hidden = element.attr_local("hidden").is_some_and(truthy);
                        if let Some(name) = element.attr_local("name") {
                            shape.caption = caption_style_role(name);
                        }
                    }
                    // `<p:ph>` identifies what role this shape plays.
                    (ns::P, "ph") => match element.attr_local("type") {
                        Some("title") | Some("ctrTitle") => shape.is_title = true,
                        // Slide numbers, dates and footers are page furniture
                        // that PowerPoint repeats on every slide. Emitting them
                        // puts a stray "1" in the middle of the content.
                        Some("sldNum") | Some("dt") | Some("ftr") => shape.is_furniture = true,
                        _ => {}
                    },
                    (ns::A, "p") => {
                        if let Some(mut paragraph) = self.read_paragraph(reader, &element) {
                            // A title is a heading, not a list item, whatever
                            // the placeholder's inherited bullet says. The
                            // placeholder is declared before the text body, so
                            // this is known by the time the paragraph arrives.
                            //
                            // Notes are prose: PowerPoint shows them as
                            // paragraphs, not as the bulleted list a slide body
                            // is.
                            if shape.is_title || notes {
                                paragraph.bullet = Bullet::None;
                            }
                            push_paragraph(&mut shape.blocks, paragraph);
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        shape
    }

    /// Read a `<p:graphicFrame>`, returning its table if it holds one.
    ///
    /// A frame can also carry a chart or a diagram; those have no text to
    /// recover here and are skipped, which is why this returns an option
    /// rather than an empty table.
    fn read_graphic_frame(&mut self, reader: &mut Reader, start: &Element) -> Option<Table> {
        let mut rows: Vec<Row> = Vec::new();
        let mut widths: Vec<f64> = Vec::new();
        let mut header_rows = 0usize;
        let mut style_id: Option<String> = None;
        let mut parts = TableParts::default();
        let mut depth = 1usize;

        while let Some(event) = reader.read_event() {
            match event {
                Event::End(name) if name == start.qname => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                Event::Start(element) if element.qname == start.qname => depth += 1,
                // The table says for itself whether its first row is a header,
                // rather than leaving it to the style it names.
                Event::Start(element) if element.is(ns::A, "tblPr") => {
                    header_rows = match element.attr_local("firstRow") {
                        Some("1" | "true") => 1,
                        _ => 0,
                    };
                    // The same element says which parts of the style apply.
                    parts = TableParts {
                        first_row: header_rows == 1,
                        last_row: on(element.attr_local("lastRow")),
                        first_column: on(element.attr_local("firstCol")),
                        last_column: on(element.attr_local("lastCol")),
                    };
                }
                Event::Start(element) if element.is(ns::A, "tableStyleId") => {
                    let id = crate::xml::text_of(reader, &element.qname);
                    style_id = Some(id.trim().to_string()).filter(|id| !id.is_empty());
                }
                // Column widths, in EMU. The typesetter reads them
                // proportionally, so a table keeps the shape it was drawn with
                // instead of being split evenly.
                Event::Start(element) if element.is(ns::A, "gridCol") => {
                    if let Some(width) = attr_i64(&element, "w") {
                        widths.push(emu_to_points(width));
                    }
                }
                Event::Start(element) if element.is(ns::A, "tr") => {
                    rows.push(self.read_table_row(reader, &element));
                }
                _ => {}
            }
        }

        // Widths that do not describe this table are worse than none: the
        // typesetter would lay out columns that are not there.
        let columns = rows
            .iter()
            .map(|row| row.cells.iter().map(|cell| cell.col_span).sum::<usize>())
            .max()
            .unwrap_or(0);
        if widths.len() != columns {
            widths.clear();
        }

        if rows.iter().all(|row| row.cells.is_empty()) {
            return None;
        }
        let mut table = Table {
            rows,
            header_rows,
            caption: None,
            column_widths: widths,
        };
        if let Some(style) = style_id.and_then(|id| self.table_styles.get(&id)) {
            apply_table_style(&mut table, style, parts);
        }
        Some(table)
    }

    /// Read one `<a:tr>`, whose cells hold text bodies like any shape's.
    fn read_table_row(&mut self, reader: &mut Reader, start: &Element) -> Row {
        let mut cells: Vec<Cell> = Vec::new();
        let mut depth = 1usize;

        while let Some(event) = reader.read_event() {
            match event {
                Event::End(name) if name == start.qname => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                Event::Start(element) if element.qname == start.qname => depth += 1,
                Event::Start(element) if element.is(ns::A, "tc") => {
                    if let Some(cell) = self.read_table_cell(reader, &element) {
                        cells.push(cell);
                    }
                }
                _ => {}
            }
        }
        Row { cells }
    }

    /// Read one `<a:tc>`: the same paragraphs a shape holds, without bullets.
    fn read_table_cell(&mut self, reader: &mut Reader, start: &Element) -> Option<Cell> {
        let mut blocks: Vec<Block> = Vec::new();
        let mut depth = 1usize;
        let is_covered = start.attr_local("hMerge").is_some_and(truthy)
            || start.attr_local("vMerge").is_some_and(truthy);
        let col_span = attr_i64(start, "gridSpan").unwrap_or(1).clamp(1, 1000) as usize;
        let row_span = attr_i64(start, "rowSpan").unwrap_or(1).clamp(1, 1000) as usize;

        while let Some(event) = reader.read_event() {
            match event {
                Event::End(name) if name == start.qname => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                Event::Start(element) if element.qname == start.qname => depth += 1,
                Event::Start(element) if element.is(ns::A, "p") => {
                    if let Some(mut paragraph) = self.read_paragraph(reader, &element) {
                        // A cell's contents are its value, never a list item.
                        paragraph.bullet = Bullet::None;
                        paragraph.level = 0;
                        push_paragraph(&mut blocks, paragraph);
                    }
                }
                _ => {}
            }
        }
        if is_covered && blocks.iter().all(Block::is_empty) {
            return None;
        }
        Some(Cell {
            blocks,
            col_span,
            row_span,
        })
    }

    /// Read one DrawingML `<a:p>` paragraph.
    fn read_paragraph(&mut self, reader: &mut Reader, start: &Element) -> Option<SlideParagraph> {
        let mut paragraph = SlideParagraph::default();
        let mut depth = 1usize;

        while let Some(event) = reader.read_event() {
            match event {
                Event::End(name) if name == start.qname => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                Event::Start(element) if element.qname == start.qname => depth += 1,
                Event::Start(element) if element.in_ns(ns::A) => match element.local.as_str() {
                    "pPr" => {
                        paragraph.level = attr_i64(&element, "lvl").unwrap_or(0).clamp(0, 8) as u8;
                        paragraph.align = match element.attr_local("algn") {
                            Some("ctr") => Align::Center,
                            Some("r") => Align::Right,
                            Some("just") => Align::Justify,
                            _ => Align::Left,
                        };
                    }
                    // Bullet formatting is declared by which of these appears:
                    // `buNone` opts a paragraph out of its placeholder's list.
                    "buNone" => paragraph.bullet = Bullet::None,
                    "buChar" => paragraph.bullet = Bullet::Unordered,
                    "buAutoNum" => paragraph.bullet = Bullet::Ordered,
                    "r" => self.read_run(reader, &element, &mut paragraph.content),
                    "br" => paragraph.content.push(Inline::Break),
                    // A field is generated text such as a slide number.
                    "fld" => self.read_run(reader, &element, &mut paragraph.content),
                    _ => {}
                },
                _ => {}
            }
        }

        if inline_text(&paragraph.content).trim().is_empty() {
            return None;
        }
        Some(paragraph)
    }

    /// Read one `<a:r>` run.
    fn read_run(&mut self, reader: &mut Reader, start: &Element, into: &mut Vec<Inline>) {
        let mut style = TextStyle::default();
        let mut href: Option<String> = None;

        while let Some(event) = reader.read_event() {
            match event {
                Event::End(name) if name == start.qname => break,
                Event::Start(element) if element.in_ns(ns::A) => match element.local.as_str() {
                    "rPr" => {
                        style.bold = element.attr_local("b").is_some_and(truthy);
                        style.italic = element.attr_local("i").is_some_and(truthy);
                        style.strikethrough = matches!(
                            element.attr_local("strike"),
                            Some("sngStrike") | Some("dblStrike")
                        );
                        style.underline =
                            element.attr_local("u").is_some_and(|value| value != "none");
                        // DrawingML sizes are in hundredths of a point.
                        style.size = attr_i64(&element, "sz").map(|v| v as f64 / 100.0);
                    }
                    "hlinkClick" => {
                        href = element
                            .attr_local("id")
                            .and_then(|id| self.rels.resolve(&self.base, id));
                    }
                    "latin" => {
                        style.font = element
                            .attr_local("typeface")
                            .filter(|name| !name.is_empty())
                            .map(str::to_string);
                    }
                    "t" => {
                        let text = crate::xml::text_of(reader, &element.qname);
                        if !text.is_empty() {
                            match &href {
                                Some(url) => into.push(Inline::Link {
                                    href: url.clone(),
                                    runs: vec![Run::styled(text, style.clone())],
                                }),
                                None => push_run(into, Run::styled(text, style.clone())),
                            }
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    /// Read a `<p:pic>` and register the image it references.
    fn read_picture(&mut self, reader: &mut Reader, start: &Element) -> Option<ImageRef> {
        let mut relationship: Option<String> = None;
        let mut alt: Option<String> = None;
        let mut width: Option<f64> = None;
        let mut height: Option<f64> = None;
        let mut depth = 1usize;

        while let Some(event) = reader.read_event() {
            match event {
                Event::End(name) if name == start.qname => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                Event::Start(element) if element.qname == start.qname => depth += 1,
                Event::Start(element) => match element.local.as_str() {
                    "blip" => {
                        relationship = element
                            .attr_local("embed")
                            .or(element.attr_local("link"))
                            .map(str::to_string);
                    }
                    // Only the author's alt text. The shape name ("Picture 5",
                    // or a file name pasted in as a name) is not document text.
                    "cNvPr" => {
                        alt = element
                            .attr_local("descr")
                            .filter(|value| !value.trim().is_empty())
                            .map(str::to_string);
                    }
                    "ext" => {
                        width = attr_i64(&element, "cx").map(emu_to_points);
                        height = attr_i64(&element, "cy").map(emu_to_points);
                    }
                    _ => {}
                },
                _ => {}
            }
        }

        let relationship = relationship?;
        let asset_id = self.register_image(&relationship)?;
        Some(ImageRef {
            asset_id,
            alt,
            width,
            height,
        })
    }

    fn register_image(&mut self, relationship: &str) -> Option<String> {
        if let Some(id) = self.images.get(relationship) {
            return Some(id.clone());
        }
        let path = self.rels.resolve(&self.base, relationship)?;
        let bytes = self.archive.read_optional(&path)?;
        let media_type = image_media_type(&bytes).to_string();
        let reference = self.document.add_asset(media_type, bytes);
        self.images
            .insert(relationship.to_string(), reference.asset_id.clone());
        Some(reference.asset_id)
    }
}

#[derive(Default)]
struct Shape {
    is_title: bool,
    /// Hidden through the selection pane: not drawn, fully extractable.
    is_hidden: bool,
    /// A slide-number, date or footer placeholder: repeated page furniture
    /// rather than content.
    is_furniture: bool,
    /// Caption role when the shape's name marks it as a figure/table caption.
    caption: CaptionRole,
    blocks: Vec<Block>,
}

#[derive(Default)]
struct SlideParagraph {
    content: Vec<Inline>,
    level: u8,
    align: Align,
    bullet: Bullet,
}

/// How a slide paragraph is bulleted.
///
/// Defaults to unordered: body placeholders in PowerPoint are bulleted lists
/// unless a paragraph opts out with `<a:buNone/>`.
#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Bullet {
    #[default]
    Unordered,
    Ordered,
    None,
}

fn push_paragraph(blocks: &mut Vec<Block>, paragraph: SlideParagraph) {
    let block = Block::Paragraph {
        content: paragraph.content,
        align: paragraph.align,
        indent: 0.0,
    };

    if paragraph.bullet == Bullet::None {
        blocks.push(block);
        return;
    }

    let item = ListItem {
        blocks: vec![block],
        checked: None,
    };
    append_list_item(
        blocks,
        item,
        paragraph.level,
        paragraph.bullet == Bullet::Ordered,
    );
}

/// Append a list item at `level`, nesting into the item above as needed.
fn append_list_item(blocks: &mut Vec<Block>, item: ListItem, level: u8, ordered: bool) {
    if level > 0
        && let Some(Block::List(list)) = blocks.last_mut()
        && let Some(last) = list.items.last_mut()
    {
        append_list_item(&mut last.blocks, item, level - 1, ordered);
        return;
    }

    if let Some(Block::List(list)) = blocks.last_mut()
        && list.ordered == ordered
    {
        list.items.push(item);
        return;
    }

    blocks.push(Block::List(List {
        ordered,
        start: 1,
        items: vec![item],
    }));
}

fn push_run(into: &mut Vec<Inline>, run: Run) {
    if let Some(Inline::Run(last)) = into.last_mut()
        && last.style == run.style
    {
        last.text.push_str(&run.text);
        return;
    }
    into.push(Inline::Run(run));
}

/// DrawingML writes booleans as `1`/`0` or `true`/`false` attributes.
fn truthy(value: &str) -> bool {
    matches!(value.trim(), "1" | "true" | "on")
}
