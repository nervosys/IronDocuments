// SPDX-License-Identifier: AGPL-3.0-or-later
//! Text fidelity gate on Word and PowerPoint files that someone else authored.
//!
//! Every `.docx` and `.pptx` in `IRON_REAL_DOCS` goes through the public
//! [`Document`] facade. Each file is opened under `catch_unwind`, its text is
//! extracted, and that text is compared with an independent reference:
//!
//! - **LibreOffice headless**, when it is installed. DOCX is converted to a flat
//!   ODT (`fodt`), which keeps text boxes, shapes and footnotes where they sit;
//!   PPTX to a flat ODP (`fodp`), read per slide. Set `IRON_SOFFICE` to the
//!   executable if it is not on `PATH` or in the default install folder.
//! - **Naive ZIP and XML extraction**, written in this file, when LibreOffice is
//!   not found or `IRON_REAL_REF=naive` is set. It reads `<w:p>` and `<a:p>`
//!   paragraphs and the slide list from `presentation.xml`, and nothing else.
//!
//! Both sides are split into lines (on newlines and tabs, whitespace collapsed,
//! empty lines dropped). Bullet glyphs are removed from both sides; numbers are
//! not, so an auto-numbered label is a visible difference. For PPTX the slide
//! count is compared as well. A file matches only when its lines are identical
//! in order.
//!
//! The corpus is not in the repository, so the test is ignored by default:
//!
//! ```text
//! IRON_REAL_DOCS=<dir> cargo test --test real_documents -- --ignored --nocapture
//! ```
//!
//! When `IRON_REAL_DOCS` is unset the test prints a skip message and passes.
//! `IRON_REAL_DUMP=<dir>` writes both sides of every file for diffing.
//!
//! Each reference has a pinned list of known differences
//! ([`KNOWN_DIFFERENCES_LIBREOFFICE`], [`KNOWN_DIFFERENCES_NAIVE`]). Each entry
//! says why the two sides differ and must still differ: a file that starts to
//! match is reported, so its entry is removed with the fix. A pinned entry hides
//! any further difference in that same file, so each one is checked by hand
//! against the dump before it is added. Any other mismatch, refusal or panic
//! fails the test.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;

use irondocuments::container::zip::ZipArchive;
use irondocuments::document::Document;

/// A file whose mismatch is known and recorded in `docs/implementation/REAL_DOCUMENTS.md`.
///
/// The name is the file name inside `IRON_REAL_DOCS`. The test fails if the file
/// starts to match, so the entry is removed together with the fix.
const KNOWN_DIFFERENCES_LIBREOFFICE: &[(&str, &str)] = &[
    (
        "fixture-word-features.docx",
        "K4: a text box is read after the paragraph it is anchored in; LibreOffice reads it before. Same words.",
    ),
    (
        "fixture-lo-features.docx",
        "K4: as fixture-word-features.docx.",
    ),
    (
        "fixture-word-slides.pptx",
        "K1: a picture's alt text is read as text when the picture has no caption (doc.rs, Block::Figure). LibreOffice does not give alt text as text.",
    ),
    ("fixture-lo-slides.pptx", "K1: as fixture-word-slides.pptx."),
    (
        "indep-airsim-figures.pptx",
        "K1: picture alt text (descr) is read as text, including 'Image result for ...' values the author pasted as alt text.",
    ),
    (
        "fixture-word-spans.docx",
        "K2: a table cell with a nested table is flattened onto one line (doc.rs, cell text joined with spaces), so 'Inner Y' and the paragraph after the nested table read as 'Inner Y 17%'.",
    ),
    ("fixture-lo-spans.docx", "K2: as fixture-word-spans.docx."),
    (
        "indep-darpa-template-blank.docx",
        "K3: w:br line breaks are read as spaces; LibreOffice writes separate lines. Same words in the same order.",
    ),
    (
        "indep-darpa-template-example.docx",
        "K3: w:br line breaks are read as spaces; LibreOffice writes separate lines. Same words in the same order.",
    ),
    (
        "indep-freecad-gesture-state-machine.docx",
        "K4: floating diagram shapes are read in the reader's own order; LibreOffice reads them in anchor order. Same words.",
    ),
    (
        "indep-landis-ii-6.0-description.docx",
        "K4 and K6: text box order as above; LibreOffice joins table cells without a separator ('ClassSpecies'), the reader keeps them apart.",
    ),
    (
        "indep-landis-ii-6.0-user-guide.docx",
        "K5: a SAVEDATE field. LibreOffice recomputes the date on load (July 19); the file's cached value (July 18) is what the reader reads.",
    ),
    (
        "indep-landis-ii-6.1-description.docx",
        "K4, K5 and K6: as above (SAVEDATE December 19 against LibreOffice's December 29).",
    ),
    (
        "indep-landis-ii-6.1-user-guide.docx",
        "K3 and K5: author line joined by a w:br; SAVEDATE recomputed by LibreOffice.",
    ),
];

