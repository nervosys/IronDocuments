// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exchange writers for the typed workbook model.
//! XLSX preserves model fields; it cannot preserve objects absent from that
//! model (charts, macros, pivots, drawing objects, or arbitrary package parts).
use crate::PdfError;
use crate::cell_style::{
    Align, Border, BorderStyle, Color, Fill, Font, HAlign, Script, Side, StyleTable, Underline,
    VAlign, Xf, run_at,
};
use crate::sheet::{Value, Workbook};
pub use crate::writer_docx::docx;
pub use crate::writer_odf_doc::{odp, odt};
pub use crate::writer_ods::ods;
pub use crate::writer_pdf::{PdfDocInfo, pdf, pdf_from_typeset};
pub use crate::writer_pptx::pptx;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Severity level of an export fidelity loss or refusal reported before writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportSeverity {
    /// Informational fidelity boundary (e.g., native ADF edit history is not part of exchange formats).
    Info,
    /// Export succeeds, but specific document features are simplified, flattened, or omitted.
    Warning,
    /// Export will be refused by the writer until unsupported content is removed or another target is chosen.
    Blocking,
}

/// One structured, document-specific fidelity loss or refusal for an exchange export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportLoss {
    pub code: String,
    pub severity: ExportSeverity,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
}

/// Read-only pre-flight loss analysis for exporting a document or workbook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportPreview {
    pub format: String,
    pub deliverable: bool,
    pub losses: Vec<ExportLoss>,
    pub warnings: Vec<String>,
}

fn push_loss(
    losses: &mut Vec<ExportLoss>,
    code: &str,
    severity: ExportSeverity,
    message: impl Into<String>,
    location: Option<String>,
    count: Option<usize>,
) {
    losses.push(ExportLoss {
        code: code.into(),
        severity,
        message: message.into(),
        location,
        count,
    });
}

fn docx_image_supported(doc: &crate::doc::SemanticDoc, asset_id: &str) -> bool {
    doc.asset(asset_id).is_some_and(|asset| {
        matches!(
            asset.media_type.as_str(),
            "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/bmp" | "image/tiff"
        )
    })
}

fn inspect_docx_blocks(
    doc: &crate::doc::SemanticDoc,
    blocks: &[crate::doc::Block],
    unsupported: &mut usize,
    task_lists: &mut usize,
    vertical_merges: &mut usize,
    frames: &mut usize,
) {
    use crate::doc::{Block, Inline};
    for block in blocks {
        match block {
            Block::Divider => {
                *unsupported += 1;
            }
            Block::Figure { image, .. } => {
                if !docx_image_supported(doc, &image.asset_id) {
                    *unsupported += 1;
                }
            }
            Block::Quote { blocks: inner } => {
                inspect_docx_blocks(doc, inner, unsupported, task_lists, vertical_merges, frames);
            }
            Block::Frame(frame) => {
                *frames += 1;
                inspect_docx_blocks(
                    doc,
                    &frame.blocks,
                    unsupported,
                    task_lists,
                    vertical_merges,
                    frames,
                );
            }
            Block::List(list) => {
                for item in &list.items {
                    if item.checked.is_some() || item.blocks.len() != 1 {
                        *task_lists += 1;
                    }
                }
            }
            Block::Table(table) => {
                for row in &table.rows {
                    for cell in &row.cells {
                        if cell.row_span != 1 {
                            *vertical_merges += 1;
                        }
                        inspect_docx_blocks(
                            doc,
                            &cell.blocks,
                            unsupported,
                            task_lists,
                            vertical_merges,
                            frames,
                        );
                    }
                }
            }
            Block::Heading { content, .. } | Block::Paragraph { content, .. } => {
                for inline in content {
                    if let Inline::Image(image) = inline
                        && !docx_image_supported(doc, &image.asset_id)
                    {
                        *unsupported += 1;
                    }
                }
            }
            Block::Code { .. } | Block::PageBreak => {}
        }
    }
}

