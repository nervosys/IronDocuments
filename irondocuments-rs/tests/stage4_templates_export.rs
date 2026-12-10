// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stage 4 integration tests: Agentic Template System (library, CLI, MCP)
//! and Structured Export Loss-Preview Contract (`writer::preview_export`).

use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Command, Stdio};

use irondocuments::adf::AdfDoc;
use irondocuments::calc;
use irondocuments::doc::{Block, List, ListItem, SemanticDoc};
use irondocuments::document::Document;
use irondocuments::editing::Editor;
use irondocuments::sheet::{Cell, Sheet, Value, Workbook};
use irondocuments::templates::{self, TemplateKind};
use irondocuments::writer::{self, ExportSeverity};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("irondoc-stage4-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn all_seven_builtin_templates_instantiate_with_live_slots_and_recalculated_models() {
    let catalog = templates::list_templates();
    assert_eq!(catalog.len(), 7, "expected 7 curated templates");

    for spec in &catalog {
        let mut params = BTreeMap::new();
        if spec.id == "budget_model" {
            params.insert("headcount".into(), "15".into());
            params.insert("currency".into(), "EUR".into());
        }
        let created = templates::instantiate(&spec.id, &params)
            .unwrap_or_else(|e| panic!("failed to instantiate {}: {e}", spec.id));
        assert_eq!(created.template_id, spec.id);
        assert_eq!(created.kind, spec.kind);
        assert!(
            created.doc_id.as_deref().is_some_and(|id| id.len() == 32),
            "{} must produce a 32-char hex doc_id",
            spec.id
        );
        assert!(
            !created.slots.is_empty(),
            "{} must expose addressable template slots",
            spec.id
        );
        // Every generated template must pass full ADF verification.
        assert!(
            AdfDoc::open(&created.bytes).is_ok(),
            "{} must be valid native ADF",
            spec.id
        );

        let editor = Editor::open(&created.bytes, None).expect("open template in Editor");
        match spec.kind {
            TemplateKind::Document => {
                assert!(
                    created.slots.iter().all(|slot| slot.node.is_some()),
                    "prose template {} slots must bind to live node IDs",
                    spec.id
                );
                let doc = Document::open(&created.bytes).expect("open prose doc");
                let semantic = doc.semantic_view();
                if spec.id == "exec_brief" || spec.id == "tech_spec" {
                    let docx = writer::docx(&semantic).unwrap_or_else(|e| {
                        panic!("{} should export cleanly to DOCX: {e}", spec.id)
                    });
                    assert!(docx.starts_with(b"PK"));
                }
            }
            TemplateKind::Spreadsheet => {
                let adf = AdfDoc::open(&created.bytes).unwrap();
                let mut wb = adf.workbook().expect("read template workbook");
                let report = calc::recalculate(&mut wb);
                assert!(
                    report.disagreements.is_empty()
                        && report.cycles.is_empty()
                        && report.unparsed.is_empty()
                        && report.unsupported.is_empty(),
                    "{} must pre-calculate cleanly with zero disagreements/errors: {report:?}",
                    spec.id
                );
                if spec.id == "budget_model" {
                    // 15 headcount * 32,000 = 480,000 in Summary!B5 (row 4, col 1)
                    let q1_payroll = wb.sheets[0].cell(4, 1).expect("Summary!B5");
                    assert_eq!(q1_payroll.value, Value::Number(480_000.0));
                    assert_eq!(wb.defined_names.len(), 2);
                }
                if spec.id == "kpi_tracker" {
                    // Dashboard!G9 (row 8, col 6) counts "On Track" KPIs (=2 in defaults)
                    let on_track = wb.sheets[0].cell(8, 6).expect("Dashboard!G9");
                    assert_eq!(on_track.value, Value::Number(2.0));
                }
                let xlsx = writer::xlsx(&wb).expect("template workbook exports to XLSX");
                assert!(xlsx.starts_with(b"PK"));
            }
            TemplateKind::Presentation => {
                let doc = Document::open(&created.bytes).expect("open deck");
                let semantic = doc.semantic_view();
                assert_eq!(semantic.sections.len(), 5);
                assert!(semantic.sections.iter().all(|s| !s.notes.is_empty()));
                let pptx = writer::pptx(&semantic).expect("pitch_deck exports cleanly to PPTX");
                assert!(pptx.starts_with(b"PK"));
            }
            TemplateKind::Notebook => {
                let nb = editor
                    .notebook()
                    .expect("research_notebook must load as a live Notebook");
                assert_eq!(nb.sections.len(), 3);
                assert_eq!(nb.pages().count(), 4);
            }
        }
    }
}

