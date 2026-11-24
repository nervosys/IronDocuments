// SPDX-License-Identifier: AGPL-3.0-or-later
//! An agentic-first document reader and editor.
//!
//! Reads every format the engine knows and edits its own — see
//! `irondocuments::adf`. Built on Dewey, whose ontology is the point: every
//! control registers a schema, a semantic role and an `agent_id`, so an agent
//! discovers what the app can do by asking it rather than by being told
//! separately. The consequence to preserve is that **the agent and the user
//! drive the same code**: both go through [`session::Session`], so a capability
//! cannot exist for one and not the other.

use irondoc_reader::chrome::{self, Workspace};
use irondoc_reader::ontology::CHROME_COMMANDS;
use irondoc_reader::theme::{Mode, Palette};
use irondoc_reader::{actions, canvas, ontology, session};

use std::cell::RefCell;

use dewey::prelude::*;
use dewey::widget::input::TextInputState;
use dewey::widget::list::ListState;

use irondoc_reader::autosave::Autosave;
use session::{ACTOR_USER, Hit, Session};

/// Height of one outline row, matching what the list widget draws.
const OUTLINE_ROW_HEIGHT: f32 = 24.0;
/// Height of one dropdown row in the menu bar.
const MENU_ROW_HEIGHT: f32 = 30.0;
/// Width of each menu label in the menu bar.
const MENU_LABEL_WIDTH: f32 = 64.0;
/// Where the menu labels start, after the application name.
const MENU_LABELS_X: f32 = 168.0;
/// Width of a dropdown menu.
const DROPDOWN_WIDTH: f32 = 264.0;
/// Body text size. Chrome labels use it; document text uses its own fonts.
const BODY_TEXT: f32 = 13.0;
/// The workspace an open document belongs to, so the rail shows where it is.
fn workspace_for(session: &Session) -> Workspace {
    if session.workbook().is_some() {
        Workspace::Spreadsheets
    } else {
        Workspace::Documents
    }
}

/// The menus in the menu bar, in order: name, and the control's agent id.
const MENUS: [(&str, &str); 5] = [
    ("File", "menu_file"),
    ("Edit", "menu_edit"),
    ("View", "menu_view"),
    ("Insert", "menu_insert"),
    ("Tools", "menu_tools"),
];

/// What the user can be looking at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pane {
    /// The typeset page.
    Page,
    /// The document as editable blocks.
    Outline,
    /// Search results.
    Search,
}

struct App {
    session: Option<Session>,
    recovery: Option<irondoc_reader::recovery::RecoveryStore>,
    recovery_id: String,
    checkpoint_revision: Option<serde_json::Value>,
    /// Autosave timing. Keyed by the log's head operation, which changes with
    /// every edit and costs nothing to read, unlike hashing the whole log.
    autosave: Autosave<Option<irondocuments::adf::oplog::OpId>>,
    /// A native ADF file that failed to open, offered to recovery with `r`.
    refused_open: Option<String>,
    status: String,
    pane: Pane,
    query: String,
    hits: Vec<Hit>,
    /// Widget state Dewey keeps on our behalf. `view` takes `&self`, so it
    /// lives behind `RefCell` — the pattern Dewey's own examples use.
    outline_state: RefCell<ListState>,
    results_state: RefCell<ListState>,
    input_state: RefCell<TextInputState>,
    /// Where each toolbar button was last drawn.
    ///
    /// Dewey's widgets paint and register themselves but do not dispatch, so a
    /// click is matched against the rectangles `view` recorded. Keeping them
    /// keyed by message means adding a button cannot leave it inert — the same
    /// entry that positions it is the one that makes it work.
    buttons: RefCell<Vec<(Rect, Msg)>>,
    /// Where the outline list was last drawn, so a click maps to a row.
    outline_rect: RefCell<Rect>,
    /// Index of the selected block in the outline, if any.
    selected: Option<usize>,
    /// The dropdown menu open under the menu bar, by name.
    open_menu: Option<&'static str>,
    /// The workspace the rail has selected.
    workspace: Workspace,
    /// Whether the right-hand inspector is shown.
    inspector_open: bool,
    /// Light or dark chrome. Light until the owner's system preference is read.
    mode: Mode,
}