/// Inspect a live document/workbook and report document-specific export losses
/// and blocking refusals before committing bytes to an exchange format.
pub fn preview_export(
    semantic: Option<&crate::doc::SemanticDoc>,
    workbook: Option<&Workbook>,
    has_pdf_annotations: bool,
    format: &str,
    sheet_index: Option<usize>,
) -> ExportPreview {
    let normalized = match format.trim().to_ascii_lowercase().as_str() {
        "md" | "gfm" => "markdown".to_string(),
        "txt" => "text".to_string(),
        "typ" => "typst".to_string(),
        "tex" => "latex".to_string(),
        other => other.to_string(),
    };

    let mut losses = Vec::new();
    if normalized != "adf" {
        push_loss(
            &mut losses,
            "adf_history_not_preserved",
            ExportSeverity::Info,
            "Native ADF edit history, provenance hashes, and staged proposals are not stored in exchange formats.",
            None,
            None,
        );
        if has_pdf_annotations {
            push_loss(
                &mut losses,
                "pdf_overlay_dropped",
                ExportSeverity::Warning,
                "PDF overlay highlights and margin notes live in native ADF and will not be included in this export.",
                None,
                None,
            );
        }
    }

    match normalized.as_str() {
        "adf" => {}
        "csv" => match workbook {
            None => push_loss(
                &mut losses,
                "no_workbook",
                ExportSeverity::Blocking,
                "This document has no typed workbook; CSV requires a spreadsheet.",
                None,
                None,
            ),
            Some(wb) => {
                let idx = sheet_index.unwrap_or(0);
                if wb.sheets.len() > 1 {
                    let omitted = wb.sheets.len() - 1;
                    push_loss(
                        &mut losses,
                        "csv_single_sheet",
                        ExportSeverity::Warning,
                        format!(
                            "CSV exports only one worksheet; {omitted} other sheet(s) in this workbook will not be included."
                        ),
                        None,
                        Some(omitted),
                    );
                }
                match wb.sheets.get(idx) {
                    None => push_loss(
                        &mut losses,
                        "missing_sheet",
                        ExportSeverity::Blocking,
                        format!("Worksheet index {idx} does not exist."),
                        None,
                        None,
                    ),
                    Some(sheet) if sheet.hidden => push_loss(
                        &mut losses,
                        "hidden_sheet",
                        ExportSeverity::Blocking,
                        format!(
                            "Worksheet '{}' is hidden and cannot be exported as visible CSV.",
                            sheet.name
                        ),
                        Some(sheet.name.clone()),
                        None,
                    ),
                    Some(sheet) => {
                        let formulas = sheet.formulas().count();
                        if formulas > 0 {
                            push_loss(
                                &mut losses,
                                "csv_formulas_flattened",
                                ExportSeverity::Warning,
                                format!(
                                    "{formulas} formula cell(s) on '{}' will be exported as cached values rather than formulas.",
                                    sheet.name
                                ),
                                Some(sheet.name.clone()),
                                Some(formulas),
                            );
                        }
                        let hidden_rc = sheet.hidden_rows.len() + sheet.hidden_columns.len();
                        if hidden_rc > 0 {
                            push_loss(
                                &mut losses,
                                "csv_hidden_omitted",
                                ExportSeverity::Warning,
                                format!(
                                    "{hidden_rc} hidden row(s)/column(s) on '{}' will be excluded from CSV output.",
                                    sheet.name
                                ),
                                Some(sheet.name.clone()),
                                Some(hidden_rc),
                            );
                        }
                        if !sheet.merges.is_empty() {
                            push_loss(
                                &mut losses,
                                "csv_merges_flattened",
                                ExportSeverity::Warning,
                                format!(
                                    "{} merged range(s) on '{}' are flattened in CSV.",
                                    sheet.merges.len(),
                                    sheet.name
                                ),
                                Some(sheet.name.clone()),
                                Some(sheet.merges.len()),
                            );
                        }
                        push_loss(
                            &mut losses,
                            "csv_formatting_dropped",
                            ExportSeverity::Info,
                            "Cell styles, number formats, hyperlinks, and defined names are not represented in CSV.",
                            Some(sheet.name.clone()),
                            None,
                        );
                    }
                }
                if !wb.import_notes.is_empty() {
                    push_loss(
                        &mut losses,
                        "import_fidelity_notes",
                        ExportSeverity::Warning,
                        format!(
                            "Workbook carries {} import fidelity note(s) (e.g. {}) from original import.",
                            wb.import_notes.len(),
                            wb.import_notes[0]
                        ),
                        None,
                        Some(wb.import_notes.len()),
                    );
                }
            }
        },
        "xlsx" => match workbook {
            None => push_loss(
                &mut losses,
                "no_workbook",
                ExportSeverity::Blocking,
                "This document has no typed workbook; XLSX requires a spreadsheet.",
                None,
                None,
            ),
            Some(wb) => {
                if wb.sheets.is_empty() || wb.sheets.iter().all(|s| s.hidden) {
                    push_loss(
                        &mut losses,
                        "no_visible_sheets",
                        ExportSeverity::Blocking,
                        "XLSX requires at least one visible worksheet.",
                        None,
                        None,
                    );
                }
                if !wb.import_notes.is_empty() {
                    push_loss(
                        &mut losses,
                        "import_fidelity_notes",
                        ExportSeverity::Warning,
                        format!(
                            "Workbook carries {} import note(s) for unmodeled features ({}); charts, macros, pivots and drawings are not exported.",
                            wb.import_notes.len(),
                            wb.import_notes[0]
                        ),
                        None,
                        Some(wb.import_notes.len()),
                    );
                }
                push_loss(
                    &mut losses,
                    "modeled_content_only",
                    ExportSeverity::Info,
                    "Exports modeled typed cells, formulas, styles, merges, frozen panes, and defined names; unmodeled package parts are omitted.",
                    None,
                    None,
                );
            }
        },
        "ods" => match workbook {
            None => push_loss(
                &mut losses,
                "no_workbook",
                ExportSeverity::Blocking,
                "This document has no typed workbook; ODS requires a spreadsheet.",
                None,
                None,
            ),
            Some(wb) => {
                if let Err(why) = crate::writer_ods::ods(wb) {
                    push_loss(
                        &mut losses,
                        "ods_unsupported_feature",
                        ExportSeverity::Blocking,
                        why.to_string(),
                        None,
                        None,
                    );
                }
                if !wb.import_notes.is_empty() {
                    push_loss(
                        &mut losses,
                        "import_fidelity_notes",
                        ExportSeverity::Warning,
                        format!(
                            "Workbook carries {} import fidelity note(s) from original import ({}).",
                            wb.import_notes.len(),
                            wb.import_notes[0]
                        ),
                        None,
                        Some(wb.import_notes.len()),
                    );
                }
                push_loss(
                    &mut losses,
                    "ods_modeled_scope",
                    ExportSeverity::Info,
                    "ODS exports typed cells, formulas, styles, links, visibility, merges, frozen panes, and supported number formats; unmodeled package parts are omitted.",
                    None,
                    None,
                );
            }
        },
        "docx" => match semantic {
            None => push_loss(
                &mut losses,
                "no_document",
                ExportSeverity::Blocking,
                "No prose semantic document is available for DOCX export.",
                None,
                None,
            ),
            Some(doc) => {
                if !doc.footnotes.is_empty() {
                    push_loss(
                        &mut losses,
                        "docx_footnotes_unsupported",
                        ExportSeverity::Blocking,
                        format!(
                            "DOCX footnotes are not implemented ({} footnote(s) present); export will be refused.",
                            doc.footnotes.len()
                        ),
                        None,
                        Some(doc.footnotes.len()),
                    );
                }
                let mut non_flow = 0usize;
                let mut page_geom = 0usize;
                let mut unsupported = 0usize;
                let mut task_lists = 0usize;
                let mut vertical_merges = 0usize;
                let mut frames = 0usize;
                for section in &doc.sections {
                    if section.kind != crate::doc::SectionKind::Flow
                        || !section.notes.is_empty()
                        || section.title.is_some()
                    {
                        non_flow += 1;
                    }
                    if section.page_size.is_some() {
                        page_geom += 1;
                    }
                    inspect_docx_blocks(
                        doc,
                        &section.blocks,
                        &mut unsupported,
                        &mut task_lists,
                        &mut vertical_merges,
                        &mut frames,
                    );
                }
                if non_flow > 0 {
                    push_loss(
                        &mut losses,
                        "docx_non_flow_section",
                        ExportSeverity::Blocking,
                        format!(
                            "DOCX requires prose flow sections without slide notes or section titles ({non_flow} incompatible section(s))."
                        ),
                        None,
                        Some(non_flow),
                    );
                }
                if page_geom > 0 {
                    push_loss(
                        &mut losses,
                        "docx_page_geometry_unsupported",
                        ExportSeverity::Blocking,
                        "DOCX authored page geometry is not implemented; export will be refused.",
                        None,
                        Some(page_geom),
                    );
                }
                if unsupported > 0 {
                    push_loss(
                        &mut losses,
                        "docx_unsupported_block",
                        ExportSeverity::Blocking,
                        format!(
                            "{unsupported} divider or unsupported image block(s) are not supported by the DOCX writer; export will be refused."
                        ),
                        None,
                        Some(unsupported),
                    );
                }
                if task_lists > 0 {
                    push_loss(
                        &mut losses,
                        "docx_task_list_unsupported",
                        ExportSeverity::Blocking,
                        format!(
                            "{task_lists} task-checkbox or multi-block list item(s) are not supported by the DOCX writer; export will be refused."
                        ),
                        None,
                        Some(task_lists),
                    );
                }
                if vertical_merges > 0 {
                    push_loss(
                        &mut losses,
                        "docx_vertical_merge_unsupported",
                        ExportSeverity::Blocking,
                        format!(
                            "{vertical_merges} vertical table cell merge(s) are not supported by the DOCX writer; export will be refused."
                        ),
                        None,
                        Some(vertical_merges),
                    );
                }
                if frames > 0 {
                    push_loss(
                        &mut losses,
                        "docx_frame_flowed",
                        ExportSeverity::Warning,
                        format!(
                            "{frames} positioned frame(s) will be flowed linearly as body prose in DOCX."
                        ),
                        None,
                        Some(frames),
                    );
                }
                push_loss(
                    &mut losses,
                    "modeled_content_only",
                    ExportSeverity::Info,
                    "Exports modeled prose runs, headings, quotes, lists, tables with captions, and embedded figures; original source package parts are omitted.",
                    None,
                    None,
                );
            }
        },
        "pptx" => match semantic {
            None => push_loss(
                &mut losses,
                "no_document",
                ExportSeverity::Blocking,
                "No presentation document is available for PPTX export.",
                None,
                None,
            ),
            Some(doc) => {
                if doc.sections.is_empty()
                    || !doc
                        .sections
                        .iter()
                        .all(|s| s.kind == crate::doc::SectionKind::Slide)
                {
                    push_loss(
                        &mut losses,
                        "pptx_non_slide_section",
                        ExportSeverity::Blocking,
                        "PPTX export requires a presentation composed of slide sections.",
                        None,
                        None,
                    );
                } else if let Err(why) = crate::writer_pptx::pptx(doc) {
                    push_loss(
                        &mut losses,
                        "pptx_unsupported_feature",
                        ExportSeverity::Blocking,
                        why.to_string(),
                        None,
                        None,
                    );
                }
                push_loss(
                    &mut losses,
                    "modeled_content_only",
                    ExportSeverity::Info,
                    "PPTX exports slide titles, text, tables, pictures with captions, positioned frames, and speaker notes; unmodeled animations/masters are omitted.",
                    None,
                    None,
                );
            }
        },
        "odt" => match semantic {
            None => push_loss(
                &mut losses,
                "no_document",
                ExportSeverity::Blocking,
                "No document is available for ODT export.",
                None,
                None,
            ),
            Some(_) => {
                if workbook.is_some() {
                    push_loss(
                        &mut losses,
                        "workbook_flattened_to_text",
                        ExportSeverity::Warning,
                        "Spreadsheet formulas and cell styles are flattened to ODT tables.",
                        None,
                        None,
                    );
                }
                push_loss(
                    &mut losses,
                    "modeled_content_only",
                    ExportSeverity::Info,
                    "ODT exports headings, rich paragraphs, links, lists, tables with spans, embedded pictures, and footnotes as OpenDocument 1.3; unmodeled original package parts are omitted.",
                    None,
                    None,
                );
            }
        },
        "odp" => match semantic {
            None => push_loss(
                &mut losses,
                "no_document",
                ExportSeverity::Blocking,
                "No presentation document is available for ODP export.",
                None,
                None,
            ),
            Some(doc) => {
                if doc.sections.is_empty() {
                    push_loss(
                        &mut losses,
                        "odp_empty_deck",
                        ExportSeverity::Blocking,
                        "ODP export requires at least one slide or section.",
                        None,
                        None,
                    );
                } else if !doc
                    .sections
                    .iter()
                    .all(|s| s.kind == crate::doc::SectionKind::Slide)
                {
                    push_loss(
                        &mut losses,
                        "odp_flow_adapted_to_slides",
                        ExportSeverity::Warning,
                        "Document sections will be placed onto presentation slides in ODP.",
                        None,
                        Some(doc.sections.len()),
                    );
                }
                push_loss(
                    &mut losses,
                    "modeled_content_only",
                    ExportSeverity::Info,
                    "ODP exports slide titles, text frames, pictures, tables, and speaker notes as OpenDocument 1.3; unmodeled animations and transitions are omitted.",
                    None,
                    None,
                );
            }
        },
        "pdf" => {
            if semantic.is_none() {
                push_loss(
                    &mut losses,
                    "no_document",
                    ExportSeverity::Blocking,
                    "No document is available for PDF export.",
                    None,
                    None,
                );
            } else {
                if workbook.is_some() {
                    push_loss(
                        &mut losses,
                        "workbook_flattened_to_text",
                        ExportSeverity::Warning,
                        "Spreadsheet formulas and cell styles are typeset as static PDF tables.",
                        None,
                        None,
                    );
                }
                push_loss(
                    &mut losses,
                    "pdf_untagged_accessibility",
                    ExportSeverity::Info,
                    "PDF export renders searchable text, vector graphics, images, and URI links from the shared display list; Tagged PDF / PDF/UA structure trees are not emitted.",
                    None,
                    None,
                );
            }
        }
        "markdown" | "html" | "text" | "typst" | "latex" => {
            if workbook.is_some() {
                push_loss(
                    &mut losses,
                    "workbook_flattened_to_text",
                    ExportSeverity::Warning,
                    format!(
                        "Spreadsheet formulas, number formats, and cell styles are flattened to display values in {}.",
                        normalized.to_uppercase()
                    ),
                    None,
                    None,
                );
            }
            if normalized == "text" {
                push_loss(
                    &mut losses,
                    "formatting_dropped",
                    ExportSeverity::Info,
                    "Plain text omits headings, inline formatting, links, and table structure.",
                    None,
                    None,
                );
            }
        }
        other => {
            push_loss(
                &mut losses,
                "unsupported_format",
                ExportSeverity::Blocking,
                format!("Unsupported export format '{other}'."),
                None,
                None,
            );
        }
    }

    let deliverable = !losses
        .iter()
        .any(|loss| loss.severity == ExportSeverity::Blocking);
    let warnings = losses
        .iter()
        .filter(|loss| loss.severity != ExportSeverity::Info)
        .map(|loss| loss.message.clone())
        .collect();

    ExportPreview {
        format: normalized,
        deliverable,
        losses,
        warnings,
    }
}

