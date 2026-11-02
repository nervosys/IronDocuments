// SPDX-License-Identifier: AGPL-3.0-or-later
//! Operations shared by every agent-facing surface.
//!
//! Search, provenance checking and conversion are reachable three ways — the
//! CLI, the MCP server, and the reader app — and they must give the same
//! answers through all three. So they live here once rather than being
//! implemented per entry point. The alternative, which this module exists to
//! prevent, is the failure mode where a capability quietly means something
//! different depending on how it was invoked, and the ontology describing it
//! becomes wrong without anyone editing it.
//!
//! Results are `serde_json::Value` because two of the three callers serialise
//! them; the CLI renders the same data as text.

use serde_json::{Value, json};

use crate::adf::provenance::Verification;
use crate::adf::{AdfDoc, AdfWriter};
use crate::detect::Format;
use crate::document::Document;
use crate::{PdfError, doc};

/// Find blocks matching every term in `query`.
///
/// ADF answers from the index inside the file; every other format is scanned.
/// The distinction is invisible on purpose — an agent should not have to
/// establish what kind of file it holds before it can look something up.
pub fn search(data: &[u8], document: &Document, query: &str) -> Result<Value, PdfError> {
    let hits: Vec<Value> = if AdfDoc::sniff(data) {
        AdfDoc::open(data)?
            .search(query)?
            .into_iter()
            .map(|(chunk, text)| {
                json!({
                    "section": chunk.section,
                    "block": chunk.blocks[0],
                    "kind": "body",
                    "text": text,
                })
            })
            .collect()
    } else {
        let Some(semantic) = document.semantic() else {
            return Err(PdfError::Unsupported(format!(
                "{} has no semantic model to search",
                document.format().label()
            )));
        };
        scan_semantic(semantic, query)
    };

    Ok(json!({ "hits": hits }))
}

/// Where each quotable piece of a document sits, as one index space.
///
/// Provenance addresses text by section and block, so two pieces sharing a
/// pair are indistinguishable -- and `verify` does not answer "I cannot tell":
/// asked about a slide's title at block zero it found the section's first
/// body block recorded there, saw different text, and reported the source as
/// *edited since import*. That is a claim about the document's history, and it
/// was false.
///
/// So each section numbers its body blocks first, then its title, then the
/// notes beside it; and the footnotes, which belong to no section, follow the
/// sections as a section of their own. Nothing shares a pair.
mod locate {
    use crate::doc::{Section, SemanticDoc};

    pub fn title(division: &Section) -> u32 {
        division.blocks.len() as u32
    }

    pub fn note(division: &Section, index: usize) -> u32 {
        (division.blocks.len() + 1 + index) as u32
    }

    pub fn footnote_section(semantic: &SemanticDoc) -> u32 {
        semantic.sections.len() as u32
    }
}

/// Search a document that has no index, by reading all of it.
///
/// Everywhere the model keeps words, not only the body: a sheet's name and a
/// slide's title are what a searcher tries first, the notes beside a slide are
/// still what the deck says, and a note is content the body points at rather
/// than holds.
fn scan_semantic(semantic: &doc::SemanticDoc, query: &str) -> Vec<Value> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if terms.is_empty() {
        return Vec::new();
    }

    let mut found = Vec::new();
    let mut consider = |section: usize, block: usize, kind: &str, text: String| {
        let haystack = text.to_lowercase();
        if terms.iter().all(|term| haystack.contains(term.as_str())) {
            found.push(json!({
                "section": section,
                "block": block,
                "kind": kind,
                "text": text.trim(),
            }));
        }
    };

    for (section, division) in semantic.sections.iter().enumerate() {
        // A sheet's name and a slide's title are where a searcher looks
        // first, and were the one part of a spreadsheet or a deck that
        // could not be found at all.
        if let Some(title) = &division.title {
            consider(
                section,
                locate::title(division) as usize,
                "title",
                title.clone(),
            );
        }
        for (block, content) in division.blocks.iter().enumerate() {
            let mut text = String::new();
            doc::block_text_into(content, &mut text);
            consider(section, block, "body", text);
        }
        // What a presentation says beside a slide is still what it says.
        for (index, content) in division.notes.iter().enumerate() {
            let mut text = String::new();
            doc::block_text_into(content, &mut text);
            consider(
                section,
                locate::note(division, index) as usize,
                "notes",
                text,
            );
        }
    }
    // A note is content the body points at rather than holds, and it lives
    // beside the sections rather than in one.
    let notes_section = locate::footnote_section(semantic) as usize;
    for (block, footnote) in semantic.footnotes.iter().enumerate() {
        let mut text = String::new();
        for content in &footnote.blocks {
            doc::block_text_into(content, &mut text);
        }
        consider(notes_section, block, "footnote", text);
    }
    found
}