/// The same differences seen against the naive reader, which is weaker: it reads
/// only `document.xml` and the slide parts, and does not handle the cases below.
const KNOWN_DIFFERENCES_NAIVE: &[(&str, &str)] = &[
    (
        "fixture-word-deck.pptx",
        "N1: the naive reader reads the slide-number field's cached text (\"2\") from the slide; the reader does not.",
    ),
    ("fixture-lo-deck.pptx", "N1: as fixture-word-deck.pptx."),
    ("fixture-word-spread.pptx", "N1: as fixture-word-deck.pptx."),
    ("fixture-word-talk.pptx", "N1: as fixture-word-deck.pptx."),
    ("fixture-lo-spread.pptx", "N1: as fixture-word-deck.pptx."),
    ("fixture-lo-talk.pptx", "N1: as fixture-word-deck.pptx."),
    (
        "fixture-word-features.docx",
        "N2: the naive reader does not read footnotes or endnotes, and reads text boxes in XML order.",
    ),
    (
        "fixture-lo-features.docx",
        "N2: as fixture-word-features.docx.",
    ),
    (
        "fixture-word-slides.pptx",
        "K1: alt text (see KNOWN_DIFFERENCES_LIBREOFFICE).",
    ),
    (
        "fixture-lo-slides.pptx",
        "K1: alt text (see KNOWN_DIFFERENCES_LIBREOFFICE).",
    ),
    (
        "indep-airsim-figures.pptx",
        "K1: alt text (see KNOWN_DIFFERENCES_LIBREOFFICE).",
    ),
    (
        "fixture-word-spans.docx",
        "K2: nested table flattened (see KNOWN_DIFFERENCES_LIBREOFFICE).",
    ),
    ("fixture-lo-spans.docx", "K2: as fixture-word-spans.docx."),
    (
        "indep-darpa-template-blank.docx",
        "N3: the naive reader does not treat w:br as a break; '(REQUIRED)' and 'Maximum' weld together.",
    ),
    (
        "indep-darpa-template-example.docx",
        "N3: as indep-darpa-template-blank.docx.",
    ),
    (
        "indep-freecad-gesture-state-machine.docx",
        "N2: the naive reader reads each diagram shape twice (mc:Choice and mc:Fallback) and in XML order.",
    ),
    (
        "indep-landis-ii-6.0-description.docx",
        "N2: text box order, and K6 as above.",
    ),
    (
        "indep-landis-ii-6.0-user-guide.docx",
        "N4: the naive reader does not read w:sym, so the Wingdings arrow is missing from 'Programs ... MS-DOS'.",
    ),
    (
        "indep-landis-ii-6.1-description.docx",
        "N2 and K6: as above.",
    ),
    (
        "indep-landis-ii-6.1-user-guide.docx",
        "N3: author line joined without a break (as above).",
    ),
];

/// Which reference produced the expected text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reference {
    LibreOffice,
    Naive,
}

impl Reference {
    fn label(self) -> &'static str {
        match self {
            Reference::LibreOffice => "LibreOffice headless",
            Reference::Naive => "naive ZIP+XML (test-local)",
        }
    }
}

/// The verdict for one file.
enum Verdict {
    Match,
    /// Our reader refused the file, or panicked, or the reference failed.
    Failed(String),
    /// Both sides read, but the text or slide count differs.
    Differs(String),
}

struct Row {
    name: String,
    group: &'static str,
    producer: String,
    ours_sections: Option<usize>,
    ref_sections: Option<usize>,
    ours_lines: usize,
    ref_lines: usize,
    verdict: Verdict,
}

fn corpus_dir() -> Option<PathBuf> {
    std::env::var_os("IRON_REAL_DOCS").map(PathBuf::from)
}

fn find_soffice() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("IRON_SOFFICE") {
        let path = PathBuf::from(explicit);
        return path.exists().then_some(path);
    }
    let candidates = [
        "C:/Program Files/LibreOffice/program/soffice.exe",
        "C:/Program Files (x86)/LibreOffice/program/soffice.exe",
        "/usr/bin/soffice",
        "/Applications/LibreOffice.app/Contents/MacOS/soffice",
    ];
    for candidate in candidates {
        let path = PathBuf::from(candidate);
        if path.exists() {
            return Some(path);
        }
    }
    let on_path = Command::new("soffice").arg("--version").output().ok()?;
    on_path.status.success().then(|| PathBuf::from("soffice"))
}

