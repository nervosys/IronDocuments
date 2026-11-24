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
//!
//! Each open document is a tab ([`tabs::TabStrip`]). The window's own state is
//! only what is shown: which tab is active, which menu is open, the palette and
//! the close prompt. Tab operations (open, new, close, switch) are answered
//! here because the strip lives here; every document operation is answered by
//! [`actions::execute`] against the active tab's session.

use irondoc_reader::chrome::{self, Workspace};
use irondoc_reader::dialogs::FileDialogs;
use irondoc_reader::ontology::{Binding, CHROME_COMMANDS};
use irondoc_reader::palette::{self, Target};
use irondoc_reader::recovery::RecoveryStore;
use irondoc_reader::ribbon;
use irondoc_reader::tabs::{DIRTY_CLOSE_REFUSAL, Tab, TabStrip};
use irondoc_reader::theme::{Mode, Palette};
use irondoc_reader::{actions, canvas, ontology, session};

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use dewey::event::KeyModifiers;
use dewey::prelude::*;
use dewey::widget::input::TextInputState;
use dewey::widget::list::ListState;

use session::{ACTOR_USER, Hit, Session};

/// Height of one outline row, matching what the list widget draws.
const OUTLINE_ROW_HEIGHT: f32 = 24.0;
/// Height of one dropdown row in the menu bar.
const MENU_ROW_HEIGHT: f32 = 30.0;
/// Width of each menu label in the menu bar.
const MENU_LABEL_WIDTH: f32 = 64.0;
/// Where the menu labels start, after the application name.
const MENU_LABELS_X: f32 = 140.0;
/// Width of a dropdown menu.
const DROPDOWN_WIDTH: f32 = 264.0;
/// Body text size. Chrome labels use it; document text uses its own fonts.
const BODY_TEXT: f32 = 13.0;
/// Widest a tab is drawn. Tabs share the strip when there are several.
const TAB_WIDTH: f32 = 208.0;
/// Narrowest a tab is drawn before the strip stops shrinking it.
const TAB_MIN_WIDTH: f32 = 120.0;
/// Rows the palette shows at once.
const PALETTE_ROWS: usize = 8;
/// Width of the command palette.
const PALETTE_WIDTH: f32 = 460.0;
/// The cell the spreadsheet ribbon writes to, as (row, column). The grid has no
/// selection yet (GUI_RIBBON R2), so the cell-formatting buttons act on A1.
const ACTIVE_CELL: (u32, u32) = (0, 0);
/// The same cell in the A1 notation a `set_style` scope takes.
const ACTIVE_RANGE: &str = "A1";
/// The fixed swatches the Red font and Yellow fill buttons apply. A colour
/// picker is a later control; these two keep the buttons honest about what
/// they do.
const RED_FONT: &str = "#C00000";
const YELLOW_FILL: &str = "#FFEE00";
/// Stable agent ids for the ribbon's tabs.
const RIBBON_TAB_IDS: [&str; 8] = [
    "ribbon_tab_0", "ribbon_tab_1", "ribbon_tab_2", "ribbon_tab_3", "ribbon_tab_4",
    "ribbon_tab_5", "ribbon_tab_6", "ribbon_tab_7",
];

/// Stable agent ids for the tab and palette controls. Dewey wants a `'static`
/// id per control, so the controls take their id from these by position.
const TAB_IDS: [&str; 8] = [
    "tab_0", "tab_1", "tab_2", "tab_3", "tab_4", "tab_5", "tab_6", "tab_7",
];
const TAB_CLOSE_IDS: [&str; 8] = [
    "tab_close_0", "tab_close_1", "tab_close_2", "tab_close_3", "tab_close_4", "tab_close_5",
    "tab_close_6", "tab_close_7",
];
const PALETTE_IDS: [&str; PALETTE_ROWS] = [
    "palette_0", "palette_1", "palette_2", "palette_3", "palette_4", "palette_5", "palette_6",
    "palette_7",
];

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

/// The file types the open dialog offers first.
const OPENABLE: &[&str] = &[
    "adf", "pdf", "docx", "doc", "odt", "rtf", "xlsx", "ods", "xls", "pptx", "odp", "md",
    "markdown", "html", "htm", "txt", "csv", "epub",
];

/// The operating system's dialogs, through `rfd`. Only the desktop binary has
/// them; the portable core asks for a path through [`FileDialogs`] instead.
struct NativeDialogs;

impl FileDialogs for NativeDialogs {
    fn pick_open(&mut self) -> Option<PathBuf> {
        rfd::FileDialog::new()
            .add_filter("Documents", OPENABLE)
            .add_filter("All files", &["*"])
            .pick_file()
    }

    fn pick_save(&mut self, suggested_name: &str, extension: &str) -> Option<PathBuf> {
        rfd::FileDialog::new()
            .set_file_name(suggested_name)
            .add_filter(extension, &[extension])
            .save_file()
    }
}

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

/// The answer to "this document has unsaved changes".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseChoice {
    Save,
    Discard,
    Cancel,
}

/// The command palette while it is open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PaletteState {
    query: String,
    /// Index into the entries the query matches.
    selected: usize,
}

struct App {
    /// Every open document, each with its own session.
    tabs: TabStrip,
    /// Where paths come from when a person opens or saves something.
    dialogs: Box<dyn FileDialogs>,
    recovery: Option<RecoveryStore>,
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
    /// The dropdown menu open under the menu bar, by name.
    open_menu: Option<&'static str>,
    /// The workspace the rail has selected.
    workspace: Workspace,
    /// Whether the right-hand inspector is shown.
    inspector_open: bool,
    /// Light or dark chrome. Light until the owner's system preference is read.
    mode: Mode,
    /// The command palette, while it is open.
    command_palette: Option<PaletteState>,
    /// A tab whose close is waiting for Save, Discard or Cancel.
    confirm_close: Option<usize>,
    /// Where the pointer was last seen over the window. Drives hover
    /// backgrounds and the rail's tooltips; a click does not need it.
    pointer: Option<Position>,
    /// The ribbon tab shown, as an index into the workspace's tabs.
    ribbon_tab: usize,
    /// Keeps the ribbon's groups open even where the window would collapse them.
    ribbon_pinned: bool,
    /// A collapsed ribbon's groups, opened by clicking its tab.
    ribbon_peek: bool,
    /// How far the group band is scrolled, in pixels. The view clamps it.
    ribbon_scroll: f32,
    /// The window's size as last drawn. The ribbon's collapse rule reads it,
    /// because an update arrives without a frame.
    last_area: Cell<Rect>,
    /// What each drawn toolbar and ribbon control says on hover, by its
    /// rectangle. Rebuilt every frame with the controls.
    tips: RefCell<Vec<(Rect, String)>>,
}

#[derive(Debug, Clone, PartialEq)]
enum Msg {
    New(&'static str),
    /// Ask the operating system for a file to open.
    OpenDialog,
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
    /// Save to a path the person picks.
    SaveAs,
    Undo,
    Redo,
    Export(String),
    Recover,
    /// Periodic tick from the shell: checks whether an autosave is due.
    AutosaveTick,
    /// Recover the damaged ADF file that last failed to open.
    RecoverFile,
    /// Close the active tab, asking first if it has unsaved changes.
    CloseTab,
    /// Close the tab whose own close control was clicked, asking first if it
    /// has unsaved changes. The control is a pointer target, not a command: the
    /// agent's equivalent is `close(index)`.
    CloseTabAt(usize),
    /// Open each dropped file in its own tab.
    OpenPaths(Vec<String>),
    /// The pointer moved, or left the window (`None`). Not a command, and not
    /// checkpointed.
    Pointer(Option<Position>),
    /// Answer the close prompt.
    ConfirmClose(CloseChoice),
    ActivateTab(usize),
    NextTab,
    /// Open the palette, or close it if it is already open.
    OpenPalette,
    ClosePalette,
    PaletteText(String),
    PaletteBackspace,
    /// Move the palette selection by this many rows, wrapping.
    PaletteMove(isize),
    /// Run the entry at this index of what the query matches.
    PaletteRun(usize),
    /// Show a ribbon tab. In a collapsed ribbon the active tab toggles its groups.
    RibbonTab(usize),
    /// Run a ribbon button that has no menu item of its own, by id.
    Ribbon(&'static str),
    /// Scroll the ribbon's group band by this many pixels.
    RibbonScroll(f32),
    /// Keep the ribbon's groups open at every size, or let them collapse.
    ToggleRibbonPin,
}

impl App {
    fn new() -> App {
        App::with_dialogs(Box::new(NativeDialogs))
    }

    fn with_dialogs(dialogs: Box<dyn FileDialogs>) -> App {
        App {
            tabs: TabStrip::new(),
            dialogs,
            recovery: None,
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
            open_menu: None,
            workspace: Workspace::Documents,
            inspector_open: true,
            mode: Mode::Light,
            command_palette: None,
            confirm_close: None,
            pointer: None,
            ribbon_tab: 0,
            ribbon_pinned: false,
            ribbon_peek: false,
            ribbon_scroll: 0.0,
            last_area: Cell::new(Rect::new(0.0, 0.0, 1400.0, 800.0)),
            tips: RefCell::new(Vec::new()),
        }
    }

    /// Whether the ribbon's groups are drawn in place, from the last window size.
    fn ribbon_expanded(&self) -> bool {
        let content = chrome::shell(self.last_area.get(), self.inspector_open).content;
        chrome::ribbon_expanded(content, self.ribbon_pinned)
    }

    /// The tab shown, clamped to the current workspace's tabs.
    fn ribbon_tab_index(&self) -> usize {
        self.ribbon_tab
            .min(ribbon::tabs(self.workspace).len().saturating_sub(1))
    }

    fn ribbon_tab_name(&self) -> &'static str {
        ribbon::tabs(self.workspace)[self.ribbon_tab_index()]
    }

    fn palette(&self) -> Palette {
        Palette::for_mode(self.mode)
    }

    /// The checkpoint identity of the active tab.
    #[cfg(test)]
    fn active_recovery_id(&self) -> String {
        self.tabs
            .active()
            .map(|tab| tab.recovery_id().to_string())
            .unwrap_or_default()
    }

    /// The session of the active tab, if a document is open.
    fn session(&self) -> Option<&Session> {
        self.tabs.active().and_then(Tab::session)
    }

    fn session_mut(&mut self) -> Option<&mut Session> {
        self.tabs.active_mut().and_then(Tab::session_mut)
    }

    /// The outline row selected in the active tab.
    fn selected(&self) -> Option<usize> {
        self.tabs.active().and_then(|tab| tab.selected)
    }

    fn active_dirty(&self) -> bool {
        self.tabs.active().is_some_and(Tab::is_dirty)
    }

    /// Add a document as a new tab and make it the one shown. Nothing already
    /// open is touched, so a dirty document never has to be saved first.
    fn open_session(&mut self, session: Session) {
        self.workspace = workspace_for(&session);
        self.refused_open = None;
        self.hits.clear();
        self.tabs.push(Tab::new(session, RecoveryStore::new_id()));
    }

    /// The message a registry command sends. Commands that need a document
    /// are still valid without one: the messages they produce do nothing then.
    fn command_msg(&self, id: &str) -> Option<Msg> {
        Some(match id {
            "new_document" => Msg::New("document"),
            "new_spreadsheet" => Msg::New("spreadsheet"),
            "new_presentation" => Msg::New("presentation"),
            "open" => Msg::OpenDialog,
            "save" => Msg::Save,
            "save_as" => Msg::SaveAs,
            "close_tab" => Msg::CloseTab,
            "tab_close" => Msg::CloseTab,
            "next_tab" => Msg::NextTab,
            "command_palette" => Msg::OpenPalette,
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
            "ribbon_pin" => Msg::ToggleRibbonPin,
            // A ribbon button with no menu item of its own runs through the ribbon.
            _ => return ribbon::find_button(id).map(|button| Msg::Ribbon(button.id)),
        })
    }

    /// `xlsx` for a workbook, `docx` otherwise: the format the Export control
    /// offers for what is open.
    fn export_target(&self) -> &'static str {
        if self.session().and_then(Session::workbook).is_some() {
            "xlsx"
        } else {
            "docx"
        }
    }

    /// A file name for a save dialog: the tab's title with characters a file
    /// name cannot hold replaced.
    fn suggested_name(&self, extension: &str) -> String {
        let title = self
            .tabs
            .active()
            .map_or_else(|| "Untitled".to_string(), Tab::title);
        let stem: String = title
            .chars()
            .map(|c| if "/\\:*?\"<>|".contains(c) { '_' } else { c })
            .collect();
        format!("{}.{extension}", stem.trim())
    }

    /// Save the active tab to its own target, or ask for one if it has none or
    /// the person chose Save As. Returns whether the document is now saved.
    fn save_active(&mut self, save_as: bool) -> bool {
        let Some(index) = self.tabs.active_index() else {
            self.status = "No document is open.".into();
            return false;
        };
        let has_target = self
            .tabs
            .get(index)
            .and_then(Tab::session)
            .is_some_and(|session| session.save_path().is_some());
        let target = if save_as || !has_target {
            let suggested = self.suggested_name("adf");
            match self.dialogs.pick_save(&suggested, "adf") {
                Some(path) => Some(path),
                None => {
                    self.status = "Save cancelled.".into();
                    return false;
                }
            }
        } else {
            None
        };
        let outcome = match self.tabs.get_mut(index).and_then(Tab::session_mut) {
            Some(session) => session.save_file(target.as_deref()),
            None => return false,
        };
        match outcome {
            Ok((path, length)) => {
                if let Some(tab) = self.tabs.get_mut(index) {
                    tab.autosave.saved();
                }
                self.status = format!("Saved {length} bytes to {}", path.display());
                self.checkpoint_current();
                true
            }
            Err(why) => {
                self.status = format!("Could not save: {why}");
                false
            }
        }
    }