#[derive(Debug, Clone, PartialEq)]
enum Msg {
    New(&'static str),
    Open(String),
    NextPage,
    PreviousPage,
    ZoomIn,
    ZoomOut,
    ShowPane(Pane),
    /// Typed text, appended to the search query.
    AppendQuery(String),
    /// Delete the last character of the search query.
    BackspaceQuery,
    /// Run a registry command by id (see [`ontology::CHROME_COMMANDS`]).
    Run(&'static str),
    OpenMenu(&'static str),
    CloseMenu,
    ShowWorkspace(Workspace),
    ToggleInspector,
    ToggleDark,
    RunSearch,
    SelectBlock(usize),
    DeleteSelected,
    Save,
    Undo,
    Redo,
    Export(String),
    Recover,
    /// Periodic tick from the shell: checks whether an autosave is due.
    AutosaveTick,
    /// Recover the damaged ADF file that last failed to open.
    RecoverFile,
}

impl App {
    fn new() -> App {
        App {
            session: None,
            recovery: None,
            recovery_id: irondoc_reader::recovery::RecoveryStore::new_id(),
            checkpoint_revision: None,
            autosave: Autosave::default(),
            refused_open: None,
            status: "No document open. Pass a path on the command line.".into(),
            pane: Pane::Page,
            query: String::new(),
            hits: Vec::new(),
            outline_state: RefCell::new(ListState::new()),
            results_state: RefCell::new(ListState::new()),
            input_state: RefCell::new(TextInputState::new()),
            buttons: RefCell::new(Vec::new()),
            outline_rect: RefCell::new(Rect::ZERO),
            selected: None,
            open_menu: None,
            workspace: Workspace::Documents,
            inspector_open: true,
            mode: Mode::Light,
        }
    }

    fn palette(&self) -> Palette {
        Palette::for_mode(self.mode)
    }

    /// The message a registry command sends. Commands that need a document
    /// are still valid without one: the messages they produce do nothing then.
    fn command_msg(&self, id: &str) -> Option<Msg> {
        Some(match id {
            "new_document" => Msg::New("document"),
            "new_spreadsheet" => Msg::New("spreadsheet"),
            "new_presentation" => Msg::New("presentation"),
            "save" => Msg::Save,
            "export" => Msg::Export(self.export_target().into()),
            "export_markdown" => Msg::Export("markdown".into()),
            "recover_latest" => Msg::Recover,
            "recover_file" => Msg::RecoverFile,
            "undo" => Msg::Undo,
            "redo" => Msg::Redo,
            "delete_block" => Msg::DeleteSelected,
            "find" => Msg::ShowPane(Pane::Search),
            "previous_page" => Msg::PreviousPage,
            "next_page" => Msg::NextPage,
            "show_page" => Msg::ShowPane(Pane::Page),
            "show_outline" => Msg::ShowPane(Pane::Outline),
            "show_search" => Msg::ShowPane(Pane::Search),
            "zoom_in" => Msg::ZoomIn,
            "zoom_out" => Msg::ZoomOut,
            "toggle_inspector" => Msg::ToggleInspector,
            "theme_dark" => Msg::ToggleDark,
            "ws_documents" => Msg::ShowWorkspace(Workspace::Documents),
            "ws_spreadsheets" => Msg::ShowWorkspace(Workspace::Spreadsheets),
            "ws_notes" => Msg::ShowWorkspace(Workspace::Notes),
            "ws_slides" => Msg::ShowWorkspace(Workspace::Slides),
            _ => return None,
        })
    }

    /// `xlsx` for a workbook, `docx` otherwise: the format the Export control
    /// offers for what is open.
    fn export_target(&self) -> &'static str {
        if self.session.as_ref().and_then(Session::workbook).is_some() {
            "xlsx"
        } else {
            "docx"
        }
    }

    fn checkpoint_current(&mut self) {
        let (Some(store), Some(session)) = (&self.recovery, &self.session) else {
            return;
        };
        let result = if session.is_dirty() {
            let revision = actions::execute(
                &mut self.session,
                "get_revision",
                &serde_json::json!({}),
            )["revision"]
                .clone();
            if self.checkpoint_revision.as_ref() == Some(&revision) {
                return;
            }
            match store.checkpoint(&self.recovery_id, self.session.as_ref().unwrap()) {
                Ok(()) => {
                    self.checkpoint_revision = Some(revision);
                    Ok(())
                }
                Err(error) => Err(error),
            }
        } else if self.checkpoint_revision.is_some() {
            match store.remove(&self.recovery_id) {
                Ok(()) => {
                    self.checkpoint_revision = None;
                    self.recovery_id = irondoc_reader::recovery::RecoveryStore::new_id();
                    Ok(())
                }
                Err(error) => Err(error),
            }
        } else {
            Ok(())
        };
        if let Err(error) = result {
            self.status
                .push_str(&format!(" — Recovery unavailable: {error}"));
        }
    }

    fn recovery_action(&mut self, action: &str, params: &serde_json::Value) -> serde_json::Value {
        let result = (|| -> std::result::Result<serde_json::Value, String> {
            let store = self
                .recovery
                .as_ref()
                .ok_or("Native recovery is unavailable")?;
            if action == "discard_checkpoint" {
                let id = params["id"].as_str().ok_or("A recovery ID is required")?;
                store.remove(id).map_err(|e| e.to_string())?;
                if id == self.recovery_id {
                    self.checkpoint_revision = None;
                }
                return Ok(serde_json::json!({"discarded":id}));
            }
            let entries = if action == "restore_checkpoint" {
                Vec::new()
            } else {
                store.list().map_err(|e| e.to_string())?
            };
            if action == "list_recoveries" {
                return Ok(serde_json::json!({"recoveries":entries}));
            }
            if self.session.as_ref().is_some_and(Session::is_dirty) {
                return Err("Save current changes before restoring recovery".into());
            }
            let id = if action == "restore_checkpoint" {
                params["id"].as_str().ok_or("A recovery ID is required")?
            } else {
                entries
                    .first()
                    .and_then(|e| e["id"].as_str())
                    .ok_or("No recovery checkpoints available")?
            };
            self.session = Some(store.restore(id).map_err(|e| e.to_string())?);
            self.selected = None;
            self.hits.clear();
            self.recovery_id = irondoc_reader::recovery::RecoveryStore::new_id();
            self.checkpoint_revision = None;
            Ok(serde_json::json!({"restored":id,"dirty":true}))
        })();
        result.unwrap_or_else(|error| serde_json::json!({"error":error}))
    }

    fn open_path(&mut self, path: &str) {
        if self.session.as_ref().is_some_and(Session::is_dirty) {
            self.status = "Save the current changes before opening another document.".into();
            return;
        }
        match Session::open_file(std::path::Path::new(path)).map_err(|e| e.to_string()) {
            Ok(session) => {
                self.status = format!(
                    "{} — {}, {} page(s)",
                    session.display_title(),
                    session.format().label(),
                    session.page_count()
                );
                self.workspace = workspace_for(&session);
                self.session = Some(session);
                self.selected = None;
                self.autosave.reset();
                self.refused_open = None;
            }
            // A failure to open is shown, never swallowed: the user picked this
            // file and is owed the reason it did not load. A damaged ADF file
            // can be salvaged, so say how.
            Err(why) => {
                let adf = path.to_ascii_lowercase().ends_with(".adf");
                self.refused_open = adf.then(|| path.to_string());
                self.status = if adf {
                    format!("Could not open {path}: {why}. Press R to recover it.")
                } else {
                    format!("Could not open {path}: {why}")
                };
            }
        }
    }

    /// Save an edited ADF file that the user opened or saved, once it has been
    /// idle, using the same guarded write as Save. Imports are never autosaved:
    /// their first write is an explicit Save.
    fn autosave_tick(&mut self, now: std::time::Instant) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if !session.autosave_target_ready() {
            self.autosave.reset();
            return;
        }
        let head = session.log().ops().next_back().map(|op| op.id);
        self.autosave.observe(now, session.is_dirty(), head);
        if !self.autosave.is_due(now) {
            return;
        }
        match session.save_file(None) {
            Ok((path, _)) => {
                self.autosave.saved();
                self.status = format!("Autosaved to {}", path.display());
                self.checkpoint_current();
            }
            // The document stays unsaved and the failure is shown; the next
            // attempt waits, and lengthens with each consecutive failure.
            Err(why) => {
                let wait = self.autosave.failed(now);
                self.status = format!("Autosave failed: {why}. Retrying in {} s.", wait.as_secs());
            }
        }
    }

    /// Salvage the damaged ADF file that last failed to open. Writes a new
    /// `<stem>.recovered.adf` beside it and reports what was kept and lost.
    fn recover_refused(&mut self) {
        let Some(path) = self.refused_open.clone() else {
            self.status = "No damaged file to recover. Open an .adf file that fails first.".into();
            return;
        };
        let mut none = None;
        let result = actions::execute(
            &mut none,
            "recover_file",
            &serde_json::json!({"path": path}),
        );
        self.status = match result.get("error").and_then(serde_json::Value::as_str) {
            Some(why) => format!("Recovery refused: {why}"),
            None => {
                let report = &result["report"];
                let kept = report["operations"]["recovered"].as_u64().unwrap_or(0);
                let lost = report["operations"]["lost_at_least"].as_u64().unwrap_or(0);
                let exact = report["exact"].as_bool().unwrap_or(false);
                format!(
                    "Recovered to {}: {kept} operation(s) kept, {}{lost} lost.",
                    result["path"].as_str().unwrap_or("a new file"),
                    if exact { "" } else { "at least " },
                )
            }
        };
    }
}

impl Model for App {
    type Msg = Msg;

