// SPDX-License-Identifier: AGPL-3.0-or-later
//! Fidelity gate on spreadsheets that someone else authored.
//!
//! Every workbook in `IRON_REAL_DIR` (Excel, LibreOffice or Google Sheets files,
//! not files this crate wrote) goes through the whole spreadsheet path: import,
//! a recalculation on a copy compared against the values the producer cached,
//! export to xlsx and ods with the export reopened and compared cell by cell,
//! and one structural edit saved as ADF and reloaded.
//!
//! The corpus is not in the repository, so the test is ignored by default:
//!
//! ```text
//! IRON_REAL_DIR=<dir> cargo test --test real_workbooks -- --ignored --nocapture
//! ```
//!
//! It asserts nothing about individual files. A refusal, a disagreement or a
//! lossy export is the finding, and the printed report is where it is recorded.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use irondocuments::agent_ops;
use irondocuments::calc;
use irondocuments::command::{Command, EditAuthority, Transaction};
use irondocuments::container::zip::ZipArchive;
use irondocuments::document::Document;
use irondocuments::editing::{self, Editor};
use irondocuments::sheet::{Cell, Value, Workbook};
use irondocuments::sheet_edit::{Axis, Structure};

/// One difference between two workbooks: its kind, and what differed.
type Diff = (&'static str, String);

/// The outcome of one export: the differences found, or why the trip failed.
type RoundTrip = Result<Vec<Diff>, String>;

/// What happened to one file, in the order the stages ran.
#[derive(Default)]
struct FileReport {
    name: String,
    producer: String,
    /// Why the file was refused, verbatim; `None` when it was imported.
    refusal: Option<String>,
    sheets: usize,
    cells: usize,
    formulas: usize,
    disagreements: Vec<String>,
    /// Function name per formula that calls an unimplemented function.
    unsupported: Vec<String>,
    unparsed: Vec<String>,
    cycles: usize,
    /// Per export format: the differences found, or why the round trip failed.
    round_trip: Vec<(&'static str, RoundTrip)>,
    edit: String,
}

fn main_dir() -> Option<PathBuf> {
    std::env::var_os("IRON_REAL_DIR").map(PathBuf::from)
}

/// Text between `<tag>` and `</tag>`, the first occurrence.
fn tag_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&format!("</{tag}>"))? + start;
    Some(xml[start..end].trim().to_string())
}

/// The application that wrote the file, from its own metadata.
fn producer(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
        return "BIFF (binary .xls)".into();
    }
    let Ok(zip) = ZipArchive::open(bytes) else {
        return "-".into();
    };
    if let Ok(xml) = zip.read_to_string("docProps/app.xml")
        && let Some(app) = tag_text(&xml, "Application")
    {
        return app;
    }
    if let Ok(xml) = zip.read_to_string("meta.xml")
        && let Some(app) = tag_text(&xml, "meta:generator")
    {
        return app;
    }
    "-".into()
}

fn shown(value: &Value) -> String {
    match value {
        Value::Empty => "(empty)".into(),
        other => other.to_text(),
    }
}

fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            (x - y).abs() <= 1e-9 * x.abs().max(y.abs()).max(1.0)
        }
        _ => a == b,
    }
}

fn cells_of(sheet: &irondocuments::sheet::Sheet) -> BTreeMap<(u32, u32), &Cell> {
    sheet.cells.iter().map(|c| ((c.row, c.column), c)).collect()
}

/// Every difference between two workbooks, classified so the totals can count
/// them by kind. Blank cells with no formula are not content and are skipped
/// on both sides.
fn diff(before: &Workbook, after: &Workbook) -> Vec<Diff> {
    let mut out = Vec::new();
    let names = |w: &Workbook| w.sheets.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
    if names(before) != names(after) {
        out.push((
            "sheet list",
            format!("{:?} -> {:?}", names(before), names(after)),
        ));
        return out;
    }
    if before.defined_names.len() != after.defined_names.len() {
        out.push((
            "defined names",
            format!(
                "{} -> {}",
                before.defined_names.len(),
                after.defined_names.len()
            ),
        ));
    }
    for (index, sheet) in before.sheets.iter().enumerate() {
        let other = &after.sheets[index];
        let a = cells_of(sheet);
        let b = cells_of(other);
        let is_content = |c: &Cell| c.formula.is_some() || !matches!(c.value, Value::Empty);
        for (key, ca) in &a {
            let reference = format!("{}!{}", sheet.name, ca.reference());
            match b.get(key) {
                None if is_content(ca) => out.push(("cell dropped", reference)),
                None => {}
                Some(cb) => {
                    if !same_value(&ca.value, &cb.value) {
                        out.push((
                            "value changed",
                            format!("{reference} {} -> {}", shown(&ca.value), shown(&cb.value)),
                        ));
                    }
                    if ca.formula != cb.formula {
                        out.push((
                            "formula changed",
                            format!("{reference} {:?} -> {:?}", ca.formula, cb.formula),
                        ));
                    }
                }
            }
        }
        for (key, cb) in &b {
            if !a.contains_key(key) && is_content(cb) {
                out.push(("cell added", format!("{}!{}", other.name, cb.reference())));
            }
        }
    }
    out
}

