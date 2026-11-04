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

use irondoc_reader::{actions, canvas, ontology, session};

use std::cell::RefCell;

use dewey::prelude::*;
use dewey::widget::input::TextInputState;
use dewey::widget::list::ListState;

use irondoc_reader::autosave::Autosave;
use session::{ACTOR_USER, Hit, Session};

/// Height of one outline row, matching what the list widget draws.
const OUTLINE_ROW_HEIGHT: f32 = 24.0;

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
    SetQuery(String),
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
                    session.title(),
                    session.format().label(),
                    session.page_count()
                );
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
            Msg::SetQuery(query) => self.query = query,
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
        let rows = Layout::new(
            Direction::Vertical,
            [
                Constraint::Length(34.0), // toolbar
                Constraint::Fill(1.0),    // content
                Constraint::Length(24.0), // status
            ],
        )
        .split(frame.area);

        self.view_toolbar(rows[0], frame);
        match self.pane {
            Pane::Page => self.view_page(rows[1], frame),
            Pane::Outline => self.view_outline(rows[1], frame),
            Pane::Search => self.view_search(rows[1], frame),
        }
        Label::new(&self.status)
            .agent_id("status")
            .render(rows[2], frame);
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
            }) => match code {
                KeyCode::Right | KeyCode::PageDown => Some(Msg::NextPage),
                KeyCode::Left | KeyCode::PageUp => Some(Msg::PreviousPage),
                KeyCode::Char('+') | KeyCode::Char('=') => Some(Msg::ZoomIn),
                KeyCode::Char('-') => Some(Msg::ZoomOut),
                KeyCode::Char('/') => Some(Msg::ShowPane(Pane::Search)),
                KeyCode::Char('o') => Some(Msg::ShowPane(Pane::Outline)),
                KeyCode::Char('p') => Some(Msg::ShowPane(Pane::Page)),
                KeyCode::Char('s') => Some(Msg::Save),
                KeyCode::Char('r') => Some(Msg::RecoverFile),
                _ => None,
            },
            // Dewey delivers a tick at about 60 Hz; autosave checks on each.
            Event::Tick => Some(Msg::AutosaveTick),
            Event::Mouse(ref mouse) if mouse.is_click() => {
                let hit = self
                    .buttons
                    .borrow()
                    .iter()
                    .find(|(rect, _)| rect.contains(mouse.position))
                    .map(|(_, msg)| msg.clone());
                if hit.is_some() {
                    return hit;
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
            Event::TextInput(text) => Some(Msg::SetQuery(text)),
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
    /// Draw a button and record where it landed, so clicks reach `update`.
    fn button(&self, label: &str, agent_id: &str, msg: Msg, area: Rect, frame: &mut Frame<'_>) {
        Button::new(label).agent_id(agent_id).render(area, frame);
        self.buttons.borrow_mut().push((area, msg));
    }

    fn view_toolbar(&self, area: Rect, frame: &mut Frame<'_>) {
        // Rebuilt every frame, so a button that moves takes its hit area with
        // it rather than leaving a stale rectangle behind.
        self.buttons.borrow_mut().clear();

        let columns = Layout::new(
            Direction::Horizontal,
            [
                Constraint::Length(90.0),
                Constraint::Length(90.0),
                Constraint::Length(90.0),
                Constraint::Length(70.0),
                Constraint::Length(70.0),
                Constraint::Fill(1.0),
                Constraint::Length(80.0),
                Constraint::Length(75.0),
                Constraint::Length(75.0),
                Constraint::Length(75.0),
                Constraint::Length(80.0),
                Constraint::Length(65.0),
                Constraint::Length(65.0),
                Constraint::Length(75.0),
            ],
        )
        .split(area);

        self.button(
            "Page [p]",
            "show_page",
            Msg::ShowPane(Pane::Page),
            columns[0],
            frame,
        );
        self.button(
            "Outline [o]",
            "show_outline",
            Msg::ShowPane(Pane::Outline),
            columns[1],
            frame,
        );
        self.button(
            "Search [/]",
            "show_search",
            Msg::RunSearch,
            columns[2],
            frame,
        );
        self.button(
            "Prev",
            "previous_page",
            Msg::PreviousPage,
            columns[3],
            frame,
        );
        self.button("Next", "next_page", Msg::NextPage, columns[4], frame);

        let position = match &self.session {
            Some(session) => format!(
                "  {} / {}   {:.0}%{}",
                session.page(),
                session.page_count(),
                session.zoom() * 100.0,
                if session.is_dirty() {
                    "   (edited)"
                } else {
                    ""
                }
            ),
            None => String::new(),
        };
        Label::new(position)
            .agent_id("page_position")
            .render(columns[5], frame);

        self.button("Save [s]", "save", Msg::Save, columns[6], frame);
        self.button(
            "New doc",
            "new_document",
            Msg::New("document"),
            columns[7],
            frame,
        );
        self.button(
            "New cells",
            "new_spreadsheet",
            Msg::New("spreadsheet"),
            columns[8],
            frame,
        );
        self.button(
            "New slides",
            "new_presentation",
            Msg::New("presentation"),
            columns[9],
            frame,
        );
        let target = if self.session.as_ref().and_then(Session::workbook).is_some() {
            "xlsx"
        } else {
            "docx"
        };
        self.button(
            "Export",
            "export",
            Msg::Export(target.into()),
            columns[10],
            frame,
        );
        self.button("Undo", "undo", Msg::Undo, columns[11], frame);
        self.button("Redo", "redo", Msg::Redo, columns[12], frame);
        self.button(
            "Recover",
            "restore_latest_recovery",
            Msg::Recover,
            columns[13],
            frame,
        );
    }

    /// The outline's own controls, shown only where they apply.
    fn view_outline_actions(&self, area: Rect, frame: &mut Frame<'_>) {
        let columns = Layout::new(
            Direction::Horizontal,
            [
                Constraint::Length(110.0),
                Constraint::Length(110.0),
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
            .render(columns[2], frame);
    }

    fn view_page(&self, area: Rect, frame: &mut Frame<'_>) {
        let Some(session) = &self.session else {
            Label::new("Open a document to begin.")
                .agent_id("empty_state")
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
                .render(area, frame),
        }
    }

    fn view_outline(&self, area: Rect, frame: &mut Frame<'_>) {
        let Some(session) = &self.session else {
            return;
        };
        let rows = Layout::new(
            Direction::Vertical,
            [Constraint::Length(30.0), Constraint::Fill(1.0)],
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

        List::new(items).agent_id("outline").render(
            area,
            frame,
            &mut self.outline_state.borrow_mut(),
        );
    }

    fn view_search(&self, area: Rect, frame: &mut Frame<'_>) {
        let rows = Layout::new(
            Direction::Vertical,
            [Constraint::Length(30.0), Constraint::Fill(1.0)],
        )
        .split(area);

        TextInput::new().agent_id("search_query").render(
            rows[0],
            frame,
            &mut self.input_state.borrow_mut(),
        );

        let results: Vec<String> = self
            .hits
            .iter()
            .map(|hit| match hit.score {
                Some(score) => format!("{:.2}  {}", score, truncate(&hit.text, 70)),
                None => truncate(&hit.text, 80),
            })
            .collect();

        List::new(results).agent_id("search_results").render(
            rows[1],
            frame,
            &mut self.results_state.borrow_mut(),
        );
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
    for action in [
        "list_recoveries",
        "restore_latest_recovery",
        "restore_checkpoint",
        "discard_checkpoint",
    ] {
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