    fn update(&mut self, msg: Msg) -> Command<Msg> {
        // A tick arrives many times a second and must stay cheap: it does not
        // checkpoint, since nothing it does changes what a checkpoint holds.
        if msg == Msg::AutosaveTick {
            self.autosave_tick(std::time::Instant::now());
            return Command::None;
        }
        match msg {
            // Handled above, before any checkpoint.
            Msg::AutosaveTick => {}
            Msg::RecoverFile => self.recover_refused(),
            Msg::New(kind) => {
                if self.session.as_ref().is_some_and(Session::is_dirty) {
                    self.status =
                        "Save the current changes before creating another document.".into();
                } else {
                    match Session::create(kind) {
                        Ok(session) => {
                            self.workspace = workspace_for(&session);
                            self.session = Some(session);
                            self.autosave.reset();
                            self.refused_open = None;
                            self.selected = None;
                            self.hits.clear();
                            self.pane = Pane::Page;
                            self.status = format!("Created a new {kind}.");
                        }
                        Err(why) => self.status = why.to_string(),
                    }
                }
            }
            Msg::Recover => {
                let result =
                    self.recovery_action("restore_latest_recovery", &serde_json::json!({}));
                self.status = result.to_string();
            }
            Msg::Open(path) => self.open_path(&path),
            Msg::ShowPane(pane) => self.pane = pane,
            // Typed characters accumulate, as in any search box. Replacing the
            // query here once left only the last keystroke in it.
            Msg::AppendQuery(text) => self.query.push_str(&text),
            Msg::BackspaceQuery => {
                self.query.pop();
            }
            Msg::Run(id) => {
                self.open_menu = None;
                return match self.command_msg(id) {
                    Some(command) => self.update(command),
                    None => {
                        self.status = format!("No command {id}.");
                        Command::None
                    }
                };
            }
            Msg::OpenMenu(menu) => {
                self.open_menu = if self.open_menu == Some(menu) {
                    None
                } else {
                    Some(menu)
                };
            }
            Msg::CloseMenu => self.open_menu = None,
            Msg::ShowWorkspace(workspace) => {
                self.open_menu = None;
                if workspace.available() {
                    self.workspace = workspace;
                    self.status = format!("{} workspace. New files open here.", workspace.label());
                } else {
                    self.status = format!("{} is not available yet.", workspace.label());
                }
            }
            Msg::ToggleInspector => self.inspector_open = !self.inspector_open,
            Msg::ToggleDark => {
                self.mode = match self.mode {
                    Mode::Light => Mode::Dark,
                    Mode::Dark => Mode::Light,
                };
            }
            Msg::NextPage => {
                if let Some(session) = &mut self.session {
                    session.next_page();
                }
            }
            Msg::PreviousPage => {
                if let Some(session) = &mut self.session {
                    session.previous_page();
                }
            }
            Msg::ZoomIn => {
                if let Some(session) = &mut self.session {
                    let zoom = session.zoom();
                    session.set_zoom(zoom * 1.25);
                }
            }
            Msg::ZoomOut => {
                if let Some(session) = &mut self.session {
                    let zoom = session.zoom();
                    session.set_zoom(zoom / 1.25);
                }
            }
            Msg::RunSearch => {
                if let Some(session) = &self.session {
                    self.hits = session.search(&self.query);
                    self.status = format!("{} result(s) for \"{}\"", self.hits.len(), self.query);
                    self.pane = Pane::Search;
                }
            }
            Msg::SelectBlock(index) => self.selected = Some(index),
            Msg::DeleteSelected => {
                if let (Some(session), Some(index)) = (&mut self.session, self.selected)
                    && let Some(id) = session.blocks().get(index).map(|(id, _)| *id)
                {
                    match session.delete_block(ACTOR_USER, id) {
                        Ok(_) => {
                            self.status = "Deleted a block.".into();
                            self.selected = None;
                        }
                        Err(refusal) => self.status = refusal.because,
                    }
                }
            }
            Msg::Undo | Msg::Redo => {
                if let Some(session) = &mut self.session {
                    self.status = match session.undo_or_redo(ACTOR_USER, msg == Msg::Redo) {
                        Ok(_) => {
                            self.selected = None;
                            if msg == Msg::Redo {
                                "Redid a transaction.".into()
                            } else {
                                "Undid a transaction.".into()
                            }
                        }
                        Err(refusal) => refusal.because,
                    };
                }
            }
            Msg::Save => {
                if let Some(session) = &mut self.session {
                    self.status = match session.save_file(None) {
                        Ok((path, length)) => {
                            self.autosave.saved();
                            format!("Saved {length} bytes to {}", path.display())
                        }
                        Err(why) => format!("Could not save: {why}"),
                    };
                }
            }
            Msg::Export(to) => {
                if let Some(session) = &self.session {
                    let output = if to == "xlsx" {
                        session.export_xlsx()
                    } else if to == "ods" {
                        session.export_ods()
                    } else if to == "docx" {
                        session.export_docx()
                    } else {
                        session.export(&to).map(String::into_bytes)
                    };
                    self.status = match output {
                        Ok(bytes) => {
                            let extension = if to == "markdown" { "md" } else { &to };
                            let path = format!("document.{extension}");
                            match irondocuments::file_io::write_atomic(
                                std::path::Path::new(&path),
                                &bytes,
                            ) {
                                Ok(()) => format!("Exported {path}."),
                                Err(why) => format!("Could not write {path}: {why}"),
                            }
                        }
                        Err(why) => format!("Could not export: {why}"),
                    };
                }
            }
        }
        self.checkpoint_current();
        Command::None
    }

    fn view(&self, frame: &mut Frame<'_>) {
        // Rebuilt every frame, so a control that moves takes its hit area with
        // it. A later entry is drawn on top, so `handle_event` tries the last
        // registered control first.
        self.buttons.borrow_mut().clear();
        let area = frame.area;
        let palette = self.palette();
        frame.painter().fill_rect(area, palette.window, 0.0);
        let shell = chrome::shell(area, self.inspector_open);

        self.view_menu_bar(shell.menu, frame);
        self.view_rail(shell.rail, frame);
        self.view_content(shell.content, frame);
        if self.inspector_open {
            self.view_inspector(shell.inspector, frame);
        }
        self.view_status(shell.status, frame);
        if let Some(menu) = self.open_menu {
            self.view_dropdown(menu, frame);
        }
    }

