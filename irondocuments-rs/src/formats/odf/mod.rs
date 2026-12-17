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

use std::collections::HashMap;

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
    let mut package = Package {
        archive: &archive,
        styles,
        images: HashMap::new(),
        list_style: None,
        deferred: Vec::new(),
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
    body: Option<String>,
}

/// Which of a template's parts a table asks for, from its own attributes.
#[derive(Debug, Default, Clone, Copy)]
struct TemplateParts {
    first_row: bool,
    last_row: bool,
    first_column: bool,
    last_column: bool,
}

impl Styles {
    /// Read every `<style:style>` and `<text:list-style>` in a part.
    fn read(&mut self, xml_bytes: &[u8]) {
        let mut reader = Reader::new(xml_bytes);
        let mut current: Option<String> = None;
        let mut list_style: Option<String> = None;
        let mut template: Option<String> = None;

        while let Some(event) = reader.read_event() {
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
                (ns::ODF_STYLE, "text-properties") => {
                    if let Some(name) = &current {
                        let entry = self.text.entry(name.clone()).or_default();
                        apply_text_properties(&element, entry);
                    }
                }
                (ns::ODF_STYLE, "paragraph-properties") => {
                    if let Some(name) = &current
                        && let Some(value) = element.attr_local("text-align")
                    {
                        self.align.insert(name.clone(), parse_align(value));
                    }
                }
                (ns::ODF_TABLE, "table-template") => {
                    template = element.attr_local("name").map(str::to_string);
                }
                // The parts are the template's own children, each naming a
                // cell style. Banding and the corner cells are not read: they
                // state fills, which have nowhere to go in this model.
                (
                    ns::ODF_TABLE,
                    "first-row" | "last-row" | "first-column" | "last-column" | "body",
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

    /// Character formatting for a style, following its parent chain.
    fn text_style(&self, name: &str) -> TextStyle {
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
    let mut caption: Option<String> = None;
    let mut header_rows = 0usize;
    let mut in_header = false;
    let mut nesting = 1usize;

    let template = start.attr_local("template-name").map(str::to_string);
    let parts = TemplateParts {
        first_row: uses(start, "use-first-row-styles"),
        last_row: uses(start, "use-last-row-styles"),
        first_column: uses(start, "use-first-column-styles"),
        last_column: uses(start, "use-last-column-styles"),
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
                        let row = read_row(reader, &element, package, document, depth);
                        if !row.cells.is_empty() {
                            if in_header && header_rows == rows.len() {
                                header_rows += 1;
                            }
                            rows.push(row);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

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
    if let Some(template) = template.and_then(|name| package.styles.templates.get(&name).cloned()) {
        apply_table_template(&mut table, &template, parts, &package.styles);
    }
    Some(table)
}

/// Whether a table asks for one of its template's parts.
fn uses(element: &Element, attribute: &str) -> bool {
    matches!(element.attr_local(attribute), Some("true") | Some("1"))
}

/// Lay a template's formatting under the runs a table already holds.
///
/// Applied once the table is built rather than while reading it, because the
/// last row is not knowable until the rows have been counted.
fn apply_table_template(
    table: &mut Table,
    template: &TableTemplate,
    parts: TemplateParts,
    styles: &Styles,
) {
    let resolve = |name: &Option<String>| name.as_ref().map(|name| styles.text_style(name));
    let rows = table.rows.len();

    for (row_index, row) in table.rows.iter_mut().enumerate() {
        let columns = row.cells.len();
        for (column, cell) in row.cells.iter_mut().enumerate() {
            let mut base = resolve(&template.body).unwrap_or_default();
            // Weakest first, so a header row beats the column it crosses.
            for (applies, layer) in [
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
                if applies && let Some(layer) = resolve(layer) {
                    base = crate::doc::layer_style(&base, &layer);
                }
            }
            crate::doc::walk_runs_mut(&mut cell.blocks, &mut |run| {
                run.style = crate::doc::layer_style(&base, &run.style);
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
) -> Row {
    let mut cells = Vec::new();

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
                }
            }
            // A covered cell is the continuation of a span; it holds nothing.
            Event::Start(element) if element.is(ns::ODF_TABLE, "covered-table-cell") => {}
            _ => {}
        }
    }

    Row { cells }
}

/// Read the inline content of a paragraph or heading.
fn read_inlines(
    reader: &mut Reader,
    start: &Element,
    package: &mut Package,
    document: &mut SemanticDoc,
) -> Vec<Inline> {
    let base = start
        .attr_local("style-name")
        .map(|name| package.styles.text_style(name))
        .unwrap_or_default();
    let mut content = Vec::new();
    read_inline_run(
        reader,
        &start.qname,
        &base,
        package,
        document,
        &mut content,
        0,
    );
    content
}

/// Read inline content until `closer`, carrying `inherited` formatting down.
#[allow(clippy::too_many_arguments)]
fn read_inline_run(
    reader: &mut Reader,
    closer: &str,
    inherited: &TextStyle,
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
                    push_run(into, Run::styled(text, inherited.clone()));
                }
            }
            Event::Start(element) => match (element.ns.as_str(), element.local.as_str()) {
                (ns::ODF_TEXT, "span") => {
                    let mut style = inherited.clone();
                    if let Some(name) = element.attr_local("style-name") {
                        merge(&mut style, &package.styles.text_style(name));
                    }
                    read_inline_run(
                        reader,
                        &element.qname,
                        &style,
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
                    push_run(into, Run::styled(" ".repeat(count), inherited.clone()));
                }
                (ns::ODF_TEXT, "tab") => push_run(into, Run::styled("\t", inherited.clone())),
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
                    let blocks =
                        read_blocks_tagged(reader, &element.qname, package, document, 1, &mut None);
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
        let (title, blocks, notes) = read_slide(&mut reader, &element, package, document);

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
                notes = read_page_frames(reader, &element.qname, package, document, &mut None);
            }
            Event::Start(element) if element.is(ns::ODF_DRAW, "frame") => {
                blocks.extend(read_frame(reader, &element, package, document, &mut title));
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
