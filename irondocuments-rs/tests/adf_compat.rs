// SPDX-License-Identifier: AGPL-3.0-or-later
//! ADF backward compatibility, against files written by the code of their era.
//!
//! Every fixture in `tests/adf_compat/` was written by the `irondoc` CLI as built
//! at the commit that introduced its ADF minor (see `manifest.json` and
//! `generate.py`), so it carries that era's real encoding rather than what
//! today's writer would produce when asked for an old minor. Beside each is what
//! that same old CLI read back. For every fixture this checks that today's code:
//!
//! 1. reads it and reports every value the old code reported, unchanged. Later
//!    code may report *more* (new fields), never different or less;
//! 2. saves it without edits deterministically, keeping the file's minor (a file
//!    is stamped with the lowest minor its contents need, and an untouched old
//!    file needs nothing new); and
//! 3. accepts an edit, saves, and reopens with the edit and the old content.
//!
//! A failure here means a file someone saved with an older release no longer
//! opens as it did. Do not regenerate the fixtures to make it pass: they are
//! the record of what older releases wrote.

use irondocuments::{
    command::EditAuthority,
    doc::Block,
    editing::{self, Editor},
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/adf_compat")
}

fn manifest() -> Vec<(String, Value)> {
    let text = std::fs::read_to_string(dir().join("manifest.json")).expect("manifest.json");
    let map: serde_json::Map<String, Value> = serde_json::from_str(&text).unwrap();
    let entries: Vec<_> = map.into_iter().collect();
    assert!(!entries.is_empty(), "no compatibility fixtures listed");
    entries
}

fn minor_of(bytes: &[u8]) -> u16 {
    assert_eq!(&bytes[..4], b"\x89ADF", "not ADF");
    u16::from_le_bytes([bytes[6], bytes[7]])
}

/// One way today's report differs from the golden.
#[derive(Debug, PartialEq)]
struct Difference {
    path: String,
    then: Value,
    now: Value,
}

/// Every place `golden` is not contained in `current`. Contained means: every
/// object key the old code reported is present with a contained value, arrays
/// match element for element, and scalars are equal. A key missing now is
/// reported with `now: null`; a length change as the two lengths.
fn differences(golden: &Value, current: &Value, path: &str, out: &mut Vec<Difference>) {
    match (golden, current) {
        (Value::Object(g), Value::Object(c)) => {
            for (key, value) in g {
                let next = format!("{path}.{key}");
                match c.get(key) {
                    Some(found) => differences(value, found, &next, out),
                    None => out.push(Difference {
                        path: next,
                        then: value.clone(),
                        now: Value::Null,
                    }),
                }
            }
        }
        (Value::Array(g), Value::Array(c)) if g.len() == c.len() => {
            for (index, (a, b)) in g.iter().zip(c).enumerate() {
                differences(a, b, &format!("{path}[{index}]"), out);
            }
        }
        (Value::Array(g), Value::Array(c)) => out.push(Difference {
            path: format!("{path} (length)"),
            then: g.len().into(),
            now: c.len().into(),
        }),
        (a, b) if a == b => {}
        (a, b) => out.push(Difference {
            path: path.to_string(),
            then: a.clone(),
            now: b.clone(),
        }),
    }
}