/// The group a file belongs to, from its name in the corpus manifest.
///
/// `independent` files were authored outside this project. `fixture` files are
/// the project's own Word and LibreOffice test documents: real producers, but
/// content written for tests. They are reported separately and never counted
/// as independent evidence.
fn group_of(name: &str) -> &'static str {
    if name.starts_with("indep-") {
        "independent"
    } else {
        "fixture"
    }
}

// ============================================================================
// Normalisation: both sides become the same sequence of lines.
// ============================================================================

fn lines_of(text: &str) -> Vec<String> {
    text.split(['\n', '\r', '\t'])
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .map(|line| strip_list_marker(&line).to_string())
        .filter(|line| !line.is_empty())
        .collect()
}

/// Drop a leading bullet glyph from a line.
///
/// A bullet is drawn by the list style, not stored in the paragraph, so a
/// reader that keeps only stored text never produces one, while LibreOffice's
/// text export writes it. Bullets are not content, so they are removed from
/// both sides. Numbers and letters are not removed: auto-numbered labels such as
/// "1.1" are visible text that a reader may or may not produce, and a difference
/// there is reported rather than normalised away.
fn strip_list_marker(line: &str) -> &str {
    let Some((first, rest)) = line.split_once(' ') else {
        return line;
    };
    let bullet = matches!(
        first,
        "•" | "◦"
            | "▪"
            | "●"
            | "○"
            | "■"
            | "-"
            | "–"
            | "—"
            | "·"
            | "*"
            | "➢"
            | "➔"
            | "►"
            | "‣"
            | "\u{f0b7}"
            | "\u{f0a7}"
            | "\u{f0d8}"
    );
    if bullet { rest.trim_start() } else { line }
}

/// The first place two line sequences part ways, for a short diff reason.
fn first_difference(ours: &[String], reference: &[String]) -> String {
    let same_multiset = {
        let mut a = ours.to_vec();
        let mut b = reference.to_vec();
        a.sort();
        b.sort();
        a == b
    };
    let index = ours
        .iter()
        .zip(reference)
        .position(|(a, b)| a != b)
        .unwrap_or(ours.len().min(reference.len()));
    let show = |lines: &[String]| {
        lines
            .get(index)
            .map(|line| format!("{:?}", truncate(line, 70)))
            .unwrap_or_else(|| "<end>".into())
    };
    let kind = if same_multiset {
        "same lines in a different order".to_string()
    } else {
        format!("{} ours vs {} reference lines", ours.len(), reference.len())
    };
    format!(
        "{kind}; first difference at line {}: ours {} reference {}",
        index + 1,
        show(ours),
        show(reference)
    )
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_string()
    } else {
        let head: String = text.chars().take(limit).collect();
        format!("{head}...")
    }
}

// ============================================================================
// Our side: the facade's text, with notes and footnotes included, as the
// facade reports them.
// ============================================================================

struct Ours {
    lines: Vec<String>,
    sections: usize,
}

fn read_ours(bytes: &[u8], name: &str) -> Result<Ours, String> {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let document = Document::open_with_hint(bytes, Some(name))
            .map_err(|error| format!("refused: {error}"))?;
        Ok::<_, String>(Ours {
            lines: lines_of(&document.extract_text()),
            sections: document.section_count(),
        })
    }));
    match outcome {
        Ok(result) => result,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string panic payload".into());
            Err(format!("PANIC: {message}"))
        }
    }
}

/// The application that wrote the file, from `docProps/app.xml`.
fn producer(bytes: &[u8]) -> String {
    let Ok(zip) = ZipArchive::open(bytes) else {
        return "-".into();
    };
    match zip.read_to_string("docProps/app.xml") {
        Ok(xml) => tag_text(&xml, "Application").unwrap_or_else(|| "(no Application)".into()),
        Err(_) => "(no docProps/app.xml)".into(),
    }
}

fn tag_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&format!("</{tag}>"))? + start;
    Some(xml[start..end].trim().to_string())
}

// ============================================================================
// Reference A: LibreOffice headless.
// ============================================================================