    /// Close `index` now if it is clean; otherwise ask Save, Discard or Cancel.
    fn request_close(&mut self, index: Option<usize>) {
        let Some(index) = index else {
            self.status = "No document is open.".into();
            return;
        };
        if self.tabs.get(index).is_some_and(Tab::is_dirty) {
            self.confirm_close = Some(index);
            self.status = DIRTY_CLOSE_REFUSAL.into();
            return;
        }
        self.close_clean(index);
    }

    /// Close a tab with no unsaved work, and forget its recovery checkpoint.
    fn close_clean(&mut self, index: usize) {
        match self.tabs.close(index) {
            Ok(tab) => {
                self.forget_checkpoint(&tab);
                self.hits.clear();
                self.status = "Closed.".into();
            }
            Err(why) => self.status = why.into(),
        }
    }

    fn resolve_close(&mut self, choice: CloseChoice) {
        let Some(index) = self.confirm_close.take() else {
            return;
        };
        match choice {
            CloseChoice::Cancel => self.status = "Close cancelled.".into(),
            CloseChoice::Discard => {
                if let Some(tab) = self.tabs.discard(index) {
                    self.forget_checkpoint(&tab);
                }
                self.hits.clear();
                self.status = "Closed without saving.".into();
            }
            CloseChoice::Save => {
                self.tabs.activate(index);
                // A cancelled Save As leaves the tab open with its edits.
                if self.save_active(false) {
                    self.close_clean(index);
                }
            }
        }
    }

    /// The close an agent asked for. Unsaved work is refused unless the call
    /// saves it to a path or discards it, with the same message the window's
    /// prompt shows.
    fn close_from_agent(&mut self, params: &serde_json::Value) -> serde_json::Value {
        let index = match params.get("index").and_then(serde_json::Value::as_u64) {
            Some(index) => index as usize,
            None => match self.tabs.active_index() {
                Some(index) => index,
                None => return serde_json::json!({"error":"no document is open"}),
            },
        };
        if index >= self.tabs.len() {
            return serde_json::json!({"error":"no such tab"});
        }
        if self.tabs.get(index).is_some_and(Tab::is_dirty) {
            if let Some(path) = params.get("path").and_then(serde_json::Value::as_str) {
                let saved = match self.tabs.get_mut(index).and_then(Tab::session_mut) {
                    Some(session) => session.save_file(Some(Path::new(path))),
                    None => return serde_json::json!({"error":"no such tab"}),
                };
                if let Err(why) = saved {
                    return serde_json::json!({"error": format!("could not save: {why}")});
                }
            } else if params.get("discard") != Some(&serde_json::json!(true)) {
                return serde_json::json!({"error": DIRTY_CLOSE_REFUSAL});
            }
        }
        let tab = self.tabs.discard(index);
        if let Some(tab) = &tab {
            self.forget_checkpoint(tab);
        }
        self.hits.clear();
        self.status = format!("Agent: closed tab {index}");
        serde_json::json!({"closed": index, "remaining": self.tabs.len()})
    }

    /// The tab-strip operations, answered here because the strip is here.
    fn tab_action(&mut self, action: &str, params: &serde_json::Value) -> serde_json::Value {
        match action {
            "list_tabs" => {
                let tabs: Vec<serde_json::Value> = self
                    .tabs
                    .iter()
                    .enumerate()
                    .map(|(index, tab)| {
                        serde_json::json!({
                            "index": index,
                            "title": tab.title(),
                            "format": tab.session().map(|s| s.format().label().to_string()),
                            "dirty": tab.is_dirty(),
                        })
                    })
                    .collect();
                serde_json::json!({"active": self.tabs.active_index(), "tabs": tabs})
            }
            "switch_tab" => {
                let Some(index) = params.get("index").and_then(serde_json::Value::as_u64) else {
                    return serde_json::json!({"error":"switch_tab requires an 'index'"});
                };
                if self.tabs.activate(index as usize) {
                    self.hits.clear();
                    serde_json::json!({"active": index})
                } else {
                    serde_json::json!({"error":"no such tab"})
                }
            }
            _ => self.close_from_agent(params),
        }
    }

    /// Run an agent action on the active tab's session. Document-creating and
    /// opening actions never touch an open tab: they add one.
    fn run_on_active(&mut self, action: &str, params: &serde_json::Value) -> serde_json::Value {
        if matches!(action, "create" | "open" | "open_bytes") {
            let mut slot = None;
            let result = actions::execute(&mut slot, action, params);
            if let Some(session) = slot {
                self.open_session(session);
            }
            return result;
        }
        let Some(tab) = self.tabs.active_mut() else {
            let mut none = None;
            return actions::execute(&mut none, action, params);
        };
        let mut slot = tab.take_session();
        let result = actions::execute(&mut slot, action, params);
        if let Some(tab) = self.tabs.active_mut() {
            tab.put_session(slot);
        }
        result
    }

    /// Forget the checkpoint a tab was writing, once the tab is gone.
    fn forget_checkpoint(&self, tab: &Tab) {
        if let Some(store) = &self.recovery {
            let _ = store.remove(&tab.recovery_id);
        }
    }

