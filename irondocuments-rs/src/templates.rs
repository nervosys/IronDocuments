// SPDX-License-Identifier: AGPL-3.0-or-later
//! Agentic document template catalog and instantiation engine.
//!
//! Templates produce native, provenance-bearing ADF documents (prose reports,
//! formula-driven styled workbooks, widescreen slide decks with speaker notes,
//! and multi-section notebooks) with deterministic structure and live,
//! addressable [`TemplateSlot`] coordinates so an agent or person can
//! immediately edit or propose changes via `execute_transaction` /
//! `propose_transaction` without guessing block IDs or cell addresses.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::PdfError;
use crate::adf::AdfWriter;
use crate::adf::oplog::OpId;
use crate::calc;
use crate::cell_style::{
    Align as CellAlign, Border, BorderStyle, Color, Fill, Font, HAlign, Side, Style, VAlign,
};
use crate::command::Revision;
use crate::doc::{
    Align, Block, Cell as TableCell, Inline, List, ListItem, PageSize, Row, Run, Section,
    SectionKind, SemanticDoc, Table, TextStyle,
};
use crate::editing::Editor;
use crate::sheet::{Cell, DefinedName, Sheet, Value as CellValue, Workbook};

/// Maximum UTF-8 byte length accepted for a single template parameter value.
pub const MAX_PARAM_BYTES: usize = 4096;

/// Document family created by a template.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateKind {
    Document,
    Spreadsheet,
    Presentation,
    Notebook,
}

impl TemplateKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TemplateKind::Document => "document",
            TemplateKind::Spreadsheet => "spreadsheet",
            TemplateKind::Presentation => "presentation",
            TemplateKind::Notebook => "notebook",
        }
    }
}

/// Scalar type of a template parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamKind {
    Text,
    Number,
    Date,
    Enum,
}

/// One typed input parameter accepted when instantiating a template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateParam {
    pub name: String,
    pub label: String,
    pub kind: ParamKind,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

/// Machine- and human-readable specification of a built-in template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateSpec {
    pub id: String,
    pub title: String,
    pub kind: TemplateKind,
    pub category: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub params: Vec<TemplateParam>,
    /// Concise guidance telling an autonomous agent how to populate this
    /// template's slots safely through typed transactions or proposals.
    pub agent_guidance: String,
}

/// A live addressable target inside an instantiated template document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateSlot {
    pub name: String,
    /// One of `"block"`, `"cell_range"`, `"slide"`, or `"note_page"`.
    pub kind: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<OpId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slide_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_id: Option<u32>,
}