    fn handle_event(&self, event: Event) -> Option<Msg> {
        match event {
            // Press only. The backend reports a key twice, once pressed and
            // once released, so matching on the code alone ran every shortcut
            // twice -- one press of Right advanced two pages.
            Event::Key(KeyEvent {
                code,
                kind: dewey::event::KeyEventKind::Press,
                ..
            }) => self.key_message(code),
            // Dewey delivers a tick at about 60 Hz; autosave checks on each.
            Event::Tick => Some(Msg::AutosaveTick),
            Event::Mouse(ref mouse) if mouse.is_click() => {
                let hit = self
                    .buttons
                    .borrow()
                    .iter()
                    .rev()
                    .find(|(rect, _)| rect.contains(mouse.position))
                    .map(|(_, msg)| msg.clone());
                if hit.is_some() {
                    return hit;
                }
                // A click anywhere else dismisses an open menu and does nothing
                // more, so it cannot also select a block underneath it.
                if self.open_menu.is_some() {
                    return Some(Msg::CloseMenu);
                }
                self.input_state.borrow_mut().focused = false;

                // A click in the outline selects the row under it. Row height
                // is the list widget's, so this stays in step with what is
                // actually drawn rather than assuming a constant.
                let outline = *self.outline_rect.borrow();
                if self.pane == Pane::Outline && outline.contains(mouse.position) {
                    let row = ((mouse.position.y - outline.y) / OUTLINE_ROW_HEIGHT) as usize;
                    return Some(Msg::SelectBlock(row));
                }
                None
            }
            // Dropping a file onto the window opens it — the most direct way
            // in, and the one a user tries first.
            Event::FileDrop(paths) => paths.first().map(|path| Msg::Open(path.clone())),
            Event::TextInput(text) => self.text_message(&text),
            _ => None,
        }
    }

    fn register_ontology(&self, registry: &mut OntologyRegistry) {

        ontology::register(registry);
        registry.register_schema(dewey::ontology::WidgetSchema::new(
            "NativeRecovery",
            "Native checkpoints: list_recoveries; restore_latest_recovery; restore_checkpoint(id); discard_checkpoint(id). Restoration requires a clean session and leaves restored work unsaved.",
            SemanticRole::Container,
        ));
    }

    fn execute_action(
        &mut self,
        _agent_id: &str,
        action: &str,
        params: &serde_json::Value,
    ) -> serde_json::Value {
        // Straight into the same session the buttons drive — see `actions`.
        let result = if action == "capabilities" {
            native_capabilities()
        } else if matches!(
            action,
            "list_recoveries"
                | "restore_latest_recovery"
                | "restore_checkpoint"
                | "discard_checkpoint"
        ) {
            self.recovery_action(action, params)
        } else {
            actions::execute(&mut self.session, action, params)
        };
        self.status = result
            .get("error")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Agent: {action}"));
        self.checkpoint_current();
        result
    }

    fn title(&self) -> &str {
        "IronDocuments Reader"
    }
}

impl App {
    /// What a key press means. Letters are shortcuts everywhere except the
    /// search box, where they are text: typing "store" must not save the file.
    fn key_message(&self, code: KeyCode) -> Option<Msg> {
        let searching = self.pane == Pane::Search;
        match code {
            KeyCode::Esc if self.open_menu.is_some() => return Some(Msg::CloseMenu),
            KeyCode::Esc if searching => return Some(Msg::ShowPane(Pane::Page)),
            KeyCode::Right | KeyCode::PageDown => return Some(Msg::NextPage),
            KeyCode::Left | KeyCode::PageUp => return Some(Msg::PreviousPage),
            _ => {}
        }
        if searching {
            return match code {
                KeyCode::Enter => Some(Msg::RunSearch),
                KeyCode::Backspace => Some(Msg::BackspaceQuery),
                _ => None,
            };
        }
        match code {
            KeyCode::Char('+') | KeyCode::Char('=') => Some(Msg::ZoomIn),
            KeyCode::Char('-') => Some(Msg::ZoomOut),
            KeyCode::Char('/') => Some(Msg::ShowPane(Pane::Search)),
            KeyCode::Char('o') => Some(Msg::ShowPane(Pane::Outline)),
            KeyCode::Char('p') => Some(Msg::ShowPane(Pane::Page)),
            KeyCode::Char('s') => Some(Msg::Save),
            KeyCode::Char('r') => Some(Msg::RecoverFile),
            _ => None,
        }
    }

    /// Typed text goes to the search box while it is showing. The `/` that
    /// opens search arrives as text too, and is not part of the query.
    fn text_message(&self, text: &str) -> Option<Msg> {
        if self.pane != Pane::Search || text.chars().any(char::is_control) {
            return None;
        }
        if text == "/" && self.query.is_empty() {
            return None;
        }
        Some(Msg::AppendQuery(text.to_string()))
    }

    /// Draw a control and record where it landed, so clicks reach `update`.
    fn button(
        &self,
        label: &str,
        agent_id: &'static str,
        msg: Msg,
        area: Rect,
        frame: &mut Frame<'_>,
    ) {
        let palette = self.palette();
        self.chip(label, agent_id, msg, area, palette.raised, palette.text, frame);
    }

    /// A control with explicit colours. Every clickable region goes through
    /// here or `button`, so the hit map and the drawing cannot disagree.
    #[allow(clippy::too_many_arguments)]
    fn chip(
        &self,
        label: &str,
        agent_id: &'static str,
        msg: Msg,
        area: Rect,
        background: Color,
        foreground: Color,
        frame: &mut Frame<'_>,
    ) {
        Button::new(label)
            .agent_id(agent_id)
            .style(
                Style::new()
                    .bg(background)
                    .fg(foreground)
                    .rounded(6.0)
                    .text_size(BODY_TEXT),
            )
            .render(area, frame);
        self.buttons.borrow_mut().push((area, msg));
    }

    fn view_menu_bar(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        frame.painter().fill_rect(area, palette.surface, 0.0);
        frame.painter().line(
            Position::new(area.x, area.bottom() - 0.5),
            Position::new(area.right(), area.bottom() - 0.5),
            palette.border,
            1.0,
        );

        Label::new("IronDocuments")
            .agent_id("app_name")
            .fg(palette.text)
            .text_size(BODY_TEXT)
            .bold()
            .render(
                Rect::new(area.x + 16.0, area.y, MENU_LABELS_X - 32.0, area.height),
                frame,
            );

        for (i, &(menu, agent_id)) in MENUS.iter().enumerate() {
            let label = Rect::new(
                area.x + MENU_LABELS_X + i as f32 * MENU_LABEL_WIDTH,
                area.y + 4.0,
                MENU_LABEL_WIDTH,
                area.height - 8.0,
            );
            let active = self.open_menu == Some(menu);
            let background = if active { palette.selection } else { palette.surface };
            self.chip(
                menu,
                agent_id,
                Msg::OpenMenu(menu),
                label,
                background,
                palette.text,
                frame,
            );
        }

        // The command bar: one place to search or run anything. It opens the
        // search box, the same as `/`.
        let bar = Rect::new(area.right() - 16.0 - 280.0, area.y + 5.0, 280.0, area.height - 10.0);
        self.chip(
            "Find or run a command",
            "command_bar",
            Msg::Run("find"),
            bar,
            palette.panel,
            palette.text_muted,
            frame,
        );
    }