/// Convert every file in one LibreOffice run and return the output text per input.
///
/// Inputs are staged under numbered names so two files with the same stem do
/// not collide. A `None` entry means LibreOffice did not produce output.
fn libreoffice_texts(
    soffice: &Path,
    files: &[(String, Vec<u8>)],
    work: &Path,
) -> Vec<Option<String>> {
    let input = work.join("in");
    let output = work.join("out");
    std::fs::create_dir_all(&input).expect("staging directory");
    std::fs::create_dir_all(&output).expect("output directory");
    let profile = work.join("profile");
    let profile_url = format!(
        "file:///{}",
        profile
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches('/')
    );

    let mut staged = Vec::new();
    for (index, (name, bytes)) in files.iter().enumerate() {
        let extension = Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("bin")
            .to_ascii_lowercase();
        let path = input.join(format!("{index:04}.{extension}"));
        std::fs::write(&path, bytes).expect("stage input");
        staged.push((index, extension, path));
    }

    let mut texts = vec![None; files.len()];
    for (wanted_extension, filter, out_ext) in [("docx", "fodt", "fodt"), ("pptx", "fodp", "fodp")]
    {
        let batch: Vec<&PathBuf> = staged
            .iter()
            .filter(|(_, ext, _)| ext == wanted_extension)
            .map(|(_, _, path)| path)
            .collect();
        if batch.is_empty() {
            continue;
        }
        let status = Command::new(soffice)
            .arg("--headless")
            .arg("--norestore")
            .arg(format!("-env:UserInstallation={profile_url}"))
            .arg("--convert-to")
            .arg(filter)
            .arg("--outdir")
            .arg(&output)
            .args(&batch)
            .output();
        if let Err(error) = &status {
            eprintln!("could not run LibreOffice: {error}");
        }
        for (index, extension, path) in &staged {
            if extension != wanted_extension {
                continue;
            }
            let stem = path.file_stem().expect("staged stem");
            let produced = output.join(format!("{}.{out_ext}", stem.to_string_lossy()));
            texts[*index] = std::fs::read(&produced)
                .ok()
                .map(|raw| String::from_utf8_lossy(&raw).into_owned());
        }
    }
    let _ = std::fs::remove_dir_all(&profile);
    texts
}

/// Paragraphs of a flat ODP, in document order, including speaker notes.
///
/// Reads `<text:p>` and `<text:h>` and their text. `<text:s/>` is spaces,
/// `<text:tab/>` a tab and `<text:line-break/>` a newline. Any other element is
/// ignored, so `<text:span>` contributes its text. Slides are not separated;
/// the slide count is taken from `<draw:page>` elements.
fn fodp_paragraphs(xml: &str) -> String {
    // Field placeholders such as the slide number ("<number>") are the
    // master page's text, not the slide's, and their content is a layout value.
    const FIELDS: &[&str] = &[
        "text:page-number",
        "text:page-count",
        "text:date",
        "text:time",
        "text:file-name",
        "text:author-name",
    ];
    let mut out = String::new();
    let mut in_paragraph = false;
    let mut in_page = false;
    let mut in_field: Option<&str> = None;
    let bytes = xml.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let Some(close) = xml[i..].find('>').map(|p| p + i) else {
                break;
            };
            let tag = &xml[i + 1..close];
            // An end tag keeps its leading slash in the name ("/text:p"); the
            // name stops at whitespace or at a later slash, never at the first one.
            let name_start = usize::from(tag.starts_with('/'));
            let name_end = name_start
                + tag[name_start..]
                    .find(|c: char| c.is_whitespace() || c == '/')
                    .unwrap_or(tag.len() - name_start);
            let name = &tag[..name_end];
            if name == "draw:page" && !tag.ends_with('/') {
                in_page = true;
            } else if name == "/draw:page" {
                in_page = false;
            } else if let Some(field) = FIELDS.iter().find(|f| **f == name) {
                if !tag.ends_with('/') {
                    in_field = Some(field);
                }
            } else if in_field.is_some()
                && name.starts_with('/')
                && in_field.map(|f| &name[1..] == f).unwrap_or(false)
            {
                in_field = None;
            } else if in_page && (name == "text:p" || name == "text:h") {
                if !tag.ends_with('/') {
                    in_paragraph = true;
                }
                out.push('\n');
            } else if in_page && (name == "/text:p" || name == "/text:h") {
                in_paragraph = false;
                out.push('\n');
            } else if in_page && in_paragraph && in_field.is_none() && name == "text:s" {
                let count = attribute(tag, "text:c")
                    .and_then(|c| c.parse::<usize>().ok())
                    .unwrap_or(1);
                out.push_str(&" ".repeat(count));
            } else if in_page && in_paragraph && in_field.is_none() && name == "text:tab" {
                out.push('\t');
            } else if in_page && in_paragraph && in_field.is_none() && name == "text:line-break" {
                out.push('\n');
            }
            i = close + 1;
        } else {
            let next = xml[i..].find('<').map(|p| p + i).unwrap_or(xml.len());
            if in_page && in_paragraph && in_field.is_none() {
                out.push_str(&unescape(&xml[i..next]));
            }
            i = next;
        }
    }
    out
}

