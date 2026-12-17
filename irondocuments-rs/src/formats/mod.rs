// SPDX-License-Identifier: AGPL-3.0-or-later
//! Per-format parsers producing the shared semantic model.
//!
//! Each submodule turns one family of bytes into a [`crate::doc::SemanticDoc`].
//! Nothing here knows about geometry, rendering or PDF — the typesetter takes
//! the semantic model from here and computes pages from it.

pub mod epub;
pub mod html;
pub mod legacy;
pub mod odf;
pub mod ooxml;
pub mod rtf;
pub mod source;
pub mod text;
pub mod typst;

use crate::PdfError;
use crate::detect::Format;
use crate::doc::SemanticDoc;

/// Parse bytes of a known format into the semantic model.
///
/// PDF is absent by design: it has no authored structure to read, so it takes
/// the geometric path through [`crate::engine`] and has its structure inferred
/// by [`crate::layout`] instead.
pub fn parse(data: &[u8], format: Format) -> Result<SemanticDoc, PdfError> {
    parse_with_limits(data, format, &crate::limits::ResourceLimits::default())
}

/// Parse bytes of a known format into the semantic model while enforcing
/// caller-configured [`crate::limits::ResourceLimits`] across container reading.
pub fn parse_with_limits(
    data: &[u8],
    format: Format,
    limits: &crate::limits::ResourceLimits,
) -> Result<SemanticDoc, PdfError> {
    let mut document = if format == Format::Ods {
        match odf::workbook::parse_with_limits(data, limits) {
            Ok((_, semantic)) => semantic,
            Err(PdfError::ResourceLimit(msg)) => return Err(PdfError::ResourceLimit(msg)),
            Err(_) => read_with_limits(data, format, limits)?,
        }
    } else {
        read_with_limits(data, format, limits)?
    };
    flag_unreadable_text(&mut document);
    Ok(document)
}

/// Parse a spreadsheet into the cell model, keeping types and formulas.
///
/// Only formats that actually have cells are accepted. A report is not a
/// workbook with one sheet, and pretending otherwise would put an empty grid
/// in front of a caller who asked a question about a document.
pub fn parse_workbook(
    data: &[u8],
    format: Format,
) -> Result<(crate::sheet::Workbook, SemanticDoc), PdfError> {
    parse_workbook_with_limits(data, format, &crate::limits::ResourceLimits::default())
}

/// Parse a spreadsheet into the cell model while enforcing caller-configured
/// [`crate::limits::ResourceLimits`] across ZIP/OLE2 container reading.
pub fn parse_workbook_with_limits(
    data: &[u8],
    format: Format,
    limits: &crate::limits::ResourceLimits,
) -> Result<(crate::sheet::Workbook, SemanticDoc), PdfError> {
    match format {
        Format::Xlsx => ooxml::parse_workbook_with_limits(data, format, limits),
        Format::Ods => odf::workbook::parse_with_limits(data, limits),
        // The document view is the text reader's, as for every format; the
        // cells come from the typed reader.
        Format::Xls => Ok((
            legacy::xls_cells::parse_workbook_with_limits(data, limits)?,
            legacy::xls::parse_with_limits(data, limits)?,
        )),
        other => Err(PdfError::Unsupported(format!(
            "{} has no cell model yet; read it as a document instead",
            other.label()
        ))),
    }
}

/// Flag text too small to read as hidden.
///
/// Type at a point or less is not small print, it is text put in a document to
/// be extracted rather than read -- the same trick as `font-size:0` in HTML,
/// which this reader has always caught, written in a way every other format
/// allows too. A document saved by Word as .docx, .doc, .rtf and .odt reported
/// the size faithfully through all four readers and flagged it in none.
///
/// Applied here rather than in each reader, so every format gets it and gets
/// the same rule. This is the one path documents are opened through.
///
/// The threshold is where it is because a point is the smallest size Word will
/// set and nothing at or below it can be read, while raising it starts catching
/// legitimate fine print.
///
/// Colour is judged only against what the run is painted on. White text is
/// invisible on a white page and perfectly ordinary on a dark one, so the
/// question is not "is this white" but "is this the colour of its background" --
/// the same test the HTML reader has always applied, which needs an element to
/// state a colour and a background together. The model now carries the
/// background, taken from the run's own shading, its paragraph's, or its
/// cell's, and a run that states none sits on the page, which is white.
///
/// This is what keeps the white text of a table header Word styled itself out
/// of the report: it is painted on the fill the header states, and differs
/// from it.
///
/// Only where a reader states the background, which today means `.docx` and
/// HTML. The others say nothing about shading, and a reader that cannot see a
/// fill must not conclude there is none -- so their colours are not judged at
/// all, exactly as before. Each is a separate piece of work, and the sound
/// order is one format at a time rather than one rule for all of them.
fn flag_unreadable_text(document: &mut SemanticDoc) {
    /// Points at or below which text cannot be read at all.
    const UNREADABLE: f64 = 1.0;
    /// How near two colours must be to be the same colour. Generous: the
    /// concealment only works when the two are indistinguishable, and a
    /// difference a reader could see is a difference at all.
    const SAME: f64 = 0.04;

    let invisible = |style: &crate::doc::TextStyle| {
        // Both, or neither. An absent background is not "the page": it is a
        // reader that does not report shading, and treating the two the same
        // called every white table header an injection -- in the .odt, .rtf,
        // .doc and .odp of the very documents whose .docx it had just got
        // right. A reader opts in by saying what the text sits on, including
        // saying it is the page.
        let (Some(color), Some(background)) = (style.color, style.background) else {
            return false;
        };
        color
            .iter()
            .zip(&background)
            .all(|(a, b)| (a - b).abs() <= SAME)
    };

    for section in &mut document.sections {
        let mut flag = |run: &mut crate::doc::Run| {
            if run.style.size.is_some_and(|size| size <= UNREADABLE) || invisible(&run.style) {
                run.style.hidden = true;
            }
        };
        crate::doc::walk_runs_mut(&mut section.blocks, &mut flag);
        crate::doc::walk_runs_mut(&mut section.notes, &mut flag);
    }
}

/// Parse bytes of a known format, before the checks every format shares.
fn read_with_limits(
    data: &[u8],
    format: Format,
    limits: &crate::limits::ResourceLimits,
) -> Result<SemanticDoc, PdfError> {
    match format {
        Format::Text => Ok(text::parse_text(data)),
        Format::Typst | Format::Latex => source::parse(data, format),
        Format::Csv => Ok(text::parse_csv(data, None)),
        Format::Markdown => Ok(text::parse_markdown(data)),
        Format::Html => Ok(html::parse_html(data)),
        Format::Epub => epub::parse_epub_with_limits(data, limits),
        Format::Rtf => Ok(rtf::parse_rtf(data)),
        Format::Docx | Format::Xlsx | Format::Pptx => {
            ooxml::parse_with_limits(data, format, limits)
        }
        Format::Odt | Format::Ods | Format::Odp => odf::parse_with_limits(data, format, limits),
        Format::Doc | Format::Xls | Format::Ppt => legacy::parse_with_limits(data, format, limits),
        Format::Adf => Ok(crate::adf::AdfDoc::open(data)?.to_semantic()?),
        Format::Pdf => Err(PdfError::Unsupported(
            "PDF is parsed by the engine, not the semantic pipeline".into(),
        )),
    }
    // Note the absence of a catch-all: every `Format` now has a parser, and the
    // compiler enforces that a new one cannot be added without wiring it up.
}