    /// The dropdown under the open menu. Drawn last, so it sits on top of the
    /// content and wins a click where they overlap.
    fn view_dropdown(&self, menu: &'static str, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let index = MENUS
            .iter()
            .position(|(name, _)| *name == menu)
            .unwrap_or(0);
        let items: Vec<&ontology::ChromeCommand> = CHROME_COMMANDS
            .iter()
            .filter(|command| command.menu == menu)
            .collect();
        let panel = Rect::new(
            MENU_LABELS_X + index as f32 * MENU_LABEL_WIDTH,
            chrome::MENU_HEIGHT,
            DROPDOWN_WIDTH,
            items.len() as f32 * MENU_ROW_HEIGHT + 12.0,
        );
        frame.painter().fill_rect(panel, palette.raised, 8.0);
        frame.painter().stroke_rect(panel, palette.border, 1.0, 8.0);

        for (i, command) in items.iter().enumerate() {
            let row = Rect::new(
                panel.x + 6.0,
                panel.y + 6.0 + i as f32 * MENU_ROW_HEIGHT,
                DROPDOWN_WIDTH - 12.0,
                MENU_ROW_HEIGHT - 2.0,
            );
            self.chip(
                command.label,
                command.id,
                Msg::Run(command.id),
                row,
                palette.raised,
                palette.text,
                frame,
            );
            if !command.shortcut.is_empty() {
                Label::new(command.shortcut)
                    .fg(palette.text_muted)
                    .text_size(12.0)
                    .render(
                        Rect::new(row.right() - 72.0, row.y, 60.0, row.height),
                        frame,
                    );
            }
        }
    }

    /// The workspace rail: one icon per workspace. A workspace the engine has
    /// no model for is drawn dimmed and does not respond to a click.
    fn view_rail(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        frame.painter().fill_rect(area, palette.surface, 0.0);
        frame.painter().line(
            Position::new(area.right() - 0.5, area.y),
            Position::new(area.right() - 0.5, area.bottom()),
            palette.border,
            1.0,
        );

        for (i, workspace) in Workspace::ALL.iter().enumerate() {
            let button = Rect::new(area.x + 4.0, area.y + 8.0 + i as f32 * 52.0, 40.0, 40.0);
            let selected = self.workspace == *workspace;
            let color = if !workspace.available() {
                palette.disabled
            } else if selected {
                palette.accent
            } else {
                palette.text_muted
            };
            if workspace.available() {
                self.chip(
                    "",
                    workspace.command_id(),
                    Msg::Run(workspace.command_id()),
                    button,
                    if selected { palette.selection } else { palette.surface },
                    palette.text,
                    frame,
                );
            } else {
                // Not a Button: dewey paints a disabled button as a solid grey
                // block, which reads as a pressed control. The hover text is
                // carried by a Tooltip instead. Its "(?)" fallback is drawn in
                // the surface colour, so it is invisible.
                Tooltip::hover_only(format!("{} is not available yet", workspace.label()))
                    .agent_id(workspace.command_id())
                    .fg(palette.surface)
                    .render(button, frame);
            }
            if selected {
                frame.painter().fill_rect(
                    Rect::new(area.x, button.y + 8.0, 3.0, button.height - 16.0),
                    palette.accent,
                    1.5,
                );
            }
            chrome::draw_workspace_icon(frame.painter(), *workspace, button, color);
        }
    }

    /// The page, list or search results, inside the content region.
    fn view_content(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        // The page sits on the canvas colour so its edges read as paper;
        // lists sit on the window colour.
        let background = if self.pane == Pane::Page {
            palette.canvas
        } else {
            palette.window
        };
        frame.painter().fill_rect(area, background, 0.0);
        let inner = area.inner(&Margin::uniform(16.0));
        match self.pane {
            Pane::Page => self.view_page(inner, frame),
            Pane::Outline => self.view_outline(inner, frame),
            Pane::Search => self.view_search(inner, frame),
        }
    }

    /// The right-hand inspector: what is open, and whether it is saved.
    fn view_inspector(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        frame.painter().fill_rect(area, palette.panel, 0.0);
        frame.painter().line(
            Position::new(area.x + 0.5, area.y),
            Position::new(area.x + 0.5, area.bottom()),
            palette.border,
            1.0,
        );

        let inner = area.inner(&Margin::uniform(16.0));
        Label::new("Inspector")
            .fg(palette.text)
            .text_size(15.0)
            .bold()
            .render(Rect::new(inner.x, inner.y, inner.width, 22.0), frame);

        let mut y = inner.y + 36.0;
        let Some(session) = &self.session else {
            Label::new("Open a document to see its details.")
                .agent_id("inspector_empty")
                .fg(palette.text_muted)
                .text_size(BODY_TEXT)
                .render(Rect::new(inner.x, y, inner.width, 40.0), frame);
            return;
        };
        let state = if session.is_dirty() {
            "Edited, not saved"
        } else {
            "Saved"
        };
        let rows = [
            ("Title", session.display_title()),
            ("Format", session.format().label().to_string()),
            ("Pages", session.page_count().to_string()),
            ("State", state.to_string()),
        ];
        for (name, value) in rows {
            Label::new(name)
                .fg(palette.text_muted)
                .text_size(12.0)
                .render(Rect::new(inner.x, y, inner.width, 16.0), frame);
            Label::new(value)
                .fg(palette.text)
                .text_size(BODY_TEXT)
                .render(Rect::new(inner.x, y + 18.0, inner.width, 20.0), frame);
            y += 48.0;
        }
    }

    /// The status bar: the last message on the left, the position and save
    /// state on the right.
    fn view_status(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        frame.painter().fill_rect(area, palette.surface, 0.0);
        frame.painter().line(
            Position::new(area.x, area.y + 0.5),
            Position::new(area.right(), area.y + 0.5),
            palette.border,
            1.0,
        );
        Label::new(&self.status)
            .agent_id("status")
            .fg(palette.text)
            .text_size(12.0)
            .render(
                Rect::new(area.x + 12.0, area.y, area.width - 380.0, area.height),
                frame,
            );
        let position = match &self.session {
            Some(session) => format!(
                "Page {} of {}   {:.0}%   {}",
                session.page(),
                session.page_count(),
                session.zoom() * 100.0,
                if session.is_dirty() { "Edited" } else { "Saved" }
            ),
            None => String::new(),
        };
        Label::new(position)
            .agent_id("page_position")
            .fg(palette.text_muted)
            .text_size(12.0)
            .render(
                Rect::new(area.right() - 360.0, area.y, 348.0, area.height),
                frame,
            );
    }

