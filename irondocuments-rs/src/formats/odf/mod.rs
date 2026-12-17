// SPDX-License-Identifier: AGPL-3.0-or-later
//! OpenDocument parsers (`.odt`, `.ods`, `.odp`).
//!
//! ODF is a ZIP of XML like OOXML, but organised the other way round. OOXML
//! splits a document across many parts wired together by relationships; ODF puts
//! essentially everything in one `content.xml` and describes formatting through
//! *named styles* rather than inline properties.
//!
//! That makes the style table the load-bearing part. A run is bold because it
//! carries `text:style-name="T3"` and `T3` is defined — usually in the same
//! file's `<office:automatic-styles>` — as having `fo:font-weight="bold"`.
//! Reading the content without the styles yields text with no formatting at
//! all, no headings distinguishable from body text, and no way to see hidden
//! text.
//!
//! This module holds that shared layer: the package, the style table, metadata,
//! and the text reader that `.odt` bodies and `.odp` text boxes both use.
//! [`sheet`] handles the spreadsheet grid, which is shaped differently enough
//! to be worth its own module.

mod cell_look;
pub(crate) mod numbers;
pub mod sheet;
pub mod workbook;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use crate::PdfError;
use crate::container::zip::ZipArchive;
use crate::detect::Format;
use crate::doc::{
    Align, Block, Cell, ImageRef, Inline, ListItem, PageSize, Row, Run, Section, SectionKind,
    SemanticDoc, Table, TextStyle, image_media_type, inline_text,
};
use crate::formats::{
    CaptionRole, append_list_item_tagged, caption_descendant_hint, caption_style_role,
    link_captions, link_captions_tagged,
};
use crate::xml::{self, Element, Event, Reader, ns};

/// Cap on list and table nesting.
const MAX_DEPTH: usize = 64;

/// Parse an OpenDocument package.
pub fn parse(data: &[u8], format: Format) -> Result<SemanticDoc, PdfError> {
    parse_with_limits(data, format, &crate::limits::ResourceLimits::default())
}

/// Parse an OpenDocument package while enforcing caller-configured
/// [`crate::limits::ResourceLimits`].
pub fn parse_with_limits(
    data: &[u8],
    format: Format,
    limits: &crate::limits::ResourceLimits,
) -> Result<SemanticDoc, PdfError> {
    let archive = ZipArchive::open_with_limits(data, limits)?;
    let content = archive.read("content.xml")?;

    // Styles live in two places: `content.xml` carries the automatic styles
    // generated for this document, `styles.xml` the named ones a user can pick.
    // Both are needed, and the automatic ones win.
    let mut styles = Styles::default();
    if let Some(bytes) = archive.read_optional("styles.xml") {
        styles.read(&bytes);
    }
    styles.read(&content);

    let mut document = read_metadata(&archive);
    let page_surface = match format {
        Format::Odt => styles.doc_page_fill.unwrap_or(Fill::Solid(PAPER)),
        _ => Fill::Solid(PAPER),
    };
    let mut package = Package {
        archive: &archive,
        styles,
        images: HashMap::new(),
        list_style: None,
        deferred: Vec::new(),
        page_surface,
        surface: Some(page_surface),
    };

    match format {
        Format::Odt => {
            // `<office:text>` is in the *office* namespace, not the text one —
            // the prefix and the local name deliberately disagree here.
            let blocks = read_body(
                &content,
                &mut package,
                &mut document,
                ns::ODF_OFFICE,
                "text",
            );
            document.sections = vec![Section {
                blocks,
                ..Section::default()
            }];
        }
        Format::Ods => sheet::read(&content, &mut document),
        Format::Odp => read_slides(&content, &mut package, &mut document),
        other => {
            return Err(PdfError::Unsupported(format!(
                "{} is not an OpenDocument format",
                other.label()
            )));
        }
    }

    if document.sections.is_empty() {
        document.sections.push(Section::default());
    }
    archive.check_limit_breach()?;
    Ok(document)
}

/// White paper, the default surface of an unshaded document page or slide.
const PAPER: [f64; 3] = [1.0, 1.0, 1.0];

/// The painted surface behind an ODF style or container.
///
/// `Opaque` is kept distinct from `Transparent` so text painted over a gradient,
/// bitmap, or hatch fill (common on presentation slides and callout shapes) is
/// left unjudged rather than falsely compared against white paper.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Fill {
    /// Explicitly transparent (`transparent` / `draw:fill="none"`): lets the
    /// enclosing surface show through.
    Transparent,
    /// Solid RGB colour in 0.0–1.0.
    Solid([f64; 3]),
    /// Non-solid fill (gradient, bitmap, hatch, background image) with no
    /// single flat RGB colour.
    Opaque,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrawFillKind {
    None,
    Solid,
    Other,
}

#[derive(Debug, Clone, Copy, Default)]
struct DrawFillProps {
    kind: Option<DrawFillKind>,
    color: Option<[f64; 3]>,
    bg_color: Option<Fill>,
}

impl DrawFillProps {
    fn layer(self, over: DrawFillProps) -> DrawFillProps {
        DrawFillProps {
            kind: over.kind.or(self.kind),
            color: over.color.or(self.color),
            bg_color: over.bg_color.or(self.bg_color),
        }
    }

    fn resolve(self) -> Option<Fill> {
        match self.kind {
            Some(DrawFillKind::None) => Some(Fill::Transparent),
            Some(DrawFillKind::Other) => Some(Fill::Opaque),
            Some(DrawFillKind::Solid) => Some(self.color.map(Fill::Solid).unwrap_or(Fill::Opaque)),
            None => self.bg_color,
        }
    }
}

fn overlay_fill(under: Option<Fill>, over: Option<Fill>) -> Option<Fill> {
    match over {
        None | Some(Fill::Transparent) => under,
        Some(fill) => Some(fill),
    }
}

fn parse_bg_attr(value: &str) -> Option<Fill> {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("transparent") {
        Some(Fill::Transparent)
    } else {
        parse_color(trimmed).map(Fill::Solid)
    }
}

fn read_draw_fill_props(element: &Element, props: &mut DrawFillProps) {
    if let Some(fill) = element.attr_local("fill") {
        props.kind = Some(match fill.trim() {
            "none" => DrawFillKind::None,
            "solid" => DrawFillKind::Solid,
            _ => DrawFillKind::Other,
        });
    }
    if let Some(color) = element.attr_local("fill-color").and_then(parse_color) {
        props.color = Some(color);
    }
    if let Some(bg) = element
        .attr_local("background-color")
        .and_then(parse_bg_attr)
    {
        props.bg_color = Some(bg);
    }
}

/// The package a reader is working inside.
pub struct Package<'a> {
    archive: &'a ZipArchive<'a>,
    styles: Styles,
    /// Archive path → registered asset id, so an image used twice is stored once.
    images: HashMap<String, String>,
    /// The style of the list being read, so a nested one that names none can
    /// inherit it. Word's export gives the outer list a style and the inner
    /// list none at all, and defaulting to unnumbered made a numbered sublist
    /// bulleted -- which the .docx of the same document, naming the format for
    /// every level, says it is not.
    list_style: Option<String>,
    /// Blocks a frame produced while a paragraph was being read, to be emitted
    /// after it. A text box is anchored inside a paragraph but is not part of
    /// the sentence, so its content cannot go inline and must not be lost.
    deferred: Vec<(Block, CaptionRole)>,
    /// Page-level surface for footnotes anchored inside shaded cells.
    page_surface: Fill,
    /// Effective enclosing surface (page/slide → frame → table → row → cell),
    /// or `None` while reading a templated table whose cell surface is resolved
    /// once row counts are known.
    surface: Option<Fill>,
}

impl Package<'_> {
    /// Register a picture from the archive as an asset.
    fn register_image(&mut self, path: &str, document: &mut SemanticDoc) -> Option<String> {
        if let Some(id) = self.images.get(path) {
            return Some(id.clone());
        }
        let bytes = self.archive.read_optional(path)?;
        let media_type = image_media_type(&bytes).to_string();
        let reference = document.add_asset(media_type, bytes);
        self.images
            .insert(path.to_string(), reference.asset_id.clone());
        Some(reference.asset_id)
    }
}

