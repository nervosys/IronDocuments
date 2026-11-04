// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cross-surface equivalence. The same starting file, actor, base revision and
//! command lists, applied through the library, the CLI and MCP, must produce
//! the same receipts, revision heads, operation logs and materialized content. The reader crate runs the identical scenario in
//! `apps/reader/tests/cross_surface.rs` and is held to the same golden file.
//!
//! The scenario and the canonical form live in `tests/support/scenario.rs`,
//! which both crates compile. See `docs/implementation/CROSS_SURFACE.md` for the
//! command-by-surface table and for what is deliberately not canonical.
//!
//! Regenerate the golden file with `IRON_UPDATE_GOLDEN=1 cargo test --test
//! cross_surface`. It is written only from the library's result, and only after
//! every surface has agreed with it.

#[path = "support/scenario.rs"]
mod scenario;
mod support;

use irondocuments::adf::AdfDoc;
use irondocuments::command::EditAuthority;
use irondocuments::editing::{self, Editor};
use scenario::{Driver, LaneRun, View, load_scenario, log_shape, run_lane, view_from_state};
use serde_json::Value;
use std::path::{Path, PathBuf};
use support::{Cli, Mcp, Scratch, Surface};

fn manifest() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// The scenario, its starting files and its golden result.
fn fixtures() -> PathBuf {
    manifest().join("tests/cross_surface")
}

/// The library's `Editor`, driven the way the CLI drives it: each transaction
/// is saved to bytes and the editor is reopened from them.
struct Library {
    name: String,
    bytes: Vec<u8>,
    editor: Option<Editor>,
}

impl Driver for Library {
    fn label(&self) -> &'static str {
        "library"
    }

    fn open(&mut self, path: &Path) -> View {
        self.bytes = std::fs::read(path).expect("read start file");
        self.name = path.file_name().unwrap().to_string_lossy().into_owned();
        let editor = Editor::open(&self.bytes, Some(&self.name)).expect("library opens start");
        let view = view_from_state(&editor.state());
        self.editor = Some(editor);
        view
    }

    fn apply(&mut self, request: &Value) -> Result<Value, String> {
        let editor = self.editor.as_mut().expect("opened");
        let actor = editor.agent_actor();
        let authority = EditAuthority {
            actor: actor.id,
            can_edit: true,
        };
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let transaction = editing::request(request, actor.id, timestamp).map_err(|r| r.because)?;
        let changes = editor
            .execute(actor, authority, transaction)
            .map_err(|r| r.because)?;
        let bytes = editor.save(&self.name).map_err(|e| e.to_string())?;
        self.editor = Some(Editor::open(&bytes, Some(&self.name)).map_err(|e| e.to_string())?);
        self.bytes = bytes;
        Ok(serde_json::to_value(changes).expect("receipt serializes"))
    }

    fn log_shape(&mut self) -> Value {
        let log = AdfDoc::open(&self.bytes)
            .expect("saved bytes are ADF")
            .oplog()
            .expect("saved ADF has a log");
        log_shape(&log)
    }

    fn view(&mut self) -> View {
        view_from_state(&self.editor.as_ref().expect("opened").state())
    }
}

/// A surface reached through `Surface`: one process per CLI command, or one
/// MCP session. Each applied step writes a new ADF, and the next step's source
/// is that file, as a client chaining edits would have it.
struct Via {
    surface: Box<dyn Surface>,
    root: PathBuf,
    chain: PathBuf,
    outputs: u32,
}

impl Driver for Via {
    fn label(&self) -> &'static str {
        "surface"
    }

    fn open(&mut self, path: &Path) -> View {
        self.chain = path.to_path_buf();
        view_from_state(&self.surface.state(path).expect("state of the start file"))
    }

    fn apply(&mut self, request: &Value) -> Result<Value, String> {
        self.outputs += 1;
        let output = self.root.join(format!("step-{:03}.adf", self.outputs));
        match self.surface.transact(&self.chain, request, &output) {
            Ok(response) => {
                self.chain = output;
                Ok(response["receipt"].clone())
            }
            Err(message) => {
                // The CLI wraps every error in its `Error: Unsupported:` envelope.
                // The refusal itself is the same text on every surface, so the
                // envelope is removed here and nowhere else.
                let because = if self.surface.label() == "CLI" {
                    message
                        .strip_prefix("Unsupported: ")
                        .unwrap_or(&message)
                        .to_string()
                } else {
                    message
                };
                Err(because)
            }
        }
    }

    fn log_shape(&mut self) -> Value {
        let bytes = std::fs::read(&self.chain).expect("read chain file");
        let log = AdfDoc::open(&bytes)
            .expect("chain file is ADF")
            .oplog()
            .expect("chain file has a log");
        log_shape(&log)
    }

    fn view(&mut self) -> View {
        view_from_state(&self.surface.state(&self.chain).expect("state of the chain"))
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Library,
    Cli,
    Mcp,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Library => "library",
            Kind::Cli => "CLI",
            Kind::Mcp => "MCP",
        }
    }
}