    fn view_page(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let Some(session) = &self.session else {
            Label::new("Open a document to begin.")
                .agent_id("empty_state")
                .fg(palette.text_muted)
                .text_size(BODY_TEXT)
                .render(area, frame);
            return;
        };

        match session.display_list() {
            Ok(list) => {
                let transform = canvas::Transform::fit(&list, area, session.zoom());
                // Registered before painting so the page is addressable by an
                // agent even while its pixels are still being produced.
                frame.register_widget(
                    UiNode::new("DocumentCanvas", SemanticRole::Display)
                        .with_id("page_canvas")
                        .with_bounds(area.into())
                        .with_property("page", serde_json::json!(session.page()))
                        .with_property("ops", serde_json::json!(list.ops.len())),
                );
                // Only as many pixels as the page area can show.
                let budget = (area.width as f64 * area.height as f64).max(1.0) as usize;
                let textures = session.textures(budget);
                canvas::paint_page(
                    frame.painter(),
                    &list,
                    transform,
                    &textures,
                    session.fonts(),
                );
            }
            // Formats with no geometry are not a failure — the crate's standing
            // rule is to say so rather than invent coordinates.
            Err(why) => Label::new(format!("This page has no geometry: {why}"))
                .agent_id("page_unavailable")
                .fg(palette.text_muted)
                .text_size(BODY_TEXT)
                .render(area, frame),
        }
    }

    /// The outline's own controls, shown only where they apply.
    fn view_outline_actions(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let columns = Layout::new(
            Direction::Horizontal,
            [
                Constraint::Length(120.0),
                Constraint::Length(120.0),
                Constraint::Fill(1.0),
            ],
        )
        .split(area);

        self.button(
            "Delete block",
            "delete_block",
            Msg::DeleteSelected,
            columns[0],
            frame,
        );
        self.button(
            "Export .md",
            "export_markdown",
            Msg::Export("markdown".into()),
            columns[1],
            frame,
        );

        let selection = match self.selected {
            Some(index) => format!("  block {index} selected"),
            None => "  select a block to edit it".to_string(),
        };
        Label::new(selection)
            .agent_id("outline_selection")
            .fg(palette.text_muted)
            .text_size(BODY_TEXT)
            .render(columns[2], frame);
    }

    fn view_outline(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let Some(session) = &self.session else {
            return;
        };
        let rows = Layout::new(
            Direction::Vertical,
            [Constraint::Length(36.0), Constraint::Fill(1.0)],
        )
        .split(area);
        self.view_outline_actions(rows[0], frame);
        let area = rows[1];

        // Recorded so a click can be turned into a selection, the same way the
        // toolbar buttons are.
        *self.outline_rect.borrow_mut() = area;

        let items: Vec<String> = session
            .blocks()
            .iter()
            .map(|(id, block)| {
                let mut text = String::new();
                irondocuments::doc::block_text_into(block, &mut text);
                let text = text.trim();
                // Attribution in the outline, because "who wrote this" is the
                // question a document edited by agents raises constantly.
                match session.attribution(*id) {
                    Some((who, true, _)) => format!("[{who}] {}", truncate(text, 70)),
                    _ => truncate(text, 80),
                }
            })
            .collect();

        List::new(items)
            .agent_id("outline")
            .bg(palette.panel)
            .fg(palette.text)
            .render(area, frame, &mut self.outline_state.borrow_mut());
    }