// ============================================================================
// Metadata
// ============================================================================

/// Read `meta.xml` into an otherwise empty document.
fn read_metadata(archive: &ZipArchive) -> SemanticDoc {
    let mut document = SemanticDoc::default();
    let Some(bytes) = archive.read_optional("meta.xml") else {
        return document;
    };

    let mut reader = Reader::new(&bytes);
    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        let slot = match (element.ns.as_str(), element.local.as_str()) {
            (ns::DC, "title") => &mut document.title,
            (ns::DC, "creator") => &mut document.author,
            (ns::DC, "subject") | (ns::DC, "description") => &mut document.subject,
            (ns::DC, "date") => &mut document.modified,
            (ns::ODF_META, "creation-date") => &mut document.created,
            (ns::ODF_META, "initial-creator") => &mut document.creator,
            _ => continue,
        };
        let value = xml::text_of(&mut reader, &element.qname).trim().to_string();
        if !value.is_empty() && slot.is_none() {
            *slot = Some(value);
        }
    }
    document
}

// ============================================================================
// Styles
// ============================================================================

/// The document's style table.
#[derive(Debug, Default)]
pub struct Styles {
    /// Character formatting by style name, for text and paragraph styles alike.
    text: HashMap<String, TextStyle>,
    /// Explicit character background (`fo:background-color` on `<style:text-properties>`).
    text_bg: HashMap<String, Fill>,
    /// Paragraph background (`fo:background-color` on `<style:paragraph-properties>`).
    para_bg: HashMap<String, Fill>,
    /// Table-level background (`<style:table-properties>`).
    table_bg: HashMap<String, Fill>,
    /// Row-level background (`<style:table-row-properties>`).
    row_bg: HashMap<String, Fill>,
    /// Cell-level background (`<style:table-cell-properties>`, including `draw:fill` in `.odp`).
    cell_bg: HashMap<String, DrawFillProps>,
    /// Graphic/frame/shape fill (`<style:graphic-properties>`).
    graphic_fill: HashMap<String, DrawFillProps>,
    /// Slide / drawing-page fill (`<style:drawing-page-properties>`).
    page_fill: HashMap<String, DrawFillProps>,
    /// Master-page name → its `draw:style-name` for `.odp` slide background inheritance.
    master_page_style: HashMap<String, String>,
    /// Master pages that draw a direct background image (treat slide surface as opaque).
    master_page_opaque: HashSet<String>,
    /// Document page background from `<style:page-layout-properties>` (`.odt`).
    doc_page_fill: Option<Fill>,
    /// Paragraph alignment by style name.
    align: HashMap<String, Align>,
    /// Heading level implied by a paragraph style's ancestry.
    headings: HashMap<String, u8>,
    /// Caption role declared by a paragraph style's name or display name.
    captions: HashMap<String, CaptionRole>,
    /// Parent of each style, so properties can be inherited.
    parents: HashMap<String, String>,
    /// List style name → whether level 0 is numbered.
    ordered_lists: HashMap<String, bool>,
    /// Table template name → the cell styles it names for each position.
    templates: HashMap<String, TableTemplate>,
}

/// The cell styles a `<table:table-template>` names, by position.
///
/// OpenDocument's answer to `<w:tblStylePr>` and `<a:tblStyle>`: the same
/// header row formatted by the table rather than on the runs. PowerPoint's .odp
/// export writes one, so the .odp of a deck reported a plain header where the
/// .pptx and .ppt of that deck both reported a bold one.
#[derive(Debug, Default, Clone)]
struct TableTemplate {
    first_row: Option<String>,
    last_row: Option<String>,
    first_column: Option<String>,
    last_column: Option<String>,
    odd_rows: Option<String>,
    even_rows: Option<String>,
    odd_columns: Option<String>,
    even_columns: Option<String>,
    body: Option<String>,
}

/// Which of a template's parts a table asks for, from its own attributes.
#[derive(Debug, Default, Clone, Copy)]
struct TemplateParts {
    first_row: bool,
    last_row: bool,
    first_column: bool,
    last_column: bool,
    banding_rows: bool,
    banding_columns: bool,
}

#[derive(Debug, Clone, Copy)]
enum BgPropTarget {
    PageLayout,
    Paragraph,
    Table,
    Row,
    Cell,
    Graphic,
    DrawingPage,
}