/// Paragraphs of a flat ODT (a Word document as LibreOffice reads it), in body
/// order.
///
/// Text in text boxes and drawing shapes is read where it is anchored, which
/// LibreOffice's plain-text export does not do. Footnotes and endnotes are
/// collected after the body, as the reader does. Text that LibreOffice marks as
/// deleted (a tracked deletion) is left out, because the reader reports the
/// accepted document. Field codes are not read; their cached result is.
fn fodt_paragraphs(xml: &str) -> String {
    let deleted_ids = deleted_change_ids(xml);
    let mut body = String::new();
    let mut notes = String::new();
    let mut in_body = false;
    // Paragraphs nest: a text box inside a heading holds its own paragraphs.
    let mut para_depth = 0usize;
    let mut binary_depth = 0usize;
    let mut annotation_depth = 0usize;
    let mut tracked_depth = 0usize;
    let mut note_depth = 0usize;
    let mut citation_depth = 0usize;
    let mut deleting: Vec<String> = Vec::new();
    let bytes = xml.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let Some(close) = xml[i..].find('>').map(|p| p + i) else {
                break;
            };
            let tag = &xml[i + 1..close];
            let self_closing = tag.ends_with('/');
            let closing = tag.starts_with('/');
            let name_start = usize::from(closing);
            let name_end = name_start
                + tag[name_start..]
                    .find(|c: char| c.is_whitespace() || c == '/')
                    .unwrap_or(tag.len() - name_start);
            let name = &tag[..name_end];
            let opens = !closing && !self_closing;
            let depth_step = |depth: &mut usize| {
                if opens {
                    *depth += 1;
                } else if closing {
                    *depth = depth.saturating_sub(1);
                }
            };
            // Container elements that hide what they hold. Their closing tags carry
            // a slash, so depth is keyed on the bare name.
            match name.trim_start_matches('/') {
                "text:tracked-changes" => depth_step(&mut tracked_depth),
                "text:note" => depth_step(&mut note_depth),
                "text:note-citation" => depth_step(&mut citation_depth),
                "office:binary-data" => depth_step(&mut binary_depth),
                "office:annotation" => depth_step(&mut annotation_depth),
                _ => {}
            }
            match name {
                "office:text" if opens => in_body = true,
                "/office:text" => in_body = false,
                "text:change-start" if !closing => {
                    if let Some(id) = attribute(tag, "text:change-id")
                        && deleted_ids.contains(&id)
                    {
                        deleting.push(id);
                    }
                }
                "text:change-end" if !closing => {
                    if let Some(id) = attribute(tag, "text:change-id") {
                        deleting.retain(|open| *open != id);
                    }
                }
                "text:p" | "text:h" if in_body && tracked_depth == 0 => {
                    if opens {
                        para_depth += 1;
                    }
                    let target = if note_depth > 0 {
                        &mut notes
                    } else {
                        &mut body
                    };
                    target.push('\n');
                }
                "/text:p" | "/text:h" if in_body && tracked_depth == 0 => {
                    para_depth = para_depth.saturating_sub(1);
                    let target = if note_depth > 0 {
                        &mut notes
                    } else {
                        &mut body
                    };
                    target.push('\n');
                }
                "text:s" | "text:tab" | "text:line-break"
                    if para_depth > 0
                        && citation_depth == 0
                        && binary_depth == 0
                        && annotation_depth == 0
                        && deleting.is_empty() =>
                {
                    let target = if note_depth > 0 {
                        &mut notes
                    } else {
                        &mut body
                    };
                    match name {
                        "text:s" => {
                            let count = attribute(tag, "text:c")
                                .and_then(|c| c.parse::<usize>().ok())
                                .unwrap_or(1);
                            target.push_str(&" ".repeat(count));
                        }
                        "text:tab" => target.push('\t'),
                        _ => target.push('\n'),
                    }
                }
                _ => {}
            }
            i = close + 1;
        } else {
            let next = xml[i..].find('<').map(|p| p + i).unwrap_or(xml.len());
            if in_body
                && para_depth > 0
                && tracked_depth == 0
                && citation_depth == 0
                && binary_depth == 0
                && annotation_depth == 0
                && deleting.is_empty()
            {
                let target = if note_depth > 0 {
                    &mut notes
                } else {
                    &mut body
                };
                target.push_str(&unescape(&xml[i..next]));
            }
            i = next;
        }
    }
    body.push_str(&notes);
    body
}