fn analyse(path: &Path) -> FileReport {
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let bytes = std::fs::read(path).expect("the file is readable");
    let mut report = FileReport {
        name: name.clone(),
        producer: producer(&bytes),
        ..Default::default()
    };

    let document = match Document::open_with_hint(&bytes, Some(&name)) {
        Ok(document) => document,
        Err(e) => {
            report.refusal = Some(e.to_string());
            report.edit = "not run: import refused".into();
            return report;
        }
    };
    let workbook = match agent_ops::workbook_of(document.data(), &document) {
        Ok(workbook) => workbook,
        Err(e) => {
            report.refusal = Some(e.to_string());
            report.edit = "not run: import refused".into();
            return report;
        }
    };
    report.sheets = workbook.sheets.len();
    report.cells = workbook.cell_count();
    report.formulas = workbook.sheets.iter().map(|s| s.formulas().count()).sum();

    // Recalculate a copy: the imported workbook stays as the producer left it,
    // so the round trips below compare against the source, not a recomputation.
    let mut copy = workbook.clone();
    let recalc = calc::recalculate(&mut copy);
    report.disagreements = recalc
        .disagreements
        .iter()
        .map(|d| {
            format!(
                "{}!{} cached {} computed {}",
                d.sheet,
                d.reference,
                shown(&d.cached),
                shown(&d.computed)
            )
        })
        .collect();
    report.unsupported = recalc
        .unsupported
        .iter()
        .map(|(_, _, function)| function.clone())
        .collect();
    report.unparsed = recalc
        .unparsed
        .iter()
        .map(|(sheet, cell, why)| format!("{sheet}!{cell}: {why}"))
        .collect();
    report.cycles = recalc.cycles.len();

    for format in ["xlsx", "ods"] {
        let outcome = match agent_ops::convert(&document, &name, format) {
            Err(e) => Err(format!("export failed: {e}")),
            Ok(exported) => {
                let exported_name = format!("export.{format}");
                match Document::open_with_hint(&exported, Some(&exported_name))
                    .and_then(|d| agent_ops::workbook_of(d.data(), &d))
                {
                    Err(e) => Err(format!("reopen failed: {e}")),
                    Ok(back) => Ok(diff(&workbook, &back)),
                }
            }
        };
        report.round_trip.push((format, outcome));
    }

    report.edit = edit_round_trip(&bytes, &name);
    report
}

/// Insert a row through the executor, save as ADF, reload, and check the reload
/// replays to the live state.
fn edit_round_trip(bytes: &[u8], name: &str) -> String {
    let mut editor = match Editor::open(bytes, Some(name)) {
        Ok(editor) => editor,
        Err(e) => return format!("open failed: {e}"),
    };
    if editor.state()["workbook"].is_null() {
        return "skipped: no typed workbook".into();
    }
    let revision = serde_json::from_value(editor.state()["revision"].clone()).expect("a revision");
    let result = editor.execute(
        editing::agent(),
        EditAuthority {
            actor: editing::AGENT_ACTOR,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: editing::AGENT_ACTOR,
            base_revision: revision,
            coalesce: None,
            rationale: None,
            timestamp: 1,
            commands: vec![Command::StructuralEdit {
                restore_looks: Vec::new(),
                sheet: 0,
                edit: Structure {
                    axis: Axis::Row,
                    delete: false,
                    at: 1,
                    count: 1,
                },
                restore: vec![],
                layout: None,
            }],
        },
    );
    if let Err(refusal) = result {
        return format!("refused: {}", refusal.because);
    }
    let live: Workbook =
        serde_json::from_value(editor.state()["workbook"].clone()).expect("a workbook");
    let saved = match editor.save(name) {
        Ok(saved) => saved,
        Err(e) => return format!("save failed: {e}"),
    };
    let reloaded = match Document::open_with_hint(&saved, Some("edited.adf"))
        .and_then(|d| agent_ops::workbook_of(d.data(), &d))
    {
        Ok(reloaded) => reloaded,
        Err(e) => return format!("reload failed: {e}"),
    };
    let replay = diff(&live, &reloaded).len();
    format!("ok: replay diffs {replay}")
}