impl Styles {
    /// Read every `<style:style>`, `<style:master-page>`, `<style:page-layout>`,
    /// `<table:table-template>` and `<text:list-style>` in a part.
    fn read(&mut self, xml_bytes: &[u8]) {
        let mut reader = Reader::new(xml_bytes);
        let mut current: Option<String> = None;
        let mut list_style: Option<String> = None;
        let mut template: Option<String> = None;
        let mut master_page: Option<String> = None;
        let mut bg_target: Option<BgPropTarget> = None;

        while let Some(event) = reader.read_event() {
            match event {
                Event::End(name) => {
                    if name.ends_with("master-page") {
                        master_page = None;
                    } else if name.ends_with("style") {
                        current = None;
                        bg_target = None;
                    } else if name.ends_with("-properties") {
                        bg_target = None;
                    } else if name.ends_with("table-template") {
                        template = None;
                    }
                    continue;
                }
                Event::Start(_) => {}
                _ => continue,
            }
            let Event::Start(element) = event else {
                continue;
            };

            match (element.ns.as_str(), element.local.as_str()) {
                (ns::ODF_STYLE, "style") => {
                    let name = element.attr_local("name").unwrap_or_default().to_string();
                    if name.is_empty() {
                        current = None;
                        continue;
                    }
                    if let Some(parent) = element.attr_local("parent-style-name") {
                        self.parents.insert(name.clone(), parent.to_string());
                        // ODF spells a style's display name with `_20_` for a
                        // space, so `Heading_20_1` is "Heading 1".
                        if let Some(level) = heading_level(parent) {
                            self.headings.insert(name.clone(), level);
                        }
                    }
                    if let Some(level) = heading_level(&name) {
                        self.headings.insert(name.clone(), level);
                    }
                    if matches!(element.attr_local("family"), None | Some("paragraph")) {
                        let role = element
                            .attr_local("display-name")
                            .map(caption_style_role)
                            .filter(|r| *r != CaptionRole::None)
                            .unwrap_or_else(|| caption_style_role(&name));
                        if role != CaptionRole::None {
                            self.captions.insert(name.clone(), role);
                        }
                    }
                    current = Some(name);
                }
                (ns::ODF_STYLE, "master-page") => {
                    let name = element.attr_local("name").unwrap_or_default().to_string();
                    if !name.is_empty() {
                        if let Some(style_name) = element.attr_local("style-name")
                            && !style_name.is_empty()
                        {
                            self.master_page_style
                                .insert(name.clone(), style_name.to_string());
                        }
                        master_page = Some(name);
                    }
                }
                (ns::ODF_DRAW, "image") if master_page.is_some() => {
                    if let Some(mp) = &master_page {
                        self.master_page_opaque.insert(mp.clone());
                    }
                }
                (ns::ODF_STYLE, "page-layout-properties") => {
                    bg_target = Some(BgPropTarget::PageLayout);
                    if let Some(fill) = element
                        .attr_local("background-color")
                        .and_then(parse_bg_attr)
                        && fill != Fill::Transparent
                    {
                        self.doc_page_fill = Some(fill);
                    }
                }
                (ns::ODF_STYLE, "text-properties") => {
                    if let Some(name) = &current {
                        let entry = self.text.entry(name.clone()).or_default();
                        apply_text_properties(&element, entry);
                        if let Some(bg) = element
                            .attr_local("background-color")
                            .and_then(parse_bg_attr)
                        {
                            self.text_bg.insert(name.clone(), bg);
                        }
                    }
                }
                (ns::ODF_STYLE, "paragraph-properties") => {
                    bg_target = Some(BgPropTarget::Paragraph);
                    if let Some(name) = &current {
                        if let Some(value) = element.attr_local("text-align") {
                            self.align.insert(name.clone(), parse_align(value));
                        }
                        if let Some(bg) = element
                            .attr_local("background-color")
                            .and_then(parse_bg_attr)
                        {
                            self.para_bg.insert(name.clone(), bg);
                        }
                    }
                }
                (ns::ODF_STYLE, "table-properties") => {
                    bg_target = Some(BgPropTarget::Table);
                    if let Some(name) = &current
                        && let Some(bg) = element
                            .attr_local("background-color")
                            .and_then(parse_bg_attr)
                    {
                        self.table_bg.insert(name.clone(), bg);
                    }
                }
                (ns::ODF_STYLE, "table-row-properties") => {
                    bg_target = Some(BgPropTarget::Row);
                    if let Some(name) = &current
                        && let Some(bg) = element
                            .attr_local("background-color")
                            .and_then(parse_bg_attr)
                    {
                        self.row_bg.insert(name.clone(), bg);
                    }
                }
                (ns::ODF_STYLE, "table-cell-properties") => {
                    bg_target = Some(BgPropTarget::Cell);
                    if let Some(name) = &current {
                        let entry = self.cell_bg.entry(name.clone()).or_default();
                        read_draw_fill_props(&element, entry);
                    }
                }
                (ns::ODF_STYLE, "graphic-properties") => {
                    bg_target = Some(BgPropTarget::Graphic);
                    if let Some(name) = &current {
                        let entry = self.graphic_fill.entry(name.clone()).or_default();
                        read_draw_fill_props(&element, entry);
                    }
                }
                (ns::ODF_STYLE, "drawing-page-properties") => {
                    bg_target = Some(BgPropTarget::DrawingPage);
                    if let Some(name) = &current {
                        let entry = self.page_fill.entry(name.clone()).or_default();
                        read_draw_fill_props(&element, entry);
                    }
                }
                // A non-empty `<style:background-image xlink:href="..."/>` paints
                // a picture behind the container; an empty tag carries no image.
                (ns::ODF_STYLE, "background-image")
                    if element
                        .attr_local("href")
                        .is_some_and(|h| !h.trim().is_empty()) =>
                {
                    match bg_target {
                        Some(BgPropTarget::PageLayout) => self.doc_page_fill = Some(Fill::Opaque),
                        Some(BgPropTarget::Paragraph) => {
                            if let Some(name) = &current {
                                self.para_bg.insert(name.clone(), Fill::Opaque);
                            }
                        }
                        Some(BgPropTarget::Table) => {
                            if let Some(name) = &current {
                                self.table_bg.insert(name.clone(), Fill::Opaque);
                            }
                        }
                        Some(BgPropTarget::Row) => {
                            if let Some(name) = &current {
                                self.row_bg.insert(name.clone(), Fill::Opaque);
                            }
                        }
                        Some(BgPropTarget::Cell) => {
                            if let Some(name) = &current {
                                self.cell_bg.entry(name.clone()).or_default().bg_color =
                                    Some(Fill::Opaque);
                            }
                        }
                        Some(BgPropTarget::Graphic) => {
                            if let Some(name) = &current {
                                self.graphic_fill.entry(name.clone()).or_default().bg_color =
                                    Some(Fill::Opaque);
                            }
                        }
                        Some(BgPropTarget::DrawingPage) => {
                            if let Some(name) = &current {
                                self.page_fill.entry(name.clone()).or_default().bg_color =
                                    Some(Fill::Opaque);
                            }
                        }
                        None => {}
                    }
                }
                (ns::ODF_TABLE, "table-template") => {
                    template = element.attr_local("name").map(str::to_string);
                }
                (
                    ns::ODF_TABLE,
                    "first-row" | "last-row" | "first-column" | "last-column" | "odd-rows"
                    | "even-rows" | "odd-columns" | "even-columns" | "body",
                ) => {
                    if let Some(name) = &template
                        && let Some(style) = element.attr_local("style-name")
                        && !style.is_empty()
                    {
                        let entry = self.templates.entry(name.clone()).or_default();
                        let slot = match element.local.as_str() {
                            "first-row" => &mut entry.first_row,
                            "last-row" => &mut entry.last_row,
                            "first-column" => &mut entry.first_column,
                            "last-column" => &mut entry.last_column,
                            "odd-rows" => &mut entry.odd_rows,
                            "even-rows" => &mut entry.even_rows,
                            "odd-columns" => &mut entry.odd_columns,
                            "even-columns" => &mut entry.even_columns,
                            _ => &mut entry.body,
                        };
                        *slot = Some(style.to_string());
                    }
                }
                (ns::ODF_TEXT, "list-style") => {
                    list_style = element.attr_local("name").map(str::to_string);
                }
                // The level-1 style decides whether the list reads as numbered.
                (ns::ODF_TEXT, "list-level-style-number") => {
                    if let Some(name) = &list_style {
                        self.ordered_lists.entry(name.clone()).or_insert(true);
                    }
                }
                (ns::ODF_TEXT, "list-level-style-bullet") => {
                    if let Some(name) = &list_style {
                        self.ordered_lists.entry(name.clone()).or_insert(false);
                    }
                }
                _ => {}
            }
        }
    }

    fn style_chain(&self, name: &str) -> Vec<String> {
        let mut chain = Vec::new();
        let mut current = Some(name.to_string());
        let mut guard = 0;
        while let Some(step) = current {
            if guard > 16 {
                break;
            }
            guard += 1;
            chain.push(step.clone());
            current = self.parents.get(&step).cloned();
        }
        chain
    }

    fn resolve_fill(&self, map: &HashMap<String, Fill>, name: &str) -> Option<Fill> {
        let mut out = None;
        for step in self.style_chain(name).iter().rev() {
            if let Some(&fill) = map.get(step) {
                out = Some(fill);
            }
        }
        out
    }

    fn resolve_draw_fill(&self, map: &HashMap<String, DrawFillProps>, name: &str) -> Option<Fill> {
        let mut acc = DrawFillProps::default();
        for step in self.style_chain(name).iter().rev() {
            if let Some(&props) = map.get(step) {
                acc = acc.layer(props);
            }
        }
        acc.resolve()
    }

    fn text_bg(&self, name: &str) -> Option<Fill> {
        self.resolve_fill(&self.text_bg, name)
    }

    fn para_bg(&self, name: &str) -> Option<Fill> {
        self.resolve_fill(&self.para_bg, name)
    }

    fn table_bg(&self, name: &str) -> Option<Fill> {
        self.resolve_fill(&self.table_bg, name)
    }

    fn row_bg(&self, name: &str) -> Option<Fill> {
        self.resolve_fill(&self.row_bg, name)
    }

    fn cell_bg(&self, name: &str) -> Option<Fill> {
        self.resolve_draw_fill(&self.cell_bg, name)
    }

    fn graphic_fill(&self, name: &str) -> Option<Fill> {
        self.resolve_draw_fill(&self.graphic_fill, name)
    }

    fn slide_fill(&self, page_style: Option<&str>, master_name: Option<&str>) -> Fill {
        let master_fill = master_name.and_then(|name| {
            if self.master_page_opaque.contains(name) {
                return Some(Fill::Opaque);
            }
            let style = self.master_page_style.get(name)?;
            self.resolve_draw_fill(&self.page_fill, style)
        });
        let direct_fill = page_style.and_then(|s| self.resolve_draw_fill(&self.page_fill, s));
        overlay_fill(
            overlay_fill(Some(Fill::Solid(PAPER)), master_fill),
            direct_fill,
        )
        .unwrap_or(Fill::Solid(PAPER))
    }

    /// Character formatting for a style, following its parent chain.
    fn text_style(&self, name: &str) -> TextStyle {
        let chain = self.style_chain(name);

        // Nearest style wins, so apply from the far end of the chain inwards.
        let mut style = TextStyle::default();
        for name in chain.iter().rev() {
            if let Some(defined) = self.text.get(name) {
                merge(&mut style, defined);
            }
        }
        style
    }