/// Result of instantiating a template into native ADF bytes plus live editing handles.
#[derive(Debug, Clone, Serialize)]
pub struct InstantiatedTemplate {
    pub template_id: String,
    pub kind: TemplateKind,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<Revision>,
    pub slots: Vec<TemplateSlot>,
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

/// Return all curated built-in templates in deterministic display order.
pub fn list_templates() -> Vec<TemplateSpec> {
    vec![
        exec_brief_spec(),
        tech_spec_spec(),
        meeting_notes_spec(),
        budget_model_spec(),
        kpi_tracker_spec(),
        pitch_deck_spec(),
        research_notebook_spec(),
    ]
}

/// Look up one built-in template specification by its stable identifier.
pub fn get_template(id: &str) -> Option<TemplateSpec> {
    list_templates()
        .into_iter()
        .find(|spec| spec.id.eq_ignore_ascii_case(id.trim()))
}

/// Instantiate a built-in template with typed parameter validation and return
/// valid native ADF bytes together with live `doc_id`, `revision`, and addressable slots.
pub fn instantiate(
    template_id: &str,
    params: &BTreeMap<String, String>,
) -> Result<InstantiatedTemplate, PdfError> {
    let spec = get_template(template_id).ok_or_else(|| {
        let ids: Vec<String> = list_templates().into_iter().map(|t| t.id).collect();
        PdfError::Unsupported(format!(
            "unknown template '{template_id}'; available templates: {}",
            ids.join(", ")
        ))
    })?;

    let resolved = resolve_params(&spec, params)?;

    let (title, bytes, slot_plan) = match spec.id.as_str() {
        "exec_brief" => build_exec_brief(&resolved),
        "tech_spec" => build_tech_spec(&resolved),
        "meeting_notes" => build_meeting_notes(&resolved),
        "budget_model" => build_budget_model(&resolved)?,
        "kpi_tracker" => build_kpi_tracker(&resolved)?,
        "pitch_deck" => build_pitch_deck(&resolved),
        "research_notebook" => build_research_notebook(&resolved)?,
        other => {
            return Err(PdfError::Unsupported(format!(
                "template '{other}' is declared but has no builder"
            )));
        }
    };

    let editor = Editor::open(&bytes, None)?;
    let doc_id = editor.doc_id();
    let revision = editor.revision();
    let slots = bind_live_slots(&editor, slot_plan);

    Ok(InstantiatedTemplate {
        template_id: spec.id,
        kind: spec.kind,
        title,
        doc_id,
        revision,
        slots,
        bytes,
    })
}

fn resolve_params(
    spec: &TemplateSpec,
    provided: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, PdfError> {
    for key in provided.keys() {
        if !spec.params.iter().any(|p| p.name == *key) {
            return Err(PdfError::Unsupported(format!(
                "unknown parameter '{key}' for template '{}'",
                spec.id
            )));
        }
    }

    let mut out = BTreeMap::new();
    for param in &spec.params {
        let raw = provided
            .get(&param.name)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let value = match raw {
            Some(v) => v.to_string(),
            None => match &param.default {
                Some(def) => def.clone(),
                None if param.required => {
                    return Err(PdfError::Unsupported(format!(
                        "template '{}' requires parameter '{}'",
                        spec.id, param.name
                    )));
                }
                None => String::new(),
            },
        };

        if value.len() > MAX_PARAM_BYTES {
            return Err(PdfError::Unsupported(format!(
                "parameter '{}' exceeds the {MAX_PARAM_BYTES}-byte limit",
                param.name
            )));
        }
        if value.chars().any(|c| c.is_control()) {
            return Err(PdfError::Unsupported(format!(
                "parameter '{}' must not contain control characters",
                param.name
            )));
        }

        let canonical = match param.kind {
            ParamKind::Text | ParamKind::Date => value,
            ParamKind::Number => {
                let parsed: f64 = value.parse().map_err(|_| {
                    PdfError::Unsupported(format!(
                        "parameter '{}' must be a finite number, got '{value}'",
                        param.name
                    ))
                })?;
                if !parsed.is_finite() {
                    return Err(PdfError::Unsupported(format!(
                        "parameter '{}' must be a finite number",
                        param.name
                    )));
                }
                value
            }
            ParamKind::Enum => {
                if let Some(matched) = param
                    .options
                    .iter()
                    .find(|opt| opt.eq_ignore_ascii_case(&value))
                {
                    matched.clone()
                } else {
                    return Err(PdfError::Unsupported(format!(
                        "parameter '{}' must be one of [{}], got '{value}'",
                        param.name,
                        param.options.join(", ")
                    )));
                }
            }
        };
        out.insert(param.name.clone(), canonical);
    }
    Ok(out)
}

enum SlotPlan {
    Block {
        name: &'static str,
        description: &'static str,
        section: u32,
        index: usize,
    },
    CellRange {
        name: &'static str,
        description: &'static str,
        sheet: &'static str,
        range: &'static str,
    },
    Slide {
        name: &'static str,
        description: &'static str,
        slide_id: u32,
        block_index: usize,
    },
    NotePage {
        name: &'static str,
        description: &'static str,
        page_id: u32,
        block_index: usize,
    },
}

fn bind_live_slots(editor: &Editor, plans: Vec<SlotPlan>) -> Vec<TemplateSlot> {
    let state = editor.state();
    let sections = state.get("sections").and_then(|v| v.as_array());
    let find_node = |section_idx: u32, block_idx: usize| -> Option<OpId> {
        let sec = sections?
            .iter()
            .find(|s| s.get("section").and_then(|v| v.as_u64()) == Some(u64::from(section_idx)))?;
        let block = sec.get("blocks")?.as_array()?.get(block_idx)?;
        let id_val = block
            .as_array()
            .and_then(|pair| pair.first())
            .or_else(|| block.get("id"))?;
        serde_json::from_value::<OpId>(id_val.clone()).ok()
    };

    plans
        .into_iter()
        .map(|plan| match plan {
            SlotPlan::Block {
                name,
                description,
                section,
                index,
            } => TemplateSlot {
                name: name.into(),
                kind: "block".into(),
                description: description.into(),
                node: find_node(section, index),
                section: Some(section),
                sheet: None,
                range: None,
                slide_id: None,
                page_id: None,
            },
            SlotPlan::CellRange {
                name,
                description,
                sheet,
                range,
            } => TemplateSlot {
                name: name.into(),
                kind: "cell_range".into(),
                description: description.into(),
                node: None,
                section: None,
                sheet: Some(sheet.into()),
                range: Some(range.into()),
                slide_id: None,
                page_id: None,
            },
            SlotPlan::Slide {
                name,
                description,
                slide_id,
                block_index,
            } => TemplateSlot {
                name: name.into(),
                kind: "slide".into(),
                description: description.into(),
                node: find_node(slide_id, block_index),
                section: Some(slide_id),
                sheet: None,
                range: None,
                slide_id: Some(slide_id),
                page_id: None,
            },
            SlotPlan::NotePage {
                name,
                description,
                page_id,
                block_index,
            } => TemplateSlot {
                name: name.into(),
                kind: "note_page".into(),
                description: description.into(),
                node: find_node(page_id, block_index),
                section: Some(page_id),
                sheet: None,
                range: None,
                slide_id: None,
                page_id: Some(page_id),
            },
        })
        .collect()
}

// ============================================================================
// Template specifications
// ============================================================================

fn param_text(name: &str, label: &str, default: Option<&str>, description: &str) -> TemplateParam {
    TemplateParam {
        name: name.into(),
        label: label.into(),
        kind: ParamKind::Text,
        required: default.is_none(),
        default: default.map(str::to_string),
        description: description.into(),
        options: Vec::new(),
    }
}

fn param_date(name: &str, label: &str, default: &str, description: &str) -> TemplateParam {
    TemplateParam {
        name: name.into(),
        label: label.into(),
        kind: ParamKind::Date,
        required: false,
        default: Some(default.into()),
        description: description.into(),
        options: Vec::new(),
    }
}

fn param_number(name: &str, label: &str, default: &str, description: &str) -> TemplateParam {
    TemplateParam {
        name: name.into(),
        label: label.into(),
        kind: ParamKind::Number,
        required: false,
        default: Some(default.into()),
        description: description.into(),
        options: Vec::new(),
    }
}

fn param_enum(
    name: &str,
    label: &str,
    options: &[&str],
    default: &str,
    description: &str,
) -> TemplateParam {
    TemplateParam {
        name: name.into(),
        label: label.into(),
        kind: ParamKind::Enum,
        required: false,
        default: Some(default.into()),
        description: description.into(),
        options: options.iter().map(|s| (*s).to_string()).collect(),
    }
}

fn exec_brief_spec() -> TemplateSpec {
    TemplateSpec {
        id: "exec_brief".into(),
        title: "Executive Brief".into(),
        kind: TemplateKind::Document,
        category: "Strategy & Leadership".into(),
        summary: "One-page decision brief with executive summary, context, KPI summary table, recommendation, and action checklist.".into(),
        tags: vec!["brief".into(), "executive".into(), "report".into(), "prose".into()],
        params: vec![
            param_text("title", "Document Title", Some("Q2 Strategic Initiative Brief"), "Headline shown at the top of the brief."),
            param_text("author", "Author", Some("Strategy Team"), "Person or team authoring the brief."),
            param_date("date", "Date", "2026-04-01", "Brief publication or review date (YYYY-MM-DD)."),
            param_enum(
                "audience",
                "Audience",
                &["Board", "Leadership", "Engineering", "Customers"],
                "Leadership",
                "Primary stakeholder audience for tone and depth.",
            ),
        ],
        agent_guidance: "Replace the placeholder paragraphs in `executive_summary`, `context`, and `recommendation`, populate `key_metrics` table rows with cited data, and propose changes via `propose_transaction` with rationale.".into(),
    }
}

fn tech_spec_spec() -> TemplateSpec {
    TemplateSpec {
        id: "tech_spec".into(),
        title: "Technical Design Spec".into(),
        kind: TemplateKind::Document,
        category: "Engineering".into(),
        summary: "Structured RFC / engineering design document with goals, architecture, API schema block, risk matrix, and rollout checklist.".into(),
        tags: vec!["rfc".into(), "engineering".into(), "architecture".into(), "prose".into()],
        params: vec![
            param_text("title", "Spec Title", Some("Distributed Sync Engine v2"), "Title of the technical design document."),
            param_text("owner", "Design Owner", Some("Platform Engineering"), "Directly responsible engineer or team."),
            param_enum(
                "status",
                "Lifecycle Status",
                &["Draft", "In Review", "Approved"],
                "Draft",
                "Current RFC review state.",
            ),
            param_date("date", "Last Updated", "2026-04-01", "Last modification date (YYYY-MM-DD)."),
        ],
        agent_guidance: "Populate `problem_statement`, `architecture`, and `api_schema` blocks by node ID, refine `risk_matrix` mitigations, and link evidence citations.".into(),
    }
}

fn meeting_notes_spec() -> TemplateSpec {
    TemplateSpec {
        id: "meeting_notes".into(),
        title: "Meeting Notes & Decisions".into(),
        kind: TemplateKind::Document,
        category: "Operations".into(),
        summary: "Structured meeting minutes with agenda, key discussion points, decision log table, and assignable action-item checkboxes.".into(),
        tags: vec!["meeting".into(), "minutes".into(), "decisions".into(), "prose".into()],
        params: vec![
            param_text("title", "Meeting Title", Some("Weekly Product & Engineering Sync"), "Meeting name."),
            param_date("date", "Meeting Date", "2026-04-01", "Session date (YYYY-MM-DD)."),
            param_text("facilitator", "Facilitator", Some("Product Lead"), "Person facilitating the session."),
            param_text("attendees", "Attendees", Some("Engineering, Product, Design"), "Comma-separated attendees or groups."),
        ],
        agent_guidance: "Append discussion notes under `discussion`, record concrete decisions in `decisions_table`, and convert follow-ups into checked/unchecked items in `action_items`.".into(),
    }
}

fn budget_model_spec() -> TemplateSpec {
    TemplateSpec {
        id: "budget_model".into(),
        title: "Quarterly Operating Budget".into(),
        kind: TemplateKind::Spreadsheet,
        category: "Finance & Modeling".into(),
        summary: "Two-sheet styled financial workbook with live cross-sheet formulas, defined names, currency/percent formats, and frozen headers.".into(),
        tags: vec!["finance".into(), "budget".into(), "formulas".into(), "spreadsheet".into()],
        params: vec![
            param_text("title", "Workbook Title", Some("FY2026 Operating Budget"), "Title stored in workbook metadata."),
            param_text("fiscal_year", "Fiscal Year", Some("FY2026"), "Fiscal year label shown in header."),
            param_enum("currency", "Currency", &["USD", "EUR", "GBP"], "USD", "Display currency symbol applied to monetary cells."),
            param_number("headcount", "Starting Headcount", "12", "Initial team headcount driving Payroll formulas on Assumptions!B3."),
        ],
        agent_guidance: "Adjust driver assumptions in `assumptions_inputs` (`Assumptions!B3:B6`) or quarterly line items in `line_items` (`Summary!B5:E9`) via `set_cell`, then run `recalculate` so cross-sheet totals stay exact.".into(),
    }
}

fn kpi_tracker_spec() -> TemplateSpec {
    TemplateSpec {
        id: "kpi_tracker".into(),
        title: "Weekly KPI & OKR Tracker".into(),
        kind: TemplateKind::Spreadsheet,
        category: "Operations & Analytics".into(),
        summary: "Styled KPI scorecard with live Variance, Attainment %, conditional Status formulas, and summary rollups using AVERAGE and COUNTIF.".into(),
        tags: vec!["kpi".into(), "okr".into(), "analytics".into(), "spreadsheet".into()],
        params: vec![
            param_text("title", "Tracker Title", Some("Q2 Operational KPI Scorecard"), "Scorecard title."),
            param_text("quarter", "Quarter", Some("Q2 2026"), "Reporting period label."),
            param_text("owner", "Program Owner", Some("Operations"), "Accountable scorecard owner."),
        ],
        agent_guidance: "Update `kpi_actuals` (`Dashboard!D3:D7`) or targets in `kpi_targets` (`Dashboard!C3:C7`) with `set_cell`; Variance, Attainment %, and Status columns recompute automatically.".into(),
    }
}

fn pitch_deck_spec() -> TemplateSpec {
    TemplateSpec {
        id: "pitch_deck".into(),
        title: "Strategy & Pitch Deck".into(),
        kind: TemplateKind::Presentation,
        category: "Presentations".into(),
        summary: "Five-slide 16:9 widescreen presentation with title slide, problem/solution narrative, execution roadmap, ask slide, and speaker notes.".into(),
        tags: vec!["slides".into(), "pitch".into(), "deck".into(), "presentation".into()],
        params: vec![
            param_text("title", "Deck Title", Some("Product Vision & Strategy"), "Main presentation headline."),
            param_text("presenter", "Presenter", Some("Leadership Team"), "Presenter name or role."),
            param_date("date", "Presentation Date", "2026-04-01", "Date displayed on the cover slide."),
            param_text("company", "Organization", Some("Acme Corp"), "Company or team name."),
        ],
        agent_guidance: "Edit individual slides by targeting their `slide_id` block nodes or update presenter commentary with `set_slide_notes`; add extra slides via `add_slide`.".into(),
    }
}

fn research_notebook_spec() -> TemplateSpec {
    TemplateSpec {
        id: "research_notebook".into(),
        title: "Research & Project Notebook".into(),
        kind: TemplateKind::Notebook,
        category: "Knowledge & Research".into(),
        summary: "Three-section native notebook (Overview, Research, Decisions) with charter page, evidence table, interactive task checklist, and decision log.".into(),
        tags: vec!["notebook".into(), "research".into(), "tasks".into(), "knowledge".into()],
        params: vec![
            param_text("title", "Notebook Title", Some("Applied AI Research Notebook"), "Notebook document title."),
            param_text("lead", "Research Lead", Some("Research Team"), "Primary investigator or project lead."),
            param_text("topic", "Focus Topic", Some("Document Intelligence"), "Core subject area for this workspace."),
        ],
        agent_guidance: "Add pages or sections via `edit_notebook`, toggle checklist items with `set_note_task`, and insert cited findings into `evidence_findings` (`page_id: 3`).".into(),
    }
}

// ============================================================================
// Prose & Slide helpers
// ============================================================================

fn bold_label_para(label: &str, value: &str) -> Block {
    Block::Paragraph {
        content: vec![
            Inline::Run(Run::styled(
                format!("{label}: "),
                TextStyle {
                    bold: true,
                    ..TextStyle::default()
                },
            )),
            Inline::Run(Run::plain(value)),
        ],
        align: Align::Left,
        indent: 0.0,
    }
}

fn bullet_list(items: &[&str]) -> Block {
    Block::List(List {
        ordered: false,
        start: 1,
        items: items
            .iter()
            .map(|text| ListItem {
                blocks: vec![Block::paragraph(*text)],
                checked: None,
            })
            .collect(),
    })
}

fn task_list(items: &[(bool, &str)]) -> Block {
    Block::List(List {
        ordered: false,
        start: 1,
        items: items
            .iter()
            .map(|(checked, text)| ListItem {
                blocks: vec![Block::paragraph(*text)],
                checked: Some(*checked),
            })
            .collect(),
    })
}

fn simple_table(headers: &[&str], rows: &[&[&str]]) -> Block {
    let mut table_rows = Vec::with_capacity(rows.len() + 1);
    table_rows.push(Row {
        cells: headers.iter().map(|h| TableCell::text(*h)).collect(),
    });
    for row in rows {
        table_rows.push(Row {
            cells: row.iter().map(|c| TableCell::text(*c)).collect(),
        });
    }
    Block::Table(Table {
        caption: None,
        header_rows: 1,
        rows: table_rows,
        column_widths: Vec::new(),
    })
}

fn write_prose_adf(doc: &SemanticDoc, template_id: &str) -> Vec<u8> {
    let mut writer = AdfWriter::new();
    let source_id = writer.intern_source(&format!("template:{template_id}"));
    for (s_idx, section) in doc.sections.iter().enumerate() {
        for (b_idx, block) in section.blocks.iter().enumerate() {
            let mut text = String::new();
            crate::doc::block_text_into(block, &mut text);
            if !text.trim().is_empty() {
                writer.add_provenance(crate::adf::provenance::Provenance {
                    section: s_idx as u32,
                    block: b_idx as u32,
                    source: source_id,
                    page: 0,
                    bbox: [0.0; 4],
                    hash: crate::adf::provenance::Provenance::hash_text(text.trim()),
                });
            }
        }
    }
    writer.write(doc, "adf")
}

// ============================================================================
// Builders
// ============================================================================

fn build_exec_brief(p: &BTreeMap<String, String>) -> (String, Vec<u8>, Vec<SlotPlan>) {
    let title = p["title"].clone();
    let author = &p["author"];
    let date = &p["date"];
    let audience = &p["audience"];

    let blocks = vec![
        Block::heading(1, &title),
        bold_label_para(
            "Prepared by",
            &format!("{author}  |  Date: {date}  |  Audience: {audience}"),
        ),
        Block::heading(2, "Executive Summary"),
        Block::paragraph(
            "Summarize the decision required, expected impact, and timeline in 2–3 crisp sentences.",
        ),
        Block::heading(2, "Situation & Context"),
        Block::paragraph(
            "Outline the verified facts, baseline performance, and strategic trigger behind this proposal.",
        ),
        Block::heading(2, "Key Metrics"),
        simple_table(
            &["Metric", "Current Baseline", "Target (90 Days)"],
            &[
                &["Primary KPI", "TBD", "TBD"],
                &["Operating Cost", "TBD", "TBD"],
                &["Customer Impact", "TBD", "TBD"],
            ],
        ),
        Block::heading(2, "Recommendation"),
        Block::paragraph(
            "State the recommended option clearly, including trade-offs and alternatives considered.",
        ),
        Block::heading(2, "Next Steps"),
        bullet_list(&[
            "Confirm sponsor sign-off and budget envelope",
            "Assign execution owners and milestone review dates",
            "Publish follow-up status brief after Week 2 checkpoint",
        ]),
    ];

    let doc = SemanticDoc {
        title: Some(title.clone()),
        author: Some(author.clone()),
        created: Some(date.clone()),
        sections: vec![Section {
            kind: SectionKind::Flow,
            blocks,
            ..Section::default()
        }],
        ..SemanticDoc::default()
    };

    let slots = vec![
        SlotPlan::Block {
            name: "executive_summary",
            description: "Executive summary narrative block.",
            section: 0,
            index: 3,
        },
        SlotPlan::Block {
            name: "context",
            description: "Situation and background context paragraph.",
            section: 0,
            index: 5,
        },
        SlotPlan::Block {
            name: "key_metrics",
            description: "Baseline vs. target metrics table.",
            section: 0,
            index: 7,
        },
        SlotPlan::Block {
            name: "recommendation",
            description: "Decision recommendation paragraph.",
            section: 0,
            index: 9,
        },
        SlotPlan::Block {
            name: "next_steps",
            description: "Action checklist for execution sign-off.",
            section: 0,
            index: 11,
        },
    ];

    (title, write_prose_adf(&doc, "exec_brief"), slots)
}

fn build_tech_spec(p: &BTreeMap<String, String>) -> (String, Vec<u8>, Vec<SlotPlan>) {
    let title = p["title"].clone();
    let owner = &p["owner"];
    let status = &p["status"];
    let date = &p["date"];

    let blocks = vec![
        Block::heading(1, &title),
        bold_label_para(
            "Status",
            &format!("{status}  |  Owner: {owner}  |  Updated: {date}"),
        ),
        Block::heading(2, "Problem Statement"),
        Block::paragraph(
            "Describe the user or system limitation, quantified symptoms, and why solving it now matters.",
        ),
        Block::heading(2, "Goals & Non-Goals"),
        bullet_list(&[
            "Goal: Deliver deterministic, verifiable behavior with measurable latency bounds.",
            "Goal: Preserve backward compatibility with existing storage formats.",
            "Non-Goal: Re-architect unrelated subsystems outside this RFC scope.",
        ]),
        Block::heading(2, "Proposed Architecture"),
        Block::paragraph(
            "Detail component boundaries, state invariants, concurrency model, and failure recovery.",
        ),
        Block::heading(2, "API & Data Model"),
        Block::Code {
            language: Some("json".into()),
            text: "{\n  \"schema\": 1,\n  \"operation\": \"example\",\n  \"idempotency_key\": \"uuid-v4\"\n}".into(),
        },
        Block::heading(2, "Security & Operational Risks"),
        simple_table(
            &["Risk", "Severity", "Mitigation"],
            &[
                &["Untrusted input payload", "High", "Strict schema validation & bounded limits"],
                &["Concurrent write conflict", "Medium", "Optimistic revision token guard"],
            ],
        ),
        Block::heading(2, "Rollout Plan"),
        bullet_list(&[
            "Land unit, property, and cross-surface integration tests",
            "Enable behind feature flag in staging and inspect telemetry",
            "Gradual production rollout with automated rollback trigger",
        ]),
    ];

    let doc = SemanticDoc {
        title: Some(title.clone()),
        author: Some(owner.clone()),
        created: Some(date.clone()),
        sections: vec![Section {
            kind: SectionKind::Flow,
            blocks,
            ..Section::default()
        }],
        ..SemanticDoc::default()
    };

    let slots = vec![
        SlotPlan::Block {
            name: "problem_statement",
            description: "Problem statement narrative.",
            section: 0,
            index: 3,
        },
        SlotPlan::Block {
            name: "goals",
            description: "Goals and non-goals bullet list.",
            section: 0,
            index: 5,
        },
        SlotPlan::Block {
            name: "architecture",
            description: "Proposed architecture section body.",
            section: 0,
            index: 7,
        },
        SlotPlan::Block {
            name: "api_schema",
            description: "API or wire schema code block.",
            section: 0,
            index: 9,
        },
        SlotPlan::Block {
            name: "risk_matrix",
            description: "Security and operational risk table.",
            section: 0,
            index: 11,
        },
        SlotPlan::Block {
            name: "rollout_plan",
            description: "Rollout checklist.",
            section: 0,
            index: 13,
        },
    ];

    (title, write_prose_adf(&doc, "tech_spec"), slots)
}

fn build_meeting_notes(p: &BTreeMap<String, String>) -> (String, Vec<u8>, Vec<SlotPlan>) {
    let title = p["title"].clone();
    let date = &p["date"];
    let facilitator = &p["facilitator"];
    let attendees = &p["attendees"];

    let blocks = vec![
        Block::heading(1, &title),
        bold_label_para(
            "Session Details",
            &format!("Date: {date}  |  Facilitator: {facilitator}  |  Attendees: {attendees}"),
        ),
        Block::heading(2, "Agenda"),
        bullet_list(&[
            "Review milestone progress and blockers",
            "Align on upcoming deliverable priorities",
            "Confirm owners and deadlines for open actions",
        ]),
        Block::heading(2, "Key Discussion Points"),
        Block::paragraph("Capture concise discussion highlights and open trade-offs here."),
        Block::heading(2, "Decisions Made"),
        simple_table(
            &["Decision", "Owner", "Rationale"],
            &[&[
                "Confirm scope freeze for current sprint",
                facilitator.as_str(),
                "Protects release verification window",
            ]],
        ),
        Block::heading(2, "Action Items"),
        task_list(&[
            (false, "Circulate meeting summary and verify owners"),
            (false, "Update project tracker with confirmed target dates"),
        ]),
    ];

    let doc = SemanticDoc {
        title: Some(title.clone()),
        author: Some(facilitator.clone()),
        created: Some(date.clone()),
        sections: vec![Section {
            kind: SectionKind::Flow,
            blocks,
            ..Section::default()
        }],
        ..SemanticDoc::default()
    };

    let slots = vec![
        SlotPlan::Block {
            name: "agenda",
            description: "Meeting agenda items.",
            section: 0,
            index: 3,
        },
        SlotPlan::Block {
            name: "discussion",
            description: "Key discussion notes paragraph.",
            section: 0,
            index: 5,
        },
        SlotPlan::Block {
            name: "decisions_table",
            description: "Recorded decisions table.",
            section: 0,
            index: 7,
        },
        SlotPlan::Block {
            name: "action_items",
            description: "Follow-up task list.",
            section: 0,
            index: 9,
        },
    ];

    (title, write_prose_adf(&doc, "meeting_notes"), slots)
}

fn currency_format(currency: &str) -> &'static str {
    match currency {
        "EUR" => "€#,##0",
        "GBP" => "£#,##0",
        _ => "$#,##0",
    }
}

fn build_budget_model(
    p: &BTreeMap<String, String>,
) -> Result<(String, Vec<u8>, Vec<SlotPlan>), PdfError> {
    let title = p["title"].clone();
    let fiscal_year = &p["fiscal_year"];
    let currency = &p["currency"];
    let headcount: f64 = p["headcount"].parse().unwrap_or(12.0);
    let curr_fmt = currency_format(currency);

    let mut wb = Workbook::default();
    let title_style = wb
        .styles
        .intern(&Style {
            font: Font {
                bold: true,
                size: 1400,
                color: Color::Rgb([0xFF, 0xFF, 0xFF]),
                ..Font::default()
            },
            fill: Fill {
                pattern: 1,
                fg: Color::Rgb([0x1E, 0x3A, 0x5F]),
                bg: Color::Auto,
            },
            align: CellAlign {
                vertical: VAlign::Center,
                ..CellAlign::default()
            },
            ..Style::default()
        })
        .map_err(|e| PdfError::ExportError(e.to_string()))?;

    let header_style = wb
        .styles
        .intern(&Style {
            font: Font {
                bold: true,
                size: 1050,
                color: Color::Rgb([0x1E, 0x29, 0x3B]),
                ..Font::default()
            },
            fill: Fill {
                pattern: 1,
                fg: Color::Rgb([0xE2, 0xE8, 0xF0]),
                bg: Color::Auto,
            },
            border: Border {
                bottom: Side {
                    style: BorderStyle::Medium,
                    color: Color::Rgb([0x94, 0xA3, 0xB8]),
                },
                ..Border::default()
            },
            align: CellAlign {
                horizontal: HAlign::Center,
                vertical: VAlign::Center,
                ..CellAlign::default()
            },
        })
        .map_err(|e| PdfError::ExportError(e.to_string()))?;

    let total_style = wb
        .styles
        .intern(&Style {
            font: Font {
                bold: true,
                size: 1050,
                color: Color::Rgb([0x0F, 0x17, 0x2A]),
                ..Font::default()
            },
            fill: Fill {
                pattern: 1,
                fg: Color::Rgb([0xEB, 0xF2, 0xFF]),
                bg: Color::Auto,
            },
            border: Border {
                top: Side {
                    style: BorderStyle::Thin,
                    color: Color::Rgb([0x64, 0x74, 0x8B]),
                },
                bottom: Side {
                    style: BorderStyle::Double,
                    color: Color::Rgb([0x1E, 0x3A, 0x5F]),
                },
                ..Border::default()
            },
            ..Style::default()
        })
        .map_err(|e| PdfError::ExportError(e.to_string()))?;

    // Sheet 0: Summary
    let mut summary = Sheet::new("Summary");
    summary.frozen = Some((4, 0));
    summary.column_widths = vec![26.0, 14.0, 14.0, 14.0, 14.0, 16.0, 12.0];
    summary.row_heights = vec![26.0, 18.0, 10.0, 22.0];

    let mut banner = Cell::new(
        0,
        0,
        CellValue::Text(format!("{title} ({fiscal_year} - {currency})")),
    );
    banner.style = title_style;
    summary.set(banner);
    for c in 1..=6 {
        let mut s_cell = Cell::new(0, c, CellValue::Empty);
        s_cell.style = title_style;
        summary.set(s_cell);
    }
    summary.set(Cell::new(
        1,
        0,
        CellValue::Text(
            "Cross-sheet model: edit inputs on Assumptions or quarterly line items below.".into(),
        ),
    ));

    let headers = ["Category", "Q1", "Q2", "Q3", "Q4", "FY Total", "% of Total"];
    for (c, label) in headers.iter().enumerate() {
        let mut cell = Cell::new(3, c as u32, CellValue::Text((*label).into()));
        cell.style = header_style;
        summary.set(cell);
    }

    // Row 4 (A5): Payroll driven from Assumptions!B3 * Assumptions!B4 with GrowthRate
    summary.set(Cell::new(
        4,
        0,
        CellValue::Text("Payroll & Benefits".into()),
    ));
    let payroll_formulas = [
        "Assumptions!B3*Assumptions!B4",
        "B5*(1+GrowthRate)",
        "C5*(1+GrowthRate)",
        "D5*(1+GrowthRate)",
    ];
    for (idx, expr) in payroll_formulas.iter().enumerate() {
        let mut cell = Cell::computed(4, (idx + 1) as u32, *expr, CellValue::Number(0.0));
        cell.number_format = Some(curr_fmt.into());
        summary.set(cell);
    }

    let fixed_rows: [(&str, [f64; 4]); 4] = [
        (
            "Cloud & Infrastructure",
            [24000.0, 26500.0, 29000.0, 31500.0],
        ),
        ("Software & Tooling", [8500.0, 9000.0, 9200.0, 9600.0]),
        ("Marketing & Events", [18000.0, 22000.0, 20000.0, 28000.0]),
        ("Operations & Legal", [11000.0, 11000.0, 12500.0, 12500.0]),
    ];
    for (offset, (label, vals)) in fixed_rows.iter().enumerate() {
        let row = (5 + offset) as u32;
        summary.set(Cell::new(row, 0, CellValue::Text((*label).into())));
        for (q, val) in vals.iter().enumerate() {
            let mut cell = Cell::new(row, (q + 1) as u32, CellValue::Number(*val));
            cell.number_format = Some(curr_fmt.into());
            summary.set(cell);
        }
    }

    // FY Total & % of Total for rows 4..=8 (A5:A9)
    for row in 4..=8u32 {
        let excel_row = row + 1;
        let mut fy = Cell::computed(
            row,
            5,
            format!("SUM(B{excel_row}:E{excel_row})"),
            CellValue::Number(0.0),
        );
        fy.number_format = Some(curr_fmt.into());
        summary.set(fy);

        let mut pct = Cell::computed(
            row,
            6,
            format!("IF($F$10=0,0,F{excel_row}/$F$10)"),
            CellValue::Number(0.0),
        );
        pct.number_format = Some("0.0%".into());
        summary.set(pct);
    }

    // Row 9 (row 10 in Excel): Total Operating Expense
    let mut tot_lbl = Cell::new(9, 0, CellValue::Text("Total Operating Expense".into()));
    tot_lbl.style = total_style;
    summary.set(tot_lbl);
    for (col_idx, col_let) in [(1u32, "B"), (2, "C"), (3, "D"), (4, "E"), (5, "F")] {
        let mut cell = Cell::computed(
            9,
            col_idx,
            format!("SUM({col_let}5:{col_let}9)"),
            CellValue::Number(0.0),
        );
        cell.number_format = Some(curr_fmt.into());
        cell.style = total_style;
        summary.set(cell);
    }
    let mut tot_pct = Cell::computed(9, 6, "SUM(G5:G9)", CellValue::Number(1.0));
    tot_pct.number_format = Some("0.0%".into());
    tot_pct.style = total_style;
    summary.set(tot_pct);

    // Sheet 1: Assumptions
    let mut assumptions = Sheet::new("Assumptions");
    assumptions.frozen = Some((2, 0));
    assumptions.column_widths = vec![28.0, 16.0, 38.0];
    let mut a_head = Cell::new(0, 0, CellValue::Text("Model Drivers & Assumptions".into()));
    a_head.style = title_style;
    assumptions.set(a_head);
    for c in 1..=2 {
        let mut fill = Cell::new(0, c, CellValue::Empty);
        fill.style = title_style;
        assumptions.set(fill);
    }
    for (c, lbl) in ["Driver", "Value", "Notes"].iter().enumerate() {
        let mut h = Cell::new(1, c as u32, CellValue::Text((*lbl).into()));
        h.style = header_style;
        assumptions.set(h);
    }

    assumptions.set(Cell::new(
        2,
        0,
        CellValue::Text("Starting Headcount".into()),
    ));
    let mut hc = Cell::new(2, 1, CellValue::Number(headcount));
    hc.number_format = Some("#,##0".into());
    assumptions.set(hc);
    assumptions.set(Cell::new(
        2,
        2,
        CellValue::Text("Referenced by Summary!B5".into()),
    ));

    assumptions.set(Cell::new(
        3,
        0,
        CellValue::Text("Avg Quarterly Comp / FTE".into()),
    ));
    let mut comp = Cell::new(3, 1, CellValue::Number(32000.0));
    comp.number_format = Some(curr_fmt.into());
    assumptions.set(comp);
    assumptions.set(Cell::new(
        3,
        2,
        CellValue::Text("Fully loaded quarterly compensation".into()),
    ));

    assumptions.set(Cell::new(
        4,
        0,
        CellValue::Text("Quarterly Payroll Growth".into()),
    ));
    let mut gr = Cell::new(4, 1, CellValue::Number(0.04));
    gr.number_format = Some("0.0%".into());
    assumptions.set(gr);
    assumptions.set(Cell::new(
        4,
        2,
        CellValue::Text("Named range: GrowthRate".into()),
    ));

    assumptions.set(Cell::new(
        5,
        0,
        CellValue::Text("Effective Tax Rate".into()),
    ));
    let mut tx = Cell::new(5, 1, CellValue::Number(0.21));
    tx.number_format = Some("0.0%".into());
    assumptions.set(tx);
    assumptions.set(Cell::new(
        5,
        2,
        CellValue::Text("Named range: TaxRate".into()),
    ));

    wb.sheets = vec![summary, assumptions];
    wb.defined_names = vec![
        DefinedName {
            name: "GrowthRate".into(),
            refers_to: "Assumptions!$B$5".into(),
            sheet: None,
        },
        DefinedName {
            name: "TaxRate".into(),
            refers_to: "Assumptions!$B$6".into(),
            sheet: None,
        },
    ];

    // Pre-calculate all cached values so exports and readers show exact numbers immediately.
    let _ = calc::recalculate(&mut wb);

    let meta = SemanticDoc {
        title: Some(title.clone()),
        ..SemanticDoc::default()
    };
    let bytes = AdfWriter::new().write_workbook(&wb, &meta, "adf");

    let slots = vec![
        SlotPlan::CellRange {
            name: "assumptions_inputs",
            description: "Headcount, average comp, growth rate, and tax rate drivers.",
            sheet: "Assumptions",
            range: "B3:B6",
        },
        SlotPlan::CellRange {
            name: "line_items",
            description: "Quarterly operating budget line items (Q1–Q4).",
            sheet: "Summary",
            range: "A5:E9",
        },
        SlotPlan::CellRange {
            name: "totals_row",
            description: "Computed quarterly and full-year expense totals.",
            sheet: "Summary",
            range: "B10:G10",
        },
    ];

    Ok((title, bytes, slots))
}

fn build_kpi_tracker(
    p: &BTreeMap<String, String>,
) -> Result<(String, Vec<u8>, Vec<SlotPlan>), PdfError> {
    let title = p["title"].clone();
    let quarter = &p["quarter"];
    let owner = &p["owner"];

    let mut wb = Workbook::default();
    let banner_style = wb
        .styles
        .intern(&Style {
            font: Font {
                bold: true,
                size: 1350,
                color: Color::Rgb([0xFF, 0xFF, 0xFF]),
                ..Font::default()
            },
            fill: Fill {
                pattern: 1,
                fg: Color::Rgb([0x0F, 0x4C, 0x81]),
                bg: Color::Auto,
            },
            ..Style::default()
        })
        .map_err(|e| PdfError::ExportError(e.to_string()))?;

    let header_style = wb
        .styles
        .intern(&Style {
            font: Font {
                bold: true,
                size: 1050,
                color: Color::Rgb([0x1E, 0x29, 0x3B]),
                ..Font::default()
            },
            fill: Fill {
                pattern: 1,
                fg: Color::Rgb([0xE2, 0xE8, 0xF0]),
                bg: Color::Auto,
            },
            border: Border {
                bottom: Side {
                    style: BorderStyle::Medium,
                    color: Color::Rgb([0x94, 0xA3, 0xB8]),
                },
                ..Border::default()
            },
            align: CellAlign {
                horizontal: HAlign::Center,
                ..CellAlign::default()
            },
        })
        .map_err(|e| PdfError::ExportError(e.to_string()))?;

    let summary_style = wb
        .styles
        .intern(&Style {
            font: Font {
                bold: true,
                size: 1050,
                ..Font::default()
            },
            fill: Fill {
                pattern: 1,
                fg: Color::Rgb([0xF1, 0xF5, 0xF9]),
                bg: Color::Auto,
            },
            border: Border {
                top: Side {
                    style: BorderStyle::Thin,
                    color: Color::Rgb([0x64, 0x74, 0x8B]),
                },
                ..Border::default()
            },
            ..Style::default()
        })
        .map_err(|e| PdfError::ExportError(e.to_string()))?;

    let mut sheet = Sheet::new("Dashboard");
    sheet.frozen = Some((2, 0));
    sheet.column_widths = vec![28.0, 16.0, 12.0, 12.0, 12.0, 14.0, 14.0];
    sheet.row_heights = vec![24.0, 22.0];

    let mut b0 = Cell::new(
        0,
        0,
        CellValue::Text(format!("{title} — {quarter} (Owner: {owner})")),
    );
    b0.style = banner_style;
    sheet.set(b0);
    for c in 1..=6 {
        let mut fill = Cell::new(0, c, CellValue::Empty);
        fill.style = banner_style;
        sheet.set(fill);
    }

    for (c, lbl) in [
        "KPI Metric",
        "Owner",
        "Target",
        "Actual",
        "Variance",
        "Attainment",
        "Status",
    ]
    .iter()
    .enumerate()
    {
        let mut h = Cell::new(1, c as u32, CellValue::Text((*lbl).into()));
        h.style = header_style;
        sheet.set(h);
    }

    let kpis: [(&str, &str, f64, f64); 5] = [
        ("Weekly Active Teams", "Growth", 500.0, 525.0),
        ("API p95 Latency (score)", "Platform", 99.0, 96.5),
        ("Net Retention Rate (%)", "Customer Success", 115.0, 118.0),
        ("Docs Processed (k)", "Core Engine", 1200.0, 1020.0),
        ("Proposal Review SLA (%)", "Operations", 95.0, 74.0),
    ];

    for (i, (name, kpi_owner, target, actual)) in kpis.iter().enumerate() {
        let row = (2 + i) as u32;
        let er = row + 1;
        sheet.set(Cell::new(row, 0, CellValue::Text((*name).into())));
        sheet.set(Cell::new(row, 1, CellValue::Text((*kpi_owner).into())));
        let mut t = Cell::new(row, 2, CellValue::Number(*target));
        t.number_format = Some("#,##0.0".into());
        sheet.set(t);
        let mut a = Cell::new(row, 3, CellValue::Number(*actual));
        a.number_format = Some("#,##0.0".into());
        sheet.set(a);

        let mut var = Cell::computed(row, 4, format!("D{er}-C{er}"), CellValue::Number(0.0));
        var.number_format = Some("+#,##0.0;-#,##0.0;0.0".into());
        sheet.set(var);

        let mut att = Cell::computed(
            row,
            5,
            format!("IF(C{er}=0,0,D{er}/C{er})"),
            CellValue::Number(0.0),
        );
        att.number_format = Some("0.0%".into());
        sheet.set(att);

        sheet.set(Cell::computed(
            row,
            6,
            format!("IF(F{er}>=1,\"On Track\",IF(F{er}>=0.8,\"At Risk\",\"Off Track\"))"),
            CellValue::Text(String::new()),
        ));
    }

    // Row 8 (Excel row 9): Summary band
    let mut s_lbl = Cell::new(8, 0, CellValue::Text("Scorecard Rollup".into()));
    s_lbl.style = summary_style;
    sheet.set(s_lbl);
    for c in 1..=4 {
        let mut s_empty = Cell::new(8, c, CellValue::Empty);
        s_empty.style = summary_style;
        sheet.set(s_empty);
    }
    let mut avg_att = Cell::computed(8, 5, "AVERAGE(F3:F7)", CellValue::Number(0.0));
    avg_att.number_format = Some("0.0%".into());
    avg_att.style = summary_style;
    sheet.set(avg_att);

    let mut on_track = Cell::computed(8, 6, "COUNTIF(G3:G7,\"On Track\")", CellValue::Number(0.0));
    on_track.number_format = Some("0\" On Track\"".into());
    on_track.style = summary_style;
    sheet.set(on_track);

    wb.sheets = vec![sheet];
    let _ = calc::recalculate(&mut wb);

    let meta = SemanticDoc {
        title: Some(title.clone()),
        author: Some(owner.clone()),
        ..SemanticDoc::default()
    };
    let bytes = AdfWriter::new().write_workbook(&wb, &meta, "adf");

    let slots = vec![
        SlotPlan::CellRange {
            name: "kpi_targets",
            description: "Target values for the five tracked KPIs.",
            sheet: "Dashboard",
            range: "C3:C7",
        },
        SlotPlan::CellRange {
            name: "kpi_actuals",
            description: "Current actual values driving Variance, Attainment, and Status.",
            sheet: "Dashboard",
            range: "D3:D7",
        },
        SlotPlan::CellRange {
            name: "summary_band",
            description: "Average attainment and On Track KPI count.",
            sheet: "Dashboard",
            range: "A9:G9",
        },
    ];

    Ok((title, bytes, slots))
}

fn build_pitch_deck(p: &BTreeMap<String, String>) -> (String, Vec<u8>, Vec<SlotPlan>) {
    let title = p["title"].clone();
    let presenter = &p["presenter"];
    let date = &p["date"];
    let company = &p["company"];

    let slide_size = Some(PageSize {
        width: 960.0,
        height: 540.0,
        margin_left: 56.0,
        margin_right: 56.0,
        margin_top: 44.0,
        margin_bottom: 44.0,
    });

    let sections = vec![
        Section {
            kind: SectionKind::Slide,
            title: Some(title.clone()),
            blocks: vec![
                Block::heading(1, &title),
                Block::paragraph(format!("{company}  |  {presenter}  |  {date}")),
                Block::paragraph(
                    "One-sentence thesis explaining why this initiative creates decisive leverage.",
                ),
            ],
            notes: vec![Block::paragraph(
                "Open with the headline outcome in 30 seconds before diving into the problem.",
            )],
            page_size: slide_size,
        },
        Section {
            kind: SectionKind::Slide,
            title: Some("Problem & Opportunity".into()),
            blocks: vec![
                Block::heading(2, "Problem & Opportunity"),
                bullet_list(&[
                    "Current workflow bottleneck and measurable cost today",
                    "Why existing tools fall short on fidelity, speed, or auditability",
                    "Market or organizational inflection point creating urgency now",
                ]),
            ],
            notes: vec![Block::paragraph(
                "Anchor on one concrete customer or operational example with verifiable numbers.",
            )],
            page_size: slide_size,
        },
        Section {
            kind: SectionKind::Slide,
            title: Some("Proposed Solution".into()),
            blocks: vec![
                Block::heading(2, "Proposed Solution"),
                bullet_list(&[
                    "Core architectural or product capability and how it works",
                    "Defensible differentiation vs. status quo alternatives",
                    "Early proof points, benchmarks, or pilot validation",
                ]),
            ],
            notes: vec![Block::paragraph(
                "Highlight the live demo or benchmark artifact backing these claims.",
            )],
            page_size: slide_size,
        },
        Section {
            kind: SectionKind::Slide,
            title: Some("Execution Roadmap".into()),
            blocks: vec![
                Block::heading(2, "Execution Roadmap"),
                bullet_list(&[
                    "Phase 1 (Weeks 1–4): Core foundation & pilot — 100% deterministic tests",
                    "Phase 2 (Weeks 5–8): Team rollout & telemetry — sub-100 ms p95 UX",
                    "Phase 3 (Weeks 9–12): General availability — target adoption met",
                ]),
            ],
            notes: vec![Block::paragraph(
                "Walk through critical dependencies and the Week 4 go/no-go gate.",
            )],
            page_size: slide_size,
        },
        Section {
            kind: SectionKind::Slide,
            title: Some("Ask & Next Steps".into()),
            blocks: vec![
                Block::heading(2, "Ask & Next Steps"),
                bullet_list(&[
                    "Decision requested today: approve Phase 1 scope and staffing",
                    "Immediate milestone: kick off design review this week",
                    "Next leadership check-in: 30-day progress review",
                ]),
            ],
            notes: vec![Block::paragraph(
                "Pause for questions and confirm explicit decision owners before closing.",
            )],
            page_size: slide_size,
        },
    ];

    let doc = SemanticDoc {
        title: Some(title.clone()),
        author: Some(presenter.clone()),
        created: Some(date.clone()),
        sections,
        ..SemanticDoc::default()
    };

    let slots = vec![
        SlotPlan::Slide {
            name: "slide_cover",
            description: "Cover slide thesis statement.",
            slide_id: 0,
            block_index: 2,
        },
        SlotPlan::Slide {
            name: "slide_problem",
            description: "Problem & opportunity bullet list.",
            slide_id: 1,
            block_index: 1,
        },
        SlotPlan::Slide {
            name: "slide_solution",
            description: "Proposed solution bullet list.",
            slide_id: 2,
            block_index: 1,
        },
        SlotPlan::Slide {
            name: "slide_roadmap",
            description: "Execution roadmap milestones bullet list.",
            slide_id: 3,
            block_index: 1,
        },
        SlotPlan::Slide {
            name: "slide_ask",
            description: "Ask and next steps bullet list.",
            slide_id: 4,
            block_index: 1,
        },
    ];

    (title, write_prose_adf(&doc, "pitch_deck"), slots)
}

fn build_research_notebook(
    p: &BTreeMap<String, String>,
) -> Result<(String, Vec<u8>, Vec<SlotPlan>), PdfError> {
    let title = p["title"].clone();
    let lead = &p["lead"];
    let topic = &p["topic"];

    let doc = SemanticDoc {
        title: Some(title.clone()),
        author: Some(lead.clone()),
        sections: vec![
            Section {
                kind: SectionKind::NotebookSection,
                title: Some("Overview".into()),
                ..Section::default()
            },
            Section {
                kind: SectionKind::Page,
                title: Some("Project Charter".into()),
                blocks: vec![
                    Block::heading(1, &title),
                    bold_label_para("Research Lead", &format!("{lead}  |  Topic: {topic}")),
                    Block::paragraph(
                        "Define core hypotheses, evaluation criteria, and success thresholds for this research track.",
                    ),
                ],
                ..Section::default()
            },
            Section {
                kind: SectionKind::NotebookSection,
                title: Some("Research".into()),
                ..Section::default()
            },
            Section {
                kind: SectionKind::Page,
                title: Some("Evidence & Findings".into()),
                blocks: vec![
                    Block::heading(2, "Verified Evidence Log"),
                    simple_table(
                        &["Source / Doc ID", "Finding", "Confidence"],
                        &[&[
                            "Pending citation",
                            "Record first benchmark or paper takeaway",
                            "Medium",
                        ]],
                    ),
                ],
                ..Section::default()
            },
            Section {
                kind: SectionKind::Page,
                title: Some("Open Questions".into()),
                blocks: vec![
                    Block::heading(2, "Investigation Checklist"),
                    task_list(&[
                        (false, "Collect baseline corpus and verification fixtures"),
                        (false, "Run comparative evaluation across edge cases"),
                        (false, "Synthesize findings into an Executive Brief"),
                    ]),
                ],
                ..Section::default()
            },
            Section {
                kind: SectionKind::NotebookSection,
                title: Some("Decisions".into()),
                ..Section::default()
            },
            Section {
                kind: SectionKind::Page,
                title: Some("Decision Log".into()),
                blocks: vec![
                    Block::heading(2, "Architecture & Research Decisions"),
                    simple_table(
                        &["Date", "Decision", "Rationale"],
                        &[&[
                            "TBD",
                            "Initial experimental methodology",
                            "Ensures reproducible comparisons",
                        ]],
                    ),
                ],
                ..Section::default()
            },
        ],
        ..SemanticDoc::default()
    };

    // Validate notebook hierarchy invariants before writing ADF.
    crate::notebook::Notebook::from_sections(&doc.sections)
        .map_err(|why| PdfError::Unsupported(why.into()))?;

    let slots = vec![
        SlotPlan::NotePage {
            name: "project_charter",
            description: "Overview -> Project Charter summary block.",
            page_id: 1,
            block_index: 2,
        },
        SlotPlan::NotePage {
            name: "evidence_findings",
            description: "Research -> Evidence & Findings table.",
            page_id: 3,
            block_index: 1,
        },
        SlotPlan::NotePage {
            name: "open_questions",
            description: "Research -> Open Questions checklist.",
            page_id: 4,
            block_index: 1,
        },
        SlotPlan::NotePage {
            name: "decision_log",
            description: "Decisions -> Decision Log table.",
            page_id: 6,
            block_index: 1,
        },
    ];

    Ok((title, write_prose_adf(&doc, "research_notebook"), slots))
}