/// Render a spreadsheet number the way the cell displays it.
///
/// The three spreadsheet formats store the same value three ways, and each
/// reader used to render it its own way. A workbook written by Excel holds
/// `0.28` as `<v>0.28000000000000003</v>` — seventeen significant digits, which
/// is how a producer guarantees the double round-trips — while the binary `.xls`
/// holds the double itself and ODF writes `office:value="0.28"`. Echoing the
/// stored text made one file out of three report a margin of
/// `0.28000000000000003`, which is the same number and not the same answer.
///
/// Formatting the parsed double gives the shortest form that round-trips, which
/// is what the cell shows and what a reader of the text expects.
/// The nesting level a built-in list style's name carries, zero-based.
///
/// Word records a list's depth here and nowhere else. A "List Bullet 2"
/// paragraph gets its own style with its own numbering and no explicit level,
/// in every format Word writes: `ListBullet2` in OOXML, the same id in
/// OpenDocument, `MsoListBullet2` in HTML, and the style name itself in the
/// binary formats. A reader that looks only at the numbering sees every item at
/// the top level and returns a flat list.
///
/// Returns `None` for anything that is not one of the three built-in families,
/// and for the unsuffixed first level, which needs no adjustment.
pub(crate) fn list_style_level(name: &str) -> Option<u8> {
    // OpenDocument escapes a space in a style name as `_20_`, so LibreOffice
    // writes `List_20_Bullet_20_2` where Word writes `ListBullet2`.
    let compact: String = name
        .to_ascii_lowercase()
        .replace("_20_", "")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    // The two producers name the same depth differently. Word writes
    // `ListBullet2` for the second level and `ListBullet` for the first, so the
    // number is one more than the depth. LibreOffice writes `List 2` and
    // `List 1`, which comes to the same arithmetic. Longer prefixes are tried
    // first, or `list` would swallow `listbullet2` and find no number after it.
    let rest = [
        "listbullet",
        "listnumber",
        "listcontinue",
        "numbering",
        "list",
    ]
    .iter()
    .find_map(|prefix| {
        compact
            .strip_prefix(prefix)
            .and_then(|rest| rest.parse::<u8>().ok())
    })?;
    match (2..=9).contains(&rest) {
        true => Some(rest - 1),
        false => None,
    }
}

/// Append a list item at `level`, creating or nesting lists as needed.
///
/// Every format states a list as a flat run of items each carrying a depth, so
/// every reader has to rebuild the nesting the same way: a deeper item goes
/// inside the item above it, and a change of kind starts a new list rather than
/// continuing the last one.
///
/// `start` is the number the source gave, and is used only where this call
/// creates a new ordered list; a bulleted one has nothing to count.
pub(crate) fn append_list_item(
    blocks: &mut Vec<crate::doc::Block>,
    item: crate::doc::ListItem,
    level: u8,
    ordered: bool,
    start: u64,
) {
    use crate::doc::{Block, List};

    if level > 0
        && let Some(Block::List(list)) = blocks.last_mut()
        && let Some(parent) = list.items.last_mut()
    {
        append_list_item(&mut parent.blocks, item, level - 1, ordered, start);
        return;
    }
    // Falling through with `level > 0` is a depth with nothing above it to hang
    // from: a document that starts below the top level, or one whose first item
    // was empty. Flattening it to this level keeps the text; dropping it would
    // not.

    if let Some(Block::List(list)) = blocks.last_mut()
        && list.ordered == ordered
    {
        list.items.push(item);
        return;
    }

    blocks.push(Block::List(List {
        ordered,
        start: match ordered {
            true => start,
            false => 1,
        },
        items: vec![item],
    }));
}

/// Same as [`append_list_item`], for readers carrying per-block [`CaptionRole`] tags.
pub(crate) fn append_list_item_tagged(
    blocks: &mut Vec<(crate::doc::Block, CaptionRole)>,
    item: crate::doc::ListItem,
    level: u8,
    ordered: bool,
    start: u64,
) {
    use crate::doc::{Block, List};

    if level > 0
        && let Some((Block::List(list), _)) = blocks.last_mut()
        && let Some(parent) = list.items.last_mut()
    {
        append_list_item(&mut parent.blocks, item, level - 1, ordered, start);
        return;
    }

    if let Some((Block::List(list), _)) = blocks.last_mut()
        && list.ordered == ordered
    {
        list.items.push(item);
        return;
    }

    blocks.push((
        Block::List(List {
            ordered,
            start: match ordered {
                true => start,
                false => 1,
            },
            items: vec![item],
        }),
        CaptionRole::None,
    ));
}

/// Trim a sheet's empty edges and make it rectangular.
///
/// Every spreadsheet reader produces a ragged grid and has to square it before
/// it can be a table, and all three had their own copy. Two of them measured
/// the width as the longest row, which counts a trailing empty column as a
/// column: removing a hidden column at the right-hand edge left the same
/// workbook one column wider through `.xlsx` and `.xls` than through `.ods`.
/// The target of a `HYPERLINK` field instruction.
///
/// Word writes a field as an instruction and a result: the instruction names
/// what the field is, the result is the text to show. Both the .doc and the
/// .rtf state a hyperlink this way, so both readers ask the same question of
/// the same syntax.
///
/// Anything else -- a page number, a cross-reference, a date -- has a result
/// worth showing but no target, so it is read as ordinary text.
pub(crate) fn hyperlink_target(instruction: &str) -> Option<String> {
    let trimmed = instruction.trim_start();
    let rest = trimmed
        .strip_prefix("HYPERLINK")
        .or_else(|| trimmed.strip_prefix("hyperlink"))?
        .trim_start();
    // The target is quoted when it holds spaces, and bare when it does not.
    let target = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or_default(),
        None => rest.split_whitespace().next().unwrap_or_default(),
    };
    match target.is_empty() {
        true => None,
        false => Some(target.to_string()),
    }
}

/// Caption role carried by a paragraph style in WordprocessingML or OpenDocument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CaptionRole {
    /// Ordinary paragraph (not a caption style).
    #[default]
    None,
    /// Generic `Caption` style that may caption either a figure or a table.
    Any,
    /// Figure/illustration caption style (e.g. `Illustration`, `FigureCaption`).
    Figure,
    /// Table caption style (e.g. `TableCaption`, or `Table` inheriting from `Caption`).
    Table,
}

