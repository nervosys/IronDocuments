// SPDX-License-Identifier: AGPL-3.0-or-later
//! Figure / caption detection and linking.
//!
//! Associates placed image XObjects with their captions ("Figure N", "Chart
//! N", "Table N") by spatial proximity, and surfaces caption-only (vector)
//! figures. Produces structured records with page, bounding box, label, and
//! caption text for citation and RAG.

use crate::engine::{self, PlacedImage};
use crate::{PdfDocument, PdfError, TextBlock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A figure (raster image and/or captioned graphic).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Figure {
    pub id: String,
    /// "image" (no caption), "figure", "chart", or "table".
    pub kind: String,
    pub page_number: usize,
    /// Bounding box [left, bottom, right, top] in PDF points.
    pub bbox: [f64; 4],
    /// Caption label such as "Figure 3", if linked.
    pub label: Option<String>,
    /// Full caption text, if linked.
    pub caption: Option<String>,
    /// Image pixel dimensions (0 for caption-only figures).
    pub width: u32,
    pub height: u32,
}

struct Caption {
    label: String,
    kind: String,
    text: String,
    bbox: [f64; 4],
    used: bool,
}

/// Detect figures in a PDF and link them to their captions.
///
/// Convenience wrapper that recovers image placements from the raw bytes; see
/// [`extract_figures_from`] for the format-neutral form.
pub fn extract_figures(data: &[u8], doc: &PdfDocument) -> Result<Vec<Figure>, PdfError> {
    let images = engine::extract_placed_images(data)?;
    Ok(extract_figures_from(&images, doc))
}

/// Detect figures from already-recovered image placements and link captions.
///
/// Only the placements are PDF-derived; caption matching is pure geometry over
/// [`TextBlock`]s, so any format that can say where its images and text sit —
/// including a typeset `.docx` — gets figure detection through this entry
/// point.
pub fn extract_figures_from(images: &[PlacedImage], doc: &PdfDocument) -> Vec<Figure> {
    let mut figures = Vec::new();
    let mut counter = 0usize;

    let body = body_font(doc.pages.iter().flat_map(|page| &page.text_content));
    for page in &doc.pages {
        let page_no = page.index + 1;
        let mut captions = find_captions(&page.text_content, body);
        let page_images: Vec<&PlacedImage> =
            images.iter().filter(|i| i.page_number == page_no).collect();

        // Link each image to its nearest caption.
        for img in page_images {
            let best = nearest_caption(img, &captions);
            let (label, caption, kind) = match best {
                Some(idx) => {
                    captions[idx].used = true;
                    let c = &captions[idx];
                    (Some(c.label.clone()), Some(c.text.clone()), c.kind.clone())
                }
                None => (None, None, "image".to_string()),
            };
            figures.push(Figure {
                id: format!("fig_{}", counter),
                kind,
                page_number: page_no,
                bbox: img.bbox,
                label,
                caption,
                width: img.width,
                height: img.height,
            });
            counter += 1;
        }

        // Caption-only (vector) figures and charts that matched no raster image.
        for c in captions.iter().filter(|c| !c.used && c.kind != "table") {
            figures.push(Figure {
                id: format!("fig_{}", counter),
                kind: c.kind.clone(),
                page_number: page_no,
                bbox: c.bbox,
                label: Some(c.label.clone()),
                caption: Some(c.text.clone()),
                width: 0,
                height: 0,
            });
            counter += 1;
        }
    }

    figures
}

/// The document's body font: the one most of its text is set in. Taken over
/// the whole document, not a page: a page of figures can hold more caption
/// than body text.
fn body_font<'a>(frags: impl Iterator<Item = &'a TextBlock>) -> Option<&'a str> {
    let mut fonts: HashMap<&str, usize> = HashMap::new();
    for f in frags {
        *fonts.entry(f.font_name.as_str()).or_default() += f.text.trim().len();
    }
    fonts
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(a.0)))
        .map(|(font, _)| font)
}

/// Find the index of the caption nearest an image (x-overlap, small vertical
/// gap, preferring captions below the image).
fn nearest_caption(img: &PlacedImage, captions: &[Caption]) -> Option<usize> {
    let [il, ib, ir, it] = img.bbox;
    let mut best: Option<(usize, f64)> = None;
    for (i, c) in captions.iter().enumerate() {
        if c.used {
            continue;
        }
        let [cl, cb, cr, ct] = c.bbox;
        // Require horizontal overlap.
        if cr < il - 2.0 || cl > ir + 2.0 {
            continue;
        }
        // Vertical gap to the image, with a bias for captions below.
        let gap_below = ib - ct; // caption top below image bottom
        let gap_above = cb - it; // caption bottom above image top
        let score = if gap_below >= -2.0 {
            gap_below.max(0.0)
        } else if gap_above >= -2.0 {
            gap_above.max(0.0) + 12.0 // small penalty for above-figure captions
        } else {
            continue; // overlapping vertically — unlikely a caption
        };
        if score <= 80.0 && best.map(|(_, s)| score < s).unwrap_or(true) {
            best = Some((i, score));
        }
    }
    best.map(|(i, _)| i)
}