/// Progress checkpoint reported by [`export_with_options`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportProgress {
    pub stage: &'static str,
    pub completed: usize,
    pub total: usize,
}

/// Options for the Stage 4d common writer interface [`export_with_options`].
#[derive(Default)]
pub struct ExportOptions<'a> {
    pub sheet_index: Option<usize>,
    pub has_pdf_annotations: bool,
    pub cancel: Option<&'a crate::command::CancelToken>,
    pub limits: Option<&'a crate::limits::ResourceLimits>,
    pub on_progress: Option<&'a mut dyn FnMut(ExportProgress)>,
}

/// Unified output returned by [`export_with_options`] across all supported writers.
#[derive(Debug, Clone)]
pub struct ExportResult {
    pub format: String,
    pub mime_type: &'static str,
    pub extension: &'static str,
    pub bytes: Vec<u8>,
    pub preview: ExportPreview,
}

fn check_export_cancel(cancel: Option<&crate::command::CancelToken>) -> Result<(), PdfError> {
    if cancel.is_some_and(crate::command::CancelToken::is_cancelled) {
        return Err(PdfError::Unsupported(
            crate::command::CANCELLED_REFUSAL.into(),
        ));
    }
    Ok(())
}

/// Common writer interface unifying all 13 exchange writers (`pdf`, `docx`,
/// `odt`, `xlsx`, `ods`, `csv`, `pptx`, `odp`, `html`, `markdown`, `text`,
/// `typst`, `latex`) with structured loss preview, cooperative cancellation,
/// shared embedded assets, and progress reporting.
pub fn export_with_options(
    semantic: Option<&crate::doc::SemanticDoc>,
    workbook: Option<&Workbook>,
    format: &str,
    mut options: ExportOptions<'_>,
) -> Result<ExportResult, PdfError> {
    check_export_cancel(options.cancel)?;
    if let Some(cb) = options.on_progress.as_deref_mut() {
        cb(ExportProgress {
            stage: "preflight",
            completed: 0,
            total: 3,
        });
    }

    let preview = preview_export(
        semantic,
        workbook,
        options.has_pdf_annotations,
        format,
        options.sheet_index,
    );
    check_export_cancel(options.cancel)?;

    if !preview.deliverable {
        let reason = preview
            .losses
            .iter()
            .find(|l| l.severity == ExportSeverity::Blocking)
            .map(|l| l.message.clone())
            .unwrap_or_else(|| format!("export to '{}' is blocked", preview.format));
        return Err(PdfError::Unsupported(reason));
    }

    if let Some(cb) = options.on_progress.as_deref_mut() {
        cb(ExportProgress {
            stage: "encode",
            completed: 1,
            total: 3,
        });
    }

    let (mime_type, extension, bytes) = match preview.format.as_str() {
        "pdf" => {
            let doc = semantic.ok_or_else(|| {
                PdfError::Unsupported("no document available for PDF export".into())
            })?;
            ("application/pdf", "pdf", pdf(doc)?)
        }
        "docx" => {
            let doc = semantic.ok_or_else(|| {
                PdfError::Unsupported("no prose document available for DOCX export".into())
            })?;
            (
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                "docx",
                docx(doc)?,
            )
        }
        "odt" => {
            let doc = semantic.ok_or_else(|| {
                PdfError::Unsupported("no document available for ODT export".into())
            })?;
            ("application/vnd.oasis.opendocument.text", "odt", odt(doc)?)
        }
        "pptx" => {
            let doc = semantic.ok_or_else(|| {
                PdfError::Unsupported("no presentation available for PPTX export".into())
            })?;
            (
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                "pptx",
                pptx(doc)?,
            )
        }
        "odp" => {
            let doc = semantic.ok_or_else(|| {
                PdfError::Unsupported("no presentation available for ODP export".into())
            })?;
            (
                "application/vnd.oasis.opendocument.presentation",
                "odp",
                odp(doc)?,
            )
        }
        "xlsx" => {
            let wb = workbook.ok_or_else(|| {
                PdfError::Unsupported("no workbook available for XLSX export".into())
            })?;
            (
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                "xlsx",
                xlsx(wb)?,
            )
        }
        "ods" => {
            let wb = workbook.ok_or_else(|| {
                PdfError::Unsupported("no workbook available for ODS export".into())
            })?;
            (
                "application/vnd.oasis.opendocument.spreadsheet",
                "ods",
                ods(wb)?,
            )
        }
        "csv" => {
            let wb = workbook.ok_or_else(|| {
                PdfError::Unsupported("no workbook available for CSV export".into())
            })?;
            let idx = options.sheet_index.unwrap_or(0);
            ("text/csv;charset=utf-8", "csv", csv(wb, idx)?.into_bytes())
        }
        "markdown" => {
            let doc = semantic.ok_or_else(|| {
                PdfError::Unsupported("no document available for Markdown export".into())
            })?;
            (
                "text/markdown;charset=utf-8",
                "md",
                crate::doc::to_markdown(doc).into_bytes(),
            )
        }
        "html" => {
            let doc = semantic.ok_or_else(|| {
                PdfError::Unsupported("no document available for HTML export".into())
            })?;
            (
                "text/html;charset=utf-8",
                "html",
                crate::doc::to_html(doc).into_bytes(),
            )
        }
        "text" => {
            let doc = semantic.ok_or_else(|| {
                PdfError::Unsupported("no document available for text export".into())
            })?;
            ("text/plain;charset=utf-8", "txt", doc.text().into_bytes())
        }
        "typst" => {
            let doc = semantic.ok_or_else(|| {
                PdfError::Unsupported("no document available for Typst export".into())
            })?;
            (
                "text/plain;charset=utf-8",
                "typ",
                crate::formats::source::export(doc, crate::detect::Format::Typst)?
                    .into_owned()
                    .into_bytes(),
            )
        }
        "latex" => {
            let doc = semantic.ok_or_else(|| {
                PdfError::Unsupported("no document available for LaTeX export".into())
            })?;
            (
                "application/x-tex",
                "tex",
                crate::formats::source::text(doc, crate::detect::Format::Latex)?
                    .as_bytes()
                    .to_vec(),
            )
        }
        other => {
            return Err(PdfError::Unsupported(format!(
                "unsupported export format '{other}'"
            )));
        }
    };

    check_export_cancel(options.cancel)?;
    if let Some(limits) = options.limits {
        limits.check_export_bytes(bytes.len())?;
    }
    if let Some(cb) = options.on_progress.as_deref_mut() {
        cb(ExportProgress {
            stage: "complete",
            completed: 3,
            total: 3,
        });
    }

    Ok(ExportResult {
        format: preview.format.clone(),
        mime_type,
        extension,
        bytes,
        preview,
    })
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// RFC 4180 CSV for an explicitly selected worksheet. Hidden rows/columns are
/// excluded; formulas are exported as cached values rather than expressions.
pub fn csv(workbook: &Workbook, sheet: usize) -> Result<String, PdfError> {
    let sheet = workbook
        .sheets
        .get(sheet)
        .ok_or_else(|| PdfError::ExportError("worksheet does not exist".into()))?;
    if sheet.hidden {
        return Err(PdfError::ExportError(
            "cannot export a hidden worksheet as visible CSV".into(),
        ));
    }
    if sheet
        .cells
        .iter()
        .any(|cell| cell.row >= 1_048_576 || cell.column >= 16_384)
    {
        return Err(PdfError::ExportError(
            "cell exceeds supported worksheet bounds".into(),
        ));
    }
    let (rows, columns) = sheet.extent();
    if u64::from(rows) * u64::from(columns) > 2_000_000 {
        return Err(PdfError::ExportError(
            "CSV expansion exceeds two million cells".into(),
        ));
    }
    let mut result = String::new();
    for row in 0..rows {
        if sheet.hidden_rows.contains(&row) {
            continue;
        }
        let mut first = true;
        for column in 0..columns {
            if sheet.hidden_columns.contains(&column) {
                continue;
            }
            if !first {
                result.push(',');
            }
            first = false;
            let value = sheet
                .cell(row, column)
                .map(|cell| cell.value.to_text())
                .unwrap_or_default();
            if value.contains([',', '"', '\r', '\n']) {
                result.push('"');
                result.push_str(&value.replace('"', "\"\""));
                result.push('"');
            } else {
                result.push_str(&value);
            }
        }
        result.push_str("\r\n");
    }
    Ok(result)
}

/// Write interoperable SpreadsheetML with typed cells and cached formulas.
pub fn xlsx(workbook: &Workbook) -> Result<Vec<u8>, PdfError> {
    const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let fail = |why: &str| PdfError::ExportError(why.into());
    if workbook.sheets.is_empty() || workbook.sheets.iter().all(|sheet| sheet.hidden) {
        return Err(fail("XLSX requires at least one visible worksheet"));
    }
    let mut formats = Vec::<String>::new();
    let mut names = std::collections::HashSet::new();
    for sheet in &workbook.sheets {
        if sheet.name.is_empty()
            || sheet.name.chars().count() > 31
            || sheet.name.contains(['[', ']', ':', '*', '?', '/', '\\'])
            || !names.insert(sheet.name.to_lowercase())
        {
            return Err(fail("invalid or duplicate XLSX worksheet name"));
        }
        if !sheet.cells.is_strictly_sorted() {
            return Err(fail("worksheet cells must be unique and sorted"));
        }
        for cell in &sheet.cells {
            if cell.row >= 1_048_576 || cell.column >= 16_384 {
                return Err(fail("cell exceeds XLSX worksheet bounds"));
            }
            if matches!(cell.value, Value::Number(number) if !number.is_finite()) {
                return Err(fail("XLSX numeric values must be finite"));
            }
            if let Some(format) = &cell.number_format
                && !formats.contains(format)
            {
                formats.push(format.clone());
            }
        }
    }
    // A workbook with looks (or whole-row and whole-column formats) gets a
    // `styles.xml` built from its table; one without keeps the header it always
    // had, so its bytes do not change.
    let styled = workbook.styles.count() > 1
        || workbook
            .sheets
            .iter()
            .any(|sheet| !sheet.row_styles.is_empty() || !sheet.column_styles.is_empty());
    let mut looks = XfList::new();
    let mut parts = Vec::<(String, Vec<u8>)>::new();
    let mut types = String::from(
        "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/><Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>",
    );
    // Excel opens the first sheet unless told otherwise, and it must not be a
    // hidden one.
    let first_shown = workbook
        .sheets
        .iter()
        .position(|sheet| !sheet.hidden)
        .unwrap_or(0);
    let views = if first_shown == 0 {
        String::new()
    } else {
        format!("<bookViews><workbookView activeTab=\"{first_shown}\"/></bookViews>")
    };
    let date_pr = if workbook.date_1904 {
        "<workbookPr date1904=\"1\"/>"
    } else {
        ""
    };
    let mut book = format!("<workbook xmlns=\"{MAIN}\" xmlns:r=\"{REL}\">{date_pr}{views}<sheets>");
    let mut relations = String::from(
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
    );
    for (index, sheet) in workbook.sheets.iter().enumerate() {
        let n = index + 1;
        book.push_str(&format!(
            "<sheet name=\"{}\" sheetId=\"{n}\" r:id=\"rId{n}\"{} />",
            xml(&sheet.name),
            if sheet.hidden {
                " state=\"hidden\""
            } else {
                ""
            }
        ));
        relations.push_str(&format!("<Relationship Id=\"rId{n}\" Type=\"{REL}/worksheet\" Target=\"worksheets/sheet{n}.xml\"/>"));
        types.push_str(&format!("<Override PartName=\"/xl/worksheets/sheet{n}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"));
        let mut body = format!("<worksheet xmlns=\"{MAIN}\" xmlns:r=\"{REL}\">");
        if let Some((rows, columns)) = sheet.frozen {
            let active = if rows == 0 {
                "topRight"
            } else if columns == 0 {
                "bottomLeft"
            } else {
                "bottomRight"
            };
            body.push_str(&format!("<sheetViews><sheetView workbookViewId=\"0\"><pane xSplit=\"{columns}\" ySplit=\"{rows}\" topLeftCell=\"{}\" activePane=\"{active}\" state=\"frozen\"/></sheetView></sheetViews>", crate::sheet::a1(rows, columns)));
        }
        let max_col = sheet.column_widths.len().max(
            sheet
                .hidden_columns
                .iter()
                .map(|column| *column as usize + 1)
                .max()
                .unwrap_or(0),
        );
        if max_col > 16_384 {
            return Err(fail("column metadata exceeds XLSX bounds"));
        }
        // Column formats past the last stated column are written as runs; the
        // ones before it are written per column, with their style.
        let column_runs_after: Vec<_> = if styled {
            sheet
                .column_styles
                .iter()
                .filter(|run| run.last as usize >= max_col)
                .copied()
                .collect()
        } else {
            Vec::new()
        };
        if max_col > 0 || !column_runs_after.is_empty() {
            let opened = body.len();
            body.push_str("<cols>");
            for column in 0..max_col {
                let hidden = sheet.hidden_columns.contains(&(column as u32));
                let width = sheet.column_widths.get(column).copied();
                if width.is_some_and(|w| !w.is_finite() || w < 0.0) {
                    return Err(fail("invalid column width"));
                }
                let style = match styled {
                    true => looks.run_style(run_at(&sheet.column_styles, column as u32)),
                    false => 0,
                };
                // Zero states no width. Written as a width it would hide the column.
                let width = width.filter(|w| *w > 0.0);
                if width.is_none() && !hidden && style == 0 {
                    continue;
                }
                body.push_str(&format!(
                    "<col min=\"{}\" max=\"{}\"{}{}{} />",
                    column + 1,
                    column + 1,
                    width
                        .map(|w| format!(" width=\"{w}\" customWidth=\"1\""))
                        .unwrap_or_default(),
                    if hidden { " hidden=\"1\"" } else { "" },
                    style_attribute(style)
                ));
            }
            for run in &column_runs_after {
                let first = (run.first as usize).max(max_col);
                let style = looks.run_style(run.xf);
                body.push_str(&format!(
                    "<col min=\"{}\" max=\"{}\"{} />",
                    first + 1,
                    run.last + 1,
                    style_attribute(style)
                ));
            }
            // `<cols>` must hold at least one `<col>`.
            if body.len() == opened + "<cols>".len() {
                body.truncate(opened);
            } else {
                body.push_str("</cols>");
            }
        }
        body.push_str("<sheetData>");
        if sheet.row_heights.iter().any(|h| !h.is_finite() || *h < 0.0) {
            return Err(fail("invalid row height"));
        }
        let mut row_ids: std::collections::BTreeSet<u32> =
            sheet.cells.iter().map(|cell| cell.row).collect();
        row_ids.extend(sheet.hidden_rows.iter().copied());
        row_ids.extend(
            sheet
                .row_heights
                .iter()
                .enumerate()
                .filter(|(_, h)| **h > 0.0)
                .map(|(row, _)| row as u32),
        );
        // A row format is one `<row>` per row, as the format has no other form.
        if styled {
            for run in &sheet.row_styles {
                row_ids.extend(run.first..=run.last);
            }
        }
        for row in row_ids {
            if row >= 1_048_576 {
                return Err(fail("row metadata exceeds XLSX bounds"));
            }
            // A stated height is written with customHeight so that readers keep it
            // rather than recomputing it from the content.
            let height = sheet
                .row_heights
                .get(row as usize)
                .copied()
                .filter(|h| *h > 0.0)
                .map(|h| format!(" ht=\"{h}\" customHeight=\"1\""))
                .unwrap_or_default();
            let row_style = match styled {
                true => looks.run_style(run_at(&sheet.row_styles, row)),
                false => 0,
            };
            body.push_str(&format!(
                "<row r=\"{}\"{}{}{}>",
                row + 1,
                if sheet.hidden_rows.contains(&row) {
                    " hidden=\"1\""
                } else {
                    ""
                },
                height,
                match row_style {
                    0 => String::new(),
                    style => format!(" s=\"{style}\" customFormat=\"1\""),
                }
            ));
            for cell in sheet.row_slice(row) {
                let format = cell
                    .number_format
                    .as_ref()
                    .and_then(|f| formats.iter().position(|s| s == f))
                    .map_or(0, |s| s + 1) as u32;
                // Unstyled, the style is the number format's position; styled, it
                // is the cell format that pairs the look with that number format.
                let style = match styled {
                    true => looks.index(cell.style, format),
                    false => format,
                };
                let kind = match &cell.value {
                    Value::Text(_) if cell.formula.is_some() => "str",
                    Value::Text(_) => "inlineStr",
                    Value::Bool(_) => "b",
                    Value::Error(_) => "e",
                    _ => "n",
                };
                body.push_str(&format!(
                    "<c r=\"{}\" s=\"{style}\" t=\"{kind}\">",
                    cell.reference()
                ));
                if let Some(formula) = &cell.formula {
                    // Excel spells SINGLE, the engine's implicit intersection, with a prefix.
                    let formula = crate::calc::rename_calls(
                        formula.trim_start_matches('='),
                        "SINGLE",
                        "_xlfn.SINGLE",
                    );
                    body.push_str(&format!("<f>{}</f>", xml(&formula)));
                }
                if let Value::Text(text) = &cell.value {
                    if cell.formula.is_none() {
                        body.push_str(&format!(
                            "<is><t xml:space=\"preserve\">{}</t></is>",
                            xml(text)
                        ));
                    } else {
                        body.push_str(&format!("<v>{}</v>", xml(text)));
                    }
                } else if !cell.value.is_empty() {
                    let value = match cell.value {
                        Value::Bool(v) => u8::from(v).to_string(),
                        Value::Number(v) => v.to_string(),
                        _ => cell.value.to_text(),
                    };
                    body.push_str(&format!("<v>{}</v>", xml(&value)));
                }
                body.push_str("</c>");
            }
            body.push_str("</row>");
        }
        body.push_str("</sheetData>");
        if !sheet.merges.is_empty() {
            body.push_str(&format!("<mergeCells count=\"{}\">", sheet.merges.len()));
            for merge in &sheet.merges {
                body.push_str(&format!("<mergeCell ref=\"{}\"/>", merge.reference()));
            }
            body.push_str("</mergeCells>");
        }
        let links: Vec<_> = sheet
            .cells
            .iter()
            .filter(|cell| cell.href.is_some())
            .collect();
        if !links.is_empty() {
            body.push_str("<hyperlinks>");
            let mut rels = String::from(
                "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
            );
            for (i, cell) in links.iter().enumerate() {
                body.push_str(&format!(
                    "<hyperlink ref=\"{}\" r:id=\"h{i}\"/>",
                    cell.reference()
                ));
                rels.push_str(&format!("<Relationship Id=\"h{i}\" Type=\"{REL}/hyperlink\" Target=\"{}\" TargetMode=\"External\"/>", xml(cell.href.as_deref().unwrap_or_default())));
            }
            body.push_str("</hyperlinks>");
            rels.push_str("</Relationships>");
            parts.push((
                format!("xl/worksheets/_rels/sheet{n}.xml.rels"),
                rels.into_bytes(),
            ));
        }
        body.push_str("</worksheet>");
        parts.push((format!("xl/worksheets/sheet{n}.xml"), body.into_bytes()));
    }
    book.push_str("</sheets>");
    if !workbook.defined_names.is_empty() {
        book.push_str("<definedNames>");
        for name in &workbook.defined_names {
            book.push_str(&format!(
                "<definedName name=\"{}\"{}>{}</definedName>",
                xml(&name.name),
                name.sheet
                    .map(|s| format!(" localSheetId=\"{s}\""))
                    .unwrap_or_default(),
                xml(&name.refers_to)
            ));
        }
        book.push_str("</definedNames>");
    }
    book.push_str("</workbook>");
    types.push_str("</Types>");
    relations.push_str(&format!(
        "<Relationship Id=\"styles\" Type=\"{REL}/styles\" Target=\"styles.xml\"/></Relationships>"
    ));
    let styles = match styled {
        true => styled_stylesheet(&formats, &workbook.styles, &looks),
        false => unstyled_stylesheet(&formats),
    };
    parts.extend([
        ("[Content_Types].xml".into(), types.into_bytes()),
        ("_rels/.rels".into(), format!("<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"workbook\" Type=\"{REL}/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>").into_bytes()),
        ("xl/workbook.xml".into(), book.into_bytes()),
        ("xl/_rels/workbook.xml.rels".into(), relations.into_bytes()),
        ("xl/styles.xml".into(), styles.into_bytes()),
    ]);
    if parts
        .iter()
        .any(|(_, bytes)| bytes.iter().any(|b| *b < 32 && !matches!(*b, 9 | 10 | 13)))
    {
        return Err(fail("content contains characters XML cannot represent"));
    }
    crate::container::zip_write::write(&parts)
}

/// The cell formats of an xlsx writer for a styled workbook: one per distinct
/// pair of a look and a number format. The default pair is entry 0.
struct XfList {
    entries: Vec<(u32, u32)>,
    ids: HashMap<(u32, u32), u32>,
}

impl XfList {
    fn new() -> XfList {
        let mut list = XfList {
            entries: Vec::new(),
            ids: HashMap::new(),
        };
        list.index(0, 0);
        list
    }

    /// The index of the cell format for `look` and `format` (`0` for no number
    /// format, else its position plus one), adding it when new.
    fn index(&mut self, look: u32, format: u32) -> u32 {
        if let Some(&id) = self.ids.get(&(look, format)) {
            return id;
        }
        let id = self.entries.len() as u32;
        self.entries.push((look, format));
        self.ids.insert((look, format), id);
        id
    }

    /// The `s` of a row or column run: `0` when the run carries no look.
    fn run_style(&mut self, look: u32) -> u32 {
        match look {
            0 => 0,
            look => self.index(look, 0),
        }
    }
}

/// ` style="n"` for a non-default style, else nothing.
fn style_attribute(style: u32) -> String {
    match style {
        0 => String::new(),
        style => format!(" style=\"{style}\""),
    }
}

const SPREADSHEET_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

/// The `styles.xml` of a workbook with no looks: the header it has always had,
/// with one cell format per number format.
fn unstyled_stylesheet(formats: &[String]) -> String {
    let mut styles = format!(
        "<styleSheet xmlns=\"{SPREADSHEET_NS}\"><numFmts count=\"{}\">",
        formats.len()
    );
    for (i, code) in formats.iter().enumerate() {
        styles.push_str(&format!(
            "<numFmt numFmtId=\"{}\" formatCode=\"{}\"/>",
            164 + i,
            xml(code)
        ));
    }
    styles.push_str("</numFmts><fonts count=\"1\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts><fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills><borders count=\"1\"><border/></borders><cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>");
    styles.push_str(&format!("<cellXfs count=\"{}\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/>", formats.len()+1));
    for i in 0..formats.len() {
        styles.push_str(&format!("<xf numFmtId=\"{}\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/>", 164+i));
    }
    styles.push_str("</cellXfs><cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>");
    styles
}

/// The `styles.xml` of a styled workbook: the table's fonts, fills and borders,
/// and one cell format for each entry of `looks`.
///
/// Font `k` is written as `k`, and border `k` as `k`. Fill 0 is `none` and fill 1
/// is `gray125`, as Excel writes them; table fill `k` (k >= 1) is written as `k + 1`.
fn styled_stylesheet(formats: &[String], table: &StyleTable, looks: &XfList) -> String {
    let (fonts, fills, borders, _) = table.parts();
    let mut out = format!(
        "<styleSheet xmlns=\"{SPREADSHEET_NS}\"><numFmts count=\"{}\">",
        formats.len()
    );
    for (i, code) in formats.iter().enumerate() {
        out.push_str(&format!(
            "<numFmt numFmtId=\"{}\" formatCode=\"{}\"/>",
            164 + i,
            xml(code)
        ));
    }
    out.push_str(&format!("</numFmts><fonts count=\"{}\">", fonts.len()));
    for (index, font) in fonts.iter().enumerate() {
        match index {
            // The default font is the one a reader assumes for an unformatted cell.
            0 => out.push_str("<font><sz val=\"11\"/><name val=\"Calibri\"/></font>"),
            _ => out.push_str(&font_xml(font)),
        }
    }
    out.push_str(&format!(
        "</fonts><fills count=\"{}\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill>",
        fills.len() + 1
    ));
    for fill in fills.iter().skip(1) {
        out.push_str(&fill_xml(fill));
    }
    out.push_str(&format!("</fills><borders count=\"{}\">", borders.len()));
    for border in borders {
        out.push_str(&border_xml(border));
    }
    out.push_str("</borders><cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>");
    out.push_str(&format!("<cellXfs count=\"{}\">", looks.entries.len()));
    for &(look, format) in &looks.entries {
        let xf = table.xf(look).unwrap_or_default();
        out.push_str(&cell_format_xml(xf, format));
    }
    out.push_str("</cellXfs><cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>");
    out
}

/// The `fills` index of a table fill: fill 0 is `none`, and table fill `k >= 1`
/// follows `gray125`.
fn fill_id(table_fill: u32) -> u32 {
    match table_fill {
        0 => 0,
        k => k + 1,
    }
}

fn cell_format_xml(xf: Xf, format: u32) -> String {
    let number = match format {
        0 => 0,
        format => 164 + format - 1,
    };
    let mut attributes = format!(
        "numFmtId=\"{number}\" fontId=\"{}\" fillId=\"{}\" borderId=\"{}\" xfId=\"0\"",
        xf.font,
        fill_id(xf.fill),
        xf.border
    );
    if number != 0 {
        attributes.push_str(" applyNumberFormat=\"1\"");
    }
    if xf.font != 0 {
        attributes.push_str(" applyFont=\"1\"");
    }
    if xf.fill != 0 {
        attributes.push_str(" applyFill=\"1\"");
    }
    if xf.border != 0 {
        attributes.push_str(" applyBorder=\"1\"");
    }
    match alignment_xml(xf.align) {
        Some(child) => format!("<xf {attributes} applyAlignment=\"1\">{child}</xf>"),
        None => format!("<xf {attributes}/>"),
    }
}

fn alignment_xml(align: Align) -> Option<String> {
    let mut attributes = String::new();
    let horizontal = match align.horizontal {
        HAlign::General => None,
        HAlign::Left => Some("left"),
        HAlign::Center => Some("center"),
        HAlign::Right => Some("right"),
        HAlign::Fill => Some("fill"),
        HAlign::Justify => Some("justify"),
        HAlign::CenterContinuous => Some("centerContinuous"),
        HAlign::Distributed => Some("distributed"),
    };
    if let Some(name) = horizontal {
        attributes.push_str(&format!(" horizontal=\"{name}\""));
    }
    let vertical = match align.vertical {
        VAlign::Bottom => None,
        VAlign::Top => Some("top"),
        VAlign::Center => Some("center"),
        VAlign::Justify => Some("justify"),
        VAlign::Distributed => Some("distributed"),
    };
    if let Some(name) = vertical {
        attributes.push_str(&format!(" vertical=\"{name}\""));
    }
    if align.wrap {
        attributes.push_str(" wrapText=\"1\"");
    }
    if align.indent > 0 {
        attributes.push_str(&format!(" indent=\"{}\"", align.indent));
    }
    if align.rotation > 0 {
        attributes.push_str(&format!(" textRotation=\"{}\"", align.rotation));
    }
    (!attributes.is_empty()).then(|| format!("<alignment{attributes}/>"))
}

fn font_xml(font: &Font) -> String {
    let mut out = String::from("<font>");
    if font.bold {
        out.push_str("<b/>");
    }
    if font.italic {
        out.push_str("<i/>");
    }
    if font.strike {
        out.push_str("<strike/>");
    }
    match font.underline {
        Underline::None => {}
        Underline::Single => out.push_str("<u/>"),
        Underline::Double => out.push_str("<u val=\"double\"/>"),
    }
    match font.script {
        Script::Baseline => {}
        Script::Superscript => out.push_str("<vertAlign val=\"superscript\"/>"),
        Script::Subscript => out.push_str("<vertAlign val=\"subscript\"/>"),
    }
    if font.size > 0 {
        out.push_str(&format!("<sz val=\"{}\"/>", f64::from(font.size) / 100.0));
    }
    out.push_str(&colour_element("color", font.color));
    if let Some(name) = &font.name {
        out.push_str(&format!("<name val=\"{}\"/>", xml(name)));
    }
    out.push_str("</font>");
    out
}

/// A colour element, or nothing for the automatic colour, which is what a reader
/// assumes when a colour is absent.
///
/// A theme colour is written as a theme reference (`theme` and `tint`) with the RGB
/// it resolved to beside it. ECMA-376 allows all of these attributes together. The
/// writer emits no theme part, so a reader with no theme of its own uses the RGB; a
/// reader with the file's theme resolves the reference. An indexed colour is written
/// as its palette index, which the file's own palette (or the default) resolves.
fn colour_element(tag: &str, color: Color) -> String {
    match color {
        Color::Auto => String::new(),
        Color::Rgb(rgb) => format!(
            "<{tag} rgb=\"FF{:02X}{:02X}{:02X}\"/>",
            rgb[0], rgb[1], rgb[2]
        ),
        Color::Theme { index, tint, rgb } => {
            let tint = match tint {
                0 => String::new(),
                tint => format!(" tint=\"{}\"", f64::from(tint) / 1000.0),
            };
            format!(
                "<{tag} theme=\"{index}\"{tint} rgb=\"FF{:02X}{:02X}{:02X}\"/>",
                rgb[0], rgb[1], rgb[2]
            )
        }
        Color::Indexed(index) => format!("<{tag} indexed=\"{index}\"/>"),
    }
}

fn pattern_name(pattern: u8) -> &'static str {
    match pattern {
        1 => "solid",
        2 => "mediumGray",
        3 => "darkGray",
        4 => "lightGray",
        5 => "darkHorizontal",
        6 => "darkVertical",
        7 => "darkDown",
        8 => "darkUp",
        9 => "darkGrid",
        10 => "darkTrellis",
        11 => "lightHorizontal",
        12 => "lightVertical",
        13 => "lightDown",
        14 => "lightUp",
        15 => "lightGrid",
        16 => "lightTrellis",
        17 => "gray125",
        18 => "gray0625",
        _ => "none",
    }
}