/// Classify a paragraph style name as a caption role when its own name identifies it.
///
/// Generic names such as `Table` or `Text` deliberately return `CaptionRole::None`
/// here so non-caption styles are never misclassified; callers that walk style
/// inheritance chains (`basedOn` / `parent-style-name`) pair this with
/// [`caption_descendant_hint`] once a `Caption` ancestor is confirmed.
pub(crate) fn caption_style_role(name: &str) -> CaptionRole {
    let decoded = name.replace("_20_", " ").to_lowercase();
    let compact: String = decoded.chars().filter(|c| c.is_alphanumeric()).collect();
    if compact.is_empty() {
        return CaptionRole::None;
    }

    if matches!(
        compact.as_str(),
        "illustration"
            | "figure"
            | "figurecaption"
            | "imagecaption"
            | "illustrationcaption"
            | "chartcaption"
            | "bildunterschrift"
            | "abbildungsbeschriftung"
    ) {
        return CaptionRole::Figure;
    }

    if matches!(compact.as_str(), "tablecaption" | "tabellenbeschriftung") {
        return CaptionRole::Table;
    }

    if compact.contains("caption")
        || matches!(
            compact.as_str(),
            "beschriftung" | "légende" | "legende" | "didascalia"
        )
    {
        if compact.contains("table") || compact.contains("tabelle") {
            return CaptionRole::Table;
        }
        if compact.contains("figure")
            || compact.contains("fig")
            || compact.contains("image")
            || compact.contains("illustration")
            || compact.contains("chart")
            || compact.contains("bild")
            || compact.contains("abbildung")
        {
            return CaptionRole::Figure;
        }
        return CaptionRole::Any;
    }

    CaptionRole::None
}