fn print_report(reports: &[FileReport]) {
    println!();
    println!("Real workbook fidelity report ({} files)", reports.len());
    println!();
    println!(
        "{:<40} {:<26} {:>3} {:>6} {:>5} {:<8} {:>5} {:>5} {:>4} {:>3} {:>6} {:>6}",
        "file",
        "producer",
        "shs",
        "cells",
        "forms",
        "imported",
        "disag",
        "unsup",
        "unp",
        "cyc",
        "xlsx",
        "ods"
    );
    for r in reports {
        let diffs = |format: &str| {
            r.round_trip
                .iter()
                .find(|(f, _)| *f == format)
                .map(|(_, outcome)| match outcome {
                    Ok(list) => list.len().to_string(),
                    Err(_) => "ERR".to_string(),
                })
                .unwrap_or_else(|| "-".into())
        };
        let producer: String = r.producer.chars().take(26).collect();
        println!(
            "{:<40} {:<26} {:>3} {:>6} {:>5} {:<8} {:>5} {:>5} {:>4} {:>3} {:>6} {:>6}",
            r.name.chars().take(40).collect::<String>(),
            producer,
            r.sheets,
            r.cells,
            r.formulas,
            if r.refusal.is_none() {
                "yes"
            } else {
                "REFUSED"
            },
            r.disagreements.len(),
            r.unsupported.len(),
            r.unparsed.len(),
            r.cycles,
            diffs("xlsx"),
            diffs("ods"),
        );
    }

    println!();
    println!("Details");
    for r in reports {
        println!();
        println!("== {} ({})", r.name, r.producer);
        if let Some(reason) = &r.refusal {
            println!("  refused: {reason}");
            continue;
        }
        for d in r.disagreements.iter().take(5) {
            println!("  disagreement: {d}");
        }
        if !r.unsupported.is_empty() {
            let names: BTreeSet<&String> = r.unsupported.iter().collect();
            println!(
                "  unsupported functions: {}",
                names.into_iter().cloned().collect::<Vec<_>>().join(", ")
            );
        }
        for u in r.unparsed.iter().take(5) {
            println!("  unparsed: {u}");
        }
        for (format, outcome) in &r.round_trip {
            match outcome {
                Err(why) => println!("  {format} round trip: {why}"),
                Ok(list) => {
                    for (kind, text) in list.iter().take(4) {
                        println!("  {format} {kind}: {text}");
                    }
                    if list.len() > 4 {
                        println!("  {format}: {} more differences", list.len() - 4);
                    }
                }
            }
        }
        println!("  structural edit: {}", r.edit);
    }

    // Totals, by frequency.
    let mut refusals: BTreeMap<String, usize> = BTreeMap::new();
    let mut unsupported: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut unparsed = 0;
    let mut disagreements = 0;
    let mut kinds: BTreeMap<(&str, &'static str), usize> = BTreeMap::new();
    let mut edits: BTreeMap<String, usize> = BTreeMap::new();
    for r in reports {
        if let Some(reason) = &r.refusal {
            *refusals.entry(reason.clone()).or_default() += 1;
        }
        let names: BTreeSet<&String> = r.unsupported.iter().collect();
        for function in &r.unsupported {
            unsupported.entry(function.clone()).or_default().0 += 1;
        }
        for function in names {
            unsupported.entry(function.clone()).or_default().1 += 1;
        }
        unparsed += r.unparsed.len();
        disagreements += r.disagreements.len();
        for (format, outcome) in &r.round_trip {
            match outcome {
                Err(_) => *kinds.entry((format, "round trip failed")).or_default() += 1,
                Ok(list) => {
                    for (kind, _) in list {
                        *kinds.entry((format, kind)).or_default() += 1;
                    }
                }
            }
        }
        let status = r.edit.split(':').next().unwrap_or("").to_string();
        *edits.entry(status).or_default() += 1;
    }

    println!();
    println!("Totals");
    println!(
        "  imported: {} of {}",
        reports.iter().filter(|r| r.refusal.is_none()).count(),
        reports.len()
    );
    println!("  disagreements: {disagreements}, unparsed formulas: {unparsed}");
    println!("  structural edit outcomes: {edits:?}");
    println!("  refusals by reason:");
    for (reason, count) in &refusals {
        println!("    {count} x {reason}");
    }
    println!("  unsupported functions by formula count (files):");
    let mut by_count: Vec<_> = unsupported.into_iter().collect();
    by_count.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(&b.0)));
    for (function, (cells, files)) in by_count {
        println!("    {cells} ({files} files) {function}");
    }
    println!("  round-trip differences by kind:");
    for ((format, kind), count) in &kinds {
        println!("    {format} {kind}: {count}");
    }
}

#[test]
#[ignore = "needs IRON_REAL_DIR pointing at a directory of third-party workbooks"]
fn real_workbooks_round_trip_with_fidelity_reported() {
    let Some(dir) = main_dir() else {
        eprintln!("IRON_REAL_DIR is not set; nothing to check");
        return;
    };
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("IRON_REAL_DIR is a readable directory")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension()
                .map(|x| {
                    matches!(
                        x.to_string_lossy().to_ascii_lowercase().as_str(),
                        "xlsx" | "xlsm" | "ods" | "xls"
                    )
                })
                .unwrap_or(false)
        })
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "no spreadsheets found in IRON_REAL_DIR");

    let reports: Vec<FileReport> = paths.iter().map(|p| analyse(p)).collect();
    print_report(&reports);
}