/// Differences that were looked at and are corrections, not regressions:
/// `known_differences.json`, keyed by fixture, each with the reason.
fn known(name: &str) -> Vec<Difference> {
    let text = std::fs::read_to_string(dir().join("known_differences.json")).unwrap();
    let all: Value = serde_json::from_str(&text).unwrap();
    all.get(name)
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .map(|e| {
                    assert!(
                        e["why"].as_str().is_some_and(|w| !w.trim().is_empty()),
                        "{name}: a known difference must say why"
                    );
                    Difference {
                        path: e["path"].as_str().unwrap().to_string(),
                        then: e["then"].clone(),
                        now: e["now"].clone(),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Today's CLI run on `bytes` (written to `work/name`) with `args`, as JSON.
fn cli(bytes: &[u8], name: &str, args: &[&str], work: &Path) -> Value {
    let path = work.join(name);
    std::fs::write(&path, bytes).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_irondoc"))
        .args(args)
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{name}: irondoc {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    // Most commands answer in JSON; `markdown` answers in text.
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| Value::String(String::from_utf8(output.stdout).unwrap()))
}

/// What today's code reports for `bytes`, in the shape the golden recorded:
/// the `state` keys the manifest names, `sheet` output for workbooks, and each
/// `cli:<name>` command's output.
fn report(bytes: &[u8], name: &str, entry: &Value, work: &Path) -> Value {
    let editor =
        Editor::open(bytes, Some(name)).unwrap_or_else(|e| panic!("{name}: does not open: {e}"));
    let state = editor.state();
    let mut out = serde_json::Map::new();
    for key in keys(entry) {
        if let Some(command) = key.strip_prefix("cli:") {
            let args: Vec<&str> = entry["cli"][command]
                .as_array()
                .unwrap_or_else(|| panic!("{name}: manifest has no arguments for {key}"))
                .iter()
                .map(|a| a.as_str().unwrap())
                .collect();
            out.insert(key.clone(), cli(bytes, name, &args, work));
        } else {
            out.insert(key.clone(), state[key.as_str()].clone());
        }
    }
    if is_workbook(entry) {
        out.insert(
            "sheet".into(),
            cli(bytes, name, &["sheet", "--format", "json"], work),
        );
    }
    if entry.get("slides").is_some() {
        out.insert(
            "slides".into(),
            serde_json::to_value(editor.slides()).unwrap(),
        );
    }
    Value::Object(out)
}

fn is_workbook(entry: &Value) -> bool {
    keys(entry)
        .iter()
        .any(|k| k == "workbook" || k == "cli:sheet")
}

struct WorkDir(PathBuf);

impl WorkDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "irondocs-adf-compat-{}-{label}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn golden(name: &str) -> Value {
    let path = dir().join(name.replace(".adf", ".golden.json"));
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
}

fn keys(entry: &Value) -> Vec<String> {
    entry["keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn every_era_reads_as_it_did_when_it_was_written() {
    let work = WorkDir::new("reads");
    let mut failures = Vec::new();
    for (name, entry) in manifest() {
        let bytes = std::fs::read(dir().join(&name)).unwrap();
        assert_eq!(
            u64::from(minor_of(&bytes)),
            entry["minor"].as_u64().unwrap(),
            "{name}: header minor"
        );
        let now = report(&bytes, &name, &entry, work.path());
        // Where no command of the era reported an effect (slide operations
        // before any read surface applied them), the manifest states it from
        // the operations the generator applied; see SLIDES in generate.py.
        let mut expected = golden(&name);
        if let Some(slides) = entry.get("slides") {
            expected["slides"] = slides.clone();
        }
        let mut found = Vec::new();
        differences(&expected, &now, "", &mut found);
        let allowed = known(&name);
        for diff in found.iter().filter(|d| !allowed.contains(d)) {
            failures.push(format!(
                "{name} (ADF 1.{}, {}): {}: {} then, {} now",
                entry["minor"], entry["commit"], diff.path, diff.then, diff.now
            ));
        }
        // A listed difference that no longer occurs is stale: remove it, so the
        // list never grows into a blanket waiver.
        for stale in allowed.iter().filter(|a| !found.contains(a)) {
            failures.push(format!(
                "{name}: known difference at {} no longer occurs; remove it",
                stale.path
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "older files read differently now:\n{}",
        failures.join("\n")
    );
}

#[test]
fn saving_an_old_file_without_edits_is_deterministic_and_stamps_the_right_minor() {
    let work = WorkDir::new("save");
    for (name, entry) in manifest() {
        let bytes = std::fs::read(dir().join(&name)).unwrap();
        let first = Editor::open(&bytes, Some(&name))
            .unwrap()
            .save(&name)
            .unwrap();
        let second = Editor::open(&first, Some(&name))
            .unwrap()
            .save(&name)
            .unwrap();
        assert_eq!(
            first, second,
            "{name}: a second untouched save changed the bytes"
        );
        // The minor changes only when the save adds an op log the file did not
        // have. Opening a log-less prose file (written by `convert` before
        // minor 4) seeds its log from the content, and the save appends it at
        // the lowest minor the writer stamps for a log, never a feature minor.
        // A log-less workbook is not seeded, and keeps its minor.
        let has_log = |b: &[u8]| irondocuments::adf::Header::read(b).unwrap().oplog_len > 0;
        let gained = !has_log(&bytes) && has_log(&first);
        let expected = if gained {
            irondocuments::adf::MINOR_WITHOUT_SECTIONS
        } else {
            minor_of(&bytes)
        };
        assert_eq!(
            minor_of(&first),
            expected,
            "{name}: an untouched save stamped the wrong minor (gained a log: {gained})"
        );
        assert_eq!(
            report(&first, &name, &entry, work.path()),
            report(&bytes, &name, &entry, work.path()),
            "{name}: saving without edits changed what it reports"
        );
    }
}

/// Edits are made as the person at the keyboard: in several eras an agent's
/// notebook and PDF edits must go through a proposal, and the question here is
/// whether the old file takes an edit at all, not who may make it.
fn user() -> (irondocuments::adf::oplog::Actor, EditAuthority) {
    (
        irondocuments::adf::oplog::Actor {
            id: editing::USER_ACTOR,
            name: "user".into(),
            is_agent: false,
        },
        EditAuthority {
            actor: editing::USER_ACTOR,
            can_edit: true,
        },
    )
}

/// The section and block a new paragraph goes after: the last block of the
/// last section that has any, so multi-section prose, slides and notebook
/// pages all take the edit where a person would add one.
fn last_block(state: &Value) -> Option<(usize, Value)> {
    let sections = state["sections"].as_array()?;
    sections
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, section)| {
            let last = section["blocks"].as_array()?.last()?;
            Some((index, last[0].clone()))
        })
}

fn section_blocks(state: &Value, section: usize) -> Vec<Value> {
    state["sections"][section]["blocks"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

#[test]
fn an_old_file_takes_an_edit_and_reopens_with_it() {
    for (name, entry) in manifest() {
        let bytes = std::fs::read(dir().join(&name)).unwrap();
        let mut editor = Editor::open(&bytes, Some(&name)).unwrap();
        let state = editor.state();
        let is_pdf = keys(&entry).iter().any(|k| k == "pdf_annotations");
        let anchor = if is_workbook(&entry) || is_pdf {
            None
        } else {
            last_block(&state)
        };
        let commands = if is_workbook(&entry) {
            json!([{"command": "set_cell", "sheet": 0,
                    "cell": {"row": 500, "column": 3, "value": {"type": "text", "value": "edited today"}}}])
        } else if is_pdf {
            json!([{"command": "set_pdf_annotation",
                    "annotation": {"kind": "note", "page": 1, "anchor": [0.25, 0.25], "text": "edited today"}}])
        } else {
            let (_, after) = anchor
                .clone()
                .unwrap_or_else(|| panic!("{name}: no block to anchor an edit"));
            json!([{"command": "insert_block", "after": after, "block": Block::paragraph("edited today")}])
        };
        let request = editing::request(
            &json!({"base_revision": state["revision"], "commands": commands}),
            editing::USER_ACTOR,
            1,
        )
        .unwrap();
        let (actor, authority) = user();
        editor
            .execute(actor, authority, request)
            .unwrap_or_else(|refusal| panic!("{name}: edit refused: {}", refusal.because));
        let saved = editor.save(&name).unwrap();
        let reopened = Editor::open(&saved, Some(&name)).unwrap().state();
        assert!(
            reopened.to_string().contains("edited today"),
            "{name}: the edit did not survive save and reopen"
        );
        if is_pdf {
            let count = |s: &Value| s["pdf_annotations"].as_array().map_or(0, Vec::len);
            assert_eq!(
                count(&reopened),
                count(&state) + 1,
                "{name}: expected exactly one more annotation"
            );
        }
        if let Some((section, _)) = anchor {
            let before = section_blocks(&state, section);
            let after = section_blocks(&reopened, section);
            assert_eq!(
                after.len(),
                before.len() + 1,
                "{name}: expected exactly one more block in section {section}"
            );
            assert_eq!(
                &after[..before.len()],
                &before[..],
                "{name}: old blocks changed"
            );
        }
    }
}