/// Ids of the tracked changes that are deletions, from `text:changed-region`.
fn deleted_change_ids(xml: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<text:changed-region") {
        let region = &rest[start..];
        let end = region
            .find("</text:changed-region>")
            .unwrap_or(region.len());
        let region = &region[..end];
        if region.contains("<text:deletion") {
            let head_end = region.find('>').unwrap_or(region.len());
            if let Some(id) = attribute(&region[..head_end], "xml:id") {
                ids.push(id);
            }
        }
        rest = &rest[start + end.max(1)..];
    }
    ids
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let start = tag.find(&format!("{name}=\""))? + name.len() + 2;
    let end = tag[start..].find('"')? + start;
    Some(tag[start..end].to_string())
}

fn slide_pages(xml: &str) -> usize {
    xml.matches("<draw:page ").count()
}

// ============================================================================
// Reference B: naive ZIP and XML, written here.
// ============================================================================

/// Expected text of a DOCX: each `<w:p>` paragraph's `<w:t>` runs, in order.
///
/// Reads `word/document.xml` only, so footnotes and headers are not included.
/// Tables contribute one line per paragraph, as they do in the reader.
fn naive_docx_text(bytes: &[u8]) -> Result<String, String> {
    let zip = ZipArchive::open(bytes).map_err(|e| e.to_string())?;
    let xml = zip
        .read_to_string("word/document.xml")
        .map_err(|e| e.to_string())?;
    let mut out = String::new();
    for paragraph in elements(&xml, "w:p") {
        out.push_str(&run_text(paragraph, "w:t", "w:tab"));
        out.push('\n');
    }
    Ok(out)
}

/// Expected text of a PPTX in slide-list order, with each slide's notes after it.
///
/// Slides come from `<p:sldIdLst>` resolved through `ppt/_rels/presentation.xml.rels`,
/// so reordered slides read in their current order.
fn naive_pptx_text(bytes: &[u8]) -> Result<(String, usize), String> {
    let zip = ZipArchive::open(bytes).map_err(|e| e.to_string())?;
    let presentation = zip
        .read_to_string("ppt/presentation.xml")
        .map_err(|e| e.to_string())?;
    let rels = zip
        .read_to_string("ppt/_rels/presentation.xml.rels")
        .map_err(|e| e.to_string())?;

    let mut out = String::new();
    let mut count = 0;
    for slide_id in elements_self_closing(&presentation, "p:sldId") {
        let Some(rel_id) = attribute(slide_id, "r:id") else {
            continue;
        };
        let Some(target) = relationship_target(&rels, &rel_id) else {
            continue;
        };
        let slide_path = format!("ppt/{target}");
        let slide_xml = zip.read_to_string(&slide_path).map_err(|e| e.to_string())?;
        count += 1;
        for paragraph in elements(&slide_xml, "a:p") {
            out.push_str(&run_text(paragraph, "a:t", "a:tab"));
            out.push('\n');
        }
        // Notes are linked from the slide's own relationships part.
        let slide_name = slide_path.rsplit('/').next().unwrap_or_default();
        let slide_rels_path = format!("ppt/slides/_rels/{slide_name}.rels");
        if let Ok(slide_rels) = zip.read_to_string(&slide_rels_path)
            && let Some(notes_target) = relationship_target_of_type(&slide_rels, "notesSlide")
        {
            let notes_path = format!("ppt/{}", notes_target.trim_start_matches("../"));
            if let Ok(notes_xml) = zip.read_to_string(&notes_path) {
                for paragraph in elements(&notes_xml, "a:p") {
                    out.push_str(&run_text(paragraph, "a:t", "a:tab"));
                    out.push('\n');
                }
            }
        }
    }
    Ok((out, count))
}

/// The inner XML of each `<tag ...>...</tag>` element, in order.
fn elements<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut found = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let after = &rest[start + open.len()..];
        // Skip `<w:pPr>` and similar: the name must end at a space, '>' or '/'.
        let boundary = after.chars().next();
        if !matches!(
            boundary,
            Some(' ') | Some('>') | Some('/') | Some('\t') | Some('\n') | Some('\r')
        ) {
            rest = after;
            continue;
        }
        let Some(open_end) = after.find('>') else {
            break;
        };
        if after[..open_end].ends_with('/') {
            rest = &after[open_end + 1..];
            continue;
        }
        let body_start = start + open.len() + open_end + 1;
        let Some(end) = rest[body_start..].find(&close) else {
            break;
        };
        found.push(&rest[body_start..body_start + end]);
        rest = &rest[body_start + end + close.len()..];
    }
    found
}

/// Start tags of self-closing elements named `tag`, in order.
fn elements_self_closing<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let open = format!("<{tag} ");
    let mut found = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let after = &rest[start..];
        let Some(end) = after.find('>') else { break };
        found.push(&after[..end]);
        rest = &after[end + 1..];
    }
    found
}