/// Narrow a generic inherited `Caption` style using a descendant style's name
/// (for instance LibreOffice's built-in `Table` or `Drawing` styles, which
/// inherit from `Caption`). Callers must only apply this after confirming a
/// `Caption` ancestor.
pub(crate) fn caption_descendant_hint(name: &str) -> CaptionRole {
    let decoded = name.replace("_20_", " ").to_lowercase();
    let compact: String = decoded.chars().filter(|c| c.is_alphanumeric()).collect();
    match compact.as_str() {
        "table" | "tabelle" | "tableau" | "tabla" | "tabella" => CaptionRole::Table,
        "illustration" | "figure" | "drawing" | "image" | "chart" | "graph" | "bild"
        | "abbildung" | "grafik" => CaptionRole::Figure,
        _ => CaptionRole::None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptionTargetKind {
    Figure,
    Table,
}

/// Plain text of inline content excluding image alt text and footnote markers.
///
/// Image alt text (`ImageRef::alt`) must never be mistaken for authored caption
/// text when checking whether a paragraph carries words of its own.
fn non_image_inline_text(content: &[crate::doc::Inline]) -> String {
    use crate::doc::Inline;

    let mut out = String::new();
    for item in content {
        match item {
            Inline::Run(run) => out.push_str(&run.text),
            Inline::Link { runs, .. } => {
                for run in runs {
                    out.push_str(&run.text);
                }
            }
            Inline::Break => out.push(' '),
            Inline::Image(_) | Inline::FootnoteRef { .. } => {}
        }
    }
    out
}

/// Extract the single image of a standalone-image paragraph (one `Inline::Image`
/// and no non-whitespace text or footnote references).
fn standalone_image(block: &crate::doc::Block) -> Option<&crate::doc::ImageRef> {
    use crate::doc::{Block, Inline};

    let Block::Paragraph { content, .. } = block else {
        return None;
    };
    if !non_image_inline_text(content).trim().is_empty()
        || content
            .iter()
            .any(|item| matches!(item, Inline::FootnoteRef { .. }))
    {
        return None;
    }
    let mut images = content.iter().filter_map(|item| match item {
        Inline::Image(image) => Some(image),
        _ => None,
    });
    let first = images.next()?;
    match images.next() {
        None => Some(first),
        Some(_) => None,
    }
}

/// If a `Caption`-styled paragraph holds both one image and caption text
/// (LibreOffice Writer's native `<draw:text-box><text:p style="Illustration"><draw:frame>...</draw:frame>Figure 1: ...</text:p>`
/// layout), turn it directly into a captioned `Block::Figure`.
fn split_inline_captioned_figure(block: &crate::doc::Block) -> Option<crate::doc::Block> {
    use crate::doc::{Block, Inline};

    let Block::Paragraph { content, .. } = block else {
        return None;
    };
    let mut images = content.iter().filter_map(|item| match item {
        Inline::Image(image) => Some(image),
        _ => None,
    });
    let image = images.next()?;
    if images.next().is_some() {
        return None;
    }
    let caption = non_image_inline_text(content).trim().to_string();
    if caption.is_empty() {
        return None;
    }
    Some(Block::Figure {
        image: image.clone(),
        caption: Some(caption),
    })
}

fn uncaptioned_target_kind(block: &crate::doc::Block) -> Option<CaptionTargetKind> {
    use crate::doc::Block;

    match block {
        Block::Table(table) if table.caption.as_deref().is_none_or(|c| c.trim().is_empty()) => {
            Some(CaptionTargetKind::Table)
        }
        Block::Figure { caption, .. } if caption.as_deref().is_none_or(|c| c.trim().is_empty()) => {
            Some(CaptionTargetKind::Figure)
        }
        other if standalone_image(other).is_some() => Some(CaptionTargetKind::Figure),
        _ => None,
    }
}

fn caption_text_hint(text: &str) -> Option<CaptionTargetKind> {
    let word: String = text
        .trim_start()
        .chars()
        .take_while(|c| c.is_alphabetic())
        .flat_map(char::to_lowercase)
        .collect();
    match word.as_str() {
        "table" | "tbl" | "tab" | "tabelle" | "tableau" | "tabla" | "tabella" => {
            Some(CaptionTargetKind::Table)
        }
        "figure" | "fig" | "illustration" | "image" | "img" | "chart" | "graph" | "diagram"
        | "plate" | "map" | "photo" | "abbildung" | "abb" | "bild" | "grafik" | "gráfico"
        | "grafico" | "figura" | "schéma" | "schema" => Some(CaptionTargetKind::Figure),
        _ => None,
    }
}

fn attach_caption(block: &mut crate::doc::Block, caption_text: String) -> bool {
    use crate::doc::Block;

    match block {
        Block::Table(table) if table.caption.as_deref().is_none_or(|c| c.trim().is_empty()) => {
            table.caption = Some(caption_text);
            true
        }
        Block::Figure { caption, .. } if caption.as_deref().is_none_or(|c| c.trim().is_empty()) => {
            *caption = Some(caption_text);
            true
        }
        other => {
            let Some(image) = standalone_image(other).cloned() else {
                return false;
            };
            *other = Block::Figure {
                image,
                caption: Some(caption_text),
            };
            true
        }
    }
}

fn duplicates_existing_table_caption(block: &crate::doc::Block, caption_text: &str) -> bool {
    matches!(
        block,
        crate::doc::Block::Table(table)
            if table
                .caption
                .as_deref()
                .is_some_and(|existing| existing.trim() == caption_text)
    )
}

/// Link `Caption`-styled paragraphs to adjacent uncaptioned figures and tables,
/// preserving remaining caption tags on any unconsumed orphan caption paragraphs
/// (so callers such as text-box or slide-frame readers can link across frame
/// boundaries).
pub(crate) fn link_captions_tagged(
    items: Vec<(crate::doc::Block, CaptionRole)>,
) -> Vec<(crate::doc::Block, CaptionRole)> {
    use crate::doc::Block;

    // Step 1: fold self-contained caption paragraphs that carry both a picture
    // and caption text into `Block::Figure`, and strip mistaken caption tags
    // from image-only paragraphs so they remain figure targets.
    let normalized: Vec<(Block, CaptionRole)> = items
        .into_iter()
        .map(|(block, role)| {
            if role != CaptionRole::None {
                if let Some(figure) = split_inline_captioned_figure(&block) {
                    return (figure, CaptionRole::None);
                }
                if standalone_image(&block).is_some() {
                    return (block, CaptionRole::None);
                }
            }
            (block, role)
        })
        .collect();

    // Step 2: attach adjacent caption paragraphs to preceding or following
    // uncaptioned figures and tables, never dropping unlinked caption text.
    let mut out: Vec<(Block, CaptionRole)> = Vec::with_capacity(normalized.len());
    let mut iter = normalized.into_iter().peekable();

    while let Some((block, role)) = iter.next() {
        if role == CaptionRole::None {
            out.push((block, role));
            continue;
        }

        let caption_text = match &block {
            Block::Paragraph { content, .. } => {
                let text = non_image_inline_text(content).trim().to_string();
                if text.is_empty() {
                    out.push((block, CaptionRole::None));
                    continue;
                }
                text
            }
            _ => {
                out.push((block, CaptionRole::None));
                continue;
            }
        };

        let prev_target = out.last().and_then(|(b, _)| uncaptioned_target_kind(b));
        let next_target = iter.peek().and_then(|(b, _)| uncaptioned_target_kind(b));

        // If a table already supplied the exact same caption (e.g. via
        // `<w:tblCaption>`), avoid emitting a duplicate caption paragraph.
        if prev_target.is_none()
            && next_target.is_none()
            && (out
                .last()
                .is_some_and(|(b, _)| duplicates_existing_table_caption(b, &caption_text))
                || iter
                    .peek()
                    .is_some_and(|(b, _)| duplicates_existing_table_caption(b, &caption_text)))
        {
            continue;
        }

        enum Attach {
            Prev,
            Next,
            Keep,
        }

        let decision = match (prev_target, next_target) {
            (None, None) => Attach::Keep,
            (Some(_), None) => Attach::Prev,
            (None, Some(_)) => Attach::Next,
            (Some(prev_kind), Some(next_kind)) => {
                let style_hint = match role {
                    CaptionRole::Figure => Some(CaptionTargetKind::Figure),
                    CaptionRole::Table => Some(CaptionTargetKind::Table),
                    CaptionRole::Any | CaptionRole::None => None,
                };
                let hint = style_hint.or_else(|| caption_text_hint(&caption_text));
                if hint == Some(prev_kind) && hint != Some(next_kind) {
                    Attach::Prev
                } else if hint == Some(next_kind) && hint != Some(prev_kind) {
                    Attach::Next
                } else {
                    match (prev_kind, next_kind) {
                        // Figures conventionally take captions below; tables above.
                        (CaptionTargetKind::Table, CaptionTargetKind::Table) => Attach::Next,
                        _ => Attach::Prev,
                    }
                }
            }
        };

        match decision {
            Attach::Prev => {
                if let Some((prev_block, prev_role)) = out.last_mut()
                    && attach_caption(prev_block, caption_text)
                {
                    *prev_role = CaptionRole::None;
                } else {
                    out.push((block, role));
                }
            }
            Attach::Next => {
                if let Some((mut next_block, _)) = iter.next() {
                    if attach_caption(&mut next_block, caption_text) {
                        out.push((next_block, CaptionRole::None));
                    } else {
                        out.push((block, role));
                        out.push((next_block, CaptionRole::None));
                    }
                } else {
                    out.push((block, role));
                }
            }
            Attach::Keep => out.push((block, role)),
        }
    }

    out
}

/// Link `Caption`-styled paragraphs to adjacent uncaptioned figures and tables.
pub(crate) fn link_captions(
    items: Vec<(crate::doc::Block, CaptionRole)>,
) -> Vec<crate::doc::Block> {
    link_captions_tagged(items)
        .into_iter()
        .map(|(block, _)| block)
        .collect()
}

#[cfg(test)]
mod field_tests {
    use super::hyperlink_target;

    #[test]
    fn reads_the_target_of_a_hyperlink_field() {
        assert_eq!(
            hyperlink_target(r#"HYPERLINK "https://example.invalid/a b" "#).as_deref(),
            Some("https://example.invalid/a b"),
            "quoted, and the quotes are what allow the space"
        );
        assert_eq!(
            hyperlink_target(r"HYPERLINK https://example.invalid/p \l anchor").as_deref(),
            Some("https://example.invalid/p"),
            "bare, ending at the switch that follows it"
        );
        assert_eq!(
            hyperlink_target("  hyperlink \"mailto:a@b.invalid\"").as_deref(),
            Some("mailto:a@b.invalid"),
            "leading space, and the name is not case sensitive"
        );
    }

    /// Every other field has a result worth showing but no target.
    #[test]
    fn a_field_that_is_not_a_hyperlink_has_no_target() {
        for instruction in ["PAGE", r"REF _Ref123 \h", r#"DATE \@ "d MMMM yyyy""#, ""] {
            assert_eq!(hyperlink_target(instruction), None, "{instruction}");
        }
    }

    /// A hyperlink naming nothing is not a link.
    #[test]
    fn a_hyperlink_without_a_target_is_none() {
        assert_eq!(hyperlink_target("HYPERLINK"), None);
        assert_eq!(hyperlink_target("HYPERLINK   "), None);
        assert_eq!(hyperlink_target(r#"HYPERLINK """#), None);
    }
}

/// One cell of a spreadsheet: what it says, and where it points.
///
/// A spreadsheet's grid was a grid of strings, which left a cell's hyperlink
/// nowhere to go -- so all three readers reported the link's text and dropped
/// its target, together, which is the one thing comparing them cannot show.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SheetCell {
    pub text: String,
    pub href: Option<String>,
}

impl SheetCell {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

/// Turn a sheet's grid into table rows, keeping each cell's link.
pub(crate) fn sheet_rows(grid: Vec<Vec<SheetCell>>) -> Vec<crate::doc::Row> {
    use crate::doc::{Align, Block, Cell, Inline, Row, Run};

    grid.into_iter()
        .map(|cells| Row {
            cells: cells
                .into_iter()
                .map(|cell| match cell.href {
                    None => Cell::text(cell.text),
                    Some(href) => Cell {
                        blocks: vec![Block::Paragraph {
                            content: vec![Inline::Link {
                                href,
                                runs: vec![Run::plain(cell.text)],
                            }],
                            align: Align::Left,
                            indent: 0.0,
                        }],
                        ..Cell::default()
                    },
                })
                .collect(),
        })
        .collect()
}

pub(crate) fn square_grid(grid: &mut Vec<Vec<SheetCell>>) {
    while grid
        .last()
        .is_some_and(|row| row.iter().all(SheetCell::is_empty))
    {
        grid.pop();
    }
    // The last column holding anything, rather than the longest row.
    let width = grid
        .iter()
        .map(|row| {
            row.iter()
                .rposition(|cell| !SheetCell::is_empty(cell))
                .map_or(0, |at| at + 1)
        })
        .max()
        .unwrap_or(0);
    for row in grid.iter_mut() {
        row.resize(width, SheetCell::default());
    }
}

/// Give each cell the number of columns it covers, from the edges its row
/// states measured against the edges the whole table uses.
///
/// The binary formats do not say a cell is merged: they simply give the row
/// fewer cells and make one of them wider. Read as written, a row with a
/// merged pair came out one cell short and the writer padded it at the end --
/// so a three-column table whose header spanned the first two columns put its
/// last heading under the middle column. The .docx and .odt of that table,
/// which state the span outright, put it where it belongs.
///
/// A row whose edge list does not match its cells is left alone: the span is a
/// correction, and a correction that cannot be trusted is worse than none.
pub(crate) fn apply_column_spans(rows: &mut [crate::doc::Row], edges: &[Vec<i32>]) {
    let mut all: Vec<i32> = edges.iter().flatten().copied().collect();
    all.sort_unstable();
    all.dedup();

    for (row, row_edges) in rows.iter_mut().zip(edges) {
        if row_edges.len() != row.cells.len() + 1 {
            continue;
        }
        for (index, cell) in row.cells.iter_mut().enumerate() {
            let (lo, hi) = (row_edges[index], row_edges[index + 1]);
            if hi <= lo {
                continue;
            }
            cell.col_span = 1 + all.iter().filter(|edge| **edge > lo && **edge < hi).count();
        }
    }
}

#[cfg(test)]
mod span_tests {
    use super::apply_column_spans;
    use crate::doc::{Cell, Row};

    fn row(count: usize) -> Row {
        Row {
            cells: (0..count).map(|_| Cell::default()).collect(),
        }
    }

    /// A row with fewer cells than the table has columns has a merge in it,
    /// and the edges say which cell covers the gap.
    #[test]
    fn a_wider_cell_covers_the_columns_it_spans() {
        let mut rows = vec![row(2), row(3)];
        let edges = vec![vec![0, 6240, 9360], vec![0, 3120, 6240, 9360]];
        apply_column_spans(&mut rows, &edges);

        let spans: Vec<Vec<usize>> = rows
            .iter()
            .map(|row| row.cells.iter().map(|cell| cell.col_span).collect())
            .collect();
        assert_eq!(spans, vec![vec![2, 1], vec![1, 1, 1]]);
    }

    /// A row whose edges do not match its cells is left as it is.
    #[test]
    fn an_edge_list_that_does_not_fit_is_not_used() {
        let mut rows = vec![row(3)];
        apply_column_spans(&mut rows, &[vec![0, 9360]]);
        assert!(rows[0].cells.iter().all(|cell| cell.col_span == 1));
    }
}

/// A number as the General format shows it in text: `=A1&""`, `TEXT`, CONCAT
/// and the cell's text in CSV and in the document's text.
///
/// It follows LibreOffice's conversion, which was checked case by case against
/// LibreOffice 26.8 (`=x&""` read back as text). Fifteen significant digits,
/// trailing zeros dropped. The result is written in fixed notation when the
/// decimal exponent, after rounding to fifteen digits, is from -14 to 14:
/// `1/3` is `0.333333333333333`, `0.1+0.2` is `0.3`, `0.00001` is `0.00001`.
/// Outside that range it is written with an exponent: `1E+21`, `1.5E-15`,
/// `1.23457E+19`. Integers below 2^53 are written in full even past fifteen
/// digits, as LibreOffice does: `1234567890123456` is written in full.
///
/// Excel differs in two places, recorded here because it was not available to
/// check: its exponent threshold for large values is 1E+15 in text, and its
/// exponent has at least two digits (`1E+15`, `1E-05`). This writes two digits
/// too; this LibreOffice build on Windows pads to three (`1E+021`).
///
/// Not for values that must round-trip: those use [`format_number_exact`].
pub(crate) fn format_number(value: f64) -> String {
    if !value.is_finite() {
        return String::new();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    if value.fract() == 0.0 && value.abs() < EXACT_INTEGER_LIMIT {
        return format!("{}", value as i64);
    }
    let sign = if value < 0.0 { "-" } else { "" };
    // Fifteen significant digits: `d.dddddddddddddde±x`, correctly rounded.
    let rounded = format!("{:.14e}", value.abs());
    let (mantissa, exponent) = rounded.split_once('e').unwrap_or((rounded.as_str(), "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    if (-14..=14).contains(&exponent) {
        let body = if exponent >= 0 {
            let point = exponent as usize + 1;
            let (whole, fraction) = digits.split_at(point);
            match fraction.is_empty() {
                true => whole.to_string(),
                false => format!("{whole}.{fraction}"),
            }
        } else {
            let zeros = "0".repeat(exponent.unsigned_abs() as usize - 1);
            format!("0.{zeros}{digits}")
        };
        let body = match body.contains('.') {
            true => body.trim_end_matches('0').trim_end_matches('.').to_string(),
            false => body,
        };
        return format!("{sign}{body}");
    }
    let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
    format!(
        "{sign}{mantissa}E{}{:02}",
        if exponent < 0 { '-' } else { '+' },
        exponent.unsigned_abs()
    )
}

/// Integers below this are written in full by [`format_number`].
const EXACT_INTEGER_LIMIT: f64 = 9_007_199_254_740_992.0;

/// A number as the shortest text that reads back as the same `f64`, with no
/// exponent. This is what the stored forms need: the value attributes of ODS,
/// the `<v>` of xlsx, the text read from BIFF, and the text the ADF index and
/// its provenance hash are made from. Changing it would change stored values.
pub(crate) fn format_number_exact(value: f64) -> String {
    if !value.is_finite() {
        return String::new();
    }
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return format!("{}", value as i64);
    }
    let mut text = format!("{value}");
    if text.contains('.') {
        text = text.trim_end_matches('0').trim_end_matches('.').to_string();
    }
    text
}

/// The exact form of stored number text. Text that is not a number is returned
/// unchanged, which is what keeps an error code like `#DIV/0!` intact.
pub(crate) fn format_number_text(text: &str) -> String {
    match text.parse::<f64>() {
        Ok(value) => format_number_exact(value),
        Err(_) => text.to_string(),
    }
}

/// Render a spreadsheet date serial as an ISO 8601 date, or date and time.
///
/// Excel counts days from 1899-12-30. The epoch looks wrong by two days and is
/// not: the format deliberately reproduces a 1900 leap year that never
/// happened, so serial 60 is a date that does not exist and everything after it
/// is shifted. Counting from the 30th absorbs both.
///
/// Without this a ledger reports `46095` where the cell reads `2026-03-14`.
/// The number is the truth of the file and not the answer to the question, and
/// the OpenDocument reader of the same workbook said the date all along —
/// ODF stores a formatted value beside the number, and the two OOXML formats
/// store only a number and a format to apply to it.
pub(crate) fn format_date_serial(serial: f64) -> Option<String> {
    let (y, m, d) = civil_from_serial(serial)?;
    let fraction = serial - serial.trunc();

    // A whole day is a date; a fraction of one carries a time.
    if fraction.abs() < 1e-9 {
        return Some(format!("{y:04}-{m:02}-{d:02}"));
    }
    let seconds = (fraction * 86_400.0).round() as i64;
    let (hour, minute, second) = (seconds / 3600, (seconds / 60) % 60, seconds % 60);
    Some(format!(
        "{y:04}-{m:02}-{d:02} {hour:02}:{minute:02}:{second:02}"
    ))
}

/// Offset in days between the 1899-12-30 epoch and 1904-01-01.
pub(crate) const DAYS_1904_EPOCH: i64 = 1462;

/// The civil date (year, month, day) of a serial number in the 1900 system, or
/// `None` outside the range a spreadsheet holds. The same convention as
/// [`format_date_serial`], which is built on this.
pub(crate) fn civil_from_serial(serial: f64) -> Option<(i64, u32, u32)> {
    civil_from_serial_in(serial, false)
}

/// The civil date `(year, month, day)` of a serial number in either the 1900
/// (`date_1904 = false`) or 1904 (`date_1904 = true`) spreadsheet date system.
pub(crate) fn civil_from_serial_in(serial: f64, date_1904: bool) -> Option<(i64, u32, u32)> {
    if date_1904 {
        if !serial.is_finite() || !(0.0..2_957_004.0).contains(&serial) {
            return None;
        }
        return Some(civil_from_days(serial.trunc() as i64 + DAYS_1904_EPOCH));
    }
    if !serial.is_finite() || !(0.0..2_958_466.0).contains(&serial) {
        return None;
    }
    // Serial 60 is 1900-02-29, a date that never happened: the format keeps it
    // so that files written by its predecessors still agree. Everything from
    // 61 on is therefore one day ahead of a real calendar counted from
    // 1899-12-30, and everything below 60 is not -- so the two halves need
    // different epochs. Using one gives the right answer for every modern date
    // and is a day out for January and February 1900.
    let days = match serial < 60.0 {
        true => serial.trunc() as i64 + 1,
        false => serial.trunc() as i64,
    };
    Some(civil_from_days(days))
}

#[cfg(test)]
pub(crate) fn serial_from_civil(year: i64, month: i64, day: i64) -> Option<f64> {
    serial_from_civil_in(year, month, day, false)
}

/// The serial number of a civil date in either the 1900 or 1904 date system.
pub(crate) fn serial_from_civil_in(
    year: i64,
    month: i64,
    day: i64,
    date_1904: bool,
) -> Option<f64> {
    let year = match (0..1900).contains(&year) {
        true => year + 1900,
        false => year,
    };
    let month0 = month - 1;
    let year = year + month0.div_euclid(12);
    let month = month0.rem_euclid(12) + 1;
    if date_1904 {
        let serial = days_from_civil(year, month, 1) + (day - 1) - DAYS_1904_EPOCH;
        return (0..2_957_004).contains(&serial).then_some(serial as f64);
    }
    // Serial 60 is the day that never happened; a day counted past February 28
    // in 1900 is that day, and every later one is the real calendar's.
    if (year, month, day) == (1900, 2, 29) {
        return Some(60.0);
    }
    let days = days_from_civil(year, month, 1) + (day - 1);
    let serial = match days < 61 {
        true => days - 1,
        false => days,
    };
    (serial >= 0).then_some(serial as f64)
}

/// Whole days from 1899-12-30 to the civil date, proleptic Gregorian.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    // Howard Hinnant's algorithm counts from 1970-01-01; 25_569 days separate
    // that from 1899-12-30.
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468 + 25_569
}

/// The civil date of a whole serial day, counted from 1899-12-30.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    // Days from 1899-12-30 to the civil date, by Howard Hinnant's algorithm.
    // 719_468 shifts a 1970 epoch to a 0000-03-01 era; 25_569 is 1899-12-30 in
    // days before 1970.
    let z = days - 25_569 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

/// The code of an ECMA-376 built-in number format, for the ids Excel and LibreOffice
/// write with a meaning this module can name.
///
/// Dates and times (14-22, 45-48) have their code here, and LibreOffice shows each
/// one as its code reads (see the ODS tests). Ids 5-8 and 41-44 are the currency and
/// accounting formats, which depend on the locale in Excel; the codes are the en-US
/// definitions of ECMA-376 Part 1 section 18.8.30. Ids 27-36 and 50-58 are CJK
/// locale-specific dates that LibreOffice itself renders by locale, so they have no
/// code: they read as `builtin:N` and a writer refuses them by name. Fractions (12,
/// 13) and the repeat-fill accounting codes (41-44) have codes the number model
/// expresses, with `?` placeholders, fractions and `*` fills.
pub(crate) fn builtin_format_code(id: u32) -> Option<&'static str> {
    Some(match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        5 => r##""$"#,##0_);("$"#,##0)"##,
        6 => r##""$"#,##0_);[Red]("$"#,##0)"##,
        7 => r##""$"#,##0.00_);("$"#,##0.00)"##,
        8 => r##""$"#,##0.00_);[Red]("$"#,##0.00)"##,
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 => "m/d/yyyy",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "m/d/yyyy h:mm",
        37 => "#,##0 ;(#,##0)",
        38 => "#,##0 ;[Red](#,##0)",
        39 => "#,##0.00;(#,##0.00)",
        40 => "#,##0.00;[Red](#,##0.00)",
        41 => r#"_(* #,##0_);_(* \(#,##0\);_(* "-"_);_(@_)"#,
        42 => r#"_("$"* #,##0_);_("$"* \(#,##0\);_("$"* "-"_);_(@_)"#,
        43 => r#"_(* #,##0.00_);_(* \(#,##0.00\);_(* "-"??_);_(@_)"#,
        44 => r#"_("$"* #,##0.00_);_("$"* \(#,##0.00\);_("$"* "-"??_);_(@_)"#,
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => return None,
    })
}

/// The format a cell keeps for an xls or xlsx style: the custom code the file names for
/// its id, else the built-in id's code. A date id keeps its `builtin:N` spelling, since
/// the file's locale decides what that date shows, and the writers resolve it through
/// [`builtin_format_code`]. A blank or `General` code is no format.
pub(crate) fn stored_builtin_format(id: u32, custom: Option<&str>) -> Option<String> {
    if let Some(code) = custom {
        return match code.trim().is_empty() || code == "General" {
            true => None,
            false => Some(code.to_string()),
        };
    }
    if is_date_format(id, None) {
        return Some(format!("builtin:{id}"));
    }
    builtin_format_code(id).map(str::to_string)
}

/// Whether a spreadsheet number format shows a date or a time.
///
/// The built-in identifiers are fixed by the format; anything at 164 or above
/// is a custom code, and the code itself has to be read. Quoted literals and
/// colour or condition brackets are skipped so that a currency format spelling
/// out "[Red]" or a month name in quotes is not mistaken for a date.
pub(crate) fn is_date_format(id: u32, code: Option<&str>) -> bool {
    if (14..=22).contains(&id)
        || (27..=36).contains(&id)
        || (45..=47).contains(&id)
        || (50..=58).contains(&id)
    {
        return true;
    }
    let Some(code) = code else {
        return false;
    };
    let mut in_quote = false;
    let mut in_bracket = false;
    let mut previous = ' ';
    for ch in code.chars() {
        match ch {
            '"' => in_quote = !in_quote,
            '[' => in_bracket = true,
            ']' => in_bracket = false,
            _ if in_quote || in_bracket => {}
            // An escaped character is a literal, not a token.
            _ if previous == '\\' => {}
            'y' | 'Y' | 'd' | 'D' => return true,
            // `h` implies a time, and `m` after `h` is minutes rather than a
            // month -- but either way the cell shows a moment, not a number.
            'h' | 'H' | 's' | 'S' => return true,
            _ => {}
        }
        previous = ch;
    }
    false
}

#[cfg(test)]
mod builtin_tests {
    use super::{builtin_format_code, stored_builtin_format};

    /// Each id with an expressible code reads as that code, and the code parses as a format.
    #[test]
    fn the_built_in_ids_with_an_expressible_code_parse_as_that_code() {
        let codes = [
            (1, "0"),
            (2, "0.00"),
            (3, "#,##0"),
            (4, "#,##0.00"),
            (5, r##""$"#,##0_);("$"#,##0)"##),
            (6, r##""$"#,##0_);[Red]("$"#,##0)"##),
            (7, r##""$"#,##0.00_);("$"#,##0.00)"##),
            (8, r##""$"#,##0.00_);[Red]("$"#,##0.00)"##),
            (9, "0%"),
            (10, "0.00%"),
            (11, "0.00E+00"),
            (14, "m/d/yyyy"),
            (15, "d-mmm-yy"),
            (16, "d-mmm"),
            (17, "mmm-yy"),
            (18, "h:mm AM/PM"),
            (19, "h:mm:ss AM/PM"),
            (20, "h:mm"),
            (21, "h:mm:ss"),
            (22, "m/d/yyyy h:mm"),
            (37, "#,##0 ;(#,##0)"),
            (38, "#,##0 ;[Red](#,##0)"),
            (39, "#,##0.00;(#,##0.00)"),
            (40, "#,##0.00;[Red](#,##0.00)"),
            (45, "mm:ss"),
            (46, "[h]:mm:ss"),
            (47, "mm:ss.0"),
            (48, "##0.0E+0"),
            (49, "@"),
        ];
        for (id, code) in codes {
            assert_eq!(builtin_format_code(id), Some(code), "id {id}");
            crate::formats::odf::numbers::parse_sections(code)
                .unwrap_or_else(|why| panic!("id {id} '{code}': {why}"));
        }
    }

    /// Fractions and repeat-fill accounting have codes the number model expresses: a
    /// cell that uses one keeps its code, and the ODS writer writes it.
    #[test]
    fn the_fraction_and_repeat_fill_ids_have_expressible_codes() {
        for (id, code) in [
            (12, "# ?/?"),
            (13, "# ??/??"),
            (41, r#"_(* #,##0_);_(* \(#,##0\);_(* "-"_);_(@_)"#),
            (42, r#"_("$"* #,##0_);_("$"* \(#,##0\);_("$"* "-"_);_(@_)"#),
            (43, r#"_(* #,##0.00_);_(* \(#,##0.00\);_(* "-"??_);_(@_)"#),
            (
                44,
                r#"_("$"* #,##0.00_);_("$"* \(#,##0.00\);_("$"* "-"??_);_(@_)"#,
            ),
        ] {
            assert_eq!(builtin_format_code(id), Some(code), "id {id}");
            crate::formats::odf::numbers::parse_sections(code)
                .unwrap_or_else(|why| panic!("id {id} '{code}': {why}"));
        }
    }

    /// Locale-specific CJK dates, and ids the spec leaves undefined, have no code, and read
    /// as `builtin:N` (dates) or General (the rest).
    #[test]
    fn locale_specific_dates_have_no_code_and_keep_their_id() {
        for id in [27, 31, 36, 50, 58] {
            assert_eq!(builtin_format_code(id), None, "id {id}");
            assert_eq!(
                stored_builtin_format(id, None),
                Some(format!("builtin:{id}")),
                "id {id}"
            );
        }
        for id in [0, 23, 24, 26, 59] {
            assert_eq!(builtin_format_code(id), None, "id {id}");
            assert_eq!(stored_builtin_format(id, None), None, "id {id}");
        }
    }

    /// A date id keeps its spelling, a custom code wins over the built-in, and blank or
    /// General codes are no format.
    #[test]
    fn stored_formats_keep_dates_and_let_a_custom_code_win() {
        assert_eq!(stored_builtin_format(14, None), Some("builtin:14".into()));
        assert_eq!(stored_builtin_format(4, None), Some("#,##0.00".into()));
        assert_eq!(
            stored_builtin_format(14, Some("yyyy-mm-dd")),
            Some("yyyy-mm-dd".into())
        );
        assert_eq!(stored_builtin_format(4, Some("General")), None);
        assert_eq!(stored_builtin_format(4, Some("  ")), None);
    }
}

#[cfg(test)]
mod date_tests {
    use super::{civil_from_serial, format_date_serial, is_date_format, serial_from_civil};

    /// The serials a real workbook produced, against the dates its cells show.
    ///
    /// Excel counts from 1899-12-30 rather than the 31st because it reproduces
    /// a 1900 leap year that never happened. Getting the epoch wrong by a day
    /// is invisible on any single value and wrong on all of them, so these come
    /// from a workbook Excel wrote rather than from arithmetic.
    #[test]
    fn a_serial_becomes_the_date_the_cell_shows() {
        assert_eq!(format_date_serial(46095.0).as_deref(), Some("2026-03-14"));
        assert_eq!(format_date_serial(46203.0).as_deref(), Some("2026-06-30"));
        // The epoch itself, and the first day anyone writes.
        assert_eq!(format_date_serial(1.0).as_deref(), Some("1900-01-01"));
        // 1900-02-28 is serial 59; 60 is the day that never existed, and 61 is
        // the 1st of March. The shift is why the epoch is the 30th.
        assert_eq!(format_date_serial(59.0).as_deref(), Some("1900-02-28"));
        assert_eq!(format_date_serial(61.0).as_deref(), Some("1900-03-01"));
        // A leap day that did happen, and the day after it.
        assert_eq!(format_date_serial(45351.0).as_deref(), Some("2024-02-29"));
        assert_eq!(format_date_serial(45352.0).as_deref(), Some("2024-03-01"));
    }

    /// The civil dates and serials the functions for DATE, YEAR and friends
    /// share with the display, in both directions.
    #[test]
    fn civil_and_serial_dates_agree_in_the_excel_system() {
        assert_eq!(serial_from_civil(1900, 1, 1), Some(1.0));
        assert_eq!(serial_from_civil(1900, 2, 28), Some(59.0));
        assert_eq!(serial_from_civil(1900, 3, 1), Some(61.0));
        assert_eq!(serial_from_civil(2023, 3, 15), Some(45000.0));
        // Months and days overflow into the next month and year.
        assert_eq!(
            serial_from_civil(2024, 14, 1),
            serial_from_civil(2025, 2, 1)
        );
        assert_eq!(
            serial_from_civil(2024, 2, 0),
            serial_from_civil(2024, 1, 31)
        );
        // A year from 0 to 1899 is read as 1900 to 1999, as Excel reads it.
        assert_eq!(serial_from_civil(20, 1, 1), serial_from_civil(1920, 1, 1));
        assert_eq!(civil_from_serial(45000.0), Some((2023, 3, 15)));
        assert_eq!(civil_from_serial(-1.0), None);
        for serial in (61..60_000).step_by(37) {
            let (year, month, day) = civil_from_serial(serial as f64).unwrap();
            assert_eq!(
                serial_from_civil(year, i64::from(month), i64::from(day)),
                Some(serial as f64),
                "{serial}"
            );
        }
    }

    /// A fraction of a day is a time of day.
    #[test]
    fn a_fractional_serial_carries_the_time() {
        assert_eq!(
            format_date_serial(46095.5).as_deref(),
            Some("2026-03-14 12:00:00")
        );
    }

    /// Out of range returns nothing rather than a wrong date.
    #[test]
    fn an_impossible_serial_is_declined() {
        assert!(format_date_serial(-1.0).is_none());
        assert!(format_date_serial(f64::NAN).is_none());
        assert!(format_date_serial(1e12).is_none());
    }

    /// Built-in identifiers are fixed; custom codes have to be read.
    #[test]
    fn a_format_is_a_date_when_its_code_says_so() {
        assert!(is_date_format(14, None), "built-in short date");
        assert!(is_date_format(22, None), "built-in date and time");
        assert!(is_date_format(165, Some("yyyy-mm-dd")));
        assert!(is_date_format(166, Some("d mmm yyyy")));
        assert!(is_date_format(167, Some("hh:mm:ss")));

        assert!(!is_date_format(0, None), "general");
        assert!(!is_date_format(4, None), "#,##0.00");
        assert!(!is_date_format(164, Some("#,##0.00")));
        assert!(!is_date_format(168, Some("0.0%")));
        // A month name in a literal is text, not a token; and a colour or
        // condition in brackets is neither.
        assert!(!is_date_format(169, Some(r#""May" #,##0"#)));
        assert!(!is_date_format(170, Some("[Red]-#,##0.00")));
    }
}

#[cfg(test)]
mod general_text_tests {
    use super::{format_number, format_number_exact, format_number_text};

    /// Each expected text was read back from LibreOffice 26.8 (`=x&""`).
    #[test]
    fn general_text_matches_libreoffice() {
        let cases: &[(f64, &str)] = &[
            (1.0 / 3.0, "0.333333333333333"),
            (-1.0 / 3.0, "-0.333333333333333"),
            (0.1 + 0.2, "0.3"),
            (0.1 * 3.0, "0.3"),
            (1e14, "100000000000000"),
            (1e15, "1000000000000000"),
            (1e11, "100000000000"),
            (1e21, "1E+21"),
            (-1e15 - 0.0, "-1000000000000000"),
            (1e20, "1E+20"),
            (123456789012345678.0, "1.23456789012346E+17"),
            (2f64.powi(70), "1.18059162071741E+21"),
            (2f64.powi(53), "9.00719925474099E+15"),
            (2f64.powi(53) - 1.0, "9007199254740991"),
            (1234567890123456.0, "1234567890123456"),
            (9.1e15, "9.1E+15"),
            (0.00001, "0.00001"),
            (0.000001234, "0.000001234"),
            (1e-9, "0.000000001"),
            (1.5e-14, "0.000000000000015"),
            (1e-14, "0.00000000000001"),
            (1e-15, "1E-15"),
            (1.23e-15, "1.23E-15"),
            (2f64.powi(-52), "2.22044604925031E-16"),
            (1e-300, "1E-300"),
            (123456789.123_456_79, "123456789.123457"),
            (1.0 / 7.0, "0.142857142857143"),
            (100.0 / 7.0, "14.2857142857143"),
            (1234567.1234567891, "1234567.12345679"),
            (0.5, "0.5"),
            (0.0, "0"),
            (-0.0, "0"),
            (42.0, "42"),
            (-42.5, "-42.5"),
        ];
        for (value, expected) in cases {
            assert_eq!(format_number(*value), *expected, "value {value:e}");
        }
    }

    /// The exact form keeps every digit a stored value needs.
    #[test]
    fn exact_form_round_trips_every_value() {
        for value in [
            0.1 + 0.2,
            1.0 / 3.0,
            1e-300,
            1e21,
            2f64.powi(70),
            1e-15,
            -0.00001,
        ] {
            let text = format_number_exact(value);
            assert_eq!(text.parse::<f64>().ok(), Some(value), "{text}");
        }
        assert_eq!(format_number_exact(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(
            format_number_text("0.30000000000000004"),
            "0.30000000000000004"
        );
        assert_eq!(format_number_text("#DIV/0!"), "#DIV/0!");
    }

    /// Non-finite numbers have no text, as before.
    #[test]
    fn a_non_finite_number_has_no_general_text() {
        assert_eq!(format_number(f64::NAN), "");
        assert_eq!(format_number(f64::INFINITY), "");
    }
}