    fn view_search(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let rows = Layout::new(
            Direction::Vertical,
            [
                Constraint::Length(32.0),
                Constraint::Length(12.0),
                Constraint::Fill(1.0),
            ],
        )
        .split(area);

        // The box shows the query the app holds, so what is typed and what is
        // searched are the same text.
        {
            let mut state = self.input_state.borrow_mut();
            state.text.clone_from(&self.query);
            state.cursor = state.text.len();
            state.focused = true;
        }
        TextInput::new()
            .placeholder("Type a word, then press Enter")
            .bg(palette.raised)
            .fg(palette.text)
            .agent_id("search_query")
            .render(rows[0], frame, &mut self.input_state.borrow_mut());

        if self.hits.is_empty() {
            let message = if self.query.is_empty() {
                "Search this document. Results appear here."
            } else {
                "No matches yet. Press Enter to search."
            };
            Label::new(message)
                .agent_id("search_empty")
                .fg(palette.text_muted)
                .text_size(BODY_TEXT)
                .render(rows[2], frame);
            return;
        }

        let results: Vec<String> = self
            .hits
            .iter()
            .map(|hit| match hit.score {
                Some(score) => format!("{:.2}  {}", score, truncate(&hit.text, 70)),
                None => truncate(&hit.text, 80),
            })
            .collect();

        List::new(results)
            .agent_id("search_results")
            .bg(palette.panel)
            .fg(palette.text)
            .render(rows[2], frame, &mut self.results_state.borrow_mut());
    }
}

/// Shorten to `limit` characters on a character boundary.
fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn native_capabilities() -> serde_json::Value {
    let mut capabilities = ontology::capabilities();
    for action in ontology::NATIVE_RECOVERY_ACTIONS {
        capabilities["actions"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!(action));
    }
    capabilities["native_recovery"] = serde_json::json!({"restore_checkpoint":{"id":"recovery ID"},"discard_checkpoint":{"id":"recovery ID"},"automatic_checkpoint":"after desktop mutations; confirmed saves clear this window checkpoint"});
    capabilities
}

fn main() -> std::result::Result<(), eframe::Error> {
    // Agent discovery without launching a window: an agent can ask what this
    // program does before deciding to drive it.
    if std::env::args().any(|arg| arg == "--capabilities") {
        println!("{:#}", native_capabilities());
        return Ok(());
    }

    let mut app = App::new();
    match irondoc_reader::recovery::RecoveryStore::user_default() {
        Ok(store) => app.recovery = Some(store),
        Err(error) => app.status = format!("Recovery unavailable: {error}"),
    }
    if let Some(path) = std::env::args().nth(1) {
        app.open_path(&path);
    }

    Program::new(app)
        .with_options(ProgramOptions {
            width: 1400.0,
            height: 800.0,
            ..Default::default()
        })
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dewey::event::{KeyEventKind, KeyModifiers};
    use irondoc_reader::ontology::Binding;

    #[test]
    fn desktop_checkpoints_agent_edits_restores_and_clears_only_owned_record() {
        use irondoc_reader::recovery::RecoveryStore;
        let root = std::env::temp_dir().join(RecoveryStore::new_id());
        let mut app = App::new();
        app.recovery = Some(RecoveryStore::new(root.clone()));
        app.session = Some(Session::create("document").unwrap());
        let edited = app.execute_action(
            "edit",
            "insert_block",
            &serde_json::json!({"markdown":"Recovered desktop edit"}),
        );
        assert!(edited.get("error").is_none(), "{edited}");
        let first_id = app.recovery_id.clone();
        assert!(app.session.as_ref().unwrap().is_dirty());
        let mut reopened = App::new();
        reopened.recovery = Some(RecoveryStore::new(root.clone()));
        let result = reopened.execute_action(
            "recovery",
            "restore_checkpoint",
            &serde_json::json!({"id":first_id}),
        );
        assert!(result.get("error").is_none(), "{result}");
        assert!(reopened.session.as_ref().unwrap().is_dirty());
        assert!(
            reopened
                .session
                .as_ref()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Recovered desktop edit")
        );
        let refusal = reopened.execute_action(
            "recovery",
            "restore_latest_recovery",
            &serde_json::json!({}),
        );
        assert!(refusal.get("error").is_some());
        let output = root.join("confirmed.adf");
        let saved = reopened.execute_action("save", "save", &serde_json::json!({"path":output}));
        assert!(saved.get("error").is_none(), "{saved}");
        let entries = app.recovery.as_ref().unwrap().list().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["id"], first_id);
        let discarded =
            app.recovery_action("discard_checkpoint", &serde_json::json!({"id":first_id}));
        assert!(discarded.get("error").is_none());
        for entry in std::fs::read_dir(&root).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn desktop_autosaves_an_opened_adf_after_idle_but_never_an_import() {
        use std::time::{Duration, Instant};
        let directory =
            std::env::temp_dir().join(format!("irondoc-desktop-autosave-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let adf = directory.join("note.adf");
        let markdown = directory.join("report.md");
        let mut seed = Session::open(b"# Report\n\nOriginal.\n".to_vec()).unwrap();
        std::fs::write(&adf, seed.save().unwrap()).unwrap();
        std::fs::write(&markdown, b"# Report\n\nOriginal.\n").unwrap();

        let start = Instant::now();
        let mut app = App::new();
        app.open_path(adf.to_str().unwrap());
        let session = app.session.as_mut().unwrap();
        session
            .insert_block(
                ACTOR_USER,
                None,
                irondocuments::doc::Block::paragraph("Autosaved."),
            )
            .unwrap();
        // Dirty, but not yet idle for the debounce: nothing is written.
        app.autosave_tick(start);
        assert!(app.session.as_ref().unwrap().is_dirty());
        app.autosave_tick(start + Duration::from_secs(3));
        assert!(!app.session.as_ref().unwrap().is_dirty());
        assert!(app.status.starts_with("Autosaved to"), "{}", app.status);
        let reopened = Session::open_file(&adf).unwrap();
        assert!(reopened.export("text").unwrap().contains("Autosaved."));

        // An import has no target the user chose: edits stay in memory.
        app.open_path(markdown.to_str().unwrap());
        app.session
            .as_mut()
            .unwrap()
            .insert_block(
                ACTOR_USER,
                None,
                irondocuments::doc::Block::paragraph("Local."),
            )
            .unwrap();
        let later = Instant::now() + Duration::from_secs(120);
        app.autosave_tick(later);
        app.autosave_tick(later + Duration::from_secs(120));
        assert!(app.session.as_ref().unwrap().is_dirty());
        assert!(!directory.join("report.adf").exists());
        assert_eq!(
            std::fs::read(&markdown).unwrap(),
            b"# Report\n\nOriginal.\n"
        );
        for entry in std::fs::read_dir(&directory).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn desktop_offers_recovery_for_a_damaged_adf_and_writes_a_sibling() {
        let directory =
            std::env::temp_dir().join(format!("irondoc-desktop-recover-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let damaged = directory.join("damaged.adf");
        let mut seed = Session::create("document").unwrap();
        seed.insert_block(
            ACTOR_USER,
            None,
            irondocuments::doc::Block::paragraph("Kept."),
        )
        .unwrap();
        let whole = seed.prepare_save().unwrap().bytes;
        std::fs::write(&damaged, &whole[..whole.len() - 9]).unwrap();

        let mut app = App::new();
        app.open_path(damaged.to_str().unwrap());
        assert!(app.session.is_none());
        assert!(app.status.contains("Press R to recover"), "{}", app.status);
        let _ = app.update(Msg::RecoverFile);
        assert!(app.status.starts_with("Recovered to"), "{}", app.status);
        assert!(directory.join("damaged.recovered.adf").exists());
        for entry in std::fs::read_dir(&directory).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn desktop_save_refuses_disk_conflict_and_agent_save_as_preserves_pending_edits() {
        let directory =
            std::env::temp_dir().join(format!("irondoc-desktop-conflict-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("opened.adf");
        let mut seed = Session::open(b"# Report\n\nOriginal.\n".to_vec()).unwrap();
        std::fs::write(&path, seed.save().unwrap()).unwrap();
        let mut app = App::new();
        app.open_path(path.to_str().unwrap());
        let session = app.session.as_mut().unwrap();
        session
            .replace_block(
                ACTOR_USER,
                session.blocks()[1].0,
                irondocuments::doc::Block::paragraph("Local work."),
            )
            .unwrap();
        std::fs::write(&path, b"External replacement").unwrap();
        let _ = app.update(Msg::Save);
        assert!(app.status.contains("changed since open"));
        assert!(app.session.as_ref().unwrap().is_dirty());
        assert_eq!(std::fs::read(&path).unwrap(), b"External replacement");
        app.open_path(path.to_str().unwrap());
        assert!(app.status.contains("Save the current changes"));
        assert!(
            app.session
                .as_ref()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Local work.")
        );
        let recovery = directory.join("recovered.adf");
        let result = app.execute_action("save", "save", &serde_json::json!({"path":recovery}));
        assert!(result.get("error").is_none(), "{result}");
        assert!(!app.session.as_ref().unwrap().is_dirty());
        assert!(
            Session::open_file(&recovery)
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Local work.")
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"External replacement");
        for entry in std::fs::read_dir(&directory).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        std::fs::remove_dir(directory).unwrap();
    }

    /// The search box is an append-only text field: each typed piece joins the
    /// query, and Backspace takes one character back. It used to replace the
    /// query with each event, so only the last keystroke survived.
    #[test]
    fn search_box_appends_typed_text_and_backspace_edits_it() {
        let mut app = App::new();
        app.pane = Pane::Search;
        for piece in ["s", "t", "o", "r", "e"] {
            let _ = app.update(Msg::AppendQuery(piece.into()));
        }
        assert_eq!(app.query, "store");
        let _ = app.update(Msg::BackspaceQuery);
        assert_eq!(app.query, "stor");
        let _ = app.update(Msg::BackspaceQuery);
        let _ = app.update(Msg::BackspaceQuery);
        let _ = app.update(Msg::BackspaceQuery);
        let _ = app.update(Msg::BackspaceQuery);
        assert_eq!(app.query, "", "backspace past the start is a no-op");
    }

    #[test]
    fn typed_text_reaches_the_search_box_only_while_it_is_showing() {
        let mut app = App::new();
        assert_eq!(app.handle_event(Event::TextInput("s".into())), None);
        app.pane = Pane::Search;
        assert_eq!(
            app.handle_event(Event::TextInput("s".into())),
            Some(Msg::AppendQuery("s".into()))
        );
        assert_eq!(app.handle_event(Event::TextInput("\u{8}".into())), None);
    }

    /// In the search box a letter is text, not a shortcut: typing "store" must
    /// not save the document, and typing "o" must not switch to the outline.
    #[test]
    fn letters_are_text_not_shortcuts_while_searching() {
        let mut app = App::new();
        app.pane = Pane::Search;
        for letter in ['s', 'o', 'p', 'r', '/', '+', '-'] {
            assert_eq!(
                app.handle_event(key(KeyCode::Char(letter), KeyEventKind::Press)),
                None,
                "{letter:?} must not act as a shortcut in the search box"
            );
        }
        assert_eq!(
            app.handle_event(key(KeyCode::Enter, KeyEventKind::Press)),
            Some(Msg::RunSearch)
        );
        assert_eq!(
            app.handle_event(key(KeyCode::Esc, KeyEventKind::Press)),
            Some(Msg::ShowPane(Pane::Page))
        );
    }

    /// The `/` that opens search is delivered as text as well as a key. It
    /// must not become the first character of the query.
    #[test]
    fn the_slash_that_opens_search_is_not_typed_into_it() {
        let mut app = App::new();
        app.pane = Pane::Search;
        assert_eq!(app.handle_event(Event::TextInput("/".into())), None);
        app.query = "a".into();
        assert_eq!(
            app.handle_event(Event::TextInput("/".into())),
            Some(Msg::AppendQuery("/".into()))
        );
    }

    #[test]
    fn every_registry_command_resolves_to_a_message() {
        let app = App::new();
        for command in CHROME_COMMANDS {
            // Opening a file has no message: it needs a path and the window has
            // no dialog to ask for one. Drag-and-drop and the command line are
            // its routes, and the registry records it as GUI-only.
            if command.id == "open" {
                assert!(matches!(command.binding, Binding::GuiOnly(_)));
                continue;
            }
            assert!(
                app.command_msg(command.id).is_some(),
                "{} has no message",
                command.id
            );
        }
        assert!(app.command_msg("no_such_command").is_none());
    }

    /// The palette and the capabilities document are both built from the same
    /// registry; this keeps the served description in step with it.
    #[test]
    fn the_served_capabilities_list_every_command() {
        let served = native_capabilities();
        let chrome = served["chrome"].as_array().expect("chrome commands");
        assert_eq!(chrome.len(), CHROME_COMMANDS.len());
        for command in CHROME_COMMANDS {
            assert!(
                chrome.iter().any(|entry| entry["id"] == command.id),
                "{} is not served",
                command.id
            );
        }
    }

    #[test]
    fn a_menu_opens_then_closes_when_its_item_runs() {
        let mut app = App::new();
        let _ = app.update(Msg::OpenMenu("File"));
        assert_eq!(app.open_menu, Some("File"));
        let _ = app.update(Msg::OpenMenu("File"));
        assert_eq!(app.open_menu, None, "the same label toggles it shut");
        let _ = app.update(Msg::OpenMenu("View"));
        let _ = app.update(Msg::Run("toggle_inspector"));
        assert_eq!(app.open_menu, None);
        assert!(!app.inspector_open);
    }

    #[test]
    fn a_click_outside_an_open_menu_only_closes_it() {
        let mut app = App::new();
        app.open_menu = Some("Edit");
        let click = dewey::event::MouseEvent {
            kind: dewey::event::MouseEventKind::Click(dewey::event::MouseButton::Left),
            position: Position::new(700.0, 500.0),
            modifiers: dewey::event::KeyModifiers::empty(),
        };
        assert_eq!(
            app.handle_event(Event::Mouse(click)),
            Some(Msg::CloseMenu)
        );
    }

    #[test]
    fn the_dark_theme_switches_the_palette_both_ways() {
        let mut app = App::new();
        assert_eq!(app.palette(), Palette::light());
        let _ = app.update(Msg::ToggleDark);
        assert_eq!(app.palette(), Palette::dark());
        let _ = app.update(Msg::ToggleDark);
        assert_eq!(app.palette(), Palette::light());
    }

    /// The rail follows the open file: a workbook shows under Spreadsheets.
    #[test]
    fn the_rail_follows_the_kind_of_document_open() {
        let workbook = Session::create("spreadsheet").unwrap();
        let document = Session::create("document").unwrap();
        assert_eq!(workspace_for(&workbook), Workspace::Spreadsheets);
        assert_eq!(workspace_for(&document), Workspace::Documents);
        let mut app = App::new();
        let _ = app.update(Msg::New("spreadsheet"));
        assert_eq!(app.workspace, Workspace::Spreadsheets);
    }

    #[test]
    fn an_unavailable_workspace_is_not_selected() {
        let mut app = App::new();
        let _ = app.update(Msg::ShowWorkspace(Workspace::Notes));
        assert_eq!(app.workspace, Workspace::Documents);
        assert!(app.status.contains("not available"), "{}", app.status);
        let _ = app.update(Msg::ShowWorkspace(Workspace::Slides));
        assert_eq!(app.workspace, Workspace::Slides);
    }

    fn key(code: KeyCode, kind: KeyEventKind) -> Event {
        Event::Key(KeyEvent {
            code,
            modifiers: KeyModifiers::empty(),
            kind,
        })
    }

    /// A key is reported twice by the backend, pressed and released. Acting on
    /// both ran every shortcut twice: one press of Right advanced two pages,
    /// which is what running the app actually looked like.
    #[test]
    fn a_key_release_does_not_repeat_the_action() {
        let app = App::new();

        assert_eq!(
            app.handle_event(key(KeyCode::Right, KeyEventKind::Press)),
            Some(Msg::NextPage),
            "a press must act"
        );
        assert_eq!(
            app.handle_event(key(KeyCode::Right, KeyEventKind::Release)),
            None,
            "a release must not act, or every shortcut fires twice"
        );
    }

    /// The same for every other binding, so a future one cannot regress alone.
    #[test]
    fn no_shortcut_acts_on_release() {
        let app = App::new();
        for code in [
            KeyCode::Right,
            KeyCode::Left,
            KeyCode::PageDown,
            KeyCode::PageUp,
            KeyCode::Char('+'),
            KeyCode::Char('='),
            KeyCode::Char('-'),
            KeyCode::Char('/'),
            KeyCode::Char('o'),
            KeyCode::Char('p'),
            KeyCode::Char('s'),
        ] {
            assert!(
                app.handle_event(key(code, KeyEventKind::Press)).is_some(),
                "{code:?} should act on press"
            );
            assert_eq!(
                app.handle_event(key(code, KeyEventKind::Release)),
                None,
                "{code:?} must not act on release"
            );
        }
    }
}