    fn checkpoint_current(&mut self) {
        let Some(store) = self.recovery.as_ref() else {
            return;
        };
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        let (dirty, revision) = match tab.session() {
            Some(session) => (
                session.is_dirty(),
                serde_json::json!(irondocuments::command::revision(session.log())),
            ),
            None => return,
        };
        let result = if dirty {
            if tab.checkpoint_revision.as_ref() == Some(&revision) {
                return;
            }
            let Some(session) = tab.session() else {
                return;
            };
            match store.checkpoint(&tab.recovery_id, session) {
                Ok(()) => {
                    tab.checkpoint_revision = Some(revision);
                    Ok(())
                }
                Err(error) => Err(error),
            }
        } else if tab.checkpoint_revision.is_some() {
            match store.remove(&tab.recovery_id) {
                Ok(()) => {
                    tab.checkpoint_revision = None;
                    tab.recovery_id = RecoveryStore::new_id();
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
                for tab in self.tabs.iter_mut().filter(|tab| tab.recovery_id == id) {
                    tab.checkpoint_revision = None;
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
            if self.active_dirty() {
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
            let restored = store.restore(id).map_err(|e| e.to_string())?;
            // A restored checkpoint opens in a tab of its own.
            self.open_session(restored);
            Ok(serde_json::json!({"restored":id,"dirty":true}))
        })();
        result.unwrap_or_else(|error| serde_json::json!({"error":error}))
    }

    /// Open a file in a tab. A file already open is shown rather than opened
    /// twice; anything else is added as a new tab.
    fn open_path(&mut self, path: &str) {
        let canonical = Path::new(path).canonicalize().ok();
        let existing = canonical.as_ref().and_then(|canonical| {
            self.tabs.iter().position(|tab| {
                tab.session().and_then(Session::save_path) == Some(canonical.as_path())
            })
        });
        if let Some(index) = existing {
            self.tabs.activate(index);
            self.hits.clear();
            self.status = format!("Already open: {path}");
            return;
        }
        match Session::open_file(Path::new(path)).map_err(|e| e.to_string()) {
            Ok(session) => {
                self.status = format!(
                    "{} — {}, {} page(s)",
                    session.display_title(),
                    session.format().label(),
                    session.page_count()
                );
                self.open_session(session);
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

    /// Open each file in its own tab, in the order given. The first one opened
    /// is the one shown, so a list of files reads from its start.
    fn open_paths(&mut self, paths: &[String]) {
        let first_new = self.tabs.len();
        for path in paths {
            self.open_path(path);
        }
        if self.tabs.len() > first_new {
            self.tabs.activate(first_new);
        }
    }

    /// Save each edited ADF tab that the user opened or saved, once it has been
    /// idle, using the same guarded write as Save. Imports are never autosaved:
    /// their first write is an explicit Save.
    fn autosave_tick(&mut self, now: std::time::Instant) {
        let mut saved_any = false;
        for tab in self.tabs.iter_mut() {
            let (ready, head, dirty) = match tab.session() {
                Some(session) => (
                    session.autosave_target_ready(),
                    session.log().ops().next_back().map(|op| op.id),
                    session.is_dirty(),
                ),
                None => continue,
            };
            if !ready {
                tab.autosave.reset();
                continue;
            }
            tab.autosave.observe(now, dirty, head);
            if !tab.autosave.is_due(now) {
                continue;
            }
            let Some(session) = tab.session_mut() else {
                continue;
            };
            match session.save_file(None) {
                Ok((path, _)) => {
                    tab.autosave.saved();
                    saved_any = true;
                    self.status = format!("Autosaved to {}", path.display());
                }
                // The document stays unsaved and the failure is shown; the next
                // attempt waits, and lengthens with each consecutive failure.
                Err(why) => {
                    let wait = tab.autosave.failed(now);
                    self.status =
                        format!("Autosave failed: {why}. Retrying in {} s.", wait.as_secs());
                }
            }
        }
        if saved_any {
            self.checkpoint_current();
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

    /// Write an export to a path the person picks.
    fn export_to_dialog(&mut self, to: &str) {
        let Some(session) = self.session() else {
            return;
        };
        let output = if to == "xlsx" {
            session.export_xlsx()
        } else if to == "ods" {
            session.export_ods()
        } else if to == "docx" {
            session.export_docx()
        } else {
            session.export(to).map(String::into_bytes)
        };
        let bytes = match output {
            Ok(bytes) => bytes,
            Err(why) => {
                self.status = format!("Could not export: {why}");
                return;
            }
        };
        let extension = if to == "markdown" { "md" } else { to };
        let suggested = self.suggested_name(extension);
        let Some(path) = self.dialogs.pick_save(&suggested, extension) else {
            self.status = "Export cancelled.".into();
            return;
        };
        self.status = match irondocuments::file_io::write_atomic(&path, &bytes) {
            Ok(()) => format!("Exported {}.", path.display()),
            Err(why) => format!("Could not write {}: {why}", path.display()),
        };
    }

    /// Run an agent action from the palette, with no arguments, through the
    /// same path an agent's call takes.
    fn run_palette_agent(&mut self, action: &'static str) {
        let _ = self.execute_action("palette", action, &serde_json::json!({}));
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
        // The pointer moves many times a second; it changes no document, so it
        // returns before any checkpoint, as the tick does.
        if let Msg::Pointer(position) = msg {
            self.pointer = position;
            return Command::None;
        }
        match msg {
            // Handled above, before any checkpoint.
            Msg::AutosaveTick | Msg::Pointer(_) => {}
            Msg::OpenPaths(paths) => self.open_paths(&paths),
            Msg::CloseTabAt(index) => self.request_close(Some(index)),
            Msg::RecoverFile => self.recover_refused(),
            Msg::New(kind) => match Session::create(kind) {
                Ok(session) => {
                    self.open_session(session);
                    self.pane = Pane::Page;
                    self.status = format!("Created a new {kind}.");
                }
                Err(why) => self.status = why.to_string(),
            },
            Msg::Recover => {
                let result =
                    self.recovery_action("restore_latest_recovery", &serde_json::json!({}));
                self.status = result.to_string();
            }
            Msg::OpenDialog => {
                if let Some(path) = self.dialogs.pick_open() {
                    self.open_path(&path.to_string_lossy());
                }
            }
            Msg::ShowPane(pane) => self.pane = pane,
            // Typed characters accumulate, as in any search box. Replacing the
            // query here once left only the last keystroke in it.
            Msg::AppendQuery(text) => self.query.push_str(&text),
            Msg::BackspaceQuery => {
                self.query.pop();
            }
            Msg::RibbonTab(index) => {
                self.open_menu = None;
                let index = index.min(ribbon::tabs(self.workspace).len().saturating_sub(1));
                if index == self.ribbon_tab_index() && !self.ribbon_expanded() {
                    // A collapsed ribbon: the active tab's groups open and close.
                    self.ribbon_peek = !self.ribbon_peek;
                } else {
                    if index != self.ribbon_tab {
                        self.ribbon_scroll = 0.0;
                    }
                    self.ribbon_tab = index;
                    self.ribbon_peek = !self.ribbon_expanded();
                }
            }
            Msg::RibbonScroll(delta) => {
                self.ribbon_scroll = (self.ribbon_scroll + delta).max(0.0);
            }
            Msg::ToggleRibbonPin => {
                self.ribbon_pinned = !self.ribbon_pinned;
                self.ribbon_peek = false;
                self.status = if self.ribbon_pinned {
                    "The ribbon stays open.".into()
                } else {
                    "The ribbon collapses in a small window.".into()
                };
            }
            Msg::Ribbon(id) => {
                self.ribbon_peek = false;
                self.run_ribbon(id);
            }
            Msg::Run(id) => {
                self.open_menu = None;
                self.ribbon_peek = false;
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
                if let Some(session) = self.session_mut() {
                    session.next_page();
                }
            }
            Msg::PreviousPage => {
                if let Some(session) = self.session_mut() {
                    session.previous_page();
                }
            }
            Msg::ZoomIn => {
                if let Some(session) = self.session_mut() {
                    let zoom = session.zoom();
                    session.set_zoom(zoom * 1.25);
                }
            }
            Msg::ZoomOut => {
                if let Some(session) = self.session_mut() {
                    let zoom = session.zoom();
                    session.set_zoom(zoom / 1.25);
                }
            }
            Msg::RunSearch => {
                if let Some(session) = self.session() {
                    self.hits = session.search(&self.query);
                    self.status = format!("{} result(s) for \"{}\"", self.hits.len(), self.query);
                    self.pane = Pane::Search;
                }
            }
            Msg::SelectBlock(index) => {
                if let Some(tab) = self.tabs.active_mut() {
                    tab.selected = Some(index);
                }
            }
            Msg::DeleteSelected => {
                if let Some(tab) = self.tabs.active_mut()
                    && let Some(index) = tab.selected
                    && let Some(session) = tab.session_mut()
                    && let Some(id) = session.blocks().get(index).map(|(id, _)| *id)
                {
                    match session.delete_block(ACTOR_USER, id) {
                        Ok(_) => {
                            self.status = "Deleted a block.".into();
                            if let Some(tab) = self.tabs.active_mut() {
                                tab.selected = None;
                            }
                        }
                        Err(refusal) => self.status = refusal.because,
                    }
                }
            }
            Msg::Undo | Msg::Redo => {
                let redo = msg == Msg::Redo;
                if let Some(tab) = self.tabs.active_mut()
                    && let Some(session) = tab.session_mut()
                {
                    match session.undo_or_redo(ACTOR_USER, redo) {
                        Ok(_) => {
                            tab.selected = None;
                            self.status = if redo {
                                "Redid a transaction.".into()
                            } else {
                                "Undid a transaction.".into()
                            };
                        }
                        Err(refusal) => self.status = refusal.because,
                    }
                }
            }
            Msg::Save => {
                self.save_active(false);
            }
            Msg::SaveAs => {
                self.save_active(true);
            }
            Msg::CloseTab => self.request_close(self.tabs.active_index()),
            Msg::ConfirmClose(choice) => self.resolve_close(choice),
            Msg::ActivateTab(index) => {
                if self.tabs.activate(index) {
                    self.hits.clear();
                }
            }
            Msg::NextTab => {
                self.open_menu = None;
                self.tabs.next();
                self.hits.clear();
            }
            Msg::OpenPalette => {
                self.open_menu = None;
                self.command_palette = match self.command_palette {
                    Some(_) => None,
                    None => Some(PaletteState::default()),
                };
            }
            Msg::ClosePalette => self.command_palette = None,
            Msg::PaletteText(text) => {
                if let Some(palette) = &mut self.command_palette {
                    palette.query.push_str(&text);
                    palette.selected = 0;
                }
            }
            Msg::PaletteBackspace => {
                if let Some(palette) = &mut self.command_palette {
                    palette.query.pop();
                    palette.selected = 0;
                }
            }
            Msg::PaletteMove(step) => {
                let count = self
                    .command_palette
                    .as_ref()
                    .map_or(0, |p| palette::filter(&p.query).len());
                if let Some(palette) = &mut self.command_palette
                    && count > 0
                {
                    palette.selected = (palette.selected as isize + step).rem_euclid(count as isize)
                        as usize;
                }
            }
            Msg::PaletteRun(index) => {
                let Some(state) = self.command_palette.take() else {
                    return Command::None;
                };
                let entries = palette::filter(&state.query);
                return match entries.get(index).map(|entry| entry.target.clone()) {
                    Some(Target::Command(id)) => self.update(Msg::Run(id)),
                    Some(Target::Agent(action)) => {
                        self.run_palette_agent(action);
                        Command::None
                    }
                    None => Command::None,
                };
            }
            Msg::Export(to) => self.export_to_dialog(&to),
        }
        self.checkpoint_current();
        Command::None
    }

    fn view(&self, frame: &mut Frame<'_>) {
        // Rebuilt every frame, so a control that moves takes its hit area with
        // it. A later entry is drawn on top, so `handle_event` tries the last
        // registered control first.
        self.buttons.borrow_mut().clear();
        self.tips.borrow_mut().clear();
        let area = frame.area;
        self.last_area.set(area);
        let palette = self.palette();
        frame.painter().fill_rect(area, palette.window, 0.0);
        let shell = chrome::shell(area, self.inspector_open);

        self.view_menu_bar(shell.menu, frame);
        self.view_tabs(shell.tabs, frame);
        self.view_rail(shell.rail, frame);
        self.view_ribbon(shell.content, frame);
        if self.inspector_open {
            self.view_inspector(shell.inspector, frame);
        }
        self.view_status(shell.status, frame);
        self.view_rail_tooltip(shell.rail, frame);
        self.view_tip(frame);
        if let Some(menu) = self.open_menu {
            self.view_dropdown(menu, frame);
        }
        if let Some(state) = &self.command_palette {
            self.view_palette(state, area, frame);
        }
        if let Some(index) = self.confirm_close {
            self.view_close_prompt(index, area, frame);
        }
    }

    fn handle_event(&self, event: Event) -> Option<Msg> {
        match event {
            // Press only. The backend reports a key twice, once pressed and
            // once released, so matching on the code alone ran every shortcut
            // twice -- one press of Right advanced two pages.
            Event::Key(KeyEvent {
                code,
                modifiers,
                kind: dewey::event::KeyEventKind::Press,
            }) => self.key_message(code, modifiers),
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
                // The close prompt must be answered with its buttons.
                if self.confirm_close.is_some() {
                    return None;
                }
                // A click anywhere else dismisses an open menu or the palette
                // and does nothing more, so it cannot also select a block
                // underneath it.
                if self.open_menu.is_some() {
                    return Some(Msg::CloseMenu);
                }
                if self.command_palette.is_some() {
                    return Some(Msg::ClosePalette);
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
            Event::Mouse(mouse) if matches!(mouse.kind, dewey::event::MouseEventKind::Move) => {
                Some(Msg::Pointer(Some(mouse.position)))
            }
            // Dropping files onto the window opens each in its own tab. Dewey's
            // egui backend does not convert file drops yet, so on the desktop
            // this arm is reached only from a backend that does.
            Event::FileDrop(paths) if !paths.is_empty() => Some(Msg::OpenPaths(paths)),
            Event::TextInput(text) => self.text_message(&text),
            _ => None,
        }
    }

    fn register_ontology(&self, registry: &mut OntologyRegistry) {
        ontology::register(registry);
        registry.register_schema(dewey::ontology::WidgetSchema::new(
            "NativeRecovery",
            "Native checkpoints: list_recoveries; restore_latest_recovery; restore_checkpoint(id); discard_checkpoint(id). Restoration requires a clean active document and opens the restored work in a new tab, unsaved.",
            SemanticRole::Container,
        ));
        registry.register_schema(dewey::ontology::WidgetSchema::new(
            "DocumentTabs",
            "Every open document, one tab each: list_tabs; switch_tab(index); close(index?, path?, discard?). A document with unsaved changes is refused unless the call saves it to a path or discards it.",
            SemanticRole::Selection,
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
        } else if matches!(action, "list_tabs" | "switch_tab" | "close") {
            self.tab_action(action, params)
        } else if matches!(
            action,
            "list_recoveries"
                | "restore_latest_recovery"
                | "restore_checkpoint"
                | "discard_checkpoint"
        ) {
            self.recovery_action(action, params)
        } else {
            self.run_on_active(action, params)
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
    /// What a key press means. Ctrl chords come first, so they work from the
    /// search box too; letters are shortcuts everywhere except the search box,
    /// where they are text: typing "store" must not save the file.
    fn key_message(&self, code: KeyCode, modifiers: KeyModifiers) -> Option<Msg> {
        // The close prompt takes only Escape; its buttons answer the rest.
        if self.confirm_close.is_some() {
            return (code == KeyCode::Esc).then_some(Msg::ConfirmClose(CloseChoice::Cancel));
        }
        if modifiers.contains(KeyModifiers::CONTROL)
            && let Some(message) = ctrl_message(code, modifiers)
        {
            return Some(message);
        }
        if self.command_palette.is_some() {
            return match code {
                KeyCode::Esc => Some(Msg::ClosePalette),
                KeyCode::Enter => self
                    .command_palette
                    .as_ref()
                    .map(|palette| Msg::PaletteRun(palette.selected)),
                KeyCode::Up => Some(Msg::PaletteMove(-1)),
                KeyCode::Down => Some(Msg::PaletteMove(1)),
                KeyCode::Backspace => Some(Msg::PaletteBackspace),
                _ => None,
            };
        }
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

    /// Typed text goes to the palette while it is open, and to the search box
    /// while it is showing. The `/` that opens search arrives as text too, and
    /// is not part of the query.
    fn text_message(&self, text: &str) -> Option<Msg> {
        if text.chars().any(char::is_control) {
            return None;
        }
        if self.command_palette.is_some() {
            return Some(Msg::PaletteText(text.to_string()));
        }
        if self.pane != Pane::Search {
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
        // Under the pointer a control lightens, unless it is the selected one,
        // which keeps its selection colour so the active state stays visible.
        let palette = self.palette();
        let hovered = self.pointer.is_some_and(|pointer| area.contains(pointer));
        let background = if hovered && background != palette.selection {
            palette.hover
        } else {
            background
        };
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

        // The label is drawn from x + 4 (the label's own padding), so a box
        // ending 8 px short of the first menu title keeps the gap even.
        Label::new("IronDocuments")
            .agent_id("app_name")
            .fg(palette.text)
            .text_size(BODY_TEXT)
            .bold()
            .render(
                Rect::new(area.x + 12.0, area.y, MENU_LABELS_X - 20.0, area.height),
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

        // The command bar: the entry point to the command palette, the same as
        // Ctrl+K.
        // While the palette is open the bar shows the selection colour, so it
        // reads as the control that opened what is on screen.
        let bar = Rect::new(area.right() - 16.0 - 280.0, area.y + 5.0, 280.0, area.height - 10.0);
        self.view_quick_access(bar.x - 8.0, area, frame);
        let bar_background = if self.command_palette.is_some() {
            palette.selection
        } else {
            palette.panel
        };
        self.chip(
            "Find or run a command  (Ctrl+K)",
            "command_bar",
            Msg::OpenPalette,
            bar,
            bar_background,
            palette.text,
            frame,
        );
    }

    /// The Quick Access Toolbar: the five standard buttons, in the menu bar just
    /// before the command bar. Each is a registry command, so the menu item and
    /// the toolbar button run the same message.
    fn view_quick_access(&self, right: f32, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let rects = ribbon::quick_access_rects(right, area.y, area.height);
        for (&(id, glyph), rect) in ribbon::QUICK_ACCESS.iter().zip(rects) {
            let Some(command) = ribbon::registry_entry(id) else {
                continue;
            };
            self.chip("", id, Msg::Run(id), rect, palette.surface, palette.text, frame);
            ribbon::draw_glyph(frame.painter(), glyph, rect, palette.text);
            self.tips
                .borrow_mut()
                .push((rect, ribbon::command_tooltip(command)));
        }
    }

    /// The ribbon: the tab row, and the group band under it when it is open.
    /// A collapsed ribbon draws its band over the canvas when its tab is opened,
    /// so the page does not move.
    fn view_ribbon(&self, content: Rect, frame: &mut Frame<'_>) {
        let expanded = self.ribbon_expanded();
        let (_, canvas) = chrome::ribbon_band(content, expanded);
        self.view_content(canvas, frame);

        let palette = self.palette();
        let row = Rect::new(content.x, content.y, content.width, chrome::RIBBON_TAB_ROW.min(content.height));
        frame.painter().fill_rect(row, palette.surface, 0.0);
        frame.painter().line(
            Position::new(row.x, row.bottom() - 0.5),
            Position::new(row.right(), row.bottom() - 0.5),
            palette.border,
            1.0,
        );
        self.view_ribbon_tabs(row, frame);
        if expanded || self.ribbon_peek {
            self.view_ribbon_groups(chrome::ribbon_group_band(content), frame);
        }
    }

    fn view_ribbon_tabs(&self, row: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let active = self.ribbon_tab_index();
        let rects = ribbon::tab_rects(self.workspace, row);
        for (index, (name, rect)) in ribbon::tabs(self.workspace).iter().zip(rects).enumerate() {
            let selected = index == active;
            let background = if selected { palette.raised } else { palette.surface };
            let agent = RIBBON_TAB_IDS[index.min(RIBBON_TAB_IDS.len() - 1)];
            self.chip(name, agent, Msg::RibbonTab(index), rect, background, palette.text, frame);
            if selected {
                frame.painter().fill_rect(
                    Rect::new(rect.x, rect.bottom() - 2.0, rect.width, 2.0),
                    palette.accent,
                    0.0,
                );
            }
        }
    }

    /// The group band of the active tab: each group's buttons, its name under
    /// them, and scroll arrows when the groups are wider than the band.
    fn view_ribbon_groups(&self, band: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        frame.painter().fill_rect(band, palette.panel, 0.0);
        frame.painter().line(
            Position::new(band.x, band.bottom() - 0.5),
            Position::new(band.right(), band.bottom() - 0.5),
            palette.border,
            1.0,
        );
        let layout = ribbon::layout(self.workspace, self.ribbon_tab_name(), band, self.ribbon_scroll);
        frame.painter().push_clip(layout.viewport);
        for (name, group) in &layout.groups {
            Label::new(*name)
                .fg(palette.text_muted)
                .text_size(11.0)
                .render(Rect::new(group.x + 8.0, band.y + 50.0, (group.width - 16.0).max(0.0), 16.0), frame);
        }
        for placed in layout.visible() {
            self.view_ribbon_button(&placed, frame);
        }
        frame.painter().pop_clip();
        if layout.overflow {
            let left = Rect::new(band.x, band.y, ribbon::ARROW_WIDTH, band.height);
            let right = Rect::new(band.right() - ribbon::ARROW_WIDTH, band.y, ribbon::ARROW_WIDTH, band.height);
            self.chip("<", "ribbon_scroll_left", Msg::RibbonScroll(-ribbon::SCROLL_STEP), left, palette.surface, palette.text, frame);
            self.chip(">", "ribbon_scroll_right", Msg::RibbonScroll(ribbon::SCROLL_STEP), right, palette.surface, palette.text, frame);
        }
    }

    /// One ribbon button: an icon over its label. A planned button is drawn
    /// disabled and registers for agents, but has no hit area, so a click
    /// does nothing, as the rail's disabled icons do.
    fn view_ribbon_button(&self, placed: &ribbon::Placed, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let button = placed.button;
        let rect = placed.rect;
        let planned = matches!(button.binding, Binding::Planned { .. });
        let colour = if planned { palette.disabled } else { palette.text };
        let tip = ribbon::button_tooltip(button);
        self.tips.borrow_mut().push((rect, tip.clone()));
        if planned {
            Tooltip::hover_only(tip)
                .agent_id(button.id)
                .fg(palette.surface)
                .render(rect, frame);
        } else {
            self.chip("", button.id, Msg::Run(button.id), rect, palette.panel, palette.text, frame);
        }
        ribbon::draw_glyph(
            frame.painter(),
            button.glyph,
            Rect::new(rect.x, rect.y + 2.0, rect.width, 22.0),
            colour,
        );
        let style = Style::new().text_size(11.0).resolved_text();
        let text = fit_title(frame.painter(), button.label, rect.width - 4.0);
        let width = frame.painter().measure_text(&text, &style).width;
        Label::new(text)
            .fg(colour)
            .text_size(11.0)
            .render(
                Rect::new(rect.x + (rect.width - width) / 2.0, rect.y + 26.0, width + 2.0, 16.0),
                frame,
            );
    }

    /// The hover text of the toolbar or ribbon control under the pointer, drawn
    /// last so nothing covers it.
    fn view_tip(&self, frame: &mut Frame<'_>) {
        let Some(pointer) = self.pointer else {
            return;
        };
        let tips = self.tips.borrow();
        let Some((rect, text)) = tips.iter().rev().find(|(rect, _)| rect.contains(pointer)) else {
            return;
        };
        let palette = self.palette();
        let style = Style::new().text_size(BODY_TEXT).resolved_text();
        let width = frame.painter().measure_text(text, &style).width + 20.0;
        let window = self.last_area.get();
        let x = rect.x.min(window.right() - width).max(window.x);
        let panel = Rect::new(x, rect.bottom() + 4.0, width, 24.0);
        frame.painter().fill_rect(panel, palette.raised, 6.0);
        frame.painter().stroke_rect(panel, palette.border, 1.0, 6.0);
        Label::new(text.as_str())
            .fg(palette.text)
            .text_size(BODY_TEXT)
            .render(Rect::new(panel.x + 6.0, panel.y, panel.width - 6.0, panel.height), frame);
    }

    /// Run a ribbon button. Each one calls the same action a menu item or an
    /// agent would, attributed to the person at the window. A planned button
    /// says what it waits for and changes nothing.
    fn run_ribbon(&mut self, id: &'static str) {
        let Some(button) = ribbon::find_button(id) else {
            self.status = format!("No command {id}.");
            return;
        };
        let label = button.label;
        if let Binding::Planned { reason, .. } = button.binding {
            self.status = format!("{label} is not available yet: {reason}.");
            return;
        }
        match id {
            "cell_bold" => self.restyle(label, |look| flip(look, "bold")),
            "cell_italic" => self.restyle(label, |look| flip(look, "italic")),
            "cell_strike" => self.restyle(label, |look| flip(look, "strike")),
            "cell_underline" => self.restyle(label, |look| {
                let none = look["font"]["underline"].as_str().is_some_and(|value| value.eq_ignore_ascii_case("none"));
                look["font"]["underline"] = serde_json::json!(if none { "single" } else { "none" });
            }),
            "cell_red_font" => self.restyle(label, |look| look["font"]["color"] = serde_json::json!(RED_FONT)),
            "cell_yellow_fill" => self.restyle(label, |look| {
                look["fill"] = serde_json::json!({"pattern": 1, "fg": YELLOW_FILL, "bg": "auto"});
            }),
            "cell_border_all" => self.restyle(label, |look| {
                for edge in ["left", "right", "top", "bottom"] {
                    look["border"][edge] = serde_json::json!({"style": "thin", "color": "auto"});
                }
            }),
            "cell_border_bottom" => self.restyle(label, |look| {
                look["border"]["bottom"] = serde_json::json!({"style": "thin", "color": "auto"});
            }),
            "cell_border_none" => self.restyle(label, |look| {
                for edge in ["left", "right", "top", "bottom"] {
                    look["border"][edge] = serde_json::json!({"style": "none", "color": "auto"});
                }
            }),
            "cell_align_left" => self.restyle(label, |look| look["align"]["horizontal"] = serde_json::json!("left")),
            "cell_align_centre" => self.restyle(label, |look| look["align"]["horizontal"] = serde_json::json!("center")),
            "cell_align_right" => self.restyle(label, |look| look["align"]["horizontal"] = serde_json::json!("right")),
            "cell_wrap" => self.restyle(label, |look| flip_in(look, "align", "wrap")),
            "cell_num_general" => self.number_format(label, None),
            "cell_num_number" => self.number_format(label, Some("0.00")),
            "cell_num_percent" => self.number_format(label, Some("0%")),
            "cell_num_date" => self.number_format(label, Some("yyyy-mm-dd")),
            "cell_clear" => self.spreadsheet_write(
                label,
                serde_json::json!({"command": "clear_cell", "sheet": 0, "row": ACTIVE_CELL.0, "column": ACTIVE_CELL.1}),
            ),
            "cell_recalc" => self.spreadsheet_write(label, serde_json::json!({"command": "recalculate"})),
            "doc_style_normal" => self.set_block_style(label, 0),
            "doc_style_heading_1" => self.set_block_style(label, 1),
            "doc_style_heading_2" => self.set_block_style(label, 2),
            "doc_style_heading_3" => self.set_block_style(label, 3),
            "doc_accept" | "cell_accept" => self.decide_proposal(label, true),
            "doc_reject" | "cell_reject" => self.decide_proposal(label, false),
            "cell_find" | "slide_find" | "notes_find" => self.pane = Pane::Search,
            _ => self.status = format!("{label} is not wired yet."),
        }
    }

    /// Apply a change to the active cell's look as the person. The look is the
    /// cell's current look with `change` applied, so a toggle toggles.
    fn restyle(&mut self, label: &str, change: impl FnOnce(&mut serde_json::Value)) {
        let mut look = self.active_look();
        change(&mut look);
        let Some(base) = self.base_revision() else {
            self.status = "Open a spreadsheet first.".into();
            return;
        };
        // A person's edit is applied directly, as `irondoc style` applies it:
        // the same set_style command the agent proposes, in an execute_transaction
        // as the person, so it is revision-checked and undoable.
        let params = serde_json::json!({
            "base_revision": base,
            "commands": [{
                "command": "set_style",
                "sheet": 0,
                "scope": {"scope": "cells", "range": ACTIVE_RANGE},
                "look": look,
            }],
        });
        let result = self.run_for_person("execute_transaction", &params);
        self.status = outcome(&result, format!("{label} applied to {ACTIVE_RANGE}. Undo reverts it."));
    }

    /// Set the active cell's number format, by writing the cell's own value back
    /// with the new format, through `execute_transaction`.
    fn number_format(&mut self, label: &str, code: Option<&str>) {
        let cell = self
            .session()
            .and_then(Session::workbook)
            .and_then(|book| {
                let sheet = book.sheets.first()?;
                let cell = sheet.cells.iter().find(|cell| (cell.row, cell.column) == ACTIVE_CELL)?;
                serde_json::to_value(cell).ok()
            })
            .unwrap_or_else(|| {
                serde_json::json!({"row": ACTIVE_CELL.0, "column": ACTIVE_CELL.1, "value": {"type": "empty"}})
            });
        let mut cell = cell;
        cell["number_format"] = match code {
            Some(code) => serde_json::json!(code),
            None => serde_json::Value::Null,
        };
        self.spreadsheet_write(label, serde_json::json!({"command": "set_cell", "sheet": 0, "cell": cell}));
    }

    /// Apply one spreadsheet command as the person, at the revision on screen.
    fn spreadsheet_write(&mut self, label: &str, command: serde_json::Value) {
        let Some(base) = self.base_revision() else {
            self.status = "Open a spreadsheet first.".into();
            return;
        };
        let params = serde_json::json!({"base_revision": base, "commands": [command]});
        let result = self.run_for_person("execute_transaction", &params);
        self.status = outcome(&result, format!("{label} applied to {ACTIVE_RANGE}."));
    }

    /// Restyle the outline's selected block, as Normal or a heading, through
    /// `replace_block`, as the person.
    fn set_block_style(&mut self, label: &str, level: usize) {
        let Some(index) = self.selected() else {
            self.status = format!("{label}: select a block in the outline first.");
            return;
        };
        let Some((id, block)) = self.session().and_then(|session| session.blocks().into_iter().nth(index)) else {
            self.status = format!("{label}: the selected block is gone.");
            return;
        };
        let mut text = String::new();
        irondocuments::doc::block_text_into(&block, &mut text);
        let text = text.trim();
        let markdown = if level == 0 {
            text.to_string()
        } else {
            format!("{} {text}", "#".repeat(level))
        };
        let target = serde_json::json!({"counter": id.counter, "actor": id.actor});
        let result = self.run_for_person("replace_block", &serde_json::json!({"target": target, "markdown": markdown}));
        self.status = outcome(&result, format!("{label} applied to the selected block."));
    }

    /// Accept or reject the oldest proposal waiting for review, as the person.
    fn decide_proposal(&mut self, label: &str, accept: bool) {
        let listed = self.run_for_person("list_proposals", &serde_json::json!({}));
        let pending = listed["proposals"]
            .as_array()
            .and_then(|list| list.iter().find(|proposal| proposal["state"] == "pending"))
            .map(|proposal| proposal["id"].clone());
        let Some(id) = pending else {
            self.status = "No proposal is waiting for review.".into();
            return;
        };
        let (action, params, done) = if accept {
            ("accept_proposal", serde_json::json!({"proposal": id}), "accepted")
        } else {
            (
                "reject_proposal",
                serde_json::json!({"proposal": id, "reason": "Rejected from the ribbon."}),
                "rejected",
            )
        };
        let result = self.run_for_person(action, &params);
        self.status = outcome(&result, format!("{label}: the proposal is {done}."));
    }

    /// Run an action as the person at the window, on the active tab's session.
    fn run_for_person(&mut self, action: &str, params: &serde_json::Value) -> serde_json::Value {
        let Some(tab) = self.tabs.active_mut() else {
            let mut none = None;
            return actions::execute_for_person(&mut none, action, params);
        };
        let mut slot = tab.take_session();
        let result = actions::execute_for_person(&mut slot, action, params);
        if let Some(tab) = self.tabs.active_mut() {
            tab.put_session(slot);
        }
        result
    }

    /// The look of the active cell, whole, as `set_style` takes it. A cell with
    /// no look of its own has the default look.
    fn active_look(&self) -> serde_json::Value {
        let style = self
            .session()
            .and_then(Session::workbook)
            .and_then(|book| {
                let cell = book
                    .sheets
                    .first()?
                    .cells
                    .iter()
                    .find(|cell| (cell.row, cell.column) == ACTIVE_CELL)?;
                book.styles.style(cell.style)
            })
            .unwrap_or_default();
        serde_json::to_value(style).unwrap_or(serde_json::Value::Null)
    }

    /// The revision on screen, as a token an edit can be checked against.
    fn base_revision(&self) -> Option<serde_json::Value> {
        self.session().map(|session| {
            serde_json::to_value(irondocuments::command::revision(session.log())).unwrap_or_default()
        })
    }

    /// The strip of open documents under the menu bar. The active tab is the
    /// raised one; a dirty tab carries a dot.
    fn view_tabs(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        frame.painter().fill_rect(area, palette.surface, 0.0);
        frame.painter().line(
            Position::new(area.x, area.bottom() - 0.5),
            Position::new(area.right(), area.bottom() - 0.5),
            palette.border,
            1.0,
        );
        if self.tabs.is_empty() {
            Label::new("No document open")
                .agent_id("tab_empty")
                .fg(palette.text_muted)
                .text_size(12.0)
                .render(Rect::new(area.x + 12.0, area.y, 240.0, area.height), frame);
            return;
        }
        // Tabs share the strip when there are several, down to a floor; past
        // that the strip is simply full and later tabs are not drawn.
        let shown = self.tabs.len().min(TAB_IDS.len());
        let tab_width = (area.width / shown as f32).clamp(TAB_MIN_WIDTH, TAB_WIDTH);
        let active = self.tabs.active_index();
        for (index, tab) in self.tabs.iter().enumerate().take(TAB_IDS.len()) {
            let rect = Rect::new(
                area.x + 4.0 + index as f32 * tab_width,
                area.y + 3.0,
                tab_width - 4.0,
                area.height - 6.0,
            );
            let selected = active == Some(index);
            let background = if selected { palette.raised } else { palette.panel };
            self.chip("", TAB_IDS[index], Msg::ActivateTab(index), rect, background, palette.text, frame);

            // The title is left-aligned and cut with an ellipsis to the room
            // that is left, after the dirty dot and the close control.
            let close = Rect::new(rect.right() - 22.0, rect.y + 4.0, 18.0, rect.height - 8.0);
            let dot_x = close.x - 10.0;
            let title_room = (dot_x - rect.x - 14.0 - 6.0).max(0.0);
            let title = fit_title(frame.painter(), &tab.title(), title_room);
            Label::new(title)
                .fg(palette.text)
                .text_size(BODY_TEXT)
                .render(Rect::new(rect.x + 6.0, rect.y, title_room + 4.0, rect.height), frame);
            if tab.is_dirty() {
                frame.painter().fill_circle(
                    Position::new(dot_x, rect.y + rect.height / 2.0),
                    3.0,
                    palette.accent,
                );
            }
            // Registered after the tab, so over the tab's own area it wins.
            self.chip(
                "×",
                TAB_CLOSE_IDS[index],
                Msg::CloseTabAt(index),
                close,
                background,
                palette.text_muted,
                frame,
            );
            if selected {
                frame.painter().fill_rect(
                    Rect::new(rect.x, rect.bottom() - 2.0, rect.width, 2.0),
                    palette.accent,
                    0.0,
                );
            }
        }
    }

    /// The command palette: a query line and the entries it matches. Every row
    /// is a button, so a click runs it the same way Enter does.
    fn view_palette(&self, state: &PaletteState, window: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let entries = palette::filter(&state.query);
        let shown = entries.len().min(PALETTE_ROWS);
        let x = (window.x + (window.width - PALETTE_WIDTH) / 2.0).max(window.x);
        let panel = Rect::new(
            x,
            window.y + chrome::MENU_HEIGHT + chrome::TAB_HEIGHT + 12.0,
            PALETTE_WIDTH,
            36.0 + shown.max(1) as f32 * MENU_ROW_HEIGHT + 12.0,
        );
        frame.painter().fill_rect(panel, palette.raised, 8.0);
        frame.painter().stroke_rect(panel, palette.border, 1.0, 8.0);

        let query_text = if state.query.is_empty() {
            "Type a command".to_string()
        } else {
            format!("> {}", state.query)
        };
        Label::new(query_text)
            .agent_id("palette_query")
            .fg(if state.query.is_empty() {
                palette.text_muted
            } else {
                palette.text
            })
            .text_size(14.0)
            .render(
                Rect::new(panel.x + 12.0, panel.y + 8.0, panel.width - 24.0, 24.0),
                frame,
            );

        if entries.is_empty() {
            Label::new("No command matches. Press Esc to close.")
                .agent_id("palette_empty")
                .fg(palette.text_muted)
                .text_size(BODY_TEXT)
                .render(
                    Rect::new(panel.x + 12.0, panel.y + 40.0, panel.width - 24.0, 20.0),
                    frame,
                );
            return;
        }
        for (index, entry) in entries.iter().take(shown).enumerate() {
            let row = Rect::new(
                panel.x + 6.0,
                panel.y + 36.0 + index as f32 * MENU_ROW_HEIGHT,
                PALETTE_WIDTH - 12.0,
                MENU_ROW_HEIGHT - 2.0,
            );
            let background = if index == state.selected {
                palette.selection
            } else {
                palette.raised
            };
            self.chip(
                &entry.label,
                PALETTE_IDS[index],
                Msg::PaletteRun(index),
                row,
                background,
                palette.text,
                frame,
            );
            if !entry.shortcut.is_empty() {
                Label::new(entry.shortcut)
                    .fg(palette.text_muted)
                    .text_size(12.0)
                    .render(Rect::new(row.right() - 120.0, row.y, 110.0, row.height), frame);
            }
        }
    }

    /// The Save / Discard / Cancel prompt for a tab with unsaved changes.
    fn view_close_prompt(&self, index: usize, window: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let title = self
            .tabs
            .get(index)
            .map_or_else(String::new, Tab::title);
        let panel = Rect::new(
            window.x + (window.width - 420.0) / 2.0,
            window.y + window.height / 2.0 - 70.0,
            420.0,
            140.0,
        );
        frame.painter().fill_rect(panel, palette.raised, 8.0);
        frame.painter().stroke_rect(panel, palette.border, 1.0, 8.0);
        Label::new(format!("Save changes to {}?", truncate(&title, 40)))
            .agent_id("close_prompt")
            .fg(palette.text)
            .text_size(14.0)
            .bold()
            .render(Rect::new(panel.x + 16.0, panel.y + 14.0, panel.width - 32.0, 22.0), frame);
        Label::new("Unsaved changes will be lost if you discard them.")
            .fg(palette.text_muted)
            .text_size(BODY_TEXT)
            .render(Rect::new(panel.x + 16.0, panel.y + 40.0, panel.width - 32.0, 20.0), frame);
        let buttons = [
            ("Save", "close_save", CloseChoice::Save),
            ("Discard", "close_discard", CloseChoice::Discard),
            ("Cancel", "close_cancel", CloseChoice::Cancel),
        ];
        for (i, (label, id, choice)) in buttons.into_iter().enumerate() {
            let rect = Rect::new(
                panel.x + 16.0 + i as f32 * 128.0,
                panel.bottom() - 48.0,
                116.0,
                32.0,
            );
            self.button(label, id, Msg::ConfirmClose(choice), rect, frame);
        }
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
                        Rect::new(row.right() - 120.0, row.y, 110.0, row.height),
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
            let button = chrome::rail_button(area, i);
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
                // block, which reads as a pressed control. The control is
                // registered for the agent through a Tooltip, which dewey does
                // not draw; the visible hint is `view_rail_tooltip`.
                Tooltip::hover_only(format!("{} is not available yet", workspace.label()))
                    .agent_id(workspace.command_id())
                    .fg(palette.surface)
                    .render(button, frame);
            }
            if selected {
                // A 4 px bar down the rail's left edge marks the workspace in use.
                frame.painter().fill_rect(
                    Rect::new(area.x, button.y + 4.0, 4.0, button.height - 8.0),
                    palette.accent,
                    2.0,
                );
            }
            chrome::draw_workspace_icon(frame.painter(), *workspace, button, color);
        }
    }

    /// The name of the workspace under the pointer, drawn beside the rail. It
    /// is drawn last so the content cannot paint over it. Disabled workspaces
    /// keep their "not available yet" hint.
    fn view_rail_tooltip(&self, rail: Rect, frame: &mut Frame<'_>) {
        let Some(pointer) = self.pointer else {
            return;
        };
        if !rail.contains(pointer) {
            return;
        }
        let Some(index) =
            (0..Workspace::ALL.len()).find(|&i| chrome::rail_button(rail, i).contains(pointer))
        else {
            return;
        };
        let workspace = Workspace::ALL[index];
        let text = if workspace.available() {
            workspace.label().to_string()
        } else {
            format!("{} is not available yet", workspace.label())
        };
        let palette = self.palette();
        let style = Style::new().text_size(BODY_TEXT).resolved_text();
        let width = frame.painter().measure_text(&text, &style).width + 20.0;
        let button = chrome::rail_button(rail, index);
        let panel = Rect::new(rail.right() + 6.0, button.y + 10.0, width, 24.0);
        frame.painter().fill_rect(panel, palette.raised, 6.0);
        frame.painter().stroke_rect(panel, palette.border, 1.0, 6.0);
        Label::new(text)
            .fg(palette.text)
            .text_size(BODY_TEXT)
            .render(Rect::new(panel.x + 6.0, panel.y, panel.width - 6.0, panel.height), frame);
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
        // Clipped to its own region, so a long title or a short window can
        // never draw into the content or the status bar. The rows are a fixed
        // short list, so they do not scroll; the clip is what keeps them inside.
        frame.painter().push_clip(area);
        self.view_inspector_rows(area, frame);
        frame.painter().pop_clip();
    }

    fn view_inspector_rows(&self, area: Rect, frame: &mut Frame<'_>) {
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
        let Some(session) = self.session() else {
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
        let position = match self.session() {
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
        let Some(session) = self.session() else {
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

        let selection = match self.selected() {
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
        let Some(session) = self.session() else {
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

/// The Ctrl chords. Shift selects the variant where there are two.
fn ctrl_message(code: KeyCode, modifiers: KeyModifiers) -> Option<Msg> {
    let shift = modifiers.contains(KeyModifiers::SHIFT);
    match code {
        KeyCode::Char(letter) => match letter.to_ascii_lowercase() {
            'o' => Some(Msg::OpenDialog),
            's' if shift => Some(Msg::SaveAs),
            's' => Some(Msg::Save),
            'w' => Some(Msg::CloseTab),
            'z' if shift => Some(Msg::Redo),
            'z' => Some(Msg::Undo),
            'y' => Some(Msg::Redo),
            'k' => Some(Msg::OpenPalette),
            'n' => Some(Msg::Run("new_document")),
            'f' => Some(Msg::Run("find")),
            _ => None,
        },
        KeyCode::F(1) => Some(Msg::Run("ribbon_pin")),
        KeyCode::Tab => Some(Msg::NextTab),
        _ => None,
    }
}

/// Flip a boolean in the font part of a look.
fn flip(look: &mut serde_json::Value, key: &str) {
    flip_in(look, "font", key);
}

/// Flip a boolean in one part of a look.
fn flip_in(look: &mut serde_json::Value, group: &str, key: &str) {
    let current = look[group][key].as_bool().unwrap_or(false);
    look[group][key] = serde_json::json!(!current);
}

/// The status line for a result: its refusal, or the text of what was done.
fn outcome(result: &serde_json::Value, done: String) -> String {
    match result.get("error").and_then(serde_json::Value::as_str) {
        Some(error) => error.to_string(),
        None => done,
    }
}

/// The longest prefix of `text`, with an ellipsis, that is drawn no wider than
/// `max_width` at chrome text size. The whole text when it already fits.
fn fit_title(painter: &dyn Painter, text: &str, max_width: f32) -> String {
    let style = Style::new().text_size(BODY_TEXT).resolved_text();
    let width = |candidate: &str| painter.measure_text(candidate, &style).width;
    if width(text) <= max_width {
        return text.to_string();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while chars.pop().is_some() {
        let candidate: String = chars.iter().collect::<String>() + "…";
        if width(&candidate) <= max_width {
            return candidate;
        }
    }
    "…".to_string()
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
    capabilities["native_recovery"] = serde_json::json!({"restore_checkpoint":{"id":"recovery ID"},"discard_checkpoint":{"id":"recovery ID"},"automatic_checkpoint":"after desktop mutations, per open tab; confirmed saves clear that tab's checkpoint"});
    capabilities
}

/// The paths named on the command line: every argument after the program, but
/// not the `--flags` the window answers itself (such as `--capabilities`).
fn paths_from_arguments(arguments: impl Iterator<Item = String>) -> Vec<String> {
    arguments.filter(|arg| !arg.starts_with("--")).collect()
}

fn main() -> std::result::Result<(), eframe::Error> {
    // Agent discovery without launching a window: an agent can ask what this
    // program does before deciding to drive it.
    if std::env::args().any(|arg| arg == "--capabilities") {
        println!("{:#}", native_capabilities());
        return Ok(());
    }

    let mut app = App::new();
    match RecoveryStore::user_default() {
        Ok(store) => app.recovery = Some(store),
        Err(error) => app.status = format!("Recovery unavailable: {error}"),
    }
    app.open_paths(&paths_from_arguments(std::env::args().skip(1)));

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
        app.open_session(Session::create("document").unwrap());
        let edited = app.execute_action(
            "edit",
            "insert_block",
            &serde_json::json!({"markdown":"Recovered desktop edit"}),
        );
        assert!(edited.get("error").is_none(), "{edited}");
        let first_id = app.active_recovery_id();
        assert!(app.session().unwrap().is_dirty());
        let mut reopened = App::new();
        reopened.recovery = Some(RecoveryStore::new(root.clone()));
        let result = reopened.execute_action(
            "recovery",
            "restore_checkpoint",
            &serde_json::json!({"id":first_id}),
        );
        assert!(result.get("error").is_none(), "{result}");
        assert!(reopened.session().unwrap().is_dirty());
        assert!(
            reopened.session()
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
        let session = app.session_mut().unwrap();
        session
            .insert_block(
                ACTOR_USER,
                None,
                irondocuments::doc::Block::paragraph("Autosaved."),
            )
            .unwrap();
        // Dirty, but not yet idle for the debounce: nothing is written.
        app.autosave_tick(start);
        assert!(app.session().unwrap().is_dirty());
        app.autosave_tick(start + Duration::from_secs(3));
        assert!(!app.session().unwrap().is_dirty());
        assert!(app.status.starts_with("Autosaved to"), "{}", app.status);
        let reopened = Session::open_file(&adf).unwrap();
        assert!(reopened.export("text").unwrap().contains("Autosaved."));

        // An import has no target the user chose: edits stay in memory.
        app.open_path(markdown.to_str().unwrap());
        app.session_mut()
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
        assert!(app.session().unwrap().is_dirty());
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
        assert!(app.session().is_none());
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
        let session = app.session_mut().unwrap();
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
        assert!(app.session().unwrap().is_dirty());
        assert_eq!(std::fs::read(&path).unwrap(), b"External replacement");
        app.open_path(path.to_str().unwrap());
        assert!(app.status.contains("Already open"), "{}", app.status);
        assert!(
            app.session()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Local work.")
        );
        let recovery = directory.join("recovered.adf");
        let result = app.execute_action("save", "save", &serde_json::json!({"path":recovery}));
        assert!(result.get("error").is_none(), "{result}");
        assert!(!app.session().unwrap().is_dirty());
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

    // -- G1: tabs, dialogs, shortcuts, palette --------------------------------

    use irondoc_reader::dialogs::Scripted;
    use irondoc_reader::tabs::DIRTY_CLOSE_REFUSAL;

    fn scratch(name: &str) -> std::path::PathBuf {
        let directory = std::env::temp_dir().join(format!("irondoc-g1-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn type_into_active(app: &mut App, text: &str) {
        app.session_mut()
            .unwrap()
            .insert_block(ACTOR_USER, None, irondocuments::doc::Block::paragraph(text))
            .unwrap();
    }

    fn chord(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
        })
    }

    fn ctrl(code: KeyCode) -> Event {
        chord(code, KeyModifiers::CONTROL)
    }

    fn ctrl_shift(code: KeyCode) -> Event {
        chord(code, KeyModifiers::CONTROL.union(KeyModifiers::SHIFT))
    }

    /// Two tabs edited; the second is saved to a chosen path, the first is still
    /// dirty and its edits are still there.
    #[test]
    fn two_tabs_edited_one_saved_the_other_still_dirty() {
        let directory = scratch("two-tabs");
        let path = directory.join("second.adf");
        let mut app = App::with_dialogs(Box::new(Scripted::answering_save(&path)));

        let _ = app.update(Msg::New("document"));
        type_into_active(&mut app, "First tab edit.");
        let _ = app.update(Msg::New("document"));
        type_into_active(&mut app, "Second tab edit.");
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.tabs.active_index(), Some(1));

        let _ = app.update(Msg::SaveAs);
        assert!(app.status.starts_with("Saved"), "{}", app.status);
        assert!(!app.tabs.get(1).unwrap().is_dirty());

        let _ = app.update(Msg::ActivateTab(0));
        assert!(app.tabs.get(0).unwrap().is_dirty());
        assert!(app.session().unwrap().export("text").unwrap().contains("First tab edit."));
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// Closing a dirty tab asks first; Cancel keeps it, Discard drops it.
    #[test]
    fn closing_a_dirty_tab_is_refused_until_confirmed() {
        let mut app = App::with_dialogs(Box::new(Scripted::default()));
        let _ = app.update(Msg::New("document"));
        type_into_active(&mut app, "Unsaved.");

        let _ = app.update(Msg::CloseTab);
        assert_eq!(app.tabs.len(), 1, "a dirty tab must not close silently");
        assert_eq!(app.confirm_close, Some(0));
        assert_eq!(app.status, DIRTY_CLOSE_REFUSAL);

        let _ = app.update(Msg::ConfirmClose(CloseChoice::Cancel));
        assert_eq!(app.tabs.len(), 1);
        assert!(app.confirm_close.is_none());

        let _ = app.update(Msg::CloseTab);
        let _ = app.update(Msg::ConfirmClose(CloseChoice::Discard));
        assert!(app.tabs.is_empty());
    }

    /// Save with no target asks for a name. Cancelling the name leaves the
    /// document dirty and open.
    #[test]
    fn a_new_document_asks_for_a_name_and_cancelling_keeps_it() {
        let mut app = App::with_dialogs(Box::new(Scripted::default()));
        let _ = app.update(Msg::New("document"));
        type_into_active(&mut app, "Keep me.");
        let _ = app.update(Msg::Save);
        assert_eq!(app.status, "Save cancelled.");
        assert!(app.tabs.active().unwrap().is_dirty());
        assert_eq!(app.tabs.len(), 1);
    }

    /// Save to a chosen path, reopen it, and the bytes are the same as the file
    /// that was written.
    #[test]
    fn save_to_a_chosen_path_then_reopen_gives_identical_bytes() {
        let directory = scratch("roundtrip");
        let path = directory.join("chosen.adf");
        let mut app = App::with_dialogs(Box::new(Scripted::answering_save(&path)));
        let _ = app.update(Msg::New("document"));
        type_into_active(&mut app, "Round trip.");
        let _ = app.update(Msg::Save);
        assert!(app.status.starts_with("Saved"), "{}", app.status);
        let written = std::fs::read(&path).unwrap();

        let reopened = Session::open_file(&path).unwrap();
        assert!(reopened.export("text").unwrap().contains("Round trip."));
        let mut again = Session::open_file(&path).unwrap();
        assert_eq!(again.save().unwrap(), written);
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// What the window writes, the engine's editor writes back unchanged: the
    /// two save paths agree on the same bytes.
    #[test]
    fn reader_save_and_engine_save_of_the_same_session_give_identical_bytes() {
        let mut session = Session::create("document").unwrap();
        session
            .insert_block(ACTOR_USER, None, irondocuments::doc::Block::paragraph("Shared."))
            .unwrap();
        let reader_bytes = session.save().unwrap();
        let editor = irondocuments::editing::Editor::open(&reader_bytes, Some("shared.adf")).unwrap();
        let engine_bytes = editor.save("shared.adf").unwrap();
        assert_eq!(reader_bytes, engine_bytes);
    }

    /// The dirty-close refusal is one message on the window and for an agent.
    #[test]
    fn the_dirty_close_refusal_is_the_same_on_the_window_and_for_an_agent() {
        let mut app = App::with_dialogs(Box::new(Scripted::default()));
        let _ = app.update(Msg::New("document"));
        type_into_active(&mut app, "Unsaved.");

        let agent = app.execute_action("agent", "close", &serde_json::json!({}));
        assert_eq!(agent["error"], DIRTY_CLOSE_REFUSAL);
        assert_eq!(app.tabs.len(), 1);

        let _ = app.update(Msg::CloseTab);
        assert_eq!(app.status, DIRTY_CLOSE_REFUSAL);

        let forced = app.execute_action("agent", "close", &serde_json::json!({"discard": true}));
        assert_eq!(forced["closed"], 0);
        assert!(app.tabs.is_empty());
    }

    #[test]
    fn an_agent_can_list_switch_and_close_tabs() {
        let mut app = App::with_dialogs(Box::new(Scripted::default()));
        let _ = app.update(Msg::New("document"));
        let _ = app.update(Msg::New("spreadsheet"));
        let listed = app.execute_action("agent", "list_tabs", &serde_json::json!({}));
        assert_eq!(listed["tabs"].as_array().unwrap().len(), 2);
        assert_eq!(listed["active"], 1);

        let switched = app.execute_action("agent", "switch_tab", &serde_json::json!({"index": 0}));
        assert!(switched.get("error").is_none(), "{switched}");
        assert_eq!(app.tabs.active_index(), Some(0));

        let closed = app.execute_action("agent", "close", &serde_json::json!({"index": 1}));
        assert_eq!(closed["remaining"], 1, "{closed}");
    }

    /// Opening while another document is dirty adds a tab; it does not refuse,
    /// and the dirty document keeps its edits.
    #[test]
    fn opening_while_dirty_adds_a_tab_and_keeps_the_dirty_one() {
        let directory = scratch("open-beside");
        let other = directory.join("other.adf");
        std::fs::write(&other, Session::create("document").unwrap().save().unwrap()).unwrap();
        let mut app = App::with_dialogs(Box::new(Scripted::default()));
        let _ = app.update(Msg::New("document"));
        type_into_active(&mut app, "Still here.");
        let _ = app.update(Msg::OpenPaths(vec![other.to_string_lossy().into_owned()]));
        assert_eq!(app.tabs.len(), 2);
        assert!(app.tabs.get(0).unwrap().is_dirty());
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// Every G1 shortcut maps to its command, and release does not repeat it.
    #[test]
    fn every_g1_shortcut_maps_to_its_command() {
        let app = App::new();
        let cases = [
            (ctrl(KeyCode::Char('o')), Msg::OpenDialog),
            (ctrl(KeyCode::Char('s')), Msg::Save),
            (ctrl_shift(KeyCode::Char('S')), Msg::SaveAs),
            (ctrl(KeyCode::Char('w')), Msg::CloseTab),
            (ctrl(KeyCode::Char('z')), Msg::Undo),
            (ctrl_shift(KeyCode::Char('Z')), Msg::Redo),
            (ctrl(KeyCode::Char('y')), Msg::Redo),
            (ctrl(KeyCode::Char('k')), Msg::OpenPalette),
            (ctrl(KeyCode::Tab), Msg::NextTab),
        ];
        for (event, expected) in cases {
            assert_eq!(app.handle_event(event.clone()), Some(expected), "{event:?}");
        }
        let release = Event::Key(KeyEvent {
            code: KeyCode::Char('s'),
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Release,
        });
        assert_eq!(app.handle_event(release), None);
    }

    #[test]
    fn a_chord_works_from_the_search_box_but_a_letter_does_not() {
        let mut app = App::new();
        app.pane = Pane::Search;
        assert_eq!(app.handle_event(ctrl(KeyCode::Char('s'))), Some(Msg::Save));
        assert_eq!(app.handle_event(chord(KeyCode::Char('s'), KeyModifiers::NONE)), None);
    }

    /// The palette finds a command by typed words and Enter runs the match: Save
    /// As reaches the dialog through it.
    #[test]
    fn the_palette_finds_a_command_by_typing_and_runs_it() {
        let directory = scratch("palette");
        let path = directory.join("from-palette.adf");
        let mut app = App::with_dialogs(Box::new(Scripted::answering_save(&path)));
        let _ = app.update(Msg::New("document"));
        type_into_active(&mut app, "Via palette.");

        assert_eq!(app.handle_event(ctrl(KeyCode::Char('k'))), Some(Msg::OpenPalette));
        let _ = app.update(Msg::OpenPalette);
        for piece in ["save", " as"] {
            let _ = app.update(Msg::PaletteText(piece.into()));
        }
        let matches = palette::filter(&app.command_palette.as_ref().unwrap().query);
        assert_eq!(matches[0].label, "Save As...");
        assert_eq!(
            app.handle_event(chord(KeyCode::Enter, KeyModifiers::NONE)),
            Some(Msg::PaletteRun(0))
        );
        let _ = app.update(Msg::PaletteRun(0));
        assert!(app.command_palette.is_none());
        assert!(app.status.starts_with("Saved"), "{}", app.status);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn escape_closes_the_palette() {
        let mut app = App::new();
        let _ = app.update(Msg::OpenPalette);
        assert_eq!(
            app.handle_event(chord(KeyCode::Esc, KeyModifiers::NONE)),
            Some(Msg::ClosePalette)
        );
        let _ = app.update(Msg::ClosePalette);
        assert!(app.command_palette.is_none());
    }

    #[test]
    fn the_command_bar_and_ctrl_k_open_the_same_palette() {
        let app = App::new();
        assert_eq!(app.command_msg("command_palette"), Some(Msg::OpenPalette));
    }
}

/// Drives the window the way Dewey does. Each event is answered by
/// `handle_event`, its message is applied by `update`, and the next frame is
/// drawn by `view` into a recording painter. The tests click at the rectangles
/// that frame recorded, so a click lands where its control was drawn.
#[cfg(test)]
mod interaction_tests {
    use super::*;
    use dewey::backend::test::{RenderOp, TestBackend};
    use dewey::event::{
        HitMap, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
        MouseEventKind,
    };
    use dewey::runtime::Frame;
    use irondoc_reader::dialogs::Scripted;
    use irondocuments::doc::Block;

    const WIDTH: f32 = 1400.0;
    const HEIGHT: f32 = 800.0;

    /// The window as a person sees it: the app, and what its last frame drew.
    struct Window {
        app: App,
        hits: HitMap,
        backend: TestBackend,
    }

    impl Window {
        fn new(app: App) -> Window {
            Window::sized(app, WIDTH, HEIGHT)
        }

        /// A window of any size, for the sizes the ribbon must fit.
        fn sized(app: App, width: f32, height: f32) -> Window {
            let mut window = Window {
                app,
                hits: HitMap::new(),
                backend: TestBackend::new(width, height),
            };
            window.draw();
            window
        }

        /// One frame: what the window does between events.
        fn draw(&mut self) {
            self.backend.clear();
            self.hits = HitMap::new();
            let area = self.backend.area();
            let mut frame = Frame::new(area, &mut self.hits, &mut self.backend);
            self.app.view(&mut frame);
        }

        /// One event: answered, applied, then the next frame drawn.
        fn send(&mut self, event: Event) {
            if let Some(msg) = self.app.handle_event(event) {
                let command = self.app.update(msg);
                assert!(matches!(command, Command::None), "an update asked for a side effect");
            }
            self.draw();
        }

        fn mouse(&mut self, kind: MouseEventKind, position: Position) {
            self.send(Event::Mouse(MouseEvent {
                kind,
                position,
                modifiers: KeyModifiers::empty(),
            }));
        }

        /// A press and a release at `position`, as the window delivers a click.
        fn click_at(&mut self, position: Position) {
            self.mouse(MouseEventKind::Click(MouseButton::Left), position);
            self.mouse(MouseEventKind::Release(MouseButton::Left), position);
        }

        fn move_to(&mut self, position: Position) {
            self.mouse(MouseEventKind::Move, position);
        }

        fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) {
            self.send(Event::Key(KeyEvent {
                code,
                modifiers,
                kind: KeyEventKind::Press,
            }));
        }

        fn type_text(&mut self, text: &str) {
            self.send(Event::TextInput(text.to_string()));
        }

        /// Where the control that sends `msg` was drawn in the last frame.
        fn rect_of(&self, msg: &Msg) -> Rect {
            self.app
                .buttons
                .borrow()
                .iter()
                .rev()
                .find(|(_, sent)| sent == msg)
                .map(|(rect, _)| *rect)
                .unwrap_or_else(|| panic!("no control is drawn that sends {msg:?}"))
        }

        /// Click the control that sends `msg`, at its centre.
        fn click(&mut self, msg: Msg) {
            let rect = self.rect_of(&msg);
            self.click_at(centre(rect));
        }

        /// Some text drawn containing `needle`.
        fn drawn(&self, needle: &str) -> bool {
            !self.backend.find_text(needle).is_empty()
        }

        /// Some text drawn that is exactly `text`.
        fn drawn_exactly(&self, text: &str) -> bool {
            self.backend
                .ops()
                .iter()
                .any(|op| matches!(op, RenderOp::Text { text: drawn, .. } if drawn.as_str() == text))
        }

        /// Whether a label containing `needle` starts inside `rect`.
        fn label_inside(&self, needle: &str, rect: Rect) -> bool {
            self.backend.find_text(needle).iter().any(|op| {
                matches!(op, RenderOp::Text { position, .. } if rect.contains(*position))
            })
        }

        fn filled(&self, rect: Rect, color: Color) -> bool {
            self.backend.ops().iter().any(|op| {
                matches!(op, RenderOp::FillRect { rect: r, color: c, .. } if *r == rect && *c == color)
            })
        }
    }

    fn centre(rect: Rect) -> Position {
        Position::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
    }

    fn window() -> Window {
        Window::new(App::with_dialogs(Box::new(Scripted::default())))
    }

    fn windowed(dialogs: Scripted) -> Window {
        Window::new(App::with_dialogs(Box::new(dialogs)))
    }

    fn scratch(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "irondoc-g15-{name}-{}-{}",
            std::process::id(),
            RecoveryStore::new_id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    /// A saved, empty document on disk, to open from a dialog or the command line.
    fn saved_document(path: &Path) {
        Session::create("document")
            .unwrap()
            .save_file(Some(path))
            .unwrap();
    }

    fn edit_active(app: &mut App, text: &str) {
        app.session_mut()
            .unwrap()
            .insert_block(ACTOR_USER, None, Block::paragraph(text))
            .unwrap();
    }

    fn new_document(window: &mut Window) {
        window.click(Msg::OpenMenu("Insert"));
        window.click(Msg::Run("new_document"));
    }

    #[test]
    fn a_menu_title_opens_its_dropdown_and_a_second_click_closes_it() {
        let mut w = window();
        let title = w.rect_of(&Msg::OpenMenu("File"));
        assert!(w.label_inside("File", title), "the File label is drawn inside its control");
        assert!(!w.drawn("Save As..."));

        w.click(Msg::OpenMenu("File"));
        assert_eq!(w.app.open_menu, Some("File"));
        assert!(w.drawn("Save As..."), "the dropdown is drawn");

        w.click(Msg::OpenMenu("File"));
        assert_eq!(w.app.open_menu, None);
        assert!(!w.drawn("Save As..."), "the dropdown is gone");
    }

    #[test]
    fn escape_closes_an_open_dropdown_and_another_title_switches_it() {
        let mut w = window();
        w.click(Msg::OpenMenu("Edit"));
        assert!(w.drawn("Undo"));
        w.press(KeyCode::Esc, KeyModifiers::empty());
        assert_eq!(w.app.open_menu, None);
        assert!(!w.drawn("Undo"));

        w.click(Msg::OpenMenu("File"));
        w.click(Msg::OpenMenu("View"));
        assert_eq!(w.app.open_menu, Some("View"));
        assert!(w.drawn("Zoom in"));
        assert!(!w.drawn("Save As..."));
    }

    #[test]
    fn a_file_item_runs_its_command_through_the_dialog() {
        let dir = scratch("file-items");
        let saved = dir.join("saved.adf");
        let existing = dir.join("existing.adf");
        saved_document(&existing);
        let mut w = windowed(Scripted {
            opens: vec![Some(existing.clone())],
            saves: vec![Some(saved.clone())],
            ..Scripted::default()
        });
        new_document(&mut w);
        assert_eq!(w.app.tabs.len(), 1);

        w.click(Msg::OpenMenu("File"));
        w.click(Msg::Run("save_as"));
        assert!(saved.exists(), "Save As wrote the path the dialog chose: {}", w.app.status);
        assert!(w.app.status.starts_with("Saved"), "{}", w.app.status);

        w.click(Msg::OpenMenu("File"));
        w.click(Msg::Run("open"));
        assert_eq!(w.app.tabs.len(), 2, "Open added the chosen file: {}", w.app.status);
        assert_eq!(w.app.tabs.active_index(), Some(1));

        // A cancelled dialog changes nothing.
        w.click(Msg::OpenMenu("File"));
        w.click(Msg::Run("open"));
        assert_eq!(w.app.tabs.len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_command_box_opens_the_palette_typing_filters_it_and_escape_closes_it() {
        let mut w = window();
        let bar = w.rect_of(&Msg::OpenPalette);
        assert!(w.label_inside("Find or run a command", bar));

        w.click(Msg::OpenPalette);
        assert!(w.app.command_palette.is_some());
        assert!(w.drawn("Type a command"));

        w.type_text("undo");
        assert_eq!(w.app.command_palette.as_ref().unwrap().query, "undo");
        assert!(w.drawn("> undo"));
        assert!(w.drawn("Undo"));
        assert!(!w.drawn("Save As..."), "entries that do not match are not drawn");

        w.type_text("zzz");
        assert!(w.drawn("No command matches"));

        w.press(KeyCode::Esc, KeyModifiers::empty());
        assert!(w.app.command_palette.is_none());
    }

    #[test]
    fn enter_runs_the_selected_palette_entry_and_down_moves_the_selection() {
        let mut w = window();
        w.click(Msg::OpenPalette);
        w.type_text("new");
        // The three "New" entries match in menu order.
        w.press(KeyCode::Down, KeyModifiers::empty());
        assert_eq!(w.app.command_palette.as_ref().unwrap().selected, 1);
        w.press(KeyCode::Enter, KeyModifiers::empty());

        assert!(w.app.command_palette.is_none(), "running an entry closes the palette");
        assert_eq!(w.app.tabs.len(), 1);
        assert!(
            w.app.session().unwrap().workbook().is_some(),
            "the second entry, New spreadsheet, is the one that ran"
        );
    }

    #[test]
    fn a_rail_icon_switches_workspace_only_when_it_is_enabled() {
        let mut w = window();
        let rail = chrome::shell(w.backend.area(), w.app.inspector_open).rail;
        assert_eq!(
            w.rect_of(&Msg::Run("ws_spreadsheets")),
            chrome::rail_button(rail, 1),
            "the control is drawn where the layout puts it"
        );

        w.click_at(centre(chrome::rail_button(rail, 1)));
        assert_eq!(w.app.workspace, Workspace::Spreadsheets);

        let status = w.app.status.clone();
        w.click_at(centre(chrome::rail_button(rail, 2)));
        assert_eq!(w.app.workspace, Workspace::Spreadsheets, "disabled Notes does nothing");
        assert_eq!(w.app.status, status);
    }

    #[test]
    fn hovering_a_rail_icon_names_it_and_disabled_icons_say_why_not() {
        let mut w = window();
        let rail = chrome::shell(w.backend.area(), w.app.inspector_open).rail;

        w.move_to(centre(chrome::rail_button(rail, 1)));
        assert!(w.drawn_exactly("Spreadsheets"), "an enabled icon shows its workspace name");

        w.move_to(centre(chrome::rail_button(rail, 2)));
        assert!(w.drawn_exactly("Notes is not available yet"));

        w.move_to(Position::new(800.0, 400.0));
        assert!(!w.drawn_exactly("Spreadsheets"), "the tip goes when the pointer leaves");
    }

    #[test]
    fn clicking_a_tab_activates_it() {
        let mut w = window();
        new_document(&mut w);
        new_document(&mut w);
        assert_eq!(w.app.tabs.active_index(), Some(1));
        w.click(Msg::ActivateTab(0));
        assert_eq!(w.app.tabs.active_index(), Some(0));
    }

    #[test]
    fn a_clean_tabs_close_control_closes_it_without_asking() {
        let mut w = window();
        new_document(&mut w);
        new_document(&mut w);
        w.click(Msg::CloseTabAt(0));
        assert_eq!(w.app.tabs.len(), 1);
        assert!(w.app.confirm_close.is_none());
    }

    #[test]
    fn a_dirty_tabs_close_control_asks_and_discard_drops_it() {
        let dir = scratch("discard");
        let mut w = windowed(Scripted::default());
        new_document(&mut w);
        edit_active(&mut w.app, "Unsaved.");
        new_document(&mut w);
        w.draw();

        w.click(Msg::CloseTabAt(0));
        assert_eq!(w.app.confirm_close, Some(0));
        assert!(w.drawn("Save changes to"), "the Save / Discard / Cancel prompt is drawn");
        assert_eq!(w.app.tabs.len(), 2, "nothing closes before the answer");

        w.click(Msg::ConfirmClose(CloseChoice::Discard));
        assert!(w.app.confirm_close.is_none());
        assert_eq!(w.app.tabs.len(), 1);
        assert!(!w.drawn("Save changes to"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cancel_keeps_a_dirty_tab_open_with_its_edits() {
        let mut w = window();
        new_document(&mut w);
        edit_active(&mut w.app, "Kept.");
        new_document(&mut w);
        w.draw();

        w.click(Msg::CloseTabAt(0));
        w.click(Msg::ConfirmClose(CloseChoice::Cancel));
        assert!(w.app.confirm_close.is_none());
        assert_eq!(w.app.tabs.len(), 2);
        assert!(w.app.tabs.get(0).unwrap().is_dirty());
    }

    #[test]
    fn save_in_the_prompt_writes_the_tab_then_closes_it_and_a_cancelled_save_keeps_it() {
        let dir = scratch("save-prompt");
        let path = dir.join("saved.adf");
        let mut w = windowed(Scripted {
            saves: vec![Some(path.clone())],
            ..Scripted::default()
        });
        new_document(&mut w);
        edit_active(&mut w.app, "To be saved.");
        new_document(&mut w);
        w.draw();
        w.click(Msg::CloseTabAt(0));
        w.click(Msg::ConfirmClose(CloseChoice::Save));
        assert!(path.exists(), "{}", w.app.status);
        assert_eq!(w.app.tabs.len(), 1);

        // No path is chosen (the dialog is cancelled): the tab stays open, dirty.
        let mut w = windowed(Scripted::default());
        new_document(&mut w);
        edit_active(&mut w.app, "Not saved.");
        new_document(&mut w);
        w.draw();
        w.click(Msg::CloseTabAt(0));
        w.click(Msg::ConfirmClose(CloseChoice::Save));
        assert_eq!(w.app.tabs.len(), 2, "a cancelled Save As closes nothing");
        assert!(w.app.tabs.get(0).unwrap().is_dirty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_shortcuts_work_from_key_presses_and_not_from_their_releases() {
        let dir = scratch("shortcuts");
        let existing = dir.join("existing.adf");
        saved_document(&existing);
        let mut w = windowed(Scripted {
            opens: vec![Some(existing)],
            ..Scripted::default()
        });
        let ctrl = KeyModifiers::CONTROL;

        w.press(KeyCode::Char('k'), ctrl);
        assert!(w.app.command_palette.is_some(), "Ctrl+K opens the palette");
        w.press(KeyCode::Char('k'), ctrl);
        assert!(w.app.command_palette.is_none(), "and again closes it");

        w.send(Event::Key(KeyEvent {
            code: KeyCode::Char('k'),
            modifiers: ctrl,
            kind: KeyEventKind::Release,
        }));
        assert!(w.app.command_palette.is_none(), "a release runs nothing");

        w.press(KeyCode::Char('o'), ctrl);
        assert_eq!(w.app.tabs.len(), 1, "Ctrl+O opens the chosen file");

        new_document(&mut w);
        assert_eq!(w.app.tabs.active_index(), Some(1));
        w.press(KeyCode::Tab, ctrl);
        assert_eq!(w.app.tabs.active_index(), Some(0), "Ctrl+Tab moves on, wrapping");

        w.press(KeyCode::Char('w'), ctrl);
        assert_eq!(w.app.tabs.len(), 1, "Ctrl+W closes a clean tab");

        edit_active(&mut w.app, "Dirty now.");
        w.draw();
        w.press(KeyCode::Char('w'), ctrl);
        assert_eq!(w.app.confirm_close, Some(0), "Ctrl+W on a dirty tab asks first");
        w.press(KeyCode::Esc, KeyModifiers::empty());
        assert!(w.app.confirm_close.is_none());
        assert_eq!(w.app.tabs.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hovering_a_control_lightens_it_and_the_selected_one_keeps_its_colour() {
        let mut w = window();
        let palette = w.app.palette();
        let edit = w.rect_of(&Msg::OpenMenu("Edit"));
        assert!(!w.filled(edit, palette.hover));

        w.move_to(centre(edit));
        assert!(w.filled(edit, palette.hover), "a hovered title is drawn in the hover colour");

        w.click(Msg::OpenMenu("Edit"));
        assert!(w.filled(edit, palette.selection), "an open title keeps the selection colour");
        assert!(!w.filled(edit, palette.hover));

        w.move_to(Position::new(800.0, 400.0));
        w.click_at(Position::new(800.0, 400.0));
        assert!(!w.filled(edit, palette.selection), "closing the menu clears the open state");
    }

    /// The window at the smaller held size, where the ribbon collapses.
    fn small() -> Window {
        Window::sized(App::with_dialogs(Box::new(Scripted::default())), 900.0, 600.0)
    }

    /// A new spreadsheet, made from the Insert menu as a person would.
    fn new_spreadsheet(window: &mut Window) {
        window.click(Msg::OpenMenu("Insert"));
        window.click(Msg::Run("new_spreadsheet"));
    }

    /// Where a ribbon button is drawn on the active tab, scrolled as it is now.
    /// A planned button has no hit area, so a test finds it by its layout.
    fn ribbon_button_rect(w: &Window, id: &str) -> Rect {
        let content = chrome::shell(w.backend.area(), w.app.inspector_open).content;
        let band = chrome::ribbon_group_band(content);
        let layout = ribbon::layout(w.app.workspace, w.app.ribbon_tab_name(), band, w.app.ribbon_scroll);
        layout
            .buttons
            .iter()
            .find(|placed| placed.button.id == id)
            .map(|placed| placed.rect)
            .unwrap_or_else(|| panic!("{id} is not on the active ribbon tab"))
    }

    /// Scroll the group band until a control is registered, as a person would
    /// with the arrow.
    fn reveal(w: &mut Window, id: &'static str) {
        for _ in 0..40 {
            if w.app.buttons.borrow().iter().any(|(_, msg)| *msg == Msg::Run(id)) {
                return;
            }
            w.click(Msg::RibbonScroll(ribbon::SCROLL_STEP));
        }
        panic!("{id} can never be scrolled into view");
    }

    #[test]
    fn a_ribbon_tab_click_switches_the_tab_and_its_groups() {
        let mut w = window();
        assert_eq!(w.app.ribbon_tab_name(), "Home");
        assert!(w.drawn_exactly("Clipboard"), "the Home groups are drawn");

        w.click(Msg::RibbonTab(3));
        assert_eq!(w.app.ribbon_tab_name(), "Review");
        assert!(w.drawn_exactly("Proofing"), "the Review groups replace Home's");
        assert!(!w.drawn_exactly("Clipboard"));
        assert!(w.app.buttons.borrow().iter().any(|(_, msg)| *msg == Msg::Run("doc_accept")));
    }

    #[test]
    fn a_collapsed_ribbon_is_its_tabs_and_a_tab_opens_its_groups_as_a_drop_down() {
        let mut w = small();
        assert!(!w.app.ribbon_expanded(), "900 by 600 collapses the ribbon");
        assert!(!w.drawn_exactly("Clipboard"), "no group band while collapsed");
        assert!(w.drawn_exactly("Home"), "the tab row is still drawn");

        w.click(Msg::RibbonTab(0));
        assert!(w.drawn_exactly("Clipboard"), "the active tab opens its groups");
        w.click(Msg::RibbonTab(0));
        assert!(!w.drawn_exactly("Clipboard"), "clicking the open tab closes its groups");

        w.click(Msg::RibbonTab(1));
        assert_eq!(w.app.ribbon_tab_name(), "Insert");
        assert!(w.drawn_exactly("Pages"), "another tab opens its own groups");
    }

    #[test]
    fn pinning_the_ribbon_keeps_it_open_in_a_small_window() {
        let mut w = small();
        assert!(!w.drawn_exactly("Clipboard"));
        w.press(KeyCode::F(1), KeyModifiers::CONTROL);
        assert!(w.app.ribbon_pinned);
        assert!(w.drawn_exactly("Clipboard"), "a pinned ribbon is open at any size");
    }

    #[test]
    fn the_group_band_scrolls_so_every_group_is_reachable() {
        let mut w = small();
        w.click(Msg::RibbonTab(0));
        let before = w.app.buttons.borrow().iter().any(|(_, msg)| *msg == Msg::Run("delete_block"));
        assert!(!before, "the Editing group starts off screen at 900 wide");
        reveal(&mut w, "delete_block");
        assert!(w.app.ribbon_scroll > 0.0);
    }

    #[test]
    fn the_quick_access_toolbar_has_the_five_standard_buttons_and_runs_them() {
        let mut w = window();
        for id in ["save", "undo", "redo", "open", "new_document"] {
            let _ = w.rect_of(&Msg::Run(id));
        }
        w.click(Msg::Run("new_document"));
        assert_eq!(w.app.tabs.len(), 1, "the New button makes a document");
        assert!(w.app.status.contains("Created"), "{}", w.app.status);
        w.click(Msg::Run("new_document"));
        assert_eq!(w.app.tabs.len(), 2);
    }

    /// A1 gets content, so the cell window lists it with its look.
    fn type_a1(w: &mut Window) {
        let base = w.app.base_revision().unwrap();
        let typed = w.app.run_for_person(
            "execute_transaction",
            &serde_json::json!({"base_revision": base, "commands": [
                {"command": "set_cell", "sheet": 0,
                 "cell": {"row": 0, "column": 0, "value": {"type": "text", "value": "Label"}}}
            ]}),
        );
        assert!(typed.get("receipt").is_some(), "{typed}");
    }

    /// A1's style as the reader's own cell window reports it; `Null` when A1 is unstyled.
    fn a1_style(w: &mut Window) -> serde_json::Value {
        let tab = w.app.tabs.active_mut().unwrap();
        let mut slot = tab.take_session();
        let region = actions::execute(&mut slot, "get_cell_region", &serde_json::json!({"rows": 1, "columns": 1}));
        tab.put_session(slot);
        region["cells"][0]["style"].clone()
    }

    /// The agent's proposal of bold at A1, through the reader's set_style action.
    fn agent_proposes_bold(w: &mut Window) -> serde_json::Value {
        let base = w.app.base_revision().unwrap();
        let mut look = w.app.active_look();
        look["font"]["bold"] = serde_json::json!(true);
        let tab = w.app.tabs.active_mut().unwrap();
        let mut slot = tab.take_session();
        let proposed = actions::execute(
            &mut slot,
            "set_style",
            &serde_json::json!({
                "base_revision": base,
                "sheet": 0,
                "scope": {"scope": "cells", "range": ACTIVE_RANGE},
                "look": look,
                "rationale": "Bold the label"
            }),
        );
        tab.put_session(slot);
        proposed
    }

    #[test]
    fn a_person_bold_is_applied_directly_and_reads_back_bold() {
        let mut w = window();
        new_spreadsheet(&mut w);
        type_a1(&mut w);
        w.click(Msg::Run("cell_bold"));
        assert_eq!(w.app.status, "Bold applied to A1. Undo reverts it.");
        assert_eq!(a1_style(&mut w)["font"]["bold"], true);
        // A person's edit is not a proposal, so nothing waits for review.
        let listed = w.app.run_for_person("list_proposals", &serde_json::json!({}));
        assert!(listed["proposals"].as_array().unwrap().is_empty(), "{listed}");
    }

    #[test]
    fn undo_after_a_ribbon_bold_restores_the_default_look() {
        let mut w = window();
        new_spreadsheet(&mut w);
        type_a1(&mut w);
        w.click(Msg::Run("cell_bold"));
        assert_eq!(a1_style(&mut w)["font"]["bold"], true);
        // The Quick Access Undo control, which sends Run("undo").
        w.click(Msg::Run("undo"));
        assert!(a1_style(&mut w).is_null(), "{:?}", a1_style(&mut w));
    }

    #[test]
    fn an_agent_bold_accepted_by_the_person_reads_back_bold() {
        let mut w = window();
        new_spreadsheet(&mut w);
        type_a1(&mut w);
        let proposed = agent_proposes_bold(&mut w);
        assert!(proposed.get("proposal").is_some(), "{proposed}");
        assert!(a1_style(&mut w).is_null(), "a proposal changes no content");

        w.click(Msg::RibbonTab(5));
        assert_eq!(w.app.ribbon_tab_name(), "Review");
        w.click(Msg::Run("cell_accept"));
        assert_eq!(w.app.status, "Accept: the proposal is accepted.");
        assert_eq!(a1_style(&mut w)["font"]["bold"], true);
    }

    #[test]
    fn a_ribbon_bold_and_an_accepted_agent_bold_read_back_the_same_style() {
        let mut ribbon = window();
        new_spreadsheet(&mut ribbon);
        type_a1(&mut ribbon);
        ribbon.click(Msg::Run("cell_bold"));
        let from_ribbon = a1_style(&mut ribbon);

        let mut agent = window();
        new_spreadsheet(&mut agent);
        type_a1(&mut agent);
        agent_proposes_bold(&mut agent);
        agent.click(Msg::RibbonTab(5));
        agent.click(Msg::Run("cell_accept"));
        let from_agent = a1_style(&mut agent);

        assert!(!from_ribbon.is_null(), "the ribbon bold is styled");
        assert_eq!(from_ribbon, from_agent);
    }

    #[test]
    fn the_number_format_buttons_write_the_active_cell_as_the_person() {
        let mut w = window();
        new_spreadsheet(&mut w);
        reveal(&mut w, "cell_num_percent");
        w.click(Msg::Run("cell_num_percent"));
        assert!(!w.app.status.contains("error"), "{}", w.app.status);
        let cell = w
            .app
            .session()
            .unwrap()
            .workbook()
            .unwrap()
            .sheets[0]
            .cells
            .iter()
            .find(|cell| (cell.row, cell.column) == (0, 0))
            .unwrap();
        assert_eq!(cell.number_format.as_deref(), Some("0%"));
    }

    #[test]
    fn a_heading_button_restyles_the_selected_block_as_the_person() {
        let mut w = window();
        new_document(&mut w);
        edit_active(&mut w.app, "Quarterly plan");
        let _ = w.app.update(Msg::SelectBlock(0));
        w.draw();
        reveal(&mut w, "doc_style_heading_1");
        w.click(Msg::Run("doc_style_heading_1"));
        let block = w.app.session().unwrap().blocks().into_iter().next().unwrap().1;
        assert!(matches!(block, Block::Heading { level: 1, .. }), "{block:?}");
    }

    #[test]
    fn a_planned_button_does_nothing_and_says_what_it_waits_for() {
        let mut w = window();
        new_document(&mut w);
        w.click(Msg::RibbonTab(3));
        let status = w.app.status.clone();
        let dirty = w.app.active_dirty();
        let rect = ribbon_button_rect(&w, "doc_thesaurus");

        assert!(
            !w.app.buttons.borrow().iter().any(|(_, msg)| *msg == Msg::Run("doc_thesaurus")),
            "a planned button has no hit area"
        );
        w.click_at(centre(rect));
        assert_eq!(w.app.status, status, "a disabled button changes nothing");
        assert_eq!(w.app.active_dirty(), dirty);

        w.move_to(centre(rect));
        assert!(
            w.drawn_exactly("Thesaurus (Shift+F7) - not available yet: needs a spellcheck engine (Q3, R3)"),
            "the hover names what the button waits for"
        );
    }

    #[test]
    fn a_planned_button_run_directly_says_why_it_is_not_available() {
        let mut app = App::new();
        let _ = app.update(Msg::Ribbon("doc_thesaurus"));
        assert!(app.status.contains("not available yet"), "{}", app.status);
    }

    #[test]
    fn hovering_a_working_button_names_its_shortcut_and_agent_action() {
        let mut w = window();
        new_spreadsheet(&mut w);
        let rect = w.rect_of(&Msg::Run("cell_bold"));
        w.move_to(centre(rect));
        assert!(w.drawn_exactly("Bold (Ctrl+B) - agent: set_style"));
    }

    #[test]
    fn the_registry_resolves_every_ribbon_button_to_a_message_and_every_action_runs() {
        let app = App::new();
        for button in ribbon::all_buttons() {
            assert!(app.command_msg(button.id).is_some(), "{} resolves to no message", button.id);
            if let Binding::Action(_) = button.binding {
                let mut app = App::new();
                let _ = app.update(Msg::Ribbon(button.id));
                if matches!(app.command_msg(button.id), Some(Msg::Ribbon(_))) {
                    assert!(!app.status.contains("not wired"), "{} has no handler: {}", button.id, app.status);
                }
            }
        }
    }

    #[test]
    fn ctrl_n_and_ctrl_f_and_ctrl_f1_reach_their_commands() {
        let press = |code: KeyCode, modifiers: KeyModifiers| {
            Event::Key(KeyEvent { code, modifiers, kind: KeyEventKind::Press })
        };
        let app = App::new();
        let ctrl = KeyModifiers::CONTROL;
        assert_eq!(app.handle_event(press(KeyCode::Char('n'), ctrl)), Some(Msg::Run("new_document")));
        assert_eq!(app.handle_event(press(KeyCode::Char('f'), ctrl)), Some(Msg::Run("find")));
        assert_eq!(app.handle_event(press(KeyCode::F(1), ctrl)), Some(Msg::Run("ribbon_pin")));
        assert_eq!(app.handle_event(press(KeyCode::Char('k'), ctrl)), Some(Msg::OpenPalette));
    }

    #[test]
    fn a_tab_row_and_its_quick_access_stay_inside_the_window_at_both_sizes() {
        for w in [window(), small()] {
            let shell = chrome::shell(w.backend.area(), w.app.inspector_open);
            let row = w.rect_of(&Msg::RibbonTab(0));
            assert!(ribbon::inside(row, shell.content), "{row:?} leaves {:?}", shell.content);
            let save = w.rect_of(&Msg::Run("save"));
            assert!(ribbon::inside(save, shell.menu), "{save:?} leaves the menu bar");
            // The command bar is 280 px wide, 16 px from the right edge.
            assert!(save.right() <= shell.menu.right() - 296.0 + 1e-3, "{save:?} runs into the command bar");
        }
    }

    #[test]
    fn a_click_needs_no_earlier_pointer_movement() {
        // The window receives a click with its position and nothing else, so
        // no hover state is required for a control to answer.
        let mut w = window();
        let file = w.rect_of(&Msg::OpenMenu("File"));
        w.click_at(centre(file));
        assert_eq!(w.app.open_menu, Some("File"));
    }

    #[test]
    fn every_file_on_the_command_line_opens_in_its_own_tab_and_the_first_is_shown() {
        let dir = scratch("cli");
        let first = dir.join("first.adf");
        let second = dir.join("second.adf");
        saved_document(&first);
        saved_document(&second);
        let names: Vec<String> = [&first, &second]
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();

        let mut app = App::with_dialogs(Box::new(Scripted::default()));
        app.open_paths(&names);
        assert_eq!(app.tabs.len(), 2, "one tab per file");
        assert_eq!(app.tabs.active_index(), Some(0), "the first file is the one shown");

        let mut single = App::with_dialogs(Box::new(Scripted::default()));
        single.open_paths(&names[..1]);
        assert_eq!(single.tabs.len(), 1);
        assert_eq!(single.tabs.active_index(), Some(0), "a single file behaves as it always did");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn command_line_flags_are_not_files() {
        let paths = paths_from_arguments(
            ["--capabilities-check", "a.adf", "b.pdf"].iter().map(|s| s.to_string()),
        );
        assert_eq!(paths, ["a.adf", "b.pdf"]);
    }

    #[test]
    fn dropped_files_each_open_in_a_tab() {
        let dir = scratch("drop");
        let first = dir.join("first.adf");
        let second = dir.join("second.adf");
        saved_document(&first);
        saved_document(&second);
        let mut w = window();
        w.send(Event::FileDrop(vec![
            first.to_string_lossy().into_owned(),
            second.to_string_lossy().into_owned(),
        ]));
        assert_eq!(w.app.tabs.len(), 2, "every dropped file opens: {}", w.app.status);
        assert_eq!(w.app.tabs.active_index(), Some(0));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