fn fill_xml(fill: &Fill) -> String {
    if fill.pattern == 0 {
        return "<fill><patternFill patternType=\"none\"/></fill>".to_string();
    }
    format!(
        "<fill><patternFill patternType=\"{}\">{}{}</patternFill></fill>",
        pattern_name(fill.pattern),
        colour_element("fgColor", fill.fg),
        colour_element("bgColor", fill.bg)
    )
}

fn border_style_name(style: BorderStyle) -> Option<&'static str> {
    Some(match style {
        BorderStyle::None => return None,
        BorderStyle::Thin => "thin",
        BorderStyle::Medium => "medium",
        BorderStyle::Thick => "thick",
        BorderStyle::Double => "double",
        BorderStyle::Hair => "hair",
        BorderStyle::Dotted => "dotted",
        BorderStyle::Dashed => "dashed",
        BorderStyle::DashDot => "dashDot",
        BorderStyle::DashDotDot => "dashDotDot",
        BorderStyle::MediumDashed => "mediumDashed",
        BorderStyle::MediumDashDot => "mediumDashDot",
        BorderStyle::MediumDashDotDot => "mediumDashDotDot",
        BorderStyle::SlantDashDot => "slantDashDot",
    })
}

fn side_xml(tag: &str, side: Side) -> String {
    let colour = colour_element("color", side.color);
    match border_style_name(side.style) {
        None if colour.is_empty() => format!("<{tag}/>"),
        None => format!("<{tag}>{colour}</{tag}>"),
        Some(name) => format!("<{tag} style=\"{name}\">{colour}</{tag}>"),
    }
}