    fn alignment(&self, name: &str) -> Align {
        self.align.get(name).copied().unwrap_or_default()
    }

    fn heading(&self, name: &str) -> Option<u8> {
        self.headings.get(name).copied()
    }

    /// The nesting level a built-in list style's name carries.
    ///
    /// Word's OpenDocument export states depth only here: it emits one
    /// `<text:list>` per level, side by side rather than nested, and tells them
    /// apart by the paragraph style inside -- `ListBullet` against
    /// `ListBullet2`. Read by the markup alone a two-level list came back flat.
    fn list_level(&self, name: &str) -> Option<u8> {
        let mut at = name;
        // A cap rather than a visited set: a cycle is malformed input.
        for _ in 0..8 {
            if let Some(level) = crate::formats::list_style_level(at) {
                return Some(level);
            }
            at = self.parents.get(at)?;
        }
        None
    }

    fn is_ordered(&self, name: &str) -> bool {
        self.ordered_lists.get(name).copied().unwrap_or(false)
    }

    /// Whether a paragraph style is a block quote, following its ancestry.
    ///
    /// Word writes a quoted paragraph as `text:style-name="Quote"` and nothing
    /// else, so without this it reads as body text that happens to be italic —
    /// which is what the same document saved as .docx and .doc did not say.
    /// LibreOffice calls its own "Quotations", hence both spellings.
    fn is_quote(&self, name: &str) -> bool {
        let mut at = name;
        // A cap rather than a visited set: a cycle is malformed input.
        for _ in 0..8 {
            let decoded = at.replace("_20_", " ").to_ascii_lowercase();
            if decoded.contains("quote") || decoded.contains("quotation") {
                return true;
            }
            match self.parents.get(at) {
                Some(parent) => at = parent,
                None => break,
            }
        }
        false
    }

    /// Whether a paragraph style is a caption style, following its ancestry.
    ///
    /// LibreOffice derives `Illustration`, `Table`, `Text`, and `Drawing`
    /// caption styles from `Caption`, and wraps user-modified captions in
    /// automatic styles (`P1`, `P2`, ...) whose `parent-style-name` points back
    /// into that tree. Walking `parents` catches every derived caption without
    /// misclassifying `Table_20_Contents` or `Table_20_Heading`, which descend
    /// from `Standard`.
    fn caption_role(&self, name: &str) -> CaptionRole {
        let mut at = name;
        let mut descendant_hint = CaptionRole::None;
        // A cap rather than a visited set: a cycle is malformed input.
        for _ in 0..8 {
            let resolved = self
                .captions
                .get(at)
                .copied()
                .filter(|role| *role != CaptionRole::None)
                .unwrap_or_else(|| caption_style_role(at));
            if resolved != CaptionRole::None {
                return match (resolved, descendant_hint) {
                    (CaptionRole::Any, specific) if specific != CaptionRole::None => specific,
                    (role, _) => role,
                };
            }
            if descendant_hint == CaptionRole::None {
                descendant_hint = caption_descendant_hint(at);
            }
            match self.parents.get(at) {
                Some(parent) => at = parent,
                None => break,
            }
        }
        CaptionRole::None
    }
}

/// Overlay one style's stated properties onto another.
fn merge(into: &mut TextStyle, from: &TextStyle) {
    into.bold |= from.bold;
    into.italic |= from.italic;
    into.underline |= from.underline;
    into.strikethrough |= from.strikethrough;
    into.superscript |= from.superscript;
    into.subscript |= from.subscript;
    into.hidden |= from.hidden;
    if from.font.is_some() {
        into.font = from.font.clone();
    }
    if from.size.is_some() {
        into.size = from.size;
    }
    if from.color.is_some() {
        into.color = from.color;
    }
    if from.background.is_some() {
        into.background = from.background;
    }
}

/// Read `<style:text-properties>` into a character style.
fn apply_text_properties(element: &Element, style: &mut TextStyle) {
    if let Some(weight) = element.attr_local("font-weight") {
        style.bold = weight != "normal";
    }
    if let Some(slope) = element.attr_local("font-style") {
        style.italic = matches!(slope, "italic" | "oblique");
    }
    if let Some(value) = element.attr_local("text-underline-style") {
        style.underline = value != "none";
    }
    if let Some(value) = element.attr_local("text-line-through-style") {
        style.strikethrough = value != "none";
    }
    match element.attr_local("text-position") {
        Some(value) if value.starts_with("super") => style.superscript = true,
        Some(value) if value.starts_with("sub") => style.subscript = true,
        _ => {}
    }
    // ODF's hidden text: rendered nowhere, extracted everywhere. The same
    // prompt-injection vector as Word's `w:vanish`.
    if element.attr_local("display") == Some("none") {
        style.hidden = true;
    }
    if let Some(name) = element.attr_local("font-name").filter(|n| !n.is_empty()) {
        style.font = Some(name.to_string());
    }
    if let Some(size) = element.attr_local("font-size").and_then(parse_length) {
        style.size = Some(size);
    }
    if let Some(color) = element.attr_local("color").and_then(parse_color) {
        style.color = Some(color);
    }
}

/// Heading level from an ODF style name such as `Heading_20_2`.
fn heading_level(name: &str) -> Option<u8> {
    let decoded = name.replace("_20_", " ").to_ascii_lowercase();
    let rest = decoded.strip_prefix("heading")?;
    let level: u8 = rest.trim().parse().ok()?;
    (1..=9).contains(&level).then_some(level)
}

fn parse_align(value: &str) -> Align {
    match value {
        "center" => Align::Center,
        "end" | "right" => Align::Right,
        "justify" => Align::Justify,
        _ => Align::Left,
    }
}

/// Parse an ODF length into points.
fn parse_length(value: &str) -> Option<f64> {
    let value = value.trim();
    let split = value.find(|c: char| c.is_alphabetic() || c == '%')?;
    let number: f64 = value[..split].parse().ok()?;
    match &value[split..] {
        "pt" => Some(number),
        "in" => Some(number * 72.0),
        "cm" => Some(number * 72.0 / 2.54),
        "mm" => Some(number * 72.0 / 25.4),
        "px" => Some(number * 72.0 / 96.0),
        // A percentage is relative to something this layer does not know.
        _ => None,
    }
}

fn parse_color(value: &str) -> Option<[f64; 3]> {
    let hex = value.trim().strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let channel = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    Some([
        channel(0)? as f64 / 255.0,
        channel(2)? as f64 / 255.0,
        channel(4)? as f64 / 255.0,
    ])
}

// ============================================================================
// Shared content reading
// ============================================================================

/// Read a document body, stopping at the close of `root` in `namespace`.
fn read_body(
    content: &[u8],
    package: &mut Package,
    document: &mut SemanticDoc,
    namespace: &str,
    root: &str,
) -> Vec<Block> {
    let mut reader = Reader::new(content);
    while let Some(event) = reader.read_event() {
        if let Event::Start(element) = event
            && element.is(namespace, root)
        {
            return read_blocks(&mut reader, &element.qname, package, document, 0, &mut None);
        }
    }
    Vec::new()
}

/// Read block-level content until `closer` closes, stripping caption tags.
fn read_blocks(
    reader: &mut Reader,
    closer: &str,
    package: &mut Package,
    document: &mut SemanticDoc,
    depth: usize,
    list_level: &mut Option<u8>,
) -> Vec<Block> {
    read_blocks_tagged(reader, closer, package, document, depth, list_level)
        .into_iter()
        .map(|(block, _)| block)
        .collect()
}