/// Cluster page fragments into lines and return those that are captions.
fn find_captions(frags: &[TextBlock], body: Option<&str>) -> Vec<Caption> {
    let mut frags: Vec<&TextBlock> = frags.iter().filter(|f| !f.text.trim().is_empty()).collect();
    frags.sort_by(|a, b| {
        b.y.partial_cmp(&a.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
    });

    // Build lines.
    struct Line<'a> {
        text: String,
        /// Where each fragment's text starts in `text`, and its font.
        fonts: Vec<(usize, &'a str)>,
        x0: f64,
        x1: f64,
        y0: f64,
        y1: f64,
    }
    let mut lines: Vec<Line> = Vec::new();
    for f in frags {
        let tol = f.font_size.max(1.0) * 0.5;
        match lines
            .last_mut()
            .filter(|l| (l.y0 - f.y).abs() <= tol && f.x >= l.x0 - 1.0)
        {
            Some(l) => {
                if f.x - l.x1 > f.font_size.max(1.0) * 0.25 && !l.text.ends_with(' ') {
                    l.text.push(' ');
                }
                l.fonts.push((l.text.len(), &f.font_name));
                l.text.push_str(&f.text);
                l.x1 = l.x1.max(f.x + f.width);
                l.x0 = l.x0.min(f.x);
                l.y1 = l.y1.max(f.y + f.height);
            }
            None => lines.push(Line {
                text: f.text.clone(),
                fonts: vec![(0, &f.font_name)],
                x0: f.x,
                x1: f.x + f.width,
                y0: f.y,
                y1: f.y + f.height,
            }),
        }
    }

    lines
        .into_iter()
        .filter_map(|l| {
            let text = l.text.trim();
            let lead = l.text.len() - l.text.trim_start().len();
            let found = caption_label(text)?;
            // An unpunctuated label is a caption only when it is set apart:
            // from its words, as Springer sets `Fig. 1.18` in bold, or from
            // the body text, as a LaTeX book sets its captions a size down.
            // A sentence that mentions a figure runs on in the body font.
            let font = |at: usize| {
                l.fonts
                    .iter()
                    .rev()
                    .find(|(start, _)| *start <= lead + at)
                    .map(|(_, font)| *font)
            };
            if let Some(words) = found.undelimited
                && font(0) == font(words)
                && font(0) == body
            {
                return None;
            }
            Some(Caption {
                label: found.label,
                kind: found.kind.to_string(),
                text: text.to_string(),
                bbox: [l.x0, l.y0, l.x1, l.y1],
                used: false,
            })
        })
        .collect()
}

/// If a line begins with a figure/table/chart label, return (label, kind).
///
/// Only a label its punctuation marks as a caption; see [`caption_label`].
#[cfg(test)]
fn classify_caption(text: &str) -> Option<(String, String)> {
    caption_label(text)
        .filter(|found| found.undelimited.is_none())
        .map(|found| (found.label, found.kind.to_string()))
}

/// A caption label read from the start of a line.
struct Label {
    /// `Figure 2-1`, `Table 20a`: the kind's word and the number as written.
    label: String,
    kind: &'static str,
    /// Set when no punctuation follows the number, only words, which start
    /// at this byte: `Fig. 1.18 Example of ...`. Whether that is a caption
    /// or a sentence about the figure is the typography's to say.
    undelimited: Option<usize>,
}

/// Read a caption label from the start of a line.
///
/// What separates a caption from a sentence that mentions a figure is the
/// punctuation after the number, so the number has to be read whole first.
/// Theses and manuals number by chapter -- `Figure 2-1`, `Table 2.1` -- and
/// reading only the leading digits labelled every figure in chapter 2
/// `Figure 2`, refused the hyphenated form outright, and took `Table 2.1
/// describes ...` for a caption because the `.1` looked like a delimiter.
/// Across the 540 PDFs here 855 caption lines number by chapter.
///
/// The delimiters are the ones captions use: `:`, `.` followed by the
/// caption's words, `|` (Wiley's `FIGURE 1 |`), and a spaced dash. A closing
/// bracket is not one: `Figure 4)` and `Table 1).` are the end of a
/// parenthetical reference every time it occurs here, and a full stop with
/// nothing after it ends a sentence (`... as shown in Figure 2.19.`).
/// Springer puts no punctuation there at all, `Fig. 1.18 Example of a
/// linear ...`, which reads exactly like `Figure 1.22 lists the ...`; such a
/// label comes back marked [`Label::undelimited`] for the caller to judge.
fn caption_label(text: &str) -> Option<Label> {
    let lower = text.to_ascii_lowercase();
    let (kind, prefix_len) = if lower.starts_with("figure ") {
        ("figure", 7)
    } else if lower.starts_with("fig. ") {
        ("figure", 5)
    } else if lower.starts_with("fig ") {
        ("figure", 4)
    } else if lower.starts_with("chart ") {
        ("chart", 6)
    } else if lower.starts_with("table ") {
        ("table", 6)
    } else {
        return None;
    };
    let rest = text[prefix_len..].trim_start();
    let number = caption_number(rest)?;
    let after = &rest[number.len()..];
    let spaced = after.trim_start();
    let mut undelimited = None;
    let delimited = match spaced.chars().next()? {
        ':' | '|' => true,
        // A full stop ends the label only if the caption's words follow it.
        '.' => after.starts_with('.') && !spaced[1..].trim().is_empty(),
        '\u{2013}' | '\u{2014}' => true,
        '-' => after.starts_with(char::is_whitespace),
        // `Fig. 8.8Hierarchical task tree`: where the label is its own run of
        // text, extraction may set the caption against it with no space.
        // A caption may open on its first panel, `Figure 12.3 (a) Principle
        // of ...`; `Fig. 7(b) shows` has no space and is a reference.
        first
            if (first.is_alphabetic() || first == '(')
                && (after.starts_with(char::is_whitespace) || first.is_uppercase()) =>
        {
            undelimited = Some(text.len() - spaced.len());
            true
        }
        _ => false,
    };
    if !delimited {
        return None;
    }
    let label_word = match kind {
        "figure" => "Figure",
        "chart" => "Chart",
        _ => "Table",
    };
    Some(Label {
        label: format!("{} {}", label_word, number),
        kind,
        undelimited,
    })
}

/// The number at the start of `text`, as written: `3`, `2-1`, `2.1`, `S1`,
/// `20a`. `None` unless it starts with a digit, or a capital and a digit.
fn caption_number(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut end = usize::from(bytes.first()?.is_ascii_uppercase());
    let digits = |from: usize| {
        bytes[from..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let first = digits(end);
    if first == 0 {
        return None;
    }
    end += first;
    // Chapter parts: a separator is part of the number only when a digit
    // follows it, so `Fig. 2. The` stops at `2`.
    loop {
        let rest = &text[end..];
        let sep = ['.', '-', '\u{2013}']
            .into_iter()
            .find(|&sep| rest.starts_with(sep))
            .map(char::len_utf8);
        match sep {
            Some(len) if digits(end + len) > 0 => end += len + digits(end + len),
            _ => break,
        }
    }
    // A panel or part letter, `Table 20a`, but not the start of a word.
    if bytes.get(end).is_some_and(u8::is_ascii_alphabetic)
        && !bytes.get(end + 1).is_some_and(u8::is_ascii_alphanumeric)
    {
        end += 1;
    }
    Some(&text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify() {
        assert_eq!(
            classify_caption("Figure 3: Architecture"),
            Some(("Figure 3".into(), "figure".into()))
        );
        assert_eq!(
            classify_caption("Table 1. Results"),
            Some(("Table 1".into(), "table".into()))
        );
        assert_eq!(classify_caption("Figurative language"), None);
        assert_eq!(classify_caption("regular text"), None);
        // In-text references are not captions.
        assert_eq!(classify_caption("Figure 2 shows detection outcomes"), None);
    }

    /// Each line is one seen in the PDFs on this machine.
    #[test]
    fn classify_reads_the_whole_number() {
        let label = |text: &str| classify_caption(text).map(|(label, _)| label);
        // Chapter numbering keeps every part of the number.
        assert_eq!(
            label("Figure 2-1: Assembled actuator."),
            Some("Figure 2-1".into())
        );
        assert_eq!(
            label("Figure 2-10: PCB layout, front, and back of the inverter."),
            Some("Figure 2-10".into())
        );
        assert_eq!(
            label("Table 2.1: Cheetah 3 Specifications"),
            Some("Table 2.1".into())
        );
        assert_eq!(
            label("Fig. 1. The solid model of the front leg design"),
            Some("Figure 1".into())
        );
        assert_eq!(label("FIGURE 1 | Overview"), Some("Figure 1".into()));
        assert_eq!(
            label("Table 20a. Clearances for Single and Double Hexagon Socket Wrenches"),
            Some("Table 20a".into())
        );
        assert_eq!(
            label("Table 1 \u{2013} Parameters for Tree Species"),
            Some("Table 1".into())
        );
        assert_eq!(label("Table S1: Primer sequences"), Some("Table S1".into()));
    }

    fn frag(text: &str, y: f64, font: &str) -> TextBlock {
        TextBlock {
            text: text.into(),
            reference: false,
            x: 50.0,
            y,
            width: text.len() as f64 * 4.0,
            height: 8.0,
            font_size: 8.0,
            font_name: font.into(),
            page_number: 1,
        }
    }

    /// The labels of the captions found on a page of `lines`, each a run of
    /// (text, font) fragments, after a paragraph of body text in `body`.
    fn captions_on(body: &str, lines: &[&[(&str, &str)]]) -> Vec<String> {
        let mut page = vec![frag(&"body text ".repeat(40), 700.0, body)];
        let body = Some(body);
        for (row, line) in lines.iter().enumerate() {
            let y = 600.0 - 20.0 * row as f64;
            let mut x = 50.0;
            for (text, font) in line.iter() {
                let mut piece = frag(text, y, font);
                piece.x = x;
                x += piece.width;
                page.push(piece);
            }
        }
        find_captions(&page, body)
            .into_iter()
            .map(|c| c.label)
            .collect()
    }

    /// A caption with no punctuation after its number reads exactly like a
    /// sentence about the figure. The typography tells them apart; each page
    /// here is drawn from one in the PDFs on this machine.
    #[test]
    fn an_unpunctuated_label_needs_setting_apart() {
        let (bold, regular) = ("TeXGyrePagellaX-Bold", "TeXGyrePagellaX-Regular");
        // Springer: a bold label, then the caption in the body font.
        assert_eq!(
            captions_on(
                regular,
                &[
                    &[
                        ("Fig. 1.18", bold),
                        (" Example of a linear problem", regular)
                    ],
                    &[
                        ("Figure", regular),
                        (" 1.22", regular),
                        (" lists the attributes", regular)
                    ],
                ]
            ),
            ["Figure 1.18"]
        );
        // LaTeX: the whole caption a size down from the body.
        assert_eq!(
            captions_on(
                "CMR10",
                &[
                    &[("Figure 3.5 Quadratic loss and robust losses", "CMR9")],
                    &[("Figure 12.3 (a) Principle of operation", "CMR9")],
                    &[("Figure 3.8(a) and (b) plot the loss", "CMR9")],
                    &[("Figure 3.7 shows the performance", "CMR10")],
                ]
            ),
            ["Figure 3.5", "Figure 12.3"]
        );
        // A label set against its caption with no space between them.
        assert_eq!(
            captions_on(
                "Times-Roman",
                &[&[
                    ("Fig. 8.8", "AGaramondNoBold-Roman"),
                    ("Hierarchical task tree", "Times-Roman")
                ]]
            ),
            ["Figure 8.8"]
        );
        // Punctuated captions need no help, in any font.
        assert_eq!(
            captions_on(
                "CMR10",
                &[
                    &[("Figure 2-1 shows the new actuator", "CMR10")],
                    &[("Figure 2-2: Exploded view.", "CMR10")],
                ]
            ),
            ["Figure 2-2"]
        );
    }

    /// Each line is one seen in the PDFs on this machine, and none of them
    /// is a caption.
    #[test]
    fn classify_refuses_references() {
        for text in [
            "Table 2.1 describes the labels in Figure 2-3.",
            "Figure 2-1 shows the new actuator CAD model",
            "Figure 4) by following the ACM",
            "Table 1). To increase the matching between the robot hardware",
            "Figure 2.19.",
            "Figure 3a depicts the entities used to model the mech-",
            "Fig. 7(b) shows the contact force during movement",
            "Figure 2A",
            "Figure 5.2",
            "Fig. 2 to obtain the contribution of each phase",
        ] {
            assert_eq!(classify_caption(text), None, "{text}");
        }
    }

    #[test]
    fn links_caption_below_image() {
        let img = PlacedImage {
            page_number: 1,
            name: "Im0".into(),
            bbox: [100.0, 500.0, 300.0, 700.0], // image up high
            width: 200,
            height: 200,
            color_space: "DeviceRGB".into(),
        };
        // Caption just below the image (top at 495, within gap).
        let captions = vec![Caption {
            label: "Figure 1".into(),
            kind: "figure".into(),
            text: "Figure 1: A diagram".into(),
            bbox: [100.0, 482.0, 300.0, 495.0],
            used: false,
        }];
        assert_eq!(nearest_caption(&img, &captions), Some(0));
    }
}