/// Text of the `<text_tag>` runs in a paragraph, with `<tab_tag/>` as a tab.
fn run_text(paragraph: &str, text_tag: &str, tab_tag: &str) -> String {
    let mut out = String::new();
    let mut rest = paragraph;
    loop {
        let text_at = find_start_tag(rest, text_tag);
        let tab_at = find_start_tag(rest, tab_tag);
        let next = match (text_at, tab_at) {
            (None, None) => break,
            (Some(t), None) => (t, false),
            (None, Some(b)) => (b, true),
            (Some(t), Some(b)) => (t.min(b), b < t),
        };
        let (position, is_tab) = next;
        if is_tab {
            out.push('\t');
            let Some(end) = rest[position..].find('>') else {
                break;
            };
            rest = &rest[position + end + 1..];
            continue;
        }
        let after = &rest[position..];
        let Some(open_end) = after.find('>') else {
            break;
        };
        let body_start = position + open_end + 1;
        if after[..open_end].ends_with('/') {
            rest = &rest[body_start..];
            continue;
        }
        let Some(end) = rest[body_start..].find(&format!("</{text_tag}>")) else {
            break;
        };
        out.push_str(&unescape(&rest[body_start..body_start + end]));
        rest = &rest[body_start + end..];
    }
    out
}

/// Offset of the next start tag named exactly `tag` (so `w:t` does not match
/// `w:tab`, `w:tbl` or `w:tabs`).
fn find_start_tag(xml: &str, tag: &str) -> Option<usize> {
    let open = format!("<{tag}");
    let mut from = 0;
    while let Some(found) = xml[from..].find(&open) {
        let at = from + found;
        match xml[at + open.len()..].chars().next() {
            Some(c) if c == ' ' || c == '/' || c == '>' || c.is_whitespace() => return Some(at),
            _ => from = at + open.len(),
        }
    }
    None
}

/// The `Target` of the relationship with `Id`.
fn relationship_target(rels: &str, id: &str) -> Option<String> {
    for relationship in elements_self_closing(rels, "Relationship") {
        if attribute(relationship, "Id").as_deref() == Some(id) {
            return attribute(relationship, "Target");
        }
    }
    None
}

fn relationship_target_of_type(rels: &str, kind: &str) -> Option<String> {
    for relationship in elements_self_closing(rels, "Relationship") {
        if attribute(relationship, "Type").is_some_and(|t| t.ends_with(kind)) {
            return attribute(relationship, "Target");
        }
    }
    None
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

// ============================================================================
// The gate.
// ============================================================================

fn list_corpus(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("IRON_REAL_DOCS is a readable directory")
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("docx") || e.eq_ignore_ascii_case("pptx"))
        })
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let bytes = std::fs::read(&path).expect("readable corpus file");
            (name, bytes)
        })
        .collect()
}

fn fresh_work_dir() -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("iron-real-docs-{}-{stamp}", std::process::id()))
}