#[test]
fn template_parameter_validation_refuses_bad_inputs() {
    let empty = BTreeMap::new();
    assert!(templates::instantiate("does_not_exist", &empty).is_err());

    let mut bad_key = BTreeMap::new();
    bad_key.insert("unknown_param".into(), "x".into());
    assert!(templates::instantiate("exec_brief", &bad_key).is_err());

    let mut bad_enum = BTreeMap::new();
    bad_enum.insert("currency".into(), "JPY".into());
    assert!(templates::instantiate("budget_model", &bad_enum).is_err());

    let mut bad_num = BTreeMap::new();
    bad_num.insert("headcount".into(), "twelve".into());
    assert!(templates::instantiate("budget_model", &bad_num).is_err());

    let mut bad_ctrl = BTreeMap::new();
    bad_ctrl.insert("title".into(), "Line1\nLine2".into());
    assert!(templates::instantiate("exec_brief", &bad_ctrl).is_err());

    let mut huge = BTreeMap::new();
    huge.insert("title".into(), "x".repeat(templates::MAX_PARAM_BYTES + 1));
    assert!(templates::instantiate("exec_brief", &huge).is_err());
}

#[test]
fn cli_templates_and_new_create_only_and_mcp_parity() {
    let exe = env!("CARGO_BIN_EXE_irondoc");
    let dir = temp_dir("cli-mcp");

    // 1. CLI `templates --format json`
    let list_out = Command::new(exe)
        .args(["templates", "--format", "json"])
        .output()
        .expect("run irondoc templates");
    assert!(list_out.status.success());
    let listed: serde_json::Value = serde_json::from_slice(&list_out.stdout).expect("valid JSON");
    assert_eq!(listed["templates"].as_array().unwrap().len(), 7);

    // 2. CLI `new` creates valid ADF and refuses overwriting an existing file
    let cli_file = dir.join("cli-budget.adf");
    let new_out = Command::new(exe)
        .args([
            "new",
            "--template",
            "budget_model",
            "--output",
            cli_file.to_str().unwrap(),
            "--param",
            "title=FY26 Plan",
            "--param",
            "headcount=20",
        ])
        .output()
        .expect("run irondoc new");
    assert!(
        new_out.status.success(),
        "irondoc new failed: {}",
        String::from_utf8_lossy(&new_out.stderr)
    );
    let created: serde_json::Value = serde_json::from_slice(&new_out.stdout).expect("new JSON");
    assert_eq!(created["template_id"], "budget_model");
    assert_eq!(created["title"], "FY26 Plan");
    assert!(!created["slots"].as_array().unwrap().is_empty());

    let original_bytes = std::fs::read(&cli_file).expect("read created ADF");
    let overwrite_attempt = Command::new(exe)
        .args([
            "new",
            "--template",
            "exec_brief",
            "--output",
            cli_file.to_str().unwrap(),
        ])
        .output()
        .expect("run duplicate irondoc new");
    assert!(
        !overwrite_attempt.status.success(),
        "create-only CLI `new` must refuse existing output file"
    );
    assert_eq!(std::fs::read(&cli_file).unwrap(), original_bytes);

    // 3. MCP `list_templates` and `create_from_template` parity
    let mcp_file = dir.join("mcp-brief.adf");
    let mut child = Command::new(exe)
        .arg("mcp")
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn irondoc mcp");
    {
        let stdin = child.stdin.as_mut().unwrap();
        let reqs = [
            serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "list_templates", "arguments": {} }
            }),
            serde_json::json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {
                    "name": "create_from_template",
                    "arguments": {
                        "template_id": "exec_brief",
                        "output": mcp_file.file_name().unwrap().to_str().unwrap(),
                        "params": { "title": "Board Update", "audience": "Board" }
                    }
                }
            }),
        ];
        for r in &reqs {
            writeln!(stdin, "{r}").unwrap();
        }
    }
    let mcp_out = child.wait_with_output().expect("wait mcp");
    assert!(mcp_out.status.success());
    let lines: Vec<serde_json::Value> = String::from_utf8_lossy(&mcp_out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("mcp json"))
        .collect();
    assert_eq!(lines.len(), 2);

    let mcp_list: serde_json::Value =
        serde_json::from_str(lines[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(mcp_list["templates"], listed["templates"]);

    assert!(
        lines[1]["result"].get("isError").is_none(),
        "MCP create_from_template failed: {}",
        lines[1]
    );
    let mcp_created: serde_json::Value =
        serde_json::from_str(lines[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(mcp_created["template_id"], "exec_brief");
    assert_eq!(mcp_created["title"], "Board Update");
    assert!(mcp_file.exists());
    assert!(AdfDoc::open(&std::fs::read(&mcp_file).unwrap()).is_ok());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn structured_export_preview_reports_exact_document_and_workbook_losses() {
    // 1. Prose with unsupported DOCX blocks (Divider + task list)
    let mut doc = SemanticDoc::new();
    doc.push(Block::heading(1, "Minutes"));
    doc.push(Block::Divider);
    doc.push(Block::List(List {
        ordered: false,
        start: 1,
        items: vec![ListItem {
            blocks: vec![Block::paragraph("Action 1")],
            checked: Some(false),
        }],
    }));

    let docx_preview = writer::preview_export(Some(&doc), None, false, "docx", None);
    assert!(!docx_preview.deliverable);
    assert!(
        docx_preview.losses.iter().any(|l| {
            l.code == "docx_unsupported_block" && l.severity == ExportSeverity::Blocking
        })
    );
    assert!(docx_preview.losses.iter().any(|l| {
        l.code == "docx_task_list_unsupported" && l.severity == ExportSeverity::Blocking
    }));

    let md_preview = writer::preview_export(Some(&doc), None, true, "markdown", None);
    assert!(md_preview.deliverable);
    assert!(
        md_preview
            .losses
            .iter()
            .any(|l| { l.code == "pdf_overlay_dropped" && l.severity == ExportSeverity::Warning })
    );

    let adf_preview = writer::preview_export(Some(&doc), None, true, "adf", None);
    assert!(adf_preview.deliverable);
    assert!(adf_preview.losses.is_empty());

    // 2. Clean prose template is deliverable to DOCX, blocked for PPTX
    let brief = templates::instantiate("exec_brief", &BTreeMap::new()).unwrap();
    let brief_doc = Document::open(&brief.bytes).unwrap();
    let brief_sem = brief_doc.semantic_view();
    assert!(writer::preview_export(Some(&brief_sem), None, false, "docx", None).deliverable);
    let brief_pptx = writer::preview_export(Some(&brief_sem), None, false, "pptx", None);
    assert!(!brief_pptx.deliverable);
    assert!(
        brief_pptx
            .losses
            .iter()
            .any(|l| l.code == "pptx_non_slide_section")
    );

    // 3. Presentation template is deliverable to PPTX
    let deck = templates::instantiate("pitch_deck", &BTreeMap::new()).unwrap();
    let deck_doc = Document::open(&deck.bytes).unwrap();
    let deck_sem = deck_doc.semantic_view();
    assert!(writer::preview_export(Some(&deck_sem), None, false, "pptx", None).deliverable);

    // 4. Multi-sheet workbook with formulas, hidden rows, hidden sheet, and import notes
    let mut s1 = Sheet::new("Data");
    s1.set(Cell::new(0, 0, Value::Number(10.0)));
    s1.set(Cell::computed(0, 1, "A1*2", Value::Number(20.0)));
    s1.hidden_rows = vec![5];
    let mut s2 = Sheet::new("HiddenArchive");
    s2.hidden = true;
    let wb = Workbook {
        sheets: vec![s1, s2],
        import_notes: vec!["Data: 1 conditional-format rule not imported".into()],
        ..Workbook::default()
    };

    let csv_s0 = writer::preview_export(None, Some(&wb), false, "csv", Some(0));
    assert!(csv_s0.deliverable);
    for code in [
        "csv_single_sheet",
        "csv_formulas_flattened",
        "csv_hidden_omitted",
        "import_fidelity_notes",
    ] {
        assert!(
            csv_s0.losses.iter().any(|l| l.code == code),
            "expected CSV loss code '{code}', got: {:?}",
            csv_s0.losses
        );
    }

    let csv_hidden = writer::preview_export(None, Some(&wb), false, "csv", Some(1));
    assert!(!csv_hidden.deliverable);
    assert!(csv_hidden.losses.iter().any(|l| l.code == "hidden_sheet"));

    let xlsx_preview = writer::preview_export(None, Some(&wb), false, "xlsx", None);
    assert!(xlsx_preview.deliverable);
    assert!(
        xlsx_preview
            .losses
            .iter()
            .any(|l| l.code == "import_fidelity_notes" && l.severity == ExportSeverity::Warning)
    );
}