/// Read block-level content until `closer` closes, linking adjacent captions
/// and preserving tags on any remaining orphan caption paragraphs for outer
/// frame callers.
///
/// `list_level` reports the nesting level named by the style of the first
/// paragraph read, for the one caller that needs it: a list item has to know
/// its own depth, and the only place Word records it is that style's name. Every
/// other caller passes `&mut None` and ignores it.
fn read_blocks_tagged(
    reader: &mut Reader,
    closer: &str,
    package: &mut Package,
    document: &mut SemanticDoc,
    depth: usize,
    list_level: &mut Option<u8>,
) -> Vec<(Block, CaptionRole)> {
    let mut blocks: Vec<(Block, CaptionRole)> = Vec::new();
    if depth > MAX_DEPTH {
        return blocks;
    }
    let outer_deferred = std::mem::take(&mut package.deferred);

    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == closer => break,
            Event::Start(element) => match (element.ns.as_str(), element.local.as_str()) {
                // What the author deleted, kept in the file so the change can
                // be rejected. LibreOffice collects it in a block of its own at
                // the top of the body and leaves a marker where it stood; read
                // as body text it came back as a paragraph before the document.
                // The insertions are the other half and need nothing: their
                // text is in place, wrapped in markers this reader ignores.
                (ns::ODF_TEXT, "tracked-changes") => {
                    let _ = xml::text_of(reader, &element.qname);
                }
                (ns::ODF_TEXT, "h") => {
                    // The outline level is stated on the element itself, which
                    // is more reliable than deducing it from the style name.
                    let level = element
                        .attr_local("outline-level")
                        .and_then(|value| value.parse::<u8>().ok())
                        .or_else(|| {
                            element
                                .attr_local("style-name")
                                .and_then(|name| package.styles.heading(name))
                        })
                        .unwrap_or(1);
                    let content = read_inlines(reader, &element, package, document);
                    if !inline_text(&content).trim().is_empty() {
                        blocks.push((
                            Block::Heading {
                                level: level.clamp(1, 6),
                                content,
                            },
                            CaptionRole::None,
                        ));
                    }
                }
                (ns::ODF_TEXT, "p") => {
                    let style = element
                        .attr_local("style-name")
                        .unwrap_or_default()
                        .to_string();
                    if let Some(level) = package.styles.list_level(&style) {
                        // The first paragraph speaks for the item; a later one
                        // is a continuation of it, not a new depth.
                        list_level.get_or_insert(level);
                    }
                    let content = read_inlines(reader, &element, package, document);
                    if !crate::doc::inlines_are_empty(&content) {
                        // A paragraph whose style descends from a heading style is
                        // a heading, even though it is not a `<text:h>`.
                        match package.styles.heading(&style) {
                            Some(level) => blocks.push((
                                Block::Heading {
                                    level: level.clamp(1, 6),
                                    content,
                                },
                                CaptionRole::None,
                            )),
                            None if package.styles.is_quote(&style) => blocks.push((
                                Block::Quote {
                                    blocks: vec![Block::Paragraph {
                                        content,
                                        align: package.styles.alignment(&style),
                                        indent: 0.0,
                                    }],
                                },
                                CaptionRole::None,
                            )),
                            None => blocks.push((
                                Block::Paragraph {
                                    content,
                                    align: package.styles.alignment(&style),
                                    indent: 0.0,
                                },
                                package.styles.caption_role(&style),
                            )),
                        }
                    }
                }
                (ns::ODF_TEXT, "list") => {
                    // Producers routinely emit one `<text:list>` per item, and
                    // one per level, rather than one per list — Word's ODF
                    // export does both. Appending item by item rebuilds the run
                    // as a single list of the right shape, where merging whole
                    // lists gave a flat stack of one-item lists.
                    let (ordered, items) =
                        read_list(reader, &element, package, document, depth + 1);
                    for (level, item) in items {
                        append_list_item_tagged(&mut blocks, item, level, ordered, 1);
                    }
                }
                (ns::ODF_TABLE, "table") => {
                    if let Some(table) = read_table(reader, &element, package, document, depth + 1)
                    {
                        blocks.push((Block::Table(table), CaptionRole::None));
                    }
                }
                // A frame at block level may wrap a picture *or* a text box —
                // slide notes and callouts are text boxes, and reading only the
                // picture case silently drops their content.
                (ns::ODF_DRAW, "frame") => {
                    blocks.extend(read_frame_blocks(reader, &element, package, document));
                }
                _ => {}
            },
            _ => {}
        }

        // A text box anchored inside the paragraph just read is content of its
        // own, and belongs after it rather than inside the sentence.
        if !package.deferred.is_empty() {
            let deferred = std::mem::take(&mut package.deferred);
            blocks.extend(deferred);
        }
    }
    if !package.deferred.is_empty() {
        let deferred = std::mem::take(&mut package.deferred);
        blocks.extend(deferred);
    }
    package.deferred = outer_deferred;
    link_captions_tagged(blocks)
}

/// Read a `<text:list>`, returning its items paired with their nesting levels.
fn read_list(
    reader: &mut Reader,
    start: &Element,
    package: &mut Package,
    document: &mut SemanticDoc,
    depth: usize,
) -> (bool, Vec<(u8, ListItem)>) {
    // A nested list states no style of its own; it continues the one around it.
    let style = start
        .attr_local("style-name")
        .map(str::to_string)
        .or_else(|| package.list_style.clone());
    let ordered = style
        .as_deref()
        .map(|name| package.styles.is_ordered(name))
        .unwrap_or(false);
    let outer_style = std::mem::replace(&mut package.list_style, style);
    let mut items = Vec::new();
    let mut nesting = 1usize;

    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == start.qname => {
                nesting -= 1;
                if nesting == 0 {
                    break;
                }
            }
            Event::Start(element) if element.qname == start.qname => nesting += 1,
            Event::Start(element) if element.is(ns::ODF_TEXT, "list-item") => {
                let mut level = None;
                let blocks =
                    read_blocks(reader, &element.qname, package, document, depth, &mut level);
                if !blocks.is_empty() {
                    items.push((
                        level.unwrap_or(0),
                        ListItem {
                            blocks,
                            checked: None,
                        },
                    ));
                }
            }
            _ => {}
        }
    }

    package.list_style = outer_style;
    (ordered, items)
}

/// A cell holding one single-item list is holding a paragraph.
///
/// PowerPoint bullets everything it writes to OpenDocument, table cells
/// included: every cell arrives as `<text:list><text:list-item><text:p>`, with
/// a list style that shows no bullet. Taken at face value a header row reads
/// `- Region | - Growth`.
///
/// Only the lone single-item case is unwrapped. A cell that really does hold a
/// bulleted list keeps it, because two bullets in a cell are a list whoever
/// wrote them.
fn unwrap_lone_list(blocks: Vec<Block>) -> Vec<Block> {
    match blocks.as_slice() {
        [Block::List(list)] if list.items.len() == 1 => list.items[0].blocks.clone(),
        _ => blocks,
    }
}