/// Check a quotation against recorded provenance.
pub fn verify(data: &[u8], text: &str, section: u32, block: u32) -> Result<Value, PdfError> {
    if !AdfDoc::sniff(data) {
        return Err(PdfError::Unsupported(
            "only ADF documents carry provenance; convert to adf first".into(),
        ));
    }
    let adf = AdfDoc::open(data)?;

    Ok(match adf.provenance().verify(section, block, text) {
        Verification::Matches(row) => json!({
            "status": "matched",
            "source_page": row.page,
            "authored_here": row.is_authored(),
        }),
        Verification::Drifted(row) => json!({
            "status": "drifted",
            "source_page": row.page,
            "detail": "the block exists but its text has changed since import",
        }),
        Verification::Unrecorded => json!({
            "status": "unrecorded",
            "detail": "no provenance was stored for this block",
        }),
    })
}

/// The workbook behind a document, however it arrived.
///
/// One implementation for every caller. The command line and the MCP server
/// answering the same question differently is the shape of defect this whole
/// exercise is about, and two loaders is how it starts.
pub fn workbook_of(data: &[u8], document: &Document) -> Result<crate::sheet::Workbook, PdfError> {
    use crate::adf::{AdfDoc, Profile};

    if AdfDoc::sniff(data) {
        let adf = AdfDoc::open(data)?;
        if adf.profile() != Profile::Spreadsheet {
            return Err(PdfError::Unsupported(format!(
                "this ADF file holds a {}, not a workbook",
                adf.profile().name()
            )));
        }
        return Ok(adf.workbook()?);
    }
    Ok(crate::formats::parse_workbook(data, document.format())?.0)
}

/// A workbook as typed cells, optionally narrowed to one sheet.
pub fn sheet(data: &[u8], document: &Document, wanted: Option<&str>) -> Result<Value, PdfError> {
    let workbook = workbook_of(data, document)?;
    let selected = match wanted {
        None => workbook,
        Some(name) => {
            let by_index = name
                .parse::<usize>()
                .ok()
                .and_then(|index| workbook.sheets.get(index));
            let sheet = workbook.sheet_by_name(name).or(by_index).ok_or_else(|| {
                PdfError::MissingPart(format!("no sheet named or numbered '{name}'"))
            })?;
            crate::sheet::Workbook {
                sheets: vec![sheet.clone()],
                defined_names: workbook.defined_names.clone(),
            }
        }
    };
    serde_json::to_value(&selected).map_err(|e| PdfError::ExportError(e.to_string()))
}

/// Where a stored result no longer follows from its own formula.
pub fn recalc(data: &[u8], document: &Document) -> Result<Value, PdfError> {
    let workbook = workbook_of(data, document)?;
    let report = crate::calc::check(&workbook);

    Ok(json!({
        "evaluated": report.evaluated,
        "disagreements": report.disagreements.iter().map(|d| json!({
            "sheet": d.sheet,
            "cell": d.reference,
            "cached": d.cached,
            "computed": d.computed,
        })).collect::<Vec<_>>(),
        "cycles": report.cycles.iter().map(|(sheet, cell)| json!({
            "sheet": sheet,
            "cell": cell,
        })).collect::<Vec<_>>(),
        "unparsed": report.unparsed.iter().map(|(sheet, cell, why)| json!({
            "sheet": sheet,
            "cell": cell,
            "reason": why.to_string(),
        })).collect::<Vec<_>>(),
    }))
}