/// The starting workbook: a small ledger with one formula, written by the
/// library's own xlsx writer. Our writer stamps no author, which is why this
/// file is committed and the Office-made fixtures under `tests/fixtures` are not.
fn start_workbook() -> irondocuments::sheet::Workbook {
    use irondocuments::sheet::{Cell, Sheet, Value as CellValue, Workbook};
    let mut sheet = Sheet::new("Ledger");
    sheet.set(Cell::new(0, 0, CellValue::Text("Label".into())));
    sheet.set(Cell::new(0, 1, CellValue::Text("Value".into())));
    for (row, (label, amount)) in [("Rent", 1200.0), ("Food", 450.0), ("Travel", 90.0)]
        .into_iter()
        .enumerate()
    {
        sheet.set(Cell::new(row as u32 + 1, 0, CellValue::Text(label.into())));
        sheet.set(Cell::new(row as u32 + 1, 1, CellValue::Number(amount)));
    }
    sheet.set(Cell::new(4, 0, CellValue::Text("Total".into())));
    sheet.set(Cell::computed(4, 1, "B2+B3+B4", CellValue::Number(1740.0)));
    Workbook {
        sheets: vec![sheet],
        defined_names: vec![],
    }
}

/// Copy each lane's starting file into the scratch directory. MCP serves only
/// its scratch root, so every surface starts from the same copy in the same
/// place.
fn stage(scratch: &Scratch, scenario: &Value) {
    for lane in ["prose", "workbook"] {
        let start = scenario[lane]["start"].as_str().expect("start path");
        let target = scratch.root().join(start);
        std::fs::copy(fixtures().join(start), &target).expect("stage start file");
    }
}

fn run_on(kind: Kind, scenario: &Value, lane: &str) -> LaneRun {
    let scratch = Scratch::new("cross-surface");
    stage(&scratch, scenario);
    let root = scratch.root().to_path_buf();
    let mut driver: Box<dyn Driver> = match kind {
        Kind::Library => Box::new(Library {
            name: String::new(),
            bytes: Vec::new(),
            editor: None,
        }),
        Kind::Cli => Box::new(Via {
            surface: Box::new(Cli::new(&scratch)),
            root: root.clone(),
            chain: root.clone(),
            outputs: 0,
        }),
        Kind::Mcp => Box::new(Via {
            surface: Box::new(Mcp::spawn(&root)),
            root: root.clone(),
            chain: root.clone(),
            outputs: 0,
        }),
    };
    let run = run_lane(driver.as_mut(), scenario, lane, scratch.root());
    drop(driver);
    run
}

fn show(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap()
}

#[test]
fn every_surface_agrees_with_the_library_and_the_golden_file() {
    if std::env::var("IRON_UPDATE_GOLDEN").as_deref() == Ok("1") {
        let bytes = irondocuments::writer::xlsx(&start_workbook()).expect("write start workbook");
        std::fs::write(fixtures().join("start.xlsx"), bytes).expect("write start.xlsx");
    }
    let scenario = load_scenario(&fixtures());
    let mut golden = serde_json::Map::new();
    for lane in ["prose", "workbook"] {
        let runs: Vec<(Kind, LaneRun)> = [Kind::Library, Kind::Cli, Kind::Mcp]
            .into_iter()
            .map(|kind| (kind, run_on(kind, &scenario, lane)))
            .collect();

        let reference = &runs[0].1.canon;
        for (kind, run) in &runs[1..] {
            assert_eq!(
                show(&run.canon),
                show(reference),
                "{} diverges from the library on the {lane} lane",
                kind.name()
            );
        }

        // Diagnostics, not compared: the raw token differs because each surface
        // stamps its own clock on the operations.
        for (kind, run) in &runs {
            let raw: Vec<String> = run
                .raw_revisions
                .iter()
                .map(|r| {
                    let fp: String = r["revision"]["fingerprint"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .take(4)
                        .map(|b| format!("{:02x}", b.as_u64().unwrap()))
                        .collect();
                    format!("{}={fp}", r["step"].as_str().unwrap())
                })
                .collect();
            println!(
                "[{lane}] {} raw fingerprints: {}",
                kind.name(),
                raw.join(" ")
            );
        }

        golden.insert(lane.to_string(), reference.clone());
    }

    let golden_path = fixtures().join("golden.json");
    let golden = Value::Object(golden);
    if std::env::var("IRON_UPDATE_GOLDEN").as_deref() == Ok("1") {
        std::fs::write(&golden_path, format!("{}\n", show(&golden))).expect("write golden");
        println!("wrote {}", golden_path.display());
    } else {
        let recorded: Value = serde_json::from_str(
            &std::fs::read_to_string(&golden_path)
                .expect("golden.json is missing; run with IRON_UPDATE_GOLDEN=1"),
        )
        .expect("golden.json is JSON");
        assert_eq!(
            show(&golden),
            show(&recorded),
            "the library result no longer matches golden.json"
        );
    }
}