/// Read a `<table:table>` from a text or presentation document.
fn read_table(
    reader: &mut Reader,
    start: &Element,
    package: &mut Package,
    document: &mut SemanticDoc,
    depth: usize,
) -> Option<Table> {
    let mut rows: Vec<Row> = Vec::new();
    let mut cell_fills: Vec<Vec<Option<Fill>>> = Vec::new();
    let mut caption: Option<String> = None;
    let mut header_rows = 0usize;
    let mut in_header = false;
    let mut nesting = 1usize;

    let template = start.attr_local("template-name").map(str::to_string);
    let resolved_template = template
        .as_deref()
        .and_then(|name| package.styles.templates.get(name).cloned());
    let parts = TemplateParts {
        first_row: uses(start, "use-first-row-styles"),
        last_row: uses(start, "use-last-row-styles"),
        first_column: uses(start, "use-first-column-styles"),
        last_column: uses(start, "use-last-column-styles"),
        banding_rows: uses(start, "use-banding-rows-styles"),
        banding_columns: uses(start, "use-banding-columns-styles"),
    };

    let outer_surface = package.surface;
    let table_fill = start
        .attr_local("style-name")
        .and_then(|name| package.styles.table_bg(name));
    let table_surface = overlay_fill(outer_surface, table_fill);
    // When a table template applies, defer stamping the enclosing surface until
    // `apply_table_template` layers the template's row/column cell fills first.
    package.surface = match resolved_template.is_some() {
        true => None,
        false => table_surface,
    };

    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == start.qname => {
                nesting -= 1;
                if nesting == 0 {
                    break;
                }
            }
            Event::Start(element) if element.qname == start.qname => nesting += 1,
            Event::End(name) if name.ends_with("table-header-rows") => in_header = false,
            Event::Start(element) if element.in_ns(ns::ODF_TABLE) => {
                match element.local.as_str() {
                    "title" if nesting == 1 && caption.is_none() => {
                        let text = xml::text_of(reader, &element.qname).trim().to_string();
                        if !text.is_empty() {
                            caption = Some(text);
                        }
                    }
                    // ODF marks header rows by wrapping them, rather than by
                    // flagging each one.
                    "table-header-rows" => in_header = true,
                    "table-row" => {
                        let (row, row_fills) = read_row(reader, &element, package, document, depth);
                        if !row.cells.is_empty() {
                            if in_header && header_rows == rows.len() {
                                header_rows += 1;
                            }
                            rows.push(row);
                            cell_fills.push(row_fills);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    package.surface = outer_surface;

    if rows.is_empty() {
        return None;
    }
    // A table that asks for first-row styling is saying its first row is a
    // header, which is how the other two formats' equivalent flags are read.
    if header_rows == 0 && parts.first_row {
        header_rows = 1;
    }
    let mut table = Table {
        caption,
        header_rows,
        rows,
        column_widths: Vec::new(),
    };
    if let Some(template) = resolved_template {
        apply_table_template(
            &mut table,
            &template,
            parts,
            &package.styles,
            table_surface,
            &cell_fills,
        );
    }
    Some(table)
}

/// Whether a table asks for one of its template's parts.
fn uses(element: &Element, attribute: &str) -> bool {
    matches!(element.attr_local(attribute), Some("true") | Some("1"))
}

/// Lay a template's formatting and cell background under the runs a table
/// already holds.
///
/// Applied once the table is built rather than while reading it, because the
/// last row is not knowable until the rows have been counted.
fn apply_table_template(
    table: &mut Table,
    template: &TableTemplate,
    parts: TemplateParts,
    styles: &Styles,
    table_surface: Option<Fill>,
    cell_fills: &[Vec<Option<Fill>>],
) {
    let resolve = |name: &Option<String>| name.as_ref().map(|name| styles.text_style(name));
    let resolve_bg = |name: &Option<String>| name.as_deref().and_then(|n| styles.cell_bg(n));
    let rows = table.rows.len();

    for (row_index, row) in table.rows.iter_mut().enumerate() {
        let columns = row.cells.len();
        for (column, cell) in row.cells.iter_mut().enumerate() {
            let mut base = resolve(&template.body).unwrap_or_default();
            let mut surface = overlay_fill(table_surface, resolve_bg(&template.body));
            let body_row_idx = if parts.first_row {
                row_index.saturating_sub(1)
            } else {
                row_index
            };
            let body_col_idx = if parts.first_column {
                column.saturating_sub(1)
            } else {
                column
            };
            // Weakest first, so a header row beats banding and the column it crosses.
            for (applies, layer) in [
                (
                    parts.banding_rows && body_row_idx % 2 == 0,
                    &template.odd_rows,
                ),
                (
                    parts.banding_rows && body_row_idx % 2 == 1,
                    &template.even_rows,
                ),
                (
                    parts.banding_columns && body_col_idx % 2 == 0,
                    &template.odd_columns,
                ),
                (
                    parts.banding_columns && body_col_idx % 2 == 1,
                    &template.even_columns,
                ),
                (parts.first_column && column == 0, &template.first_column),
                (
                    parts.last_column && columns > 0 && column + 1 == columns,
                    &template.last_column,
                ),
                (parts.first_row && row_index == 0, &template.first_row),
                (
                    parts.last_row && rows > 0 && row_index + 1 == rows,
                    &template.last_row,
                ),
            ] {
                if applies {
                    if let Some(layer_style) = resolve(layer) {
                        base = crate::doc::layer_style(&base, &layer_style);
                    }
                    surface = overlay_fill(surface, resolve_bg(layer));
                }
            }
            let explicit_cell = cell_fills
                .get(row_index)
                .and_then(|r| r.get(column))
                .copied()
                .flatten();
            surface = overlay_fill(surface, explicit_cell);

            crate::doc::walk_runs_mut(&mut cell.blocks, &mut |run| {
                run.style = crate::doc::layer_style(&base, &run.style);
                if run.style.color.is_some()
                    && run.style.background.is_none()
                    && let Some(Fill::Solid(rgb)) = surface
                {
                    run.style.background = Some(rgb);
                }
            });
        }
    }
}

fn read_row(
    reader: &mut Reader,
    start: &Element,
    package: &mut Package,
    document: &mut SemanticDoc,
    depth: usize,
) -> (Row, Vec<Option<Fill>>) {
    let mut cells = Vec::new();
    let mut fills = Vec::new();
    let row_fill = start
        .attr_local("style-name")
        .and_then(|name| package.styles.row_bg(name));
    let outer_surface = package.surface;
    let row_surface = overlay_fill(outer_surface, row_fill);

    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == start.qname => break,
            Event::Start(element) if element.is(ns::ODF_TABLE, "table-cell") => {
                let span = element
                    .attr_local("number-columns-spanned")
                    .and_then(|value| value.parse::<usize>().ok())
                    .unwrap_or(1)
                    .clamp(1, 1000);
                let repeat = element
                    .attr_local("number-columns-repeated")
                    .and_then(|value| value.parse::<usize>().ok())
                    .unwrap_or(1)
                    .clamp(1, 1000);
                let cell_fill = element
                    .attr_local("style-name")
                    .and_then(|name| package.styles.cell_bg(name));
                let local_cell_fill = overlay_fill(row_fill, cell_fill);
                package.surface = match outer_surface {
                    Some(_) => overlay_fill(row_surface, cell_fill),
                    None => local_cell_fill,
                };
                let blocks = unwrap_lone_list(read_blocks(
                    reader,
                    &element.qname,
                    package,
                    document,
                    depth,
                    &mut None,
                ));

                for _ in 0..repeat {
                    cells.push(Cell {
                        blocks: blocks.clone(),
                        col_span: span,
                        row_span: 1,
                    });
                    fills.push(local_cell_fill);
                }
            }
            // A covered cell is the continuation of a span; it holds nothing.
            Event::Start(element) if element.is(ns::ODF_TABLE, "covered-table-cell") => {}
            _ => {}
        }
    }
    package.surface = outer_surface;

    (Row { cells }, fills)
}

/// Read the inline content of a paragraph or heading.
fn read_inlines(
    reader: &mut Reader,
    start: &Element,
    package: &mut Package,
    document: &mut SemanticDoc,
) -> Vec<Inline> {
    let style_name = start.attr_local("style-name");
    let base = style_name
        .map(|name| package.styles.text_style(name))
        .unwrap_or_default();
    let para_fill = style_name
        .and_then(|name| overlay_fill(package.styles.para_bg(name), package.styles.text_bg(name)));
    let surface = overlay_fill(package.surface, para_fill);
    let mut content = Vec::new();
    read_inline_run(
        reader,
        &start.qname,
        &base,
        surface,
        package,
        document,
        &mut content,
        0,
    );
    content
}

fn finalize_run_style(base: &TextStyle, surface: Option<Fill>) -> TextStyle {
    let mut style = base.clone();
    if style.color.is_some()
        && style.background.is_none()
        && let Some(Fill::Solid(rgb)) = surface
    {
        style.background = Some(rgb);
    }
    style
}

/// Read inline content until `closer`, carrying `inherited` formatting and
/// enclosing surface fill down.
#[allow(clippy::too_many_arguments)]
fn read_inline_run(
    reader: &mut Reader,
    closer: &str,
    inherited: &TextStyle,
    surface: Option<Fill>,
    package: &mut Package,
    document: &mut SemanticDoc,
    into: &mut Vec<Inline>,
    depth: usize,
) {
    if depth > MAX_DEPTH {
        return;
    }

    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == closer => break,
            Event::Text(text) => {
                if !text.is_empty() {
                    push_run(
                        into,
                        Run::styled(text, finalize_run_style(inherited, surface)),
                    );
                }
            }
            Event::Start(element) => match (element.ns.as_str(), element.local.as_str()) {
                (ns::ODF_TEXT, "span") => {
                    let mut style = inherited.clone();
                    let mut span_surface = surface;
                    if let Some(name) = element.attr_local("style-name") {
                        merge(&mut style, &package.styles.text_style(name));
                        span_surface = overlay_fill(surface, package.styles.text_bg(name));
                    }
                    read_inline_run(
                        reader,
                        &element.qname,
                        &style,
                        span_surface,
                        package,
                        document,
                        into,
                        depth + 1,
                    );
                }
                (ns::ODF_TEXT, "a") => {
                    let href = element.attr_local("href").unwrap_or_default().to_string();
                    let mut inner = Vec::new();
                    read_inline_run(
                        reader,
                        &element.qname,
                        inherited,
                        surface,
                        package,
                        document,
                        &mut inner,
                        depth + 1,
                    );
                    let runs: Vec<Run> = inner
                        .into_iter()
                        .filter_map(|item| match item {
                            Inline::Run(run) => Some(run),
                            _ => None,
                        })
                        .collect();
                    if runs.is_empty() {
                        continue;
                    }
                    if href.is_empty() {
                        into.extend(runs.into_iter().map(Inline::Run));
                    } else {
                        into.push(Inline::Link { href, runs });
                    }
                }
                // ODF encodes runs of spaces explicitly, because XML would
                // otherwise let them collapse.
                (ns::ODF_TEXT, "s") => {
                    let count = element
                        .attr_local("c")
                        .and_then(|value| value.parse::<usize>().ok())
                        .unwrap_or(1)
                        .clamp(1, 4096);
                    push_run(
                        into,
                        Run::styled(" ".repeat(count), finalize_run_style(inherited, surface)),
                    );
                }
                (ns::ODF_TEXT, "tab") => push_run(
                    into,
                    Run::styled("\t", finalize_run_style(inherited, surface)),
                ),
                (ns::ODF_TEXT, "line-break") => into.push(Inline::Break),
                // A frame anchored inside a paragraph wraps a picture or a
                // text box. The picture belongs in the sentence; the text box
                // is content of its own, and reading only the picture case
                // dropped it -- as all four readers of one document did.
                // The same text box, drawn by the other producer. LibreOffice
                // writes a shape whose paragraphs are its own children rather
                // than a frame around a `<draw:text-box>`, and anchors it in
                // the heading -- so the box's text arrived spliced into the
                // title, which is neither where nor what it is.
                (ns::ODF_DRAW, "custom-shape") => {
                    let outer_surface = package.surface;
                    let shape_fill = element
                        .attr_local("style-name")
                        .and_then(|name| package.styles.graphic_fill(name));
                    package.surface = overlay_fill(outer_surface, shape_fill);
                    let blocks =
                        read_blocks_tagged(reader, &element.qname, package, document, 1, &mut None);
                    package.surface = outer_surface;
                    package.deferred.extend(blocks);
                }
                (ns::ODF_DRAW, "frame") => {
                    for (block, role) in read_frame_blocks(reader, &element, package, document) {
                        match block {
                            Block::Figure {
                                image,
                                caption: None,
                            } => into.push(Inline::Image(image)),
                            other => package.deferred.push((other, role)),
                        }
                    }
                }
                // A note's text is not body text -- spliced into the
                // sentence it would read as part of it -- but it is content,
                // and the model has a place for it that both writers render.
                // What stays in the sentence is a reference to it.
                (ns::ODF_TEXT, "note") => {
                    if let Some(index) = read_note(reader, &element, package, document) {
                        into.push(Inline::FootnoteRef { index });
                    }
                }
                // An annotation is a reviewer's remark about the document
                // rather than part of it, and has nowhere to go in this model.
                (ns::ODF_OFFICE, "annotation") => {
                    let _ = xml::text_of(reader, &element.qname);
                }
                _ => {}
            },
            _ => {}
        }
    }
}