/// Convert to another format, returning bytes.
///
/// ADF and XLSX are binary; text targets return UTF-8 bytes.
pub fn convert(document: &Document, source: &str, to: &str) -> Result<Vec<u8>, PdfError> {
    Ok(match to.to_ascii_lowercase().as_str() {
        "docx" => crate::writer::docx(&document.semantic_view())?,
        "ods" => crate::writer::ods(&workbook_of(document.data(), document)?)?,
        "xlsx" => crate::writer::xlsx(&workbook_of(document.data(), document)?)?,
        "csv" => {
            let workbook = workbook_of(document.data(), document)?;
            if workbook.sheets.len() != 1 {
                return Err(PdfError::Unsupported(
                    "CSV requires one selected worksheet".into(),
                ));
            }
            crate::writer::csv(&workbook, 0)?.into_bytes()
        }
        "json" => serde_json::to_vec_pretty(&document.extract_all(500, 50))
            .map_err(|e| PdfError::ExportError(e.to_string()))?,
        "markdown" | "md" | "gfm" => document.to_markdown().into_bytes(),
        "html" => document.to_html().into_bytes(),
        "text" | "txt" => document.extract_text().into_bytes(),
        // Derived where the format has no authored structure, so a PDF -- the
        // format most likely to be imported for retrieval -- converts rather
        // than being refused for lacking a model it never had.
        // A spreadsheet imports as cells where this build can read them, so
        // the MCP surface and the CLI produce the same file from the same
        // input rather than differing by which door was used.
        "adf" if document.format() == Format::Adf => document.data().to_vec(),
        "adf" => match workbook_of(document.data(), document) {
            Ok(workbook) => write_adf_workbook(
                &workbook,
                &document.semantic_view(),
                source,
                document.format(),
            ),
            Err(_) => write_adf(&document.semantic_view(), source, document.format()),
        },
        other => {
            return Err(PdfError::Unsupported(format!(
                "target format '{other}' (expected adf, markdown, html, text, json, csv, xlsx or docx)"
            )));
        }
    })
}

/// Encode a semantic document as ADF, recording provenance as it imports.
///
/// Recording here rather than leaving it to callers is what makes verification
/// meaningful: a document written without this step reports every quotation as
/// "unrecorded", which is indistinguishable from provenance being genuinely
/// absent.
pub fn write_adf(semantic: &doc::SemanticDoc, source: &str, format: Format) -> Vec<u8> {
    let mut writer = AdfWriter::new();
    let source_id = writer.intern_source(source);

    let mut record = |section: u32, block: u32, text: &str| {
        if text.trim().is_empty() {
            return;
        }
        writer.add_provenance(crate::adf::provenance::Provenance {
            section,
            block,
            source: source_id,
            page: 0,
            // No geometry: the semantic model does not carry it, and an
            // invented bounding box is worse than an absent one.
            bbox: [0.0; 4],
            hash: crate::adf::provenance::Provenance::hash_text(text.trim()),
        });
    };

    // Everything `search` can return, so an agent that finds a line can then
    // cite it. Recording only the body meant a quotation from a sheet's name
    // or a footnote came back unverifiable, having just been handed to the
    // agent by this same library.
    for (index, division) in semantic.sections.iter().enumerate() {
        let section = index as u32;
        for (block, content) in division.blocks.iter().enumerate() {
            let mut text = String::new();
            doc::block_text_into(content, &mut text);
            record(section, block as u32, &text);
        }
        if let Some(title) = &division.title {
            record(section, locate::title(division), title);
        }
        for (note, content) in division.notes.iter().enumerate() {
            let mut text = String::new();
            doc::block_text_into(content, &mut text);
            record(section, locate::note(division, note), &text);
        }
    }
    let notes_section = locate::footnote_section(semantic);
    for (block, footnote) in semantic.footnotes.iter().enumerate() {
        let mut text = String::new();
        for content in &footnote.blocks {
            doc::block_text_into(content, &mut text);
        }
        record(notes_section, block as u32, &text);
    }
    writer.write(semantic, format.id())
}