#[test]
#[ignore = "needs IRON_REAL_DOCS pointing at a directory of third-party Word and PowerPoint files"]
fn real_documents_match_an_independent_reference() {
    let Some(dir) = corpus_dir() else {
        eprintln!("IRON_REAL_DOCS is not set; no real documents checked");
        return;
    };
    let files = list_corpus(&dir);
    assert!(
        !files.is_empty(),
        "no .docx or .pptx files in IRON_REAL_DOCS"
    );

    let forced_naive = std::env::var("IRON_REAL_REF").is_ok_and(|v| v == "naive");
    let soffice = if forced_naive { None } else { find_soffice() };
    let reference = if soffice.is_some() {
        Reference::LibreOffice
    } else {
        Reference::Naive
    };
    eprintln!("reference: {}", reference.label());
    if reference == Reference::Naive && !forced_naive {
        eprintln!("LibreOffice not found; set IRON_SOFFICE to compare against it");
    }

    let work = fresh_work_dir();
    let lo_texts = match (&soffice, reference) {
        (Some(path), Reference::LibreOffice) => libreoffice_texts(path, &files, &work),
        _ => vec![None; files.len()],
    };

    let known_list = match reference {
        Reference::LibreOffice => KNOWN_DIFFERENCES_LIBREOFFICE,
        Reference::Naive => KNOWN_DIFFERENCES_NAIVE,
    };

    let mut rows = Vec::new();
    for (index, (name, bytes)) in files.iter().enumerate() {
        let producer = producer(bytes);
        let group = group_of(name);
        let ours = read_ours(bytes, name);

        let is_pptx = name.to_ascii_lowercase().ends_with(".pptx");
        let (ref_lines, ref_sections, ref_error) = match reference {
            Reference::LibreOffice => match &lo_texts[index] {
                Some(text) if is_pptx => (
                    lines_of(&fodp_paragraphs(text)),
                    Some(slide_pages(text)),
                    None,
                ),
                Some(text) => (lines_of(&fodt_paragraphs(text)), None, None),
                None => (
                    Vec::new(),
                    None,
                    Some("LibreOffice produced no output".to_string()),
                ),
            },
            Reference::Naive => {
                if is_pptx {
                    match naive_pptx_text(bytes) {
                        Ok((text, slides)) => (lines_of(&text), Some(slides), None),
                        Err(error) => (Vec::new(), None, Some(format!("naive reader: {error}"))),
                    }
                } else {
                    match naive_docx_text(bytes) {
                        Ok(text) => (lines_of(&text), None, None),
                        Err(error) => (Vec::new(), None, Some(format!("naive reader: {error}"))),
                    }
                }
            }
        };

        if let Some(dump) = std::env::var_os("IRON_REAL_DUMP") {
            // Debugging aid: write both sides, one line per line, for diffing.
            let dump = PathBuf::from(dump);
            let _ = std::fs::create_dir_all(&dump);
            if let Ok(ours) = &ours {
                let _ =
                    std::fs::write(dump.join(format!("{name}.ours.txt")), ours.lines.join("\n"));
            }
            let _ = std::fs::write(dump.join(format!("{name}.ref.txt")), ref_lines.join("\n"));
        }

        let (verdict, ours_lines, ours_sections) = match (&ours, ref_error) {
            (Err(error), _) if error.starts_with("PANIC") => {
                (Verdict::Failed(error.clone()), 0, None)
            }
            (Err(error), _) => (Verdict::Failed(error.clone()), 0, None),
            (Ok(_), Some(error)) => (Verdict::Failed(error), 0, None),
            (Ok(ours), None) => {
                let mut problems = Vec::new();
                if let Some(expected) = ref_sections
                    && expected != ours.sections
                {
                    problems.push(format!(
                        "slide count: ours {} reference {}",
                        ours.sections, expected
                    ));
                }
                if ours.lines != ref_lines {
                    problems.push(first_difference(&ours.lines, &ref_lines));
                }
                let verdict = if problems.is_empty() {
                    Verdict::Match
                } else {
                    Verdict::Differs(problems.join("; "))
                };
                (verdict, ours.lines.len(), Some(ours.sections))
            }
        };

        rows.push(Row {
            name: name.clone(),
            group,
            producer,
            ours_sections,
            ref_sections,
            ours_lines,
            ref_lines: ref_lines.len(),
            verdict,
        });
    }
    let _ = std::fs::remove_dir_all(&work);

    print_report(&rows, reference);

    let mut unexpected = Vec::new();
    for row in &rows {
        let known = known_list.iter().find(|(name, _)| *name == row.name);
        match (&row.verdict, known) {
            (Verdict::Match, None) => {}
            (Verdict::Match, Some((name, _))) => {
                unexpected.push(format!("{name} now matches; remove it from the known list"))
            }
            (_, Some(_)) => {}
            (Verdict::Failed(reason) | Verdict::Differs(reason), None) => {
                unexpected.push(format!("{}: {reason}", row.name))
            }
        }
    }
    assert!(
        unexpected.is_empty(),
        "real document mismatches:\n{}",
        unexpected.join("\n")
    );
}

fn print_report(rows: &[Row], reference: Reference) {
    println!();
    println!("Reference: {}", reference.label());
    println!(
        "{:<42} {:<11} {:<26} {:>7} {:>7} {:>6} {:>6}  result",
        "file", "group", "producer", "ours", "ref", "sl-o", "sl-r"
    );
    for row in rows {
        let (result, reason) = match &row.verdict {
            Verdict::Match => ("MATCH".to_string(), String::new()),
            Verdict::Failed(reason) => ("FAILED".to_string(), reason.clone()),
            Verdict::Differs(reason) => ("DIFFERS".to_string(), reason.clone()),
        };
        println!(
            "{:<42} {:<11} {:<26} {:>7} {:>7} {:>6} {:>6}  {}",
            truncate(&row.name, 42),
            row.group,
            truncate(&row.producer, 26),
            row.ours_lines,
            row.ref_lines,
            row.ours_sections
                .map(|n| n.to_string())
                .unwrap_or_else(|| "-".into()),
            row.ref_sections
                .map(|n| n.to_string())
                .unwrap_or_else(|| "-".into()),
            result
        );
        if !reason.is_empty() {
            println!("    {reason}");
        }
    }
    let matched = rows
        .iter()
        .filter(|r| matches!(r.verdict, Verdict::Match))
        .count();
    println!("{matched} of {} match", rows.len());
}