/// Read a `<text:note>` into the document's notes, returning its number.
///
/// The citation is the marker the author sees -- `1`, `a`, `*` -- and is kept
/// as the note's label, since a document may number its notes in a way this
/// reader would not.
fn read_note(
    reader: &mut Reader,
    start: &Element,
    package: &mut Package,
    document: &mut SemanticDoc,
) -> Option<usize> {
    let mut label: Option<String> = None;
    let mut blocks: Vec<Block> = Vec::new();
    let mut nesting = 1usize;
    let outer_surface = package.surface;
    // Footnotes render on the document page, not on the shading of a table cell
    // that happened to contain the footnote reference.
    package.surface = Some(package.page_surface);

    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == start.qname => {
                nesting -= 1;
                if nesting == 0 {
                    break;
                }
            }
            Event::Start(element) if element.qname == start.qname => nesting += 1,
            Event::Start(element) if element.is(ns::ODF_TEXT, "note-citation") => {
                let text = xml::text_of(reader, &element.qname);
                label = Some(text.trim().to_string()).filter(|text| !text.is_empty());
            }
            Event::Start(element) if element.is(ns::ODF_TEXT, "note-body") => {
                blocks = read_blocks(reader, &element.qname, package, document, 1, &mut None);
            }
            _ => {}
        }
    }
    package.surface = outer_surface;

    if blocks.is_empty() {
        return None;
    }
    let index = document.footnotes.len();
    document
        .footnotes
        .push(crate::doc::Footnote { label, blocks });
    Some(index)
}

fn push_run(into: &mut Vec<Inline>, run: Run) {
    if run.text.is_empty() {
        return;
    }
    if let Some(Inline::Run(last)) = into.last_mut()
        && last.style == run.style
    {
        last.text.push_str(&run.text);
        return;
    }
    into.push(Inline::Run(run));
}

// ============================================================================
// Presentations
// ============================================================================

/// Read `<office:presentation>`: one section per `<draw:page>`.
fn read_slides(content: &[u8], package: &mut Package, document: &mut SemanticDoc) {
    let page_size = read_slide_size(content);
    let mut reader = Reader::new(content);

    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        if !element.is(ns::ODF_DRAW, "page") {
            continue;
        }

        // The page's own name, where the author gave it one. Both PowerPoint
        // and LibreOffice auto-name every page "Slide3", "page3" and the like,
        // which is an identifier rather than a title: taken as one, an untitled
        // slide grows a heading that is not in the deck, and the same deck
        // saved as .pptx has none.
        let name = element
            .attr_local("name")
            .map(str::trim)
            .filter(|value| !value.is_empty() && !is_generated_name(value))
            .map(str::to_string);
        let slide_surface = package.styles.slide_fill(
            element.attr_local("style-name"),
            element.attr_local("master-page-name"),
        );
        let outer_surface = package.surface;
        package.surface = Some(slide_surface);
        let (title, blocks, notes) = read_slide(&mut reader, &element, package, document);
        package.surface = outer_surface;

        document.sections.push(Section {
            kind: SectionKind::Slide,
            title: title.or(name),
            blocks,
            notes,
            page_size,
        });
    }
}

/// Whether a name is one an application generated rather than one a person
/// wrote: a kind followed by a number, like `Slide 3` or `Picture 1`.
///
/// Used for two things that turn out to be the same question. A page called
/// `Slide 3` has no title, and a frame called `Picture 1` has no alt text --
/// taking either at face value reports a label the application invented as
/// though the author had written it. A .odt of a document said
/// `![Picture 1]` where its .docx, which has the same automatic name in
/// `wp:docPr` and does not use it, said `![]`.
fn is_generated_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let digits = lower.trim_start_matches(|c: char| c.is_ascii_alphabetic() || c.is_whitespace());
    let stem = &lower[..lower.len() - digits.len()];
    !digits.is_empty()
        && digits.chars().all(|c| c.is_ascii_digit())
        && matches!(
            stem.trim(),
            "slide"
                | "page"
                | "folie"
                | "diapositiva"
                | "diapositive"
                | "picture"
                | "image"
                | "graphics"
                | "grafik"
                | "bild"
                | "object"
                | "shape"
                | "text box"
                | "textbox"
        )
}