/// Import a workbook into ADF under the spreadsheet profile.
///
/// The provenance rows are addressed exactly as the retrieval index addresses
/// its chunks — sheet as the section, row as the block — so a figure an agent
/// quotes out of a spreadsheet can be checked against the file it came from,
/// which is the same guarantee prose already had.
pub fn write_adf_workbook(
    workbook: &crate::sheet::Workbook,
    metadata: &doc::SemanticDoc,
    source: &str,
    format: Format,
) -> Vec<u8> {
    let mut writer = AdfWriter::new();
    let source_id = writer.intern_source(source);

    for (index, sheet) in workbook.sheets.iter().enumerate() {
        for (row, cells) in sheet.rows() {
            let text = crate::sheet::row_text(cells);
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            writer.add_provenance(crate::adf::provenance::Provenance {
                section: index as u32,
                block: row,
                source: source_id,
                page: 0,
                bbox: [0.0; 4],
                hash: crate::adf::provenance::Provenance::hash_text(text),
            });
        }
    }

    writer.write_workbook(workbook, metadata, format.id())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARKDOWN: &[u8] =
        b"# Report\n\nRevenue grew across EMEA.\n\n- Hiring on plan\n- Churn down in APAC\n";

    fn adf_bytes() -> Vec<u8> {
        let document = Document::open(MARKDOWN).unwrap();
        convert(&document, "report.md", "adf").unwrap()
    }

    /// A document keeps words in four places, and all four are searchable.
    ///
    /// The scan walked each section's body blocks and nothing else, so a
    /// sheet's name, a slide's title, the notes beside a slide and a footnote's
    /// text were all present in the document and unfindable in it — which is
    /// worse than being absent, because the answer comes back confidently
    /// empty. A spreadsheet's sheet names were the whole of what a searcher
    /// would try first.
    #[test]
    fn search_looks_everywhere_the_document_keeps_words() {
        use crate::doc::{Block, Footnote, Section, SemanticDoc};

        let mut document = SemanticDoc::default();
        document.sections.push(Section {
            title: Some("Quarterly Review".into()),
            blocks: vec![Block::paragraph("Revenue grew across EMEA.")],
            notes: vec![Block::paragraph("Mention the lambda tolerance.")],
            ..Section::default()
        });
        document.footnotes.push(Footnote {
            label: None,
            blocks: vec![Block::paragraph("The source of the figure.")],
        });

        for (query, kind) in [
            ("quarterly", "title"),
            ("revenue", "body"),
            ("lambda", "notes"),
            ("source", "footnote"),
        ] {
            let hits = scan_semantic(&document, query);
            assert_eq!(hits.len(), 1, "{query}: {hits:?}");
            assert_eq!(hits[0]["kind"], kind, "{query}");
        }
    }

    #[test]
    fn search_gives_the_same_answer_through_the_index_and_the_scan() {
        // The property that matters: an agent must not get different results
        // depending on which format the document happens to be in.
        let source = Document::open(MARKDOWN).unwrap();
        let scanned = search(MARKDOWN, &source, "revenue emea").unwrap();

        let bytes = adf_bytes();
        let imported = Document::open(&bytes).unwrap();
        let indexed = search(&bytes, &imported, "revenue emea").unwrap();

        let text = |value: &Value| value["hits"][0]["text"].as_str().unwrap().to_string();
        assert_eq!(scanned["hits"].as_array().unwrap().len(), 1);
        assert_eq!(indexed["hits"].as_array().unwrap().len(), 1);
        assert_eq!(text(&scanned), text(&indexed));
    }

    #[test]
    fn every_query_term_must_match() {
        let document = Document::open(MARKDOWN).unwrap();
        let hits = search(MARKDOWN, &document, "revenue hiring").unwrap();
        assert!(hits["hits"].as_array().unwrap().is_empty());
    }

    #[test]
    fn a_hit_names_the_block_it_came_from() {
        let document = Document::open(MARKDOWN).unwrap();
        let hits = search(MARKDOWN, &document, "revenue").unwrap();
        // Without section and block a caller cannot verify what it just found.
        assert!(hits["hits"][0]["section"].is_number());
        assert!(hits["hits"][0]["block"].is_number());
    }

    #[test]
    fn importing_records_provenance_so_quotations_can_be_checked() {
        let bytes = adf_bytes();
        let verdict = verify(&bytes, "Revenue grew across EMEA.", 0, 1).unwrap();
        assert_eq!(verdict["status"], "matched");
    }

    #[test]
    fn an_altered_quotation_reads_as_drifted_not_as_absent() {
        let bytes = adf_bytes();
        let verdict = verify(&bytes, "Revenue grew across APAC.", 0, 1).unwrap();
        assert_eq!(verdict["status"], "drifted");
    }

    #[test]
    fn an_unknown_block_reads_as_unrecorded() {
        let bytes = adf_bytes();
        let verdict = verify(&bytes, "anything", 99, 99).unwrap();
        assert_eq!(verdict["status"], "unrecorded");
    }

    #[test]
    fn verifying_a_non_adf_document_says_why_rather_than_failing_obscurely() {
        let error = verify(MARKDOWN, "Revenue grew across EMEA.", 0, 1).unwrap_err();
        assert!(
            matches!(&error, PdfError::Unsupported(why) if why.contains("convert to adf")),
            "got {error:?}"
        );
    }

    #[test]
    fn convert_rejects_a_target_the_engine_cannot_write() {
        let document = Document::open(MARKDOWN).unwrap();
        assert!(convert(&document, "report.md", "pptx").is_err());
        assert!(convert(&document, "report.md", "markdown").is_ok());
    }
}