fn border_xml(border: &Border) -> String {
    format!(
        "<border>{}{}{}{}<diagonal/></border>",
        side_xml("left", border.left),
        side_xml("right", border.right),
        side_xml("top", border.top),
        side_xml("bottom", border.bottom)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::{Cell, CellError, DefinedName, Range, Sheet};

    fn workbook() -> Workbook {
        let mut sheet = Sheet::new("Revenue & Costs");
        sheet.set(Cell::new(0, 0, Value::Text("A, \"quoted\"\nlabel".into())));
        sheet.set(Cell::new(0, 1, Value::Number(12.5)));
        sheet.set(Cell::computed(1, 1, "B1*2", Value::Number(25.0)));
        sheet.set(Cell::new(2, 0, Value::Bool(true)));
        sheet.set(Cell::new(2, 1, Value::Error(CellError::Div0)));
        let mut link = Cell::new(3, 0, Value::Text("Link".into()));
        link.href = Some("https://example.org/?a=1&b=2".into());
        sheet.set(link);
        let mut date = Cell::new(3, 1, Value::Number(46000.0));
        date.number_format = Some("yyyy-mm-dd".into());
        sheet.set(date);
        sheet.hidden_rows = vec![5];
        sheet.hidden_columns = vec![3];
        sheet.column_widths = vec![12.5, 20.0];
        // Row 6 holds no cell, so its height must still produce a row element.
        sheet.row_heights = vec![18.0, 0.0, 0.0, 0.0, 0.0, 30.0, 14.5];
        sheet.frozen = Some((1, 1));
        sheet.merges = vec![Range::parse("A7:B7").unwrap()];
        let mut hidden = Sheet::new("Archive");
        hidden.hidden = true;
        hidden.set(Cell::new(0, 0, Value::Text("kept but hidden".into())));
        Workbook {
            styles: Default::default(),
            sheets: vec![sheet, hidden],
            defined_names: vec![DefinedName {
                name: "Total".into(),
                refers_to: "'Revenue & Costs'!$B$2".into(),
                sheet: None,
            }],
            import_notes: Vec::new(),
            date_1904: false,
        }
    }

    #[test]
    fn xlsx_preserves_typed_cells_formulas_and_workbook_structure() {
        let original = workbook();
        let bytes = xlsx(&original).unwrap();
        let restored = crate::formats::parse_workbook(&bytes, crate::detect::Format::Xlsx)
            .unwrap()
            .0;
        assert_eq!(
            serde_json::to_value(original).unwrap(),
            serde_json::to_value(restored).unwrap()
        );
        if let Ok(path) = std::env::var("IRONDOCUMENTS_EXPORT_FIXTURE") {
            std::fs::write(path, bytes).unwrap();
        }
    }

    #[test]
    fn csv_quotes_fields_and_does_not_expand_unbounded_sparse_grids() {
        let mut book = workbook();
        let output = csv(&book, 0).unwrap();
        assert!(output.starts_with("\"A, \"\"quoted\"\"\nlabel\",12.5\r\n"));
        assert!(!output.contains("B1*2"));
        assert!(csv(&book, 1).is_err());
        book.sheets[0].set(Cell::new(1_000_000, 16_000, Value::Number(1.0)));
        assert!(csv(&book, 0).is_err());
    }

    #[test]
    fn xlsx_refuses_invalid_names_and_nonfinite_cells() {
        let mut book = workbook();
        book.sheets[0].name = "invalid/name".into();
        assert!(xlsx(&book).is_err());
        book.sheets[0].name = "Valid".into();
        book.sheets[0].set(Cell::new(0, 1, Value::Number(f64::NAN)));
        assert!(xlsx(&book).is_err());
    }
}