/// Read the frames of a page, or of the notes page beside it.
///
/// Anything that is not a frame is read as blocks, so a table or a picture
/// placed directly on the page is not lost.
fn read_page_frames(
    reader: &mut Reader,
    closer: &str,
    package: &mut Package,
    document: &mut SemanticDoc,
    title: &mut Option<String>,
) -> Vec<Block> {
    let mut blocks: Vec<(Block, CaptionRole)> = Vec::new();
    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == closer => break,
            Event::Start(element) if element.is(ns::ODF_DRAW, "frame") => {
                blocks.extend(read_frame(reader, &element, package, document, title));
            }
            _ => {}
        }
    }
    link_captions(blocks)
}

/// Read one frame, taking the title from it if that is the role it plays.
///
/// `presentation:class` says what the frame is for. A page number, a date or a
/// running header repeats on every page and is furniture rather than content.
fn read_frame(
    reader: &mut Reader,
    element: &Element,
    package: &mut Package,
    document: &mut SemanticDoc,
    title: &mut Option<String>,
) -> Vec<(Block, CaptionRole)> {
    let class = element.attr_local("class").unwrap_or_default().to_string();
    let content = read_frame_blocks(reader, element, package, document);

    match class.as_str() {
        "title" | "subtitle" if title.is_none() => {
            let text = content
                .iter()
                .map(|(block, _)| {
                    let mut out = String::new();
                    crate::doc::block_text_into(block, &mut out);
                    out
                })
                .collect::<String>();
            match text.trim().is_empty() {
                true => content,
                false => {
                    *title = Some(text.trim().to_string());
                    Vec::new()
                }
            }
        }
        "page-number" | "date-time" | "footer" | "header" => Vec::new(),
        _ => content,
    }
}

/// Read one slide, separating its title placeholder and its notes.
fn read_slide(
    reader: &mut Reader,
    start: &Element,
    package: &mut Package,
    document: &mut SemanticDoc,
) -> (Option<String>, Vec<Block>, Vec<Block>) {
    let mut title: Option<String> = None;
    let mut blocks: Vec<(Block, CaptionRole)> = Vec::new();
    let mut notes: Vec<Block> = Vec::new();
    let mut nesting = 1usize;

    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == start.qname => {
                nesting -= 1;
                if nesting == 0 {
                    break;
                }
            }
            Event::Start(element) if element.qname == start.qname => nesting += 1,
            // A notes page is a page: it holds frames playing the same roles,
            // and LibreOffice puts a slide-number placeholder on every one of
            // them. Read as plain blocks, each slide's notes ended with the
            // literal text `<number>`, which is not what anybody wrote.
            Event::Start(element) if element.is(ns::ODF_PRESENTATION, "notes") => {
                let outer_surface = package.surface;
                let notes_surface = package
                    .styles
                    .slide_fill(element.attr_local("style-name"), None);
                package.surface = Some(notes_surface);
                notes = read_page_frames(reader, &element.qname, package, document, &mut None);
                package.surface = outer_surface;
            }
            Event::Start(element) if element.is(ns::ODF_DRAW, "frame") => {
                blocks.extend(read_frame(reader, &element, package, document, &mut title));
            }
            Event::Start(element) if element.is(ns::ODF_DRAW, "custom-shape") => {
                let outer_surface = package.surface;
                let shape_fill = element
                    .attr_local("style-name")
                    .and_then(|name| package.styles.graphic_fill(name));
                package.surface = overlay_fill(outer_surface, shape_fill);
                blocks.extend(read_blocks_tagged(
                    reader,
                    &element.qname,
                    package,
                    document,
                    1,
                    &mut None,
                ));
                package.surface = outer_surface;
            }
            _ => {}
        }
    }

    (title, link_captions(blocks), notes)
}

/// Read a slide frame's content: either a text box or a picture.
fn read_frame_blocks(
    reader: &mut Reader,
    start: &Element,
    package: &mut Package,
    document: &mut SemanticDoc,
) -> Vec<(Block, CaptionRole)> {
    let mut blocks: Vec<(Block, CaptionRole)> = Vec::new();
    let mut images: Vec<ImageRef> = Vec::new();
    // The description may follow the image inside the frame, so alt text is
    // collected across the whole frame and applied at the end.
    let mut alt: Option<String> = None;
    let mut nesting = 1usize;
    // A frame holding a table also carries a picture of it: PowerPoint writes
    // both so that a reader which understands neither still shows something.
    // The table is the content and the picture is a rendering of it, so
    // finding one discards the other.
    let mut has_table = false;
    let outer_surface = package.surface;
    // Presentation placeholders may style their fill via `presentation:style-name`
    // and override it with `draw:style-name`.
    let pres_fill = start
        .attr("presentation:style-name")
        .and_then(|name| package.styles.graphic_fill(name));
    let draw_fill = start
        .attr("draw:style-name")
        .or_else(|| {
            start
                .attr_local("style-name")
                .filter(|&n| start.attr("presentation:style-name") != Some(n))
        })
        .and_then(|name| package.styles.graphic_fill(name));
    package.surface = overlay_fill(overlay_fill(outer_surface, pres_fill), draw_fill);

    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == start.qname => {
                nesting -= 1;
                if nesting == 0 {
                    break;
                }
            }
            Event::Start(element) if element.qname == start.qname => nesting += 1,
            Event::Start(element) if element.is(ns::ODF_DRAW, "text-box") => {
                blocks.extend(read_blocks_tagged(
                    reader,
                    &element.qname,
                    package,
                    document,
                    1,
                    &mut None,
                ));
            }
            Event::Start(element) if element.is(ns::ODF_TABLE, "table") => {
                if let Some(table) = read_table(reader, &element, package, document, 1) {
                    has_table = true;
                    blocks.push((Block::Table(table), CaptionRole::None));
                }
            }
            Event::Start(element) if element.is(ns::ODF_DRAW, "image") => {
                let href = element
                    .attr_local("href")
                    .map(|value| value.trim_start_matches("./").to_string());
                if let Some(href) = href
                    && let Some(asset_id) = package.register_image(&href, document)
                {
                    images.push(ImageRef {
                        asset_id,
                        alt: None,
                        width: start.attr_local("width").and_then(parse_length),
                        height: start.attr_local("height").and_then(parse_length),
                    });
                }
            }
            Event::Start(element)
                if element.is(ns::ODF_TEXT, "desc")
                    || element.is(ns::SVG, "title")
                    || element.is(ns::SVG, "desc") =>
            {
                let text = xml::text_of(reader, &element.qname).trim().to_string();
                if !text.is_empty() {
                    alt = Some(text);
                }
            }
            _ => {}
        }
    }

    // A frame's `draw:name` is the last resort for alt text: it is the label a
    // user sees in the application, so it is more useful than nothing.
    let fallback = start
        .attr_local("name")
        .filter(|name| !name.trim().is_empty() && !is_generated_name(name))
        .map(str::to_string);
    for mut image in images.into_iter().take(match has_table {
        true => 0,
        false => usize::MAX,
    }) {
        image.alt = alt.clone().or_else(|| fallback.clone());
        blocks.push((
            Block::Figure {
                image,
                caption: None,
            },
            CaptionRole::None,
        ));
    }

    package.surface = outer_surface;
    blocks
}

/// Read the slide dimensions from the master page's layout.
fn read_slide_size(content: &[u8]) -> Option<PageSize> {
    let mut reader = Reader::new(content);
    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        if !element.is(ns::ODF_STYLE, "page-layout-properties") {
            continue;
        }
        let width = element.attr_local("page-width").and_then(parse_length)?;
        let height = element.attr_local("page-height").and_then(parse_length)?;
        // As with PowerPoint, the semantic model keeps reading order rather
        // than shape coordinates, so flowed content needs an inset.
        let inset = (width.min(height) * 0.05).max(18.0);
        return Some(PageSize {
            width,
            height,
            margin_left: inset,
            margin_right: inset,
            margin_top: inset,
            margin_bottom: inset,
        });
    }
    None
}
