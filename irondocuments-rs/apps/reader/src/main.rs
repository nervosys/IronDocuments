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

use session::{Hit, Session};

mod desktop_accessibility;
mod desktop_automation;
mod desktop_backend;
mod desktop_chrome;
mod desktop_details;
mod desktop_edit;
mod desktop_host;
mod desktop_live;
mod desktop_panels;
mod desktop_pdf;
use desktop_backend::{Activity, Backend};
use desktop_edit::{EditorRow, InlineCaret, InlineTarget};
use desktop_live::{InlineExit, InlineMetrics, InlinePageMove, InlineRow, LivePage};
use desktop_panels::SidePanel;
mod desktop_frames;
mod desktop_sheet;

/// Height of one outline row, matching what the list widget draws.
const OUTLINE_ROW_HEIGHT: f32 = 24.0;
const OUTLINE_INDENT: f32 = 16.0;

/// One selectable row in the desktop outline: either a top-level block, or a
/// promoted list item / table cell nested under its owning block.
#[derive(Debug, Clone)]
struct OutlineEntry {
    id: irondocuments::id::NodeId,
    block_index: usize,
    depth: usize,
    heading: bool,
    text: String,
    child: Option<irondocuments::adf::oplog::ChildPlace>,
}

/// One outline row per block: how deep it sits, whether it is a heading, and its
/// text. A heading sits one step inside the nearest shallower heading, so a
/// skipped level does not leave a gap; other blocks sit under the current one.
fn outline_rows<'a>(
    blocks: impl Iterator<Item = &'a irondocuments::doc::Block>,
) -> Vec<(usize, bool, String)> {
    let mut open: Vec<u8> = Vec::new();
    blocks
        .map(|block| {
            let mut text = String::new();
            irondocuments::doc::block_text_into(block, &mut text);
            let text = truncate(text.trim(), 80);
            if let irondocuments::doc::Block::Heading { level, .. } = block {
                while open.last().is_some_and(|last| last >= level) {
                    open.pop();
                }
                let depth = open.len();
                open.push(*level);
                (depth, true, text)
            } else {
                (open.len(), false, text)
            }
        })
        .collect()
}
/// Height of one dropdown row in the menu bar.
const MENU_ROW_HEIGHT: f32 = 30.0;
/// Width of a dropdown menu.
const DROPDOWN_WIDTH: f32 = 264.0;
/// Body text size. Chrome labels use it; document text uses its own fonts.
const BODY_TEXT: f32 = 13.0;
/// Rows the palette shows at once.
const PALETTE_ROWS: usize = 8;
/// Width of the command palette.
const PALETTE_WIDTH: f32 = 460.0;
/// The fixed swatches the Red font and Yellow fill buttons apply. A colour
/// picker is a later control; these two keep the buttons honest about what
/// they do.
const RED_FONT: &str = "#C00000";
const YELLOW_FILL: &str = "#FFEE00";
/// Stable agent ids for the ribbon's tabs.
const RIBBON_TAB_IDS: [&str; 8] = [
    "ribbon_tab_0",
    "ribbon_tab_1",
    "ribbon_tab_2",
    "ribbon_tab_3",
    "ribbon_tab_4",
    "ribbon_tab_5",
    "ribbon_tab_6",
    "ribbon_tab_7",
];

/// Stable agent ids for the tab and palette controls. Dewey wants a `'static`
/// id per control, so the controls take their id from these by position.
const TAB_IDS: [&str; 8] = [
    "tab_0", "tab_1", "tab_2", "tab_3", "tab_4", "tab_5", "tab_6", "tab_7",
];
const TAB_CLOSE_IDS: [&str; 8] = [
    "tab_close_0",
    "tab_close_1",
    "tab_close_2",
    "tab_close_3",
    "tab_close_4",
    "tab_close_5",
    "tab_close_6",
    "tab_close_7",
];

/// The workspace an open document belongs to, so the rail shows where it is.
mod desktop_notebook;

fn workspace_for(session: &Session) -> Workspace {
    if session.is_notebook() {
        Workspace::Notes
    } else if session.workbook().is_some() {
        Workspace::Spreadsheets
    } else if session.is_presentation() {
        Workspace::Slides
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
    "adf", "pdf", "docx", "docm", "doc", "odt", "rtf", "xlsx", "xlsm", "ods", "xls", "pptx",
    "pptm", "ppsx", "ppt", "odp", "md", "markdown", "html", "htm", "txt", "csv", "tsv", "epub",
    "typ", "tex", "latex",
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
    /// The slide show is running: the page fills the window, with no chrome.
    presenting: bool,
    /// The slide frame the person picked, and the drag under way on it.
    pick: Option<desktop_frames::Pick>,
    grab: Option<desktop_frames::Grab>,
    /// Where the page was last drawn, to turn pixels back into points.
    page_transform: Cell<Option<canvas::Transform>>,
    /// Which panel the right-hand side shows.
    side_panel: SidePanel,
    /// Rows the side list is scrolled past, and the proposal opened in it.
    side_scroll: usize,
    selected_proposal: Option<irondocuments::id::NodeId>,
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
    /// The document page viewport rectangle as last drawn, for auto-scrolling.
    last_page_area: Cell<Rect>,
    /// Set once a frame has been drawn, so automation has controls to answer
    /// from. A slide show draws none, so the controls cannot say this.
    drawn: Cell<bool>,
    /// Set when the window is driven over stdin; see `desktop_automation`.
    automation: Option<desktop_automation::Automation>,
    /// Recent window events and what each became, newest last.
    input_log: RefCell<std::collections::VecDeque<serde_json::Value>>,
    injecting: Cell<bool>,
    /// What each drawn toolbar and ribbon control says on hover, by its
    /// rectangle. Rebuilt every frame with the controls.
    tips: RefCell<Vec<(Rect, String)>>,
    draft: Option<desktop_edit::Draft>,
    pdf_overlay: desktop_pdf::Overlay,
    editor_rows: RefCell<Vec<EditorRow>>,
    inline_rows: RefCell<Vec<InlineRow>>,
    inline_rows_page: Cell<usize>,
    inline_page_move: Option<InlinePageMove>,
    caret_blink_started: std::time::Instant,
    reduced_motion: bool,
    inline_metrics: RefCell<InlineMetrics>,
    window_chrome: RefCell<Option<desktop_chrome::WindowChrome>>,
    page_view: desktop_details::PageView,
    live_page: RefCell<Option<LivePage>>,
    inline_exit: Option<InlineExit>,
    backend: Option<Backend>,
    failed_drafts: std::collections::HashMap<String, desktop_edit::Draft>,
}

#[derive(Debug, Clone, PartialEq)]
enum Msg {
    PdfTool(Option<desktop_pdf::Tool>),
    PdfStart(Position),
    PdfFinish(Position),
    PdfSelect(irondocuments::id::NodeId),
    PdfRemove,
    New(&'static str),
    /// A frame on the slide, as drawn; a press on it becomes `GrabFrame`.
    PickFrame(usize),
    /// The picked frame's resize handle.
    SizeFrame(usize),
    /// Pick a frame and start dragging it, or with `resize` its corner.
    GrabFrame(usize, bool, Position),
    /// The pointer was released after `GrabFrame`.
    DropFrame(Position),
    /// Move, or with the first field resize, the picked frame one step.
    NudgeFrame(bool, i8, i8),
    DeleteFrame,
    EditFrame,
    UnpickFrame,
    /// Ask the operating system for a file to open.
    OpenDialog,
    NextPage,
    PreviousPage,
    ZoomIn,
    ZoomOut,
    FitWidth,
    FitPage,
    PageScroll(f32),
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
    NoteSection(u32),
    NotePage(u32),
    NoteTitle(u32, bool),
    NoteTask(irondocuments::id::NodeId, usize, bool),
    ToggleInspector,
    /// Show one of the right-hand panels.
    SidePanel(SidePanel),
    SideScroll(isize),
    /// Show one slide of the open deck.
    GoToSlide(usize),
    EndPresent,
    /// Edit the title (false) or the speaker notes (true) of the slide on screen.
    EditSlide(bool),
    /// Open or close one proposal's preview.
    SelectProposal(irondocuments::id::NodeId),
    /// Accept (true) or reject (false) one proposal, as the person.
    Decide(irondocuments::id::NodeId, bool),
    TogglePageNumbers,
    ToggleMarginGuides,
    ToggleDocumentDetails,
    ToggleDark,
    ToggleReducedMotion,
    ShowThemes,
    ChooseTheme(Mode),
    RunSearch,
    SelectBlock(usize),
    OutlineScroll(isize),
    DeleteSelected,
    Save,
    /// Save to a path the person picks.
    SaveAs,
    Undo,
    Redo,
    Export(String),
    ExportNote {
        to: &'static str,
        section: bool,
    },
    Recover,
    /// Periodic tick from the shell: checks whether an autosave is due.
    AutosaveTick,
    /// Recover the damaged ADF file that last failed to open.
    RecoverFile,
    /// Write a copy of this document with its older history folded away.
    CompactHistory,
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
    SelectSection(u32),
    EditBlock(bool),
    EditInline(InlineTarget),
    EditInlineAt(InlineTarget, InlineCaret),
    EditPageText,
    EditSource,
    PreviewSource,
    SelectSheet(usize),
    SelectCell(u32, u32),
    MoveCell(i32, i32),
    /// Scroll the grid, leaving the selection.
    ScrollGrid(i32, i32),
    /// Apply the cell being typed, then move.
    CommitCell(i32, i32),
    /// The next or previous worksheet.
    StepSheet(i32),
    /// Shift+arrow: extend the selection by this many rows and columns.
    ExtendCell(i32, i32),
    EditCell(Option<String>),
    FormulaCalculator,
    WorkbookCommands,
    PasteDraft,
    DraftKey(KeyCode),
    DraftText(String),
    CommitDraft,
    /// The find and replace dialog's single replacement.
    ReplaceOne,
    FinishInline(Option<Box<Msg>>),
    EditCaret(usize),
    MoveInlineCaret(InlineCaret),
    MoveInlineTo(InlineTarget, InlineCaret, Option<f32>),
    MoveInlinePage(bool, Option<f32>),
    CancelDraft,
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
            status: "No document open.".into(),
            pane: Pane::Page,
            query: String::new(),
            hits: Vec::new(),
            results_state: RefCell::new(ListState::new()),
            input_state: RefCell::new(TextInputState::new()),
            buttons: RefCell::new(Vec::new()),
            outline_rect: RefCell::new(Rect::ZERO),
            open_menu: None,
            workspace: Workspace::Documents,
            inspector_open: true,
            presenting: false,
            pick: None,
            grab: None,
            page_transform: Cell::new(None),
            side_panel: SidePanel::default(),
            side_scroll: 0,
            selected_proposal: None,
            mode: Mode::Light,
            command_palette: None,
            confirm_close: None,
            pointer: None,
            ribbon_tab: 0,
            ribbon_pinned: false,
            ribbon_peek: false,
            ribbon_scroll: 0.0,
            last_area: Cell::new(Rect::new(0.0, 0.0, 1400.0, 800.0)),
            last_page_area: Cell::new(Rect::new(0.0, 0.0, 0.0, 0.0)),
            automation: None,
            input_log: RefCell::new(std::collections::VecDeque::new()),
            injecting: Cell::new(false),
            drawn: Cell::new(false),
            tips: RefCell::new(Vec::new()),
            draft: None,
            pdf_overlay: desktop_pdf::Overlay::default(),
            editor_rows: RefCell::new(Vec::new()),
            inline_rows: RefCell::new(Vec::new()),
            inline_rows_page: Cell::new(0),
            inline_page_move: None,
            caret_blink_started: std::time::Instant::now(),
            reduced_motion: false,
            inline_metrics: RefCell::new(InlineMetrics::default()),
            window_chrome: RefCell::new(None),
            page_view: desktop_details::PageView::default(),
            live_page: RefCell::new(None),
            inline_exit: None,
            backend: None,
            failed_drafts: Default::default(),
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

    /// The selected block, promoted list item, or promoted table cell of the
    /// active tab's outline, by node id.
    fn selected_node(&self) -> Option<irondocuments::id::NodeId> {
        let id = self.tabs.active().and_then(|tab| tab.selected)?;
        Some(
            self.session()
                .map_or(id, |session| session.log().canonical_child(id)),
        )
    }

    /// Outline rows for `section`, expanding promoted lists into their live
    /// items and promoted tables into their live cells so each child can be
    /// selected by its own node id. Unpromoted lists and tables stay one row.
    fn outline_entries(&self, section: u32) -> Vec<OutlineEntry> {
        let Some(session) = self.session() else {
            return Vec::new();
        };
        let Some(blocks) = session.editable_blocks(section) else {
            return Vec::new();
        };
        let rows = outline_rows(blocks.iter().map(|(_, block)| block));
        let mut entries = Vec::with_capacity(blocks.len());
        let blocks_text = |items: &[irondocuments::doc::Block]| {
            let mut text = String::new();
            for block in items {
                irondocuments::doc::block_text_into(block, &mut text);
            }
            text.trim().to_string()
        };
        for (block_index, ((block_id, block), (depth, heading, text))) in
            blocks.into_iter().zip(rows).enumerate()
        {
            entries.push(OutlineEntry {
                id: block_id,
                block_index,
                depth,
                heading,
                text,
                child: None,
            });
            match block {
                irondocuments::doc::Block::List(list) => {
                    if let Some(items) = session.log().list_items(block_id) {
                        for (item_index, (item_id, item)) in items.into_iter().enumerate() {
                            let prefix = if list.ordered {
                                format!("{}. ", list.start + item_index as u64)
                            } else {
                                "• ".to_string()
                            };
                            let check = match item.checked {
                                Some(true) => "[x] ",
                                Some(false) => "[ ] ",
                                None => "",
                            };
                            let body = blocks_text(&item.blocks);
                            entries.push(OutlineEntry {
                                id: item_id,
                                block_index,
                                depth: depth + 1,
                                heading: false,
                                text: truncate(&format!("{prefix}{check}{body}"), 80),
                                child: session.log().child_place(item_id),
                            });
                        }
                    }
                }
                irondocuments::doc::Block::Table(_) => {
                    if let Some(table_rows) = session.log().table_rows(block_id) {
                        for (row_index, (_, cells)) in table_rows.into_iter().enumerate() {
                            for (col_index, (cell_id, cell)) in cells.into_iter().enumerate() {
                                let body = blocks_text(&cell.blocks);
                                entries.push(OutlineEntry {
                                    id: cell_id,
                                    block_index,
                                    depth: depth + 1,
                                    heading: false,
                                    text: truncate(
                                        &format!("R{}C{}: {body}", row_index + 1, col_index + 1),
                                        80,
                                    ),
                                    child: session.log().child_place(cell_id),
                                });
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        entries
    }

    /// The active outline row and entry for the current selection, if still live.
    fn selected_entry(&self) -> Option<(usize, OutlineEntry)> {
        let id = self.selected_node()?;
        self.outline_entries(self.prose_section())
            .into_iter()
            .enumerate()
            .find(|(_, entry)| entry.id == id)
    }

    /// The outline row the selected block or child is in now, if it is still there.
    fn selected(&self) -> Option<usize> {
        self.selected_entry().map(|(row, _)| row)
    }

    /// Where the selected child sits inside its owning list or table, matching
    /// `verify --node`'s `within` shape. `None` for top-level blocks or a
    /// deleted selection.
    fn selected_within(&self) -> Option<serde_json::Value> {
        let (_, entry) = self.selected_entry()?;
        let place = entry.child?;
        let index = place.index?;
        Some(match place.kind {
            irondocuments::adf::oplog::ChildKind::ListItem => serde_json::json!({
                "block": place.block,
                "kind": "list_item",
                "item": index,
            }),
            irondocuments::adf::oplog::ChildKind::TableRow => serde_json::json!({
                "block": place.block,
                "kind": "table_row",
                "row": index,
            }),
            irondocuments::adf::oplog::ChildKind::TableCell => serde_json::json!({
                "block": place.block,
                "kind": "table_cell",
                "row": index,
                "column": place.column?,
            }),
        })
    }

    /// The selected top-level block as it stands now, with its node id.
    /// Returns `None` when a child node is selected or the block was deleted.
    fn selected_block(&self) -> Option<(irondocuments::id::NodeId, irondocuments::doc::Block)> {
        let id = self.selected_node()?;
        self.session()?
            .editable_blocks(self.prose_section())?
            .into_iter()
            .find(|(node, _)| *node == id)
    }

    /// The selected promoted list item or table cell as it stands now, if still
    /// live in the active prose section.
    fn selected_child(
        &self,
    ) -> Option<(
        irondocuments::id::NodeId,
        irondocuments::adf::oplog::ChildPlace,
        irondocuments::doc::Block,
    )> {
        let id = self.selected_node()?;
        let session = self.session()?;
        let place = session.log().child_place(id)?;
        place.index?;
        // Ensure the owning top-level block is live in the active prose section.
        session
            .editable_blocks(self.prose_section())?
            .iter()
            .any(|(node, _)| *node == place.block)
            .then_some(())?;
        let (_, content) = session.log().child_block(place.node)?;
        Some((place.node, place, content))
    }

    /// The top-level block for the current selection — either the selected block
    /// itself, or the owning list/table when a child item or cell is selected.
    fn selected_owning_block(
        &self,
    ) -> Option<(irondocuments::id::NodeId, irondocuments::doc::Block)> {
        let id = self.selected_node()?;
        let session = self.session()?;
        let owning = session.log().owning_block(id);
        let target = if session.log().is_child(id) {
            session.log().child_place(id)?.index?;
            owning
        } else {
            id
        };
        session
            .editable_blocks(self.prose_section())?
            .into_iter()
            .find(|(node, _)| *node == target)
    }

    /// The node id of top-level block `index` of prose section `section`.
    fn block_id_at(&self, section: u32, index: usize) -> Option<irondocuments::id::NodeId> {
        self.session()?
            .editable_blocks(section)?
            .get(index)
            .map(|(id, _)| *id)
    }

    fn prose_section(&self) -> u32 {
        self.tabs.active().map_or(0, |tab| {
            if let Some(session) = tab.session().filter(|session| session.is_notebook()) {
                if tab.empty_note_section.is_some() {
                    return u32::MAX;
                }
                if let Some(id) = session.note_on_page() {
                    return id;
                }
            }
            tab.prose_section
        })
    }

    fn active_dirty(&self) -> bool {
        self.tabs.active().is_some_and(Tab::is_dirty)
    }

    /// Add a document as a new tab and make it the one shown. Nothing already
    /// open is touched, so a dirty document never has to be saved first.
    fn open_session(&mut self, session: Session) {
        self.refused_open = None;
        self.tabs.push(Tab::new(session, RecoveryStore::new_id()));
        self.sync_active_tab();
    }

    fn sync_active_tab(&mut self) {
        self.pdf_overlay = desktop_pdf::Overlay::default();
        self.workspace = self.session().map_or_else(
            || match self.tabs.active().and_then(Tab::background_kind) {
                Some((true, _)) => Workspace::Spreadsheets,
                Some((_, true)) => Workspace::Slides,
                _ => Workspace::Documents,
            },
            workspace_for,
        );
        if self.draft.is_none()
            && let Some(tab) = self.tabs.active()
        {
            self.draft = self.failed_drafts.remove(tab.recovery_id());
        }
        self.hits.clear();
        self.pane = Pane::Page;
        self.ribbon_tab = 0;
        self.ribbon_peek = false;
        self.ribbon_scroll = 0.0;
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
            "export_xlsx" => Msg::Export("xlsx".into()),
            "export_ods" => Msg::Export("ods".into()),
            "export_docx" => Msg::Export("docx".into()),
            "export_pptx" => Msg::Export("pptx".into()),
            "export_html" => Msg::Export("html".into()),
            "export_note_page_markdown" => Msg::ExportNote {
                to: "markdown",
                section: false,
            },
            "export_note_page_html" => Msg::ExportNote {
                to: "html",
                section: false,
            },
            "export_note_section_markdown" => Msg::ExportNote {
                to: "markdown",
                section: true,
            },
            "export_note_section_html" => Msg::ExportNote {
                to: "html",
                section: true,
            },
            "export_text" => Msg::Export("text".into()),
            "sheet_calculate" => Msg::FormulaCalculator,
            "sheet_commands" => Msg::WorkbookCommands,
            "edit_source" => Msg::EditSource,
            "preview_source" => Msg::PreviewSource,
            "pdf_highlight" => Msg::PdfTool(Some(desktop_pdf::Tool::Highlight)),
            "pdf_note" => Msg::PdfTool(Some(desktop_pdf::Tool::Note)),
            "recover_latest" => Msg::Recover,
            "recover_file" => Msg::RecoverFile,
            "compact_history" => Msg::CompactHistory,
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
            "fit_width" => Msg::FitWidth,
            "fit_page" => Msg::FitPage,
            "toggle_inspector" => Msg::ToggleInspector,
            "toggle_page_numbers" => Msg::TogglePageNumbers,
            "toggle_margin_guides" => Msg::ToggleMarginGuides,
            "toggle_document_details" => Msg::ToggleDocumentDetails,
            "theme_dark" => Msg::ToggleDark,
            "reduce_motion" => Msg::ToggleReducedMotion,
            "choose_color_theme" => Msg::ShowThemes,
            "ws_documents" => Msg::ShowWorkspace(Workspace::Documents),
            "ws_spreadsheets" => Msg::ShowWorkspace(Workspace::Spreadsheets),
            "ws_notes" => Msg::ShowWorkspace(Workspace::Notes),
            "new_notebook" => Msg::New("notebook"),
            "ws_slides" => Msg::ShowWorkspace(Workspace::Slides),
            "ribbon_pin" => Msg::ToggleRibbonPin,
            // A ribbon button with no menu item of its own runs through the ribbon.
            _ => return ribbon::find_button(id).map(|button| Msg::Ribbon(button.id)),
        })
    }

    fn export_target(&self) -> &'static str {
        use irondocuments::detect::Format;
        if self
            .tabs
            .active()
            .is_some_and(|tab| tab.preview_title.is_some())
        {
            return "pdf";
        }
        if let Some(format) = self.session().and_then(Session::typesetting_source) {
            return format.extensions()[0];
        }
        match self.session().map(Session::format) {
            Some(Format::Ods) => "ods",
            Some(Format::Markdown) => "markdown",
            Some(Format::Text) => "text",
            Some(Format::Html) => "html",
            Some(Format::Ppt | Format::Pptx | Format::Odp) => "pptx",
            Some(Format::Pdf) => "markdown",
            _ if self.session().and_then(Session::workbook).is_some() => "xlsx",
            _ => "docx",
        }
    }

    /// A file name for a save dialog: the tab's title with characters a file
    /// name cannot hold replaced.
    fn suggested_name(&self, extension: &str) -> String {
        self.suggested_tab_name(self.tabs.active_index(), extension)
    }

    fn suggested_tab_name(&self, index: Option<usize>, extension: &str) -> String {
        let title = index
            .and_then(|index| self.tabs.get(index))
            .map_or_else(|| "Untitled".to_string(), Tab::title);
        let stem: String = title
            .chars()
            .map(|c| if "/\\:*?\"<>|".contains(c) { '_' } else { c })
            .collect();
        format!("{}.{extension}", stem.trim())
    }

    /// Save the active tab to its own target, or ask for one if the person has
    /// not chosen one yet or chose Save As. An imported file has only a
    /// suggested sibling, so its first Save asks. Returns whether the document
    /// is now saved.
    fn save_active(&mut self, save_as: bool, close_after: bool) -> bool {
        let Some(index) = self.tabs.active_index() else {
            self.status = "No document is open.".into();
            return false;
        };
        self.save_tab(index, save_as, close_after)
    }

    fn save_tab(&mut self, index: usize, save_as: bool, close_after: bool) -> bool {
        if self.tabs.get(index).is_some_and(Tab::is_busy) {
            self.status = "This tab is working. Try again shortly.".into();
            return false;
        }
        let chosen = self
            .tabs
            .get(index)
            .and_then(Tab::session)
            .is_some_and(Session::autosave_target_ready);
        let target = if save_as || !chosen {
            let suggested = self.suggested_tab_name(Some(index), "adf");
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
        if self.backend.is_some() {
            return self.submit_tab(
                index,
                Activity::Save { close_after },
                None,
                move |session, _| {
                    session
                        .save_file(target.as_deref())
                        .map(|(path, length)| format!("Saved {length} bytes to {}", path.display()))
                        .map_err(|why| format!("Could not save: {why}"))
                },
            );
        }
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
                if close_after {
                    self.close_clean(index);
                }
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
        if self.tabs.get(index).is_some_and(Tab::is_busy) {
            self.status = "This tab is working. Try again shortly.".into();
            return;
        }
        if self.tabs.get(index).is_some_and(Tab::is_dirty) {
            self.confirm_close = Some(index);
            self.status = DIRTY_CLOSE_REFUSAL.into();
            return;
        }
        self.close_clean(index);
    }

    /// Close a tab with no unsaved work, and forget its recovery checkpoint.
    fn close_clean(&mut self, index: usize) {
        let was_active = self.tabs.active_index() == Some(index);
        match self.tabs.close(index) {
            Ok(tab) => {
                self.forget_checkpoint(&tab);
                if was_active {
                    self.sync_active_tab();
                }
                self.status = "Closed.".into();
            }
            Err(why) => self.status = why.into(),
        }
    }

    fn resolve_close(&mut self, choice: CloseChoice) {
        let Some(index) = self.confirm_close.take() else {
            return;
        };
        if choice != CloseChoice::Cancel && self.tabs.get(index).is_some_and(Tab::is_busy) {
            self.confirm_close = Some(index);
            self.status = "This tab is working. Try again shortly.".into();
            return;
        }
        match choice {
            CloseChoice::Cancel => self.status = "Close cancelled.".into(),
            CloseChoice::Discard => {
                let was_active = self.tabs.active_index() == Some(index);
                if let Some(tab) = self.tabs.discard(index) {
                    self.forget_checkpoint(&tab);
                }
                if was_active {
                    self.sync_active_tab();
                }
                self.status = "Closed without saving.".into();
            }
            CloseChoice::Save => {
                if self.tabs.activate(index) {
                    self.sync_active_tab();
                }
                // A cancelled Save As leaves the tab open with its edits.
                self.save_active(false, true);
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
        if self.tabs.get(index).is_some_and(Tab::is_busy) {
            return serde_json::json!({"error":"this tab is working"});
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
        let was_active = self.tabs.active_index() == Some(index);
        let tab = self.tabs.discard(index);
        if let Some(tab) = &tab {
            self.forget_checkpoint(tab);
        }
        if was_active {
            self.sync_active_tab();
        }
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
                            "working": tab.is_busy(),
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
                    self.sync_active_tab();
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
        if tab.is_busy() {
            return serde_json::json!({"error":"this tab is working"});
        }
        let mut slot = tab.take_session();
        let result = actions::execute(&mut slot, action, params);
        if let Some(tab) = self.tabs.active_mut() {
            tab.put_session(slot);
        }
        result
    }

    /// Forget the checkpoint a tab was writing, once the tab is gone.
    fn forget_checkpoint(&mut self, tab: &Tab) {
        self.failed_drafts.remove(tab.recovery_id());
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
        let Some(session) = tab.session() else {
            return;
        };
        let result = if session.is_dirty() {
            let revision = serde_json::json!(irondocuments::command::revision(session.log()));
            if tab.checkpoint_revision.as_ref() == Some(&revision) {
                return;
            }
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
                if self
                    .tabs
                    .iter()
                    .any(|tab| tab.recovery_id == id && tab.is_busy())
                {
                    return Err("This tab is working. Try again shortly.".into());
                }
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
        if !self.activate_open_file(canonical.as_deref(), path) {
            self.finish_open(
                path,
                Session::open_file(Path::new(path)).map_err(|e| e.to_string()),
            );
        }
    }

    fn activate_open_file(&mut self, canonical: Option<&Path>, path: &str) -> bool {
        let existing = canonical.and_then(|canonical| {
            self.tabs
                .iter()
                .position(|tab| tab.save_path() == Some(canonical))
        });
        if let Some(index) = existing {
            if self.tabs.activate(index) {
                self.sync_active_tab();
            }
            self.status = format!("Already open: {path}");
            true
        } else {
            false
        }
    }

    fn finish_open(&mut self, path: &str, result: std::result::Result<Session, String>) {
        usage::feature(
            "open",
            result.as_ref().ok().map(|session| session.format().id()),
            Some(result.is_ok()),
        );
        match result {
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
        if self.queue_open(paths) {
            return;
        }
        let first_new = self.tabs.len();
        for path in paths {
            self.open_path(path);
        }
        if self.tabs.len() > first_new && self.tabs.activate(first_new) {
            self.sync_active_tab();
        }
    }

    /// Save each edited ADF tab that the user opened or saved, once it has been
    /// idle, using the same guarded write as Save. Imports are never autosaved:
    /// their first write is an explicit Save.
    fn autosave_tick(&mut self, now: std::time::Instant) {
        let mut saved_any = false;
        for index in 0..self.tabs.len() {
            if self.confirm_close == Some(index)
                || (self.draft.is_some() && self.tabs.active_index() == Some(index))
            {
                continue;
            }
            let Some(tab) = self.tabs.get_mut(index) else {
                continue;
            };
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
            if self.backend.is_some() {
                self.submit_tab(index, Activity::Autosave, None, |session, _| {
                    session
                        .save_file(None)
                        .map(|(path, _)| format!("Autosaved to {}", path.display()))
                        .map_err(|why| format!("Autosave failed: {why}."))
                });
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

    /// Write `<stem>.compacted.adf` beside the open document. The copy is
    /// create-only and the document keeps its full history, so there is
    /// nothing to confirm.
    fn compact_history(&mut self) {
        let result = self.run_on_active("compact", &serde_json::json!({}));
        self.status = match result.get("error").and_then(serde_json::Value::as_str) {
            Some(why) => format!("Compaction refused: {why}"),
            None if result["written"] == false => {
                "Nothing to compact: the history is already within the kept transactions.".into()
            }
            None => format!(
                "Compacted copy written to {}: {} transaction(s) folded, {} kept.                  This document is unchanged.",
                result["path"].as_str().unwrap_or("a new file"),
                result["report"]["transactions_dropped"],
                result["report"]["transactions_kept"],
            ),
        };
    }

    /// Write an export to a path the person picks.
    fn export_to_dialog(&mut self, to: &str, scope: Option<irondocuments::notebook::ExportScope>) {
        let Some(index) = self.tabs.active_index() else {
            return;
        };
        let Some(session) = self.session() else {
            self.status = "This tab is working. Try again shortly.".into();
            return;
        };
        let render = move |session: &Session, format: &str| match scope {
            Some(scope) => session
                .export_note(scope, format)
                .map(String::into_bytes)
                .map_err(|why| format!("Could not export: {why}")),
            None => export_bytes(session, format),
        };
        let sync_output = if self.backend.is_none() {
            match render(session, to) {
                Ok(bytes) => Some(bytes),
                Err(error) => {
                    self.status = error;
                    return;
                }
            }
        } else {
            None
        };
        let extension = match to {
            "markdown" => "md",
            "text" => "txt",
            other => other,
        };
        let suggested = self.suggested_name(extension);
        let suggested = match scope {
            Some(scope) => {
                use irondocuments::notebook::ExportScope;
                let (entry, id) = match scope {
                    ExportScope::Page(id) => ("page", id),
                    ExportScope::Section(id) => ("section", id),
                };
                let stem = Path::new(&suggested)
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("notebook");
                format!("{stem}-{entry}-{id}.{extension}")
            }
            None => suggested,
        };
        let Some(path) = self.dialogs.pick_save(&suggested, extension) else {
            self.status = "Export cancelled.".into();
            return;
        };
        if let Some(bytes) = sync_output {
            self.status = write_export(&path, &bytes).unwrap_or_else(|error| error);
        } else {
            let to = to.to_owned();
            self.submit_tab(index, Activity::Read, None, move |session, _| {
                write_export(&path, &render(session, &to)?)
            });
        }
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
            self.poll_backend();
            self.finish_inline_page_move();
            self.flush_inline();
            self.update_file_details();
            let now = std::time::Instant::now();
            self.checkpoint_due_tabs(now);
            self.autosave_tick(now);
            return self.pump_automation();
        }
        // The pointer moves many times a second; it changes no document, so it
        // returns before any checkpoint, as the tick does.
        if let Msg::Pointer(position) = msg {
            self.pointer = position;
            return Command::None;
        }
        self.inline_page_move = None;
        if matches!(
            msg,
            Msg::DraftKey(_)
                | Msg::DraftText(_)
                | Msg::PasteDraft
                | Msg::MoveInlineCaret(_)
                | Msg::EditCaret(_)
        ) {
            self.caret_blink_started = std::time::Instant::now();
        }
        if self.inline_active()
            && self.inline_exit.is_none()
            && matches!(msg, Msg::DraftText(_) | Msg::PasteDraft)
        {
            self.poll_backend();
        }
        match msg {
            // Handled above, before any checkpoint.
            Msg::AutosaveTick | Msg::Pointer(_) => {}
            Msg::PdfTool(tool) => self.set_pdf_tool(tool),
            Msg::PdfStart(position) => self.start_pdf_annotation(position),
            Msg::PdfFinish(position) => self.finish_pdf_highlight(position),
            Msg::PdfSelect(id) => self.select_pdf_annotation(id),
            Msg::PdfRemove => self.remove_pdf_annotation(),
            Msg::OpenPaths(paths) => {
                if self.draft.is_none() {
                    self.open_paths(&paths);
                }
            }
            Msg::CloseTabAt(index) => self.request_close(Some(index)),
            Msg::RecoverFile => self.recover_refused(),
            Msg::CompactHistory => self.compact_history(),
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
                    self.open_paths(&[path.to_string_lossy().into_owned()]);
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
                // Keep only what the band can show: a stored offset past the end
                // would leave the other arrow doing nothing for several clicks.
                let content = chrome::shell(self.last_area.get(), self.inspector_open).content;
                let band = chrome::ribbon_group_band(content);
                let tab = self.ribbon_tab_name();
                let applied = |scroll| ribbon::layout(self.workspace, tab, band, scroll).scroll;
                let next = applied(applied(self.ribbon_scroll) + delta);
                self.ribbon_scroll = next;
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
            Msg::FitWidth => {
                if let Some(session) = self.session_mut() {
                    session.set_zoom_mode(canvas::ZoomMode::FitWidth);
                    session.set_zoom(1.0);
                    self.status = "Zoom: fit width.".into();
                }
                self.reset_page_scroll(0.0);
            }
            Msg::FitPage => {
                if let Some(session) = self.session_mut() {
                    session.set_zoom_mode(canvas::ZoomMode::FitPage);
                    session.set_zoom(1.0);
                    self.status = "Zoom: fit page.".into();
                }
                self.reset_page_scroll(0.0);
            }
            Msg::PageScroll(delta) => self.scroll_page(delta),
            Msg::ToggleInspector => self.inspector_open = !self.inspector_open,
            Msg::SidePanel(panel) => {
                self.side_panel = panel;
                self.side_scroll = 0;
            }
            Msg::NoteSection(id) => self.select_note_section(id),
            Msg::NotePage(id) => self.select_note_page(id),
            Msg::NoteTitle(id, section) => self.begin_note_title(id, section),
            Msg::NoteTask(target, item, checked) => self.toggle_note_task(target, item, checked),
            Msg::GoToSlide(page) => {
                self.reset_page_scroll(0.0);
                let result = self.run_for_person("goto_page", &serde_json::json!({"page": page}));
                self.status = outcome(&result, format!("Slide {page}."));
            }
            Msg::GrabFrame(index, resize, at) => self.grab_frame(index, resize, at),
            // Without a position there is nothing to drag: pick only.
            Msg::PickFrame(index) => self.grab_frame(index, false, Position::new(0.0, 0.0)),
            Msg::SizeFrame(index) => self.grab_frame(index, true, Position::new(0.0, 0.0)),
            Msg::DropFrame(at) => self.drop_frame(at),
            Msg::NudgeFrame(resize, right, down) => self.nudge_frame(resize, right, down),
            Msg::DeleteFrame => self.delete_frame(),
            Msg::EditFrame => self.begin_frame_edit(),
            Msg::UnpickFrame => self.unpick_frame(),
            Msg::EndPresent => {
                self.presenting = false;
                self.status = "Slide show ended.".into();
            }
            Msg::EditSlide(notes) => self.begin_slide_edit(notes),
            Msg::SideScroll(by) => self.scroll_side_panel(by),
            Msg::SelectProposal(id) => {
                self.selected_proposal = (self.selected_proposal != Some(id)).then_some(id);
            }
            Msg::Decide(id, accept) => self.decide_one(id, accept),
            Msg::TogglePageNumbers => self.page_view.numbers = !self.page_view.numbers,
            Msg::ToggleMarginGuides => self.page_view.margins = !self.page_view.margins,
            Msg::ToggleDocumentDetails => self.toggle_document_details(),
            Msg::ToggleDark => {
                self.mode = if self.mode == Mode::Dark {
                    Mode::Light
                } else {
                    Mode::Dark
                };
            }
            Msg::ToggleReducedMotion => {
                self.reduced_motion = !self.reduced_motion;
                self.status = if self.reduced_motion {
                    "Reduced motion on."
                } else {
                    "Reduced motion off."
                }
                .into();
            }
            Msg::ShowThemes => self.open_menu = Some("Themes"),
            Msg::ChooseTheme(mode) => {
                self.mode = mode;
                self.open_menu = None;
                self.status = format!("Theme: {}.", mode.name());
            }
            Msg::NextPage => {
                if let Some(session) = self.session_mut() {
                    session.next_page();
                    let (page, count) = (session.page(), session.page_count());
                    self.status = format!("Page {page} of {count}.");
                }
                self.reset_page_scroll(0.0);
            }
            Msg::PreviousPage => {
                if let Some(session) = self.session_mut() {
                    session.previous_page();
                    let (page, count) = (session.page(), session.page_count());
                    self.status = format!("Page {page} of {count}.");
                }
                self.reset_page_scroll(0.0);
            }
            Msg::ZoomIn => {
                if let Some(session) = self.session_mut() {
                    let zoom = session.zoom();
                    session.set_zoom(zoom * 1.25);
                    let pct = (session.zoom() * 100.0).round();
                    self.status = format!("Zoom {pct:.0}%.");
                }
            }
            Msg::ZoomOut => {
                if let Some(session) = self.session_mut() {
                    let zoom = session.zoom();
                    session.set_zoom(zoom / 1.25);
                    let pct = (session.zoom() * 100.0).round();
                    self.status = format!("Zoom {pct:.0}%.");
                }
            }
            Msg::RunSearch => {
                usage::feature("search", None, None);
                if let Some(session) = self.session() {
                    self.hits = session.search(&self.query);
                    self.status = format!("{} result(s) for \"{}\"", self.hits.len(), self.query);
                    self.pane = Pane::Search;
                }
            }
            Msg::SelectBlock(index) => {
                // The outline row is resolved to its block or promoted child
                // once, here, against the outline as drawn; from then on the
                // selection is that node id.
                let entry = self
                    .outline_entries(self.prose_section())
                    .into_iter()
                    .nth(index);
                if let Some(tab) = self.tabs.active_mut() {
                    tab.selected = entry.as_ref().map(|entry| entry.id);
                    let section = tab.prose_section;
                    if let Some(entry) = entry
                        && let Some(session) = tab.session_mut()
                        && let Some(page) = session.page_of_block(section, entry.block_index)
                        && session.go_to_page(page)
                    {
                        tab.page_scroll.set(0.0);
                    }
                }
            }
            Msg::OutlineScroll(by) => {
                let rows = self.outline_entries(self.prose_section()).len();
                if let Some(tab) = self.tabs.active_mut() {
                    tab.outline_scroll = tab
                        .outline_scroll
                        .saturating_add_signed(by)
                        .min(rows.saturating_sub(1));
                }
            }
            Msg::SelectSection(section) => {
                if let Some(tab) = self.tabs.active_mut() {
                    tab.prose_section = section;
                    tab.selected = None;
                    tab.outline_scroll = 0;
                    if let Some(session) = tab.session_mut()
                        && session.is_presentation()
                    {
                        session.go_to_page(section as usize + 1);
                    }
                }
            }
            Msg::EditBlock(insert) => self.begin_block_edit(insert),
            Msg::EditInline(target) => self.begin_inline_edit(target),
            Msg::EditInlineAt(target, caret) => self.begin_inline_edit_at(target, Some(caret)),
            Msg::EditPageText => {
                if let Some(session) = self.session() {
                    let target = session.edit_regions().first().map_or_else(
                        || InlineTarget {
                            section: self.prose_section(),
                            block: None,
                        },
                        |region| InlineTarget {
                            section: region.section,
                            block: Some(region.block),
                        },
                    );
                    self.begin_inline_edit(target);
                }
            }
            Msg::EditSource => self.begin_source_edit(),
            Msg::PreviewSource => self.queue_source_preview(),
            Msg::SelectSheet(index) => self.select_sheet(index),
            Msg::SelectCell(row, column) => self.select_cell(row, column),
            Msg::MoveCell(down, right) => self.move_cell(down, right),
            Msg::ScrollGrid(down, right) => self.scroll_grid(down, right),
            Msg::CommitCell(down, right) => self.commit_cell(down, right),
            Msg::StepSheet(by) => self.step_sheet(by),
            Msg::ExtendCell(down, right) => self.extend_cell(down, right),
            Msg::EditCell(typed) => self.begin_cell_edit(typed.as_deref()),
            Msg::FormulaCalculator => self.begin_calculator(),
            Msg::WorkbookCommands => self.begin_workbook_commands(),
            Msg::PasteDraft => self.paste_draft(),
            Msg::DraftKey(key) => {
                let moved = self.move_inline_cursor(key);
                if !moved && let Some(draft) = &mut self.draft {
                    draft.key(key);
                }
            }
            Msg::DraftText(text) => {
                if let Some(draft) = &mut self.draft {
                    draft.insert(&text);
                }
            }
            Msg::CommitDraft if self.inline_active() => self.leave_inline(None),
            Msg::CommitDraft => self.commit_draft(),
            Msg::ReplaceOne => self.replace_one(),
            Msg::FinishInline(next) => self.leave_inline(next),
            Msg::EditCaret(offset) => {
                if let Some(draft) = &mut self.draft {
                    draft.move_caret(offset);
                }
            }
            Msg::MoveInlineCaret(caret) => {
                if let Some(draft) = &mut self.draft {
                    draft.move_inline_caret(caret);
                }
            }
            Msg::MoveInlineTo(target, caret, column) => {
                self.begin_inline_edit_at(target, Some(caret));
                if let Some(draft) = &mut self.draft {
                    draft.line_column = column;
                }
            }
            Msg::MoveInlinePage(down, column) => self.move_inline_page(down, column),
            Msg::CancelDraft if self.inline_active() => self.cancel_inline(),
            Msg::CancelDraft => self.draft = None,
            Msg::DeleteSelected => {
                if let Some((id, place, _)) = self.selected_child() {
                    if let Some(tab) = self.tabs.active_mut()
                        && let Some(session) = tab.session_mut()
                        && !session.is_pdf()
                        && session.typesetting_source().is_none()
                    {
                        let last_child = match place.kind {
                            irondocuments::adf::oplog::ChildKind::ListItem => session
                                .log()
                                .list_items(place.block)
                                .is_some_and(|items| items.len() <= 1)
                                .then_some(
                                    "Cannot delete the last item of a list; delete the list block instead.",
                                ),
                            irondocuments::adf::oplog::ChildKind::TableCell => session
                                .log()
                                .table_rows(place.block)
                                .and_then(|rows| {
                                    place
                                        .index
                                        .and_then(|row| rows.get(row))
                                        .map(|(_, cells)| cells.len() <= 1)
                                })
                                .unwrap_or(false)
                                .then_some(
                                    "Cannot delete the last cell of a row; delete the table block instead.",
                                ),
                            irondocuments::adf::oplog::ChildKind::TableRow => session
                                .log()
                                .table_rows(place.block)
                                .is_some_and(|rows| rows.len() <= 1)
                                .then_some(
                                    "Cannot delete the last row of a table; delete the table block instead.",
                                ),
                        };
                        if let Some(reason) = last_child {
                            self.status = reason.into();
                        } else {
                            match session.delete_block(session::person(), id) {
                                Ok(_) => {
                                    self.status = match place.kind {
                                        irondocuments::adf::oplog::ChildKind::ListItem => {
                                            "Deleted a list item."
                                        }
                                        irondocuments::adf::oplog::ChildKind::TableCell => {
                                            "Deleted a table cell."
                                        }
                                        irondocuments::adf::oplog::ChildKind::TableRow => {
                                            "Deleted a table row."
                                        }
                                    }
                                    .into();
                                    tab.selected = None;
                                }
                                Err(refusal) => self.status = refusal.because,
                            }
                        }
                    }
                } else if let Some(tab) = self.tabs.active_mut()
                    && let Some(id) = tab.selected
                    && let section = tab.prose_section
                    && let Some(session) = tab.session_mut()
                    && !session.is_pdf()
                    && session.typesetting_source().is_none()
                {
                    if session
                        .editable_blocks(section)
                        .is_some_and(|blocks| blocks.iter().any(|(node, _)| *node == id))
                    {
                        match session.delete_block(session::person(), id) {
                            Ok(_) => {
                                self.status = "Deleted a block.".into();
                                tab.selected = None;
                            }
                            Err(refusal) => self.status = refusal.because,
                        }
                    } else {
                        self.status = "Delete: the selected block is gone.".into();
                    }
                }
            }
            Msg::Undo | Msg::Redo => {
                let redo = msg == Msg::Redo;
                if self.backend.is_some()
                    && let Some(index) = self.tabs.active_index()
                {
                    if self.submit_tab(index, Activity::Edit, None, move |session, _| {
                        session
                            .undo_or_redo(session::person(), redo)
                            .map(|_| {
                                if redo {
                                    "Redid a transaction.".into()
                                } else {
                                    "Undid a transaction.".into()
                                }
                            })
                            .map_err(|why| why.because)
                    }) && let Some(tab) = self.tabs.get_mut(index)
                    {
                        tab.selected = None;
                    }
                    return Command::None;
                }
                if let Some(tab) = self.tabs.active_mut()
                    && let Some(session) = tab.session_mut()
                {
                    match session.undo_or_redo(session::person(), redo) {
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
                usage::feature("save", None, None);
                self.save_active(false, false);
            }
            Msg::SaveAs => {
                usage::feature("save_as", None, None);
                self.save_active(true, false);
            }
            Msg::CloseTab => self.request_close(self.tabs.active_index()),
            Msg::ConfirmClose(choice) => self.resolve_close(choice),
            Msg::ActivateTab(index) => {
                if self.tabs.activate(index) {
                    self.sync_active_tab();
                }
            }
            Msg::NextTab => {
                self.open_menu = None;
                self.tabs.next();
                self.sync_active_tab();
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
                    palette.selected =
                        (palette.selected as isize + step).rem_euclid(count as isize) as usize;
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
            Msg::Export(to) => {
                usage::feature("export", Some(&to), None);
                self.export_to_dialog(&to, None)
            }
            Msg::ExportNote { to, section } => {
                usage::feature("export_note", Some(to), None);
                if let Some(scope) = self.note_export_scope(section) {
                    self.export_to_dialog(to, Some(scope));
                } else {
                    self.status = if section {
                        "Open a notebook section to export it."
                    } else {
                        "Open a note page to export it."
                    }
                    .into();
                }
            }
        }
        if self.inline_active() {
            if self.live_page.borrow().is_none() {
                self.prepare_inline_page();
            }
            self.flush_inline();
        } else {
            self.checkpoint_current();
        }
        Command::None
    }

    fn view(&self, frame: &mut Frame<'_>) {
        // Later entries are drawn on top and get first refusal of a click.
        self.buttons.borrow_mut().clear();
        self.pdf_overlay.canvas.set(None);
        self.tips.borrow_mut().clear();
        self.editor_rows.borrow_mut().clear();
        self.inline_rows.borrow_mut().clear();
        self.inline_rows_page.set(0);
        let area = frame.area;
        self.last_area.set(area);
        self.drawn.set(true);
        if self.presenting && self.view_present(area, frame) {
            return;
        }
        if self.view_editable_workspace(frame) {
            return;
        }
        if !self.inline_active() {
            self.window_chrome.borrow_mut().take();
        }
        let shell = chrome::shell(area, self.inspector_open);
        self.view_window_base(shell, frame);
        self.view_ribbon(shell.content, frame);
        self.view_window_overlays(shell, frame);
    }

    fn handle_event(&self, event: Event) -> Option<Msg> {
        let seen = event.clone();
        let message = self.route_event(event);
        self.log_input(&seen, message.as_ref());
        message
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
        if self.draft.is_some()
            && matches!(
                action,
                "create"
                    | "open"
                    | "open_bytes"
                    | "switch_tab"
                    | "close"
                    | "restore_latest_recovery"
                    | "restore_checkpoint"
            )
        {
            return serde_json::json!({"error":"Apply or cancel the active desktop edit first."});
        }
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
    /// What an event means to the window. [`Model::handle_event`] logs it too.
    fn route_event(&self, event: Event) -> Option<Msg> {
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
            Event::Mouse(ref mouse) if mouse.is_click() && self.presenting => Some(Msg::NextPage),
            Event::Mouse(ref mouse)
                if self.pdf_overlay.drag.is_some()
                    && matches!(
                        mouse.kind,
                        dewey::event::MouseEventKind::Release(dewey::event::MouseButton::Left)
                    ) =>
            {
                Some(Msg::PdfFinish(mouse.position))
            }
            Event::Mouse(ref mouse)
                if self.grab.is_some()
                    && matches!(mouse.kind, dewey::event::MouseEventKind::Release(_)) =>
            {
                Some(Msg::DropFrame(mouse.position))
            }
            Event::Mouse(ref mouse) if mouse.is_click() => {
                let hit = self
                    .buttons
                    .borrow()
                    .iter()
                    .rev()
                    .find(|(rect, _)| rect.contains(mouse.position))
                    .map(|(_, msg)| msg.clone());
                let hit = match hit {
                    Some(Msg::EditInline(target)) => Some(
                        self.inline_caret_at(target, mouse.position, true)
                            .map_or(Msg::EditInline(target), |caret| {
                                Msg::EditInlineAt(target, caret)
                            }),
                    ),
                    hit => hit,
                };
                if self.draft.is_some() {
                    if let Some(target) = self.draft.as_ref().and_then(|draft| draft.inline) {
                        match hit {
                            Some(Msg::EditInlineAt(clicked, caret)) if clicked == target => {
                                return Some(Msg::MoveInlineCaret(caret));
                            }
                            None => {
                                if let Some(caret) =
                                    self.inline_caret_at(target, mouse.position, false)
                                {
                                    return Some(Msg::MoveInlineCaret(caret));
                                }
                            }
                            _ => {}
                        }
                        return Some(Msg::FinishInline(hit.map(Box::new)));
                    }
                    return hit
                        .filter(|msg| {
                            matches!(msg, Msg::CommitDraft | Msg::ReplaceOne | Msg::CancelDraft)
                        })
                        .or_else(|| {
                            self.editor_rows
                                .borrow()
                                .iter()
                                .find_map(|row| row.caret(mouse.position))
                                .map(Msg::EditCaret)
                        });
                }
                match hit {
                    Some(Msg::PickFrame(index)) => {
                        return Some(Msg::GrabFrame(index, false, mouse.position));
                    }
                    Some(Msg::SizeFrame(index)) => {
                        return Some(Msg::GrabFrame(index, true, mouse.position));
                    }
                    _ => {}
                }
                if hit.is_some() {
                    return hit;
                }
                // A click on empty space lets go of the picked frame.
                if self.picked_frame().is_some()
                    && self.open_menu.is_none()
                    && self.command_palette.is_none()
                {
                    return Some(Msg::UnpickFrame);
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
                if matches!(
                    mouse.kind,
                    dewey::event::MouseEventKind::Click(dewey::event::MouseButton::Left)
                ) && self.pdf_overlay.tool.is_some()
                    && self
                        .pdf_overlay
                        .canvas
                        .get()
                        .is_some_and(|canvas| canvas.visible.contains(mouse.position))
                {
                    return Some(Msg::PdfStart(mouse.position));
                }
                self.input_state.borrow_mut().focused = false;
                None
            }
            Event::Mouse(mouse) if matches!(mouse.kind, dewey::event::MouseEventKind::Move) => {
                Some(Msg::Pointer(Some(mouse.position)))
            }
            // The wheel over the outline moves it three rows at a time.
            Event::Mouse(mouse)
                if self.draft.is_none()
                    && self.pane == Pane::Outline
                    && matches!(mouse.kind, dewey::event::MouseEventKind::Scroll { .. })
                    && self
                        .pointer
                        .is_some_and(|position| self.outline_rect.borrow().contains(position)) =>
            {
                let dewey::event::MouseEventKind::Scroll { delta_y, .. } = mouse.kind else {
                    return None;
                };
                (delta_y != 0.0).then(|| Msg::OutlineScroll(-delta_y.signum() as isize * 3))
            }
            // The wheel over the side panel scrolls its list, not the page.
            Event::Mouse(mouse)
                if self.draft.is_none()
                    && matches!(mouse.kind, dewey::event::MouseEventKind::Scroll { .. })
                    && self.pointer.is_some_and(|position| {
                        chrome::shell(self.last_area.get(), self.inspector_open)
                            .inspector
                            .contains(position)
                    }) =>
            {
                let dewey::event::MouseEventKind::Scroll { delta_y, .. } = mouse.kind else {
                    return None;
                };
                (delta_y != 0.0).then(|| Msg::SideScroll(-delta_y.signum() as isize))
            }
            Event::Mouse(mouse)
                if self.draft.is_none()
                    && self.pane == Pane::Page
                    && self.active_cell().is_some() =>
            {
                let dewey::event::MouseEventKind::Scroll { delta_x, delta_y } = mouse.kind else {
                    return None;
                };
                let content = chrome::shell(self.last_area.get(), self.inspector_open).content;
                self.pointer
                    .filter(|&position| content.contains(position))?;
                // `signum` of zero is one, so a still axis is named apart.
                let step = |delta: f32, by: i32| {
                    if delta > 0.0 {
                        -by
                    } else if delta < 0.0 {
                        by
                    } else {
                        0
                    }
                };
                Some(Msg::ScrollGrid(step(delta_y, 3), step(delta_x, 1)))
            }
            // The wheel over a document page scrolls vertically (and turns pages
            // once the reader reaches the bottom or top of a page).
            Event::Mouse(mouse)
                if self.pane == Pane::Page
                    && !self.presenting
                    && self.active_cell().is_none()
                    && self.session().is_some()
                    && matches!(mouse.kind, dewey::event::MouseEventKind::Scroll { .. }) =>
            {
                let dewey::event::MouseEventKind::Scroll { delta_y, .. } = mouse.kind else {
                    return None;
                };
                let content = chrome::shell(self.last_area.get(), self.inspector_open).content;
                self.pointer
                    .filter(|&position| content.contains(position))?;
                if delta_y == 0.0 {
                    return None;
                }
                let step = if delta_y.abs() <= 6.0 {
                    -delta_y * 64.0
                } else {
                    -delta_y
                };
                Some(Msg::PageScroll(step))
            }
            // Dropping files onto the window opens each in its own tab. Dewey's
            // egui backend does not convert file drops yet, so on the desktop
            // this arm is reached only from a backend that does.
            Event::FileDrop(paths) if !paths.is_empty() => Some(Msg::OpenPaths(paths)),
            Event::TextInput(text) => self.text_message(&text),
            _ => None,
        }
    }

    /// What a key press means. Ctrl chords come first, so they work from the
    /// search box too; letters are shortcuts everywhere except the search box,
    /// where they are text: typing "store" must not save the file.
    fn key_message(&self, code: KeyCode, modifiers: KeyModifiers) -> Option<Msg> {
        if self.draft.is_some() {
            let control = modifiers.contains(KeyModifiers::CONTROL);
            if !control
                && let Some(message) =
                    self.cell_commit_key(code, modifiers.contains(KeyModifiers::SHIFT))
            {
                return Some(message);
            }
            return self.draft_key(code, control);
        }
        // The close prompt takes only Escape; its buttons answer the rest.
        if self.confirm_close.is_some() {
            return (code == KeyCode::Esc).then_some(Msg::ConfirmClose(CloseChoice::Cancel));
        }
        if modifiers.contains(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && matches!(code, KeyCode::Char('n' | 'N'))
            && self.session().is_some_and(Session::is_notebook)
        {
            return Some(Msg::Ribbon("notes_quick_note"));
        }
        // A running show takes only its own keys.
        if self.presenting {
            return match code {
                KeyCode::Esc => Some(Msg::EndPresent),
                KeyCode::Right
                | KeyCode::Down
                | KeyCode::PageDown
                | KeyCode::Enter
                | KeyCode::Char(' ' | 'n') => Some(Msg::NextPage),
                KeyCode::Left
                | KeyCode::Up
                | KeyCode::PageUp
                | KeyCode::Backspace
                | KeyCode::Char('p') => Some(Msg::PreviousPage),
                _ => None,
            };
        }
        match code {
            KeyCode::F(5) if modifiers.contains(KeyModifiers::SHIFT) => {
                return Some(Msg::Ribbon("slide_from_current"));
            }
            KeyCode::F(5) => return Some(Msg::Ribbon("slide_from_start")),
            _ => {}
        }
        if modifiers.contains(KeyModifiers::CONTROL)
            && self.pane == Pane::Page
            && self.active_cell().is_some()
            && matches!(code, KeyCode::PageUp | KeyCode::PageDown)
        {
            return Some(Msg::StepSheet(if code == KeyCode::PageDown {
                1
            } else {
                -1
            }));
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
        if code == KeyCode::Esc && self.open_menu.is_none() && self.pdf_overlay.tool.is_some() {
            return Some(Msg::PdfTool(None));
        }
        let searching = self.pane == Pane::Search;
        if self.pane == Pane::Page
            && self.open_menu.is_none()
            && let Some(message) = self.frame_key(code, modifiers)
        {
            return Some(message);
        }
        if self.pane == Pane::Page && self.active_cell().is_some() && self.open_menu.is_none() {
            if modifiers.contains(KeyModifiers::SHIFT) {
                let extend = match code {
                    KeyCode::Up => Some((-1, 0)),
                    KeyCode::Down => Some((1, 0)),
                    KeyCode::Left => Some((0, -1)),
                    KeyCode::Right => Some((0, 1)),
                    _ => None,
                };
                if let Some((down, right)) = extend {
                    return Some(Msg::ExtendCell(down, right));
                }
            }
            return match code {
                KeyCode::Up => Some(Msg::MoveCell(-1, 0)),
                KeyCode::Down => Some(Msg::MoveCell(1, 0)),
                KeyCode::Left => Some(Msg::MoveCell(0, -1)),
                KeyCode::Right | KeyCode::Tab => Some(Msg::MoveCell(0, 1)),
                KeyCode::PageUp => Some(Msg::MoveCell(-20, 0)),
                KeyCode::PageDown => Some(Msg::MoveCell(20, 0)),
                KeyCode::Enter => Some(Msg::EditCell(None)),
                KeyCode::Delete => Some(Msg::Run("cell_clear")),
                _ => None,
            };
        }
        match code {
            KeyCode::Esc if self.open_menu.is_some() => return Some(Msg::CloseMenu),
            KeyCode::Esc if searching => return Some(Msg::ShowPane(Pane::Page)),
            KeyCode::Right | KeyCode::PageDown => return Some(Msg::NextPage),
            KeyCode::Left | KeyCode::PageUp => return Some(Msg::PreviousPage),
            KeyCode::Down if !searching && self.pane == Pane::Page && self.session().is_some() => {
                return Some(Msg::PageScroll(72.0));
            }
            KeyCode::Up if !searching && self.pane == Pane::Page && self.session().is_some() => {
                return Some(Msg::PageScroll(-72.0));
            }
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
        if self.draft.is_some() {
            return Some(Msg::DraftText(text.to_owned()));
        }
        if self.command_palette.is_some() {
            return Some(Msg::PaletteText(text.to_string()));
        }
        if self.pane != Pane::Search {
            if self.pane == Pane::Page
                && self.active_cell().is_some()
                && self.open_menu.is_none()
                && self.confirm_close.is_none()
            {
                return Some(Msg::EditCell(Some(text.to_owned())));
            }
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
        self.chip(
            label,
            agent_id,
            msg,
            area,
            palette.raised,
            palette.text,
            frame,
        );
        frame.painter().stroke_rect(area, palette.border, 1.0, 6.0);
    }

    /// A control with explicit colours. Every clickable region goes through
    /// here or `button`, so the hit map and the drawing cannot disagree.
    #[allow(clippy::too_many_arguments)]
    fn chip(
        &self,
        label: &str,
        agent_id: impl AsRef<str>,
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
        let agent_id = agent_id.as_ref();
        let name = match &msg {
            Msg::PreviousPage => "Previous page",
            Msg::NextPage => "Next page",
            Msg::ZoomIn => "Zoom in",
            Msg::ZoomOut => "Zoom out",
            Msg::FitWidth => "Fit width",
            Msg::FitPage => "Fit page",
            Msg::Run(id) if label.is_empty() => ontology::CHROME_COMMANDS
                .iter()
                .find(|command| command.id == *id)
                .map(|command| command.label)
                .or_else(|| ribbon::find_button(id).map(|button| button.label))
                .unwrap_or(agent_id),
            _ if label.is_empty() => agent_id,
            _ => label,
        };
        frame.register_widget(
            UiNode::new("Button", SemanticRole::Action)
                .with_id(agent_id)
                .with_label(name)
                .with_bounds(area.into())
                .with_property("label", serde_json::json!(label))
                .with_property("enabled", serde_json::json!(true))
                .with_accessibility(dewey::ontology::Accessibility {
                    selected: (background == palette.selection).then_some(true),
                    ..Default::default()
                }),
        );
        frame.register_hitbox(agent_id, area, 1);
        Button::new(label)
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

    fn view_window_base(&self, shell: chrome::Shell, frame: &mut Frame<'_>) {
        let area = frame.area;
        frame.painter().fill_rect(area, self.palette().window, 0.0);
        self.view_menu_bar(shell.menu, frame);
        self.view_tabs(shell.tabs, frame);
        self.view_rail(shell.rail, frame);
    }

    fn view_window_overlays(&self, shell: chrome::Shell, frame: &mut Frame<'_>) {
        let area = frame.area;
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
            drop(frame.take_nodes());
            self.view_palette(state, area, frame);
        }
        if let Some(index) = self.confirm_close {
            drop(frame.take_nodes());
            self.view_close_prompt(index, area, frame);
        }
        self.view_draft(area, frame);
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

        let layout = chrome::MenuLayout::new(area, MENUS.len());
        if let Some(brand) = layout.brand {
            // Crisp accent brand mark matching the browser studio shell.
            let mark = Rect::new(brand.x, brand.y + (brand.height - 18.0) / 2.0, 18.0, 18.0);
            frame.painter().fill_rect(mark, palette.accent, 4.5);
            frame.painter().line(
                Position::new(mark.x + 4.5, mark.y + 6.5),
                Position::new(mark.right() - 4.5, mark.y + 6.5),
                palette.accent_text,
                1.5,
            );
            frame.painter().line(
                Position::new(mark.x + 4.5, mark.y + 10.0),
                Position::new(mark.right() - 4.5, mark.y + 10.0),
                palette.accent_text,
                1.5,
            );
            frame.painter().line(
                Position::new(mark.x + 4.5, mark.y + 13.5),
                Position::new(mark.right() - 7.0, mark.y + 13.5),
                palette.accent_text,
                1.5,
            );
            Label::new("IronDocuments")
                .agent_id("app_name")
                .fg(palette.text)
                .text_size(BODY_TEXT)
                .bold()
                .render(
                    Rect::new(
                        brand.x + 24.0,
                        brand.y,
                        (brand.width - 24.0).max(0.0),
                        brand.height,
                    ),
                    frame,
                );
        }

        for (i, &(menu, agent_id)) in MENUS.iter().enumerate() {
            let label = layout.menu(i);
            let active = self.open_menu == Some(menu)
                || (menu == "View" && self.open_menu == Some("Themes"));
            let background = if active {
                palette.selection
            } else {
                palette.surface
            };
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
        if let Some(bar) = layout.command {
            self.view_quick_access(
                layout.menu(MENUS.len() - 1).right() + 8.0,
                bar.x - 8.0,
                area,
                frame,
            );
            let background = if self.command_palette.is_some() {
                palette.selection
            } else {
                palette.panel
            };
            let label = if bar.width >= 250.0 {
                "Find or run a command  (Ctrl+K)"
            } else if bar.width >= 96.0 {
                "Commands"
            } else {
                "Ctrl+K"
            };
            self.chip(
                label,
                "command_bar",
                Msg::OpenPalette,
                bar,
                background,
                palette.text,
                frame,
            );
            let bar_border = if self.command_palette.is_some() {
                palette.accent
            } else {
                palette.border
            };
            frame.painter().stroke_rect(bar, bar_border, 1.0, 6.0);
            if bar.width >= 250.0 {
                // Subtle search-loupe glyph on the left of the command pill.
                let cx = bar.x + 12.0;
                let cy = bar.y + bar.height / 2.0 - 1.0;
                frame
                    .painter()
                    .stroke_circle(Position::new(cx, cy), 4.0, palette.text_muted, 1.3);
                frame.painter().line(
                    Position::new(cx + 2.8, cy + 2.8),
                    Position::new(cx + 5.6, cy + 5.6),
                    palette.text_muted,
                    1.3,
                );
            }
            self.tips
                .borrow_mut()
                .push((bar, "Find a command (Ctrl+K)".into()));
        }
    }

    /// The Quick Access Toolbar: the five standard buttons, in the menu bar just
    /// before the command bar. Each is a registry command, so the menu item and
    /// the toolbar button run the same message.
    fn view_quick_access(&self, left: f32, right: f32, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let rects = ribbon::quick_access_rects(right, area.y, area.height);
        if rects.iter().any(|rect| rect.x < left) {
            return;
        }
        for (&(id, glyph), rect) in ribbon::QUICK_ACCESS.iter().zip(rects) {
            let Some(command) = ribbon::registry_entry(id) else {
                continue;
            };
            self.chip(
                "",
                id,
                Msg::Run(id),
                rect,
                palette.surface,
                palette.text,
                frame,
            );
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
        let (_, canvas) = chrome::ribbon_band(content, self.ribbon_expanded());
        self.view_content(canvas, frame);
        self.view_ribbon_controls(content, frame);
    }

    fn view_ribbon_controls(&self, content: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let row = Rect::new(
            content.x,
            content.y,
            content.width,
            chrome::RIBBON_TAB_ROW.min(content.height),
        );
        frame.painter().fill_rect(row, palette.surface, 0.0);
        frame.painter().line(
            Position::new(row.x, row.bottom() - 0.5),
            Position::new(row.right(), row.bottom() - 0.5),
            palette.border,
            1.0,
        );
        self.view_ribbon_tabs(row, frame);
        if self.ribbon_expanded() || self.ribbon_peek {
            self.view_ribbon_groups(chrome::ribbon_group_band(content), frame);
        }
    }

    fn view_ribbon_tabs(&self, row: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let active = self.ribbon_tab_index();
        let rects = ribbon::tab_rects(self.workspace, row);
        for (index, (name, rect)) in ribbon::tabs(self.workspace).iter().zip(rects).enumerate() {
            let selected = index == active;
            let background = if selected {
                palette.raised
            } else {
                palette.surface
            };
            let agent = RIBBON_TAB_IDS[index.min(RIBBON_TAB_IDS.len() - 1)];
            self.chip(
                name,
                agent,
                Msg::RibbonTab(index),
                rect,
                background,
                palette.text,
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
        let layout = ribbon::layout(
            self.workspace,
            self.ribbon_tab_name(),
            band,
            self.ribbon_scroll,
        );
        frame.painter().push_clip(layout.viewport);
        for (index, (name, group)) in layout.groups.iter().enumerate() {
            if index > 0 {
                frame.painter().line(
                    Position::new(group.x - 1.0, band.y + 8.0),
                    Position::new(group.x - 1.0, band.bottom() - 8.0),
                    palette.border,
                    1.0,
                );
            }
            Label::new(*name)
                .fg(palette.text_muted)
                .text_size(11.0)
                .render(
                    Rect::new(
                        group.x + 8.0,
                        band.y + 50.0,
                        (group.width - 16.0).max(0.0),
                        16.0,
                    ),
                    frame,
                );
        }
        for placed in layout.visible() {
            self.view_ribbon_button(&placed, frame);
        }
        frame.painter().pop_clip();
        if layout.overflow {
            let left = Rect::new(band.x, band.y, ribbon::ARROW_WIDTH, band.height);
            let right = Rect::new(
                band.right() - ribbon::ARROW_WIDTH,
                band.y,
                ribbon::ARROW_WIDTH,
                band.height,
            );
            self.chip(
                "<",
                "ribbon_scroll_left",
                Msg::RibbonScroll(-ribbon::SCROLL_STEP),
                left,
                palette.surface,
                palette.text,
                frame,
            );
            self.chip(
                ">",
                "ribbon_scroll_right",
                Msg::RibbonScroll(ribbon::SCROLL_STEP),
                right,
                palette.surface,
                palette.text,
                frame,
            );
        }
    }

    /// One ribbon button: an icon over its label. A planned button is drawn
    /// disabled and registers for agents; a click changes nothing and says in
    /// the status line what the button waits for, so it never looks broken.
    fn view_ribbon_button(&self, placed: &ribbon::Placed, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let button = placed.button;
        let rect = placed.rect;
        let planned = matches!(button.binding, Binding::Planned { .. });
        let colour = if planned {
            palette.disabled
        } else {
            palette.text
        };
        let tip = ribbon::button_tooltip(button);
        self.tips.borrow_mut().push((rect, tip.clone()));
        if planned {
            self.buttons.borrow_mut().push((rect, Msg::Run(button.id)));
            Tooltip::new(" ", tip)
                .agent_id(button.id)
                .fg(palette.surface)
                .render(rect, frame);
        } else {
            self.chip(
                "",
                button.id,
                Msg::Run(button.id),
                rect,
                palette.panel,
                palette.text,
                frame,
            );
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
        Label::new(text).fg(colour).text_size(11.0).render(
            Rect::new(
                rect.x + (rect.width - width) / 2.0,
                rect.y + 26.0,
                width + 2.0,
                16.0,
            ),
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
            .render(
                Rect::new(panel.x + 6.0, panel.y, panel.width - 6.0, panel.height),
                frame,
            );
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
            "notes_new_page" | "notes_quick_note" => self.new_note_entry(false),
            "notes_new_section" => self.new_note_entry(true),
            "notes_tag" => self.begin_note_task(),
            "notes_tag_important" => self.toggle_note_tag("Important"),
            "notes_tag_question" => self.toggle_note_tag("Question"),
            "cell_bold" => self.restyle(label, |look| flip(look, "bold")),
            "cell_italic" => self.restyle(label, |look| flip(look, "italic")),
            "cell_strike" => self.restyle(label, |look| flip(look, "strike")),
            "cell_underline" => self.restyle(label, |look| {
                let none = look["font"]["underline"]
                    .as_str()
                    .is_some_and(|value| value.eq_ignore_ascii_case("none"));
                look["font"]["underline"] = serde_json::json!(if none { "single" } else { "none" });
            }),
            "cell_red_font" => self.restyle(label, |look| {
                look["font"]["color"] = serde_json::json!(RED_FONT)
            }),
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
            "cell_align_left" => self.restyle(label, |look| {
                look["align"]["horizontal"] = serde_json::json!("left")
            }),
            "cell_align_centre" => self.restyle(label, |look| {
                look["align"]["horizontal"] = serde_json::json!("center")
            }),
            "cell_align_right" => self.restyle(label, |look| {
                look["align"]["horizontal"] = serde_json::json!("right")
            }),
            "cell_wrap" => self.restyle(label, |look| flip_in(look, "align", "wrap")),
            "cell_num_general" => self.number_format(label, None),
            "cell_num_number" => self.number_format(label, Some("0.00")),
            "cell_num_percent" => self.number_format(label, Some("0%")),
            "cell_num_date" => self.number_format(label, Some("yyyy-mm-dd")),
            "cell_clear" => {
                if let Some((sheet, row, column)) = self.active_cell() {
                    self.spreadsheet_write(
                        label,
                        serde_json::json!({
                            "command": "clear_cell", "sheet": sheet, "row": row, "column": column,
                        }),
                    );
                }
            }
            "cell_insert_row" | "cell_insert_column" | "cell_delete_row" | "cell_delete_column" => {
                if let Some((sheet, row, column)) = self.active_cell() {
                    let (axis, at) = if id.ends_with("row") {
                        ("row", row)
                    } else {
                        ("column", column)
                    };
                    let delete = id.starts_with("cell_delete");
                    self.spreadsheet_write(
                        label,
                        serde_json::json!({
                            "command": "structural_edit", "sheet": sheet,
                            "edit": {"axis": axis, "delete": delete, "at": at, "count": 1},
                        }),
                    );
                }
            }
            "cell_merge" | "cell_unmerge" => {
                let Some((sheet, range)) = self.selection_range() else {
                    self.status = "Open a visible worksheet first.".into();
                    return;
                };
                let name = format!(
                    "{}:{}",
                    irondocuments::sheet::a1(range.first_row, range.first_column),
                    irondocuments::sheet::a1(range.last_row, range.last_column),
                );
                if id == "cell_merge" && name.split_once(':').is_some_and(|(a, b)| a == b) {
                    self.status = "Select two or more cells to merge (Shift+arrows).".into();
                    return;
                }
                let command = if id == "cell_merge" {
                    "merge_cells"
                } else {
                    "unmerge_cells"
                };
                self.spreadsheet_write(
                    label,
                    serde_json::json!({
                        "command": command, "sheet": sheet, "range": name,
                    }),
                );
            }
            "cell_add_sheet" => {
                let names: Vec<String> = self
                    .tabs
                    .active()
                    .and_then(|tab| tab.session()?.workbook())
                    .map(|book| {
                        book.sheets
                            .iter()
                            .map(|sheet| sheet.name.to_lowercase())
                            .collect()
                    })
                    .unwrap_or_default();
                let name = (names.len() + 1..)
                    .map(|n| format!("Sheet{n}"))
                    .find(|name| !names.contains(&name.to_lowercase()))
                    .unwrap_or_default();
                self.spreadsheet_write(
                    label,
                    serde_json::json!({"command": "add_sheet", "name": name}),
                );
            }
            "cell_rename_sheet" => self.begin_rename_sheet(),
            "cell_row_height" => self.begin_resize(irondocuments::sheet_edit::Axis::Row),
            "cell_col_width" => self.begin_resize(irondocuments::sheet_edit::Axis::Column),
            "cell_sheet_left" => self.move_active_sheet(label, -1),
            "cell_sheet_right" => self.move_active_sheet(label, 1),
            "cell_hide_sheet" => {
                if let Some((sheet, _, _)) = self.active_cell() {
                    self.spreadsheet_write(label, serde_json::json!({"command": "set_sheet_hidden", "sheet": sheet, "hidden": true}));
                }
            }
            "cell_unhide_sheet" => self.begin_unhide(),
            "cell_delete_sheet" => {
                if let Some((sheet, _, _)) = self.active_cell() {
                    self.spreadsheet_write(
                        label,
                        serde_json::json!({"command": "remove_sheet", "sheet": sheet}),
                    );
                }
            }
            "cell_recalc" => {
                self.spreadsheet_write(label, serde_json::json!({"command": "recalculate"}))
            }
            "slide_notes" => self.begin_slide_edit(true),
            "slide_text_box" => self.add_text_box(),
            "slide_arrange" => self.begin_frame_geometry(),
            "slide_from_start" | "slide_from_current" => {
                let has_slides = self
                    .session()
                    .is_some_and(|session| !session.slides().is_empty());
                if !has_slides {
                    self.status = "Open a slide deck first.".into();
                    return;
                }
                if id == "slide_from_start"
                    && let Some(session) = self.session_mut()
                {
                    session.go_to_page(1);
                }
                self.presenting = true;
            }
            "slide_new" | "slide_duplicate" | "slide_delete" | "slide_move_up"
            | "slide_move_down" => self.slide_structure(id, label),
            "doc_style_normal" => self.set_block_style(label, 0),
            "doc_style_heading_1" => self.set_block_style(label, 1),
            "doc_style_heading_2" => self.set_block_style(label, 2),
            "doc_style_heading_3" => self.set_block_style(label, 3),
            "doc_accept" | "cell_accept" => self.decide_proposal(label, true),
            "doc_reject" | "cell_reject" => self.decide_proposal(label, false),
            "doc_comment" | "doc_new_comment" | "cell_note" | "cell_notes" | "slide_comment" => {
                if self.session().is_none() {
                    self.status = "Open a document first to add a comment.".into();
                    return;
                }
                let anchor = if let Some((sheet, row, col)) = self.active_cell() {
                    serde_json::json!({
                        "anchor_kind": "cell_range",
                        "sheet": sheet,
                        "range": {
                            "first_row": row,
                            "first_column": col,
                            "last_row": row,
                            "last_column": col,
                        },
                    })
                } else {
                    serde_json::json!({ "anchor_kind": "document" })
                };
                let result = self.run_for_person(
                    "add_comment",
                    &serde_json::json!({
                        "anchor": anchor,
                        "body": "Review note",
                    }),
                );
                self.status = outcome(&result, "Comment thread added.".into());
            }
            "doc_prev_comment" | "doc_next_comment" => {
                if self.session().is_none() {
                    self.status = "Open a document first to inspect comments.".into();
                    return;
                }
                let result = self.run_for_person("list_comments", &serde_json::json!({}));
                let count = result["comments"].as_array().map_or(0, Vec::len);
                self.status = if count == 0 {
                    "No comment threads yet.".into()
                } else {
                    format!("{count} comment thread(s) in this document.")
                };
            }
            "cell_find" | "slide_find" | "notes_find" | "notes_find_tags" => {
                self.pane = Pane::Search
            }
            "doc_replace" | "slide_replace" => self.begin_find_replace(),
            "doc_insert_paragraph" => self.insert_typed_block(
                label,
                serde_json::json!(irondocuments::doc::Block::paragraph("New paragraph")),
            ),
            "doc_insert_heading_1" | "doc_insert_heading_2" | "doc_insert_heading_3" => {
                let level = id.bytes().last().map_or(1, |digit| digit - b'0');
                self.insert_typed_block(
                    label,
                    serde_json::json!(irondocuments::doc::Block::heading(level, "Heading")),
                )
            }
            "doc_insert_list" => self.insert_typed_block(
                label,
                serde_json::json!({
                    "block": "list",
                    "ordered": false,
                    "items": [{"blocks": [irondocuments::doc::Block::paragraph("List item")]}],
                }),
            ),
            "doc_page_break" => {
                self.insert_typed_block(label, serde_json::json!({"block": "page_break"}))
            }
            "doc_divider" => {
                self.insert_typed_block(label, serde_json::json!({"block": "divider"}))
            }
            "doc_insert_quote" => self.insert_typed_block(
                label,
                serde_json::json!({
                    "block": "quote",
                    "blocks": [irondocuments::doc::Block::paragraph("Quotation")],
                }),
            ),
            "doc_insert_code" => self.insert_typed_block(
                label,
                serde_json::json!({
                    "block": "code", "language": null, "text": "code",
                }),
            ),
            _ => self.status = format!("{label} is not wired yet."),
        }
    }

    /// Apply a change to the active cell's look as the person. The look is the
    /// cell's current look with `change` applied, so a toggle toggles.
    fn restyle(&mut self, label: &str, change: impl FnOnce(&mut serde_json::Value)) {
        let Some((sheet, row, column)) = self.active_cell() else {
            self.status = "Open a visible worksheet first.".into();
            return;
        };
        // The whole selection takes the look; a toggle follows the active cell.
        let range = match self.selection_range() {
            Some((_, r)) if (r.first_row, r.first_column) != (r.last_row, r.last_column) => {
                format!(
                    "{}:{}",
                    irondocuments::sheet::a1(r.first_row, r.first_column),
                    irondocuments::sheet::a1(r.last_row, r.last_column),
                )
            }
            _ => irondocuments::sheet::a1(row, column),
        };
        let mut look = self.active_look();
        change(&mut look);
        let Some(base) = self.base_revision() else {
            self.status = "Open a spreadsheet first.".into();
            return;
        };
        // A person's edit is applied directly, as `irondoc style` applies it:
        // the same set_style command the agent proposes, in an execute_transaction
        // as the person, so it is revision-checked and undoable.
        let commands = serde_json::json!([{
            "command": "set_style",
            "sheet": sheet,
            "scope": {"scope": "cells", "range": range},
            "look": look,
        }]);
        self.workbook_transaction(
            base,
            commands,
            format!("{label} applied to {range}. Undo reverts it."),
        );
    }

    /// Set the active cell's number format, by writing the cell's own value back
    /// with the new format, through `execute_transaction`.
    fn number_format(&mut self, label: &str, code: Option<&str>) {
        let Some((sheet, row, column)) = self.active_cell() else {
            self.status = "Open a visible worksheet first.".into();
            return;
        };
        // Every filled cell in the selection takes the format, in one
        // transaction. Empty cells are left empty: a format is a property of
        // a cell that holds a value.
        let range = self.selection_range().map(|(_, range)| range);
        let (first_row, first_column, last_row, last_column) = range
            .map_or((row, column, row, column), |r| {
                (r.first_row, r.first_column, r.last_row, r.last_column)
            });
        let format = match code {
            Some(code) => serde_json::json!(code),
            None => serde_json::Value::Null,
        };
        let mut commands = Vec::new();
        if let Some(book) = self
            .session()
            .and_then(Session::workbook)
            .and_then(|book| book.sheets.get(sheet))
        {
            for cell in book.cells.iter().filter(|c| {
                (first_row..=last_row).contains(&c.row)
                    && (first_column..=last_column).contains(&c.column)
            }) {
                if let Ok(mut cell) = serde_json::to_value(cell) {
                    cell["number_format"] = format.clone();
                    commands.push(
                        serde_json::json!({"command": "set_cell", "sheet": sheet, "cell": cell}),
                    );
                }
            }
        }
        if commands.is_empty() {
            commands.push(serde_json::json!({
                "command": "set_cell", "sheet": sheet,
                "cell": {"row": row, "column": column, "value": {"type": "empty"}, "number_format": format},
            }));
        }
        if commands.len() > 5000 {
            self.status = "Select fewer than 5000 filled cells to format at once.".into();
            return;
        }
        let Some(base) = self.base_revision() else {
            self.status = "Open a spreadsheet first.".into();
            return;
        };
        let count = commands.len();
        self.workbook_transaction(
            base,
            serde_json::Value::Array(commands),
            format!("{label} applied to {count} cell(s). Undo reverts it."),
        );
    }

    /// New, duplicate, delete and move for the slide on screen. Each is one
    /// `execute_transaction` command as the person, so it is one undo step and
    /// the same call an agent proposes.
    fn slide_structure(&mut self, id: &str, label: &str) {
        let Some(session) = self.session() else {
            return;
        };
        let slides = session.slides();
        let Some(base) = self.base_revision() else {
            return;
        };
        if slides.is_empty() {
            self.status = format!("{label}: open a slide deck first.");
            return;
        }
        let index = session.page().clamp(1, slides.len()) - 1;
        let current = slides[index].id;
        let (command, page, done) = match id {
            "slide_new" => (
                serde_json::json!({"command": "add_slide", "at": index + 1}),
                index + 2,
                format!("Added slide {}. Undo removes it.", index + 2),
            ),
            "slide_duplicate" => (
                serde_json::json!({"command": "duplicate_slide", "id": current}),
                index + 2,
                format!("Duplicated slide {}. Undo removes the copy.", index + 1),
            ),
            "slide_delete" => (
                serde_json::json!({"command": "remove_slide", "id": current}),
                index.max(1),
                format!("Deleted slide {}. Undo brings it back.", index + 1),
            ),
            "slide_move_up" if index == 0 => {
                self.status = "This is already the first slide.".into();
                return;
            }
            "slide_move_down" if index + 1 == slides.len() => {
                self.status = "This is already the last slide.".into();
                return;
            }
            "slide_move_up" => (
                serde_json::json!({"command": "move_slide", "id": current, "to": index - 1}),
                index,
                format!("Moved slide {} up.", index + 1),
            ),
            _ => (
                serde_json::json!({"command": "move_slide", "id": current, "to": index + 1}),
                index + 2,
                format!("Moved slide {} down.", index + 1),
            ),
        };
        let result = self.run_for_person(
            "execute_transaction",
            &serde_json::json!({
                "base_revision": base, "commands": [command],
            }),
        );
        self.status = outcome(&result, done);
        if result.get("error").is_none() {
            self.run_for_person("goto_page", &serde_json::json!({"page": page}));
        }
    }

    /// Apply one spreadsheet command as the person, at the revision on screen.
    fn spreadsheet_write(&mut self, label: &str, command: serde_json::Value) {
        let Some((_, row, column)) = self.active_cell() else {
            self.status = "Open a visible worksheet first.".into();
            return;
        };
        let Some(base) = self.base_revision() else {
            self.status = "Open a spreadsheet first.".into();
            return;
        };
        let recalculate = command["command"] == "clear_cell";
        let mut commands = vec![command];
        if recalculate {
            commands.push(serde_json::json!({"command":"recalculate"}));
        }
        let done = if commands[0]["command"] == "recalculate" {
            "Recalculated the workbook.".into()
        } else if commands[0]["command"] == "move_sheet"
            || commands[0]["command"] == "set_sheet_hidden"
        {
            // These act on the sheet, not on a cell.
            format!("{label}: done. Undo reverts it.")
        } else {
            format!(
                "{label} applied to {}.",
                irondocuments::sheet::a1(row, column)
            )
        };
        self.workbook_transaction(base, serde_json::json!(commands), done);
    }

    fn workbook_transaction(
        &mut self,
        base: serde_json::Value,
        commands: serde_json::Value,
        done: String,
    ) {
        if self.backend.is_some()
            && let Some(index) = self.tabs.active_index()
        {
            self.submit_tab(index, Activity::Edit, None, move |session, _| {
                let commands =
                    serde_json::from_value(commands).map_err(|error| error.to_string())?;
                session
                    .apply_commands(session::person(), commands)
                    .map(|_| done)
                    .map_err(|why| why.because)
            });
        } else {
            let result = self.run_for_person(
                "execute_transaction",
                &serde_json::json!({
                    "base_revision": base, "commands": commands,
                }),
            );
            self.status = outcome(&result, done);
        }
    }

    /// Restyle the outline's selected block or promoted child, as Normal or a
    /// heading, through `replace_block`, as the person.
    fn set_block_style(&mut self, label: &str, level: usize) {
        if self.selected_node().is_none() {
            self.status = format!("{label}: select a block in the outline first.");
            return;
        }
        let editable = self
            .session()
            .is_some_and(|session| !session.is_pdf() && session.typesetting_source().is_none());
        let target = if !editable {
            None
        } else if let Some((id, _, block)) = self.selected_child() {
            Some((id, block))
        } else {
            self.selected_block()
        };
        let Some((id, block)) = target else {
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
        let result = self.run_for_person(
            "replace_block",
            &serde_json::json!({"target": target, "markdown": markdown}),
        );
        self.status = outcome(&result, format!("{label} applied to the selected block."));
    }

    /// Insert a typed block after the selected block (or after the owning block
    /// when a list item or table cell is selected), or at the start when nothing
    /// is selected, as the person.
    fn insert_typed_block(&mut self, label: &str, block: serde_json::Value) {
        let after = self
            .selected_owning_block()
            .map(|(id, _)| serde_json::json!({"counter": id.counter, "actor": id.actor}));
        let result = self.run_for_person(
            "insert_block",
            &serde_json::json!({"after": after, "block": block}),
        );
        self.status = outcome(&result, format!("{label} inserted."));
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
            (
                "accept_proposal",
                serde_json::json!({"proposal": id}),
                "accepted",
            )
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
        let Some((sheet, row, column)) = self.active_cell() else {
            return serde_json::Value::Null;
        };
        let style = self
            .session()
            .and_then(Session::workbook)
            .and_then(|book| book.effective_style(sheet, row, column))
            .unwrap_or_default();
        serde_json::to_value(style).unwrap_or(serde_json::Value::Null)
    }

    /// The revision on screen, as a token an edit can be checked against.
    fn base_revision(&self) -> Option<serde_json::Value> {
        self.session().map(|session| {
            serde_json::to_value(irondocuments::command::revision(session.log()))
                .unwrap_or_default()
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
            return;
        }
        let active = self.tabs.active_index();
        let layout =
            chrome::TabLayout::new(area, self.tabs.len(), active.unwrap_or(0), TAB_IDS.len());
        for (index, tab) in self
            .tabs
            .iter()
            .enumerate()
            .take(layout.end)
            .skip(layout.first)
        {
            let rect = layout.tab(index);
            let slot = index % TAB_IDS.len();
            let selected = active == Some(index);
            let background = if selected {
                palette.raised
            } else {
                palette.panel
            };
            self.chip(
                "",
                TAB_IDS[slot],
                Msg::ActivateTab(index),
                rect,
                background,
                palette.text,
                frame,
            );

            // The title is left-aligned and cut with an ellipsis to the room
            // that is left, after the dirty dot and the close control.
            let close = Rect::new(rect.right() - 22.0, rect.y + 4.0, 18.0, rect.height - 8.0);
            let dot_x = close.x - 10.0;
            let close_visible = rect.width >= 64.0;
            let title_room = if close_visible {
                (dot_x - rect.x - 20.0).max(0.0)
            } else {
                (rect.width - 12.0).max(0.0)
            };
            let title = fit_title(frame.painter(), &tab.title(), title_room);
            Label::new(title)
                .fg(palette.text)
                .text_size(BODY_TEXT)
                .render(
                    Rect::new(rect.x + 6.0, rect.y, title_room + 4.0, rect.height),
                    frame,
                );
            if tab.is_dirty() && close_visible {
                frame.painter().fill_circle(
                    Position::new(dot_x, rect.y + rect.height / 2.0),
                    3.2,
                    palette.warn,
                );
            }
            // Registered after the tab, so over the tab's own area it wins.
            if close_visible {
                self.chip(
                    "×",
                    TAB_CLOSE_IDS[slot],
                    Msg::CloseTabAt(index),
                    close,
                    background,
                    palette.text_muted,
                    frame,
                );
            }
            if selected {
                frame.painter().stroke_rect(rect, palette.border, 1.0, 6.0);
                frame.painter().fill_rect(
                    Rect::new(
                        rect.x + 6.0,
                        rect.bottom() - 2.5,
                        (rect.width - 12.0).max(0.0),
                        2.5,
                    ),
                    palette.accent,
                    1.25,
                );
            }
        }
        if let Some([earlier, later]) = layout.arrows {
            for (glyph, id, tip, target, rect) in [
                (
                    "‹",
                    "tabs_earlier",
                    "Switch to an earlier tab",
                    layout.first.checked_sub(1),
                    earlier,
                ),
                (
                    "›",
                    "tabs_later",
                    "Switch to a later tab",
                    (layout.end < self.tabs.len()).then_some(layout.end),
                    later,
                ),
            ] {
                if let Some(target) = target {
                    self.button(glyph, id, Msg::ActivateTab(target), rect, frame);
                    self.tips.borrow_mut().push((rect, tip.into()));
                } else {
                    Label::new(glyph).fg(palette.disabled).render(rect, frame);
                }
            }
        }
    }

    /// The command palette: a query line and the entries it matches. Every row
    /// is a button, so a click runs it the same way Enter does.
    fn view_palette(&self, state: &PaletteState, window: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let entries = palette::filter(&state.query);
        let width = (window.width - 24.0).clamp(0.0, PALETTE_WIDTH);
        let top = window.y + chrome::MENU_HEIGHT + chrome::TAB_HEIGHT + 12.0;
        let capacity = ((window.bottom() - top - 60.0) / MENU_ROW_HEIGHT)
            .floor()
            .max(1.0) as usize;
        let shown = entries.len().min(PALETTE_ROWS).min(capacity);
        let first = state
            .selected
            .saturating_sub(shown.saturating_sub(1))
            .min(entries.len().saturating_sub(shown));
        let panel = Rect::new(
            window.x + (window.width - width) / 2.0,
            top,
            width,
            36.0 + shown.max(1) as f32 * MENU_ROW_HEIGHT + 12.0,
        );
        frame.register_widget(
            UiNode::new("CommandPalette", SemanticRole::Modal)
                .with_id("command_palette_dialog")
                .with_label("Command palette")
                .with_bounds(panel.into()),
        );
        frame
            .painter()
            .fill_rect(window, Color::rgba(0.0, 0.0, 0.0, 0.24), 0.0);
        frame.painter().fill_rect(
            Rect::new(panel.x + 2.0, panel.y + 6.0, panel.width, panel.height),
            Color::rgba(0.0, 0.0, 0.0, 0.16),
            10.0,
        );
        frame.painter().fill_rect(panel, palette.raised, 10.0);
        frame
            .painter()
            .stroke_rect(panel, palette.border, 1.0, 10.0);
        frame.painter().line(
            Position::new(panel.x + 8.0, panel.y + 34.0),
            Position::new(panel.right() - 8.0, panel.y + 34.0),
            palette.border,
            1.0,
        );

        let query_text = if state.query.is_empty() {
            "Type a command".to_string()
        } else {
            format!("> {}", state.query)
        };
        let query_text = fit_title(frame.painter(), &query_text, (panel.width - 28.0).max(0.0));
        let query_area = Rect::new(panel.x + 12.0, panel.y + 8.0, panel.width - 24.0, 24.0);
        frame.register_widget(
            UiNode::new("CommandPaletteQuery", SemanticRole::Input)
                .with_id("palette_query")
                .with_label("Search commands")
                .with_bounds(query_area.into())
                .with_accessibility(dewey::ontology::registry::Accessibility {
                    value_text: Some(state.query.clone()),
                    ..Default::default()
                }),
        );
        Label::new(query_text)
            .fg(if state.query.is_empty() {
                palette.text_muted
            } else {
                palette.text
            })
            .text_size(14.0)
            .render(query_area, frame);
        if panel.width >= 320.0 {
            let count_text = format!("{} cmds", entries.len());
            Label::new(count_text)
                .fg(palette.text_muted)
                .text_size(11.0)
                .render(
                    Rect::new(panel.right() - 72.0, panel.y + 10.0, 60.0, 18.0),
                    frame,
                );
        }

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
        for (index, entry) in entries.iter().enumerate().skip(first).take(shown) {
            let row = Rect::new(
                panel.x + 6.0,
                panel.y + 36.0 + (index - first) as f32 * MENU_ROW_HEIGHT,
                (panel.width - 12.0).max(0.0),
                MENU_ROW_HEIGHT - 2.0,
            );
            let is_selected = index == state.selected;
            let background = if is_selected {
                palette.selection
            } else {
                palette.raised
            };
            self.chip(
                &entry.label,
                format!("palette_{index}"),
                Msg::PaletteRun(index),
                row,
                background,
                palette.text,
                frame,
            );
            if is_selected {
                frame.painter().fill_rect(
                    Rect::new(row.x + 1.0, row.y + 4.0, 3.0, (row.height - 8.0).max(4.0)),
                    palette.accent,
                    1.5,
                );
            }
            if !entry.shortcut.is_empty() && row.width >= 280.0 {
                let style = Style::new().text_size(11.0).resolved_text();
                let pill_w = (frame.painter().measure_text(entry.shortcut, &style).width + 14.0)
                    .clamp(38.0, 112.0);
                let pill = Rect::new(
                    row.right() - pill_w - 8.0,
                    row.y + (row.height - 20.0) / 2.0,
                    pill_w,
                    20.0,
                );
                frame.painter().fill_rect(pill, palette.panel, 4.0);
                frame.painter().stroke_rect(pill, palette.border, 1.0, 4.0);
                Label::new(entry.shortcut)
                    .fg(palette.text_muted)
                    .text_size(11.0)
                    .render(
                        Rect::new(
                            pill.x + 6.0,
                            pill.y + 2.0,
                            pill.width - 12.0,
                            pill.height - 4.0,
                        ),
                        frame,
                    );
            } else if matches!(entry.target, Target::Agent(_)) && row.width >= 300.0 {
                let pill = Rect::new(
                    row.right() - 56.0,
                    row.y + (row.height - 20.0) / 2.0,
                    48.0,
                    20.0,
                );
                frame.painter().fill_rect(pill, palette.surface, 9.0);
                frame.painter().stroke_rect(pill, palette.accent, 1.0, 9.0);
                Label::new("Agent")
                    .fg(palette.accent_ink)
                    .text_size(11.0)
                    .render(
                        Rect::new(
                            pill.x + 6.0,
                            pill.y + 2.0,
                            pill.width - 12.0,
                            pill.height - 4.0,
                        ),
                        frame,
                    );
            }
        }
    }

    /// The Save / Discard / Cancel prompt for a tab with unsaved changes.
    fn view_close_prompt(&self, index: usize, window: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let title = self.tabs.get(index).map_or_else(String::new, Tab::title);
        let panel = Rect::new(
            window.x + (window.width - 420.0) / 2.0,
            window.y + window.height / 2.0 - 70.0,
            420.0,
            140.0,
        );
        frame
            .painter()
            .fill_rect(window, Color::rgba(0.0, 0.0, 0.0, 0.28), 0.0);
        frame.painter().fill_rect(
            Rect::new(panel.x + 2.0, panel.y + 6.0, panel.width, panel.height),
            Color::rgba(0.0, 0.0, 0.0, 0.18),
            10.0,
        );
        frame.painter().fill_rect(panel, palette.raised, 10.0);
        frame
            .painter()
            .stroke_rect(panel, palette.border, 1.0, 10.0);
        let question = format!("Save changes to {}?", truncate(&title, 40));
        frame.register_widget(
            UiNode::new("ClosePrompt", SemanticRole::Modal)
                .with_id("close_prompt")
                .with_label(&question)
                .with_bounds(panel.into()),
        );
        Label::new(question)
            .fg(palette.text)
            .text_size(14.0)
            .bold()
            .render(
                Rect::new(panel.x + 16.0, panel.y + 14.0, panel.width - 32.0, 22.0),
                frame,
            );
        Label::new("Unsaved changes will be lost if you discard them.")
            .fg(palette.text_muted)
            .text_size(BODY_TEXT)
            .render(
                Rect::new(panel.x + 16.0, panel.y + 40.0, panel.width - 32.0, 20.0),
                frame,
            );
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
            match choice {
                CloseChoice::Save => {
                    self.chip(
                        label,
                        id,
                        Msg::ConfirmClose(choice),
                        rect,
                        palette.accent,
                        palette.accent_text,
                        frame,
                    );
                }
                CloseChoice::Discard => {
                    self.chip(
                        label,
                        id,
                        Msg::ConfirmClose(choice),
                        rect,
                        palette.raised,
                        palette.danger,
                        frame,
                    );
                    frame.painter().stroke_rect(rect, palette.danger, 1.0, 6.0);
                }
                CloseChoice::Cancel => {
                    self.button(label, id, Msg::ConfirmClose(choice), rect, frame);
                }
            }
        }
    }

    /// The dropdown under the open menu. Drawn last, so it sits on top of the
    /// content and wins a click where they overlap.
    fn view_dropdown(&self, menu: &'static str, frame: &mut Frame<'_>) {
        if menu == "Themes" {
            self.view_theme_menu(frame);
            return;
        }
        let palette = self.palette();
        let index = MENUS
            .iter()
            .position(|(name, _)| *name == menu)
            .unwrap_or(0);
        let note_export = (menu == "File").then(|| {
            (
                self.note_export_scope(false).is_some(),
                self.note_export_scope(true).is_some(),
            )
        });
        let items: Vec<&ontology::ChromeCommand> = CHROME_COMMANDS
            .iter()
            .filter(|command| command.menu == menu)
            .filter(|command| {
                if command.id.starts_with("export_note_page_") {
                    note_export.is_some_and(|(page, _)| page)
                } else if command.id.starts_with("export_note_section_") {
                    note_export.is_some_and(|(_, section)| section)
                } else {
                    true
                }
            })
            .collect();
        if items.is_empty() {
            return;
        }
        let area = frame.area;
        let capacity = ((area.height - chrome::MENU_HEIGHT - 12.0) / MENU_ROW_HEIGHT)
            .floor()
            .max(1.0) as usize;
        let columns = items.len().div_ceil(capacity);
        let rows = items.len().div_ceil(columns);
        let column_width = DROPDOWN_WIDTH.min(area.width / columns as f32);
        let width = column_width * columns as f32;
        let anchor = chrome::MenuLayout::new(area, MENUS.len()).menu(index).x;
        let panel = Rect::new(
            anchor.min(area.right() - width),
            area.y + chrome::MENU_HEIGHT,
            width,
            rows as f32 * MENU_ROW_HEIGHT + 12.0,
        );
        frame.painter().fill_rect(panel, palette.raised, 8.0);
        frame.painter().stroke_rect(panel, palette.border, 1.0, 8.0);

        for (i, command) in items.iter().enumerate() {
            let row = Rect::new(
                panel.x + 6.0 + (i / rows) as f32 * column_width,
                panel.y + 6.0 + (i % rows) as f32 * MENU_ROW_HEIGHT,
                (column_width - 12.0).max(0.0),
                MENU_ROW_HEIGHT - 2.0,
            );
            let checked = match command.id {
                "toggle_page_numbers" => self.page_view.numbers,
                "toggle_margin_guides" => self.page_view.margins,
                "toggle_document_details" => self.page_view.details,
                _ => false,
            };
            let label = checked.then(|| format!("✓ {}", command.label));
            self.chip(
                label.as_deref().unwrap_or(command.label),
                command.id,
                Msg::Run(command.id),
                row,
                palette.raised,
                palette.text,
                frame,
            );
            if !command.shortcut.is_empty() && row.width >= 230.0 {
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

    fn view_theme_menu(&self, frame: &mut Frame<'_>) {
        let choices: Vec<_> = Mode::choices().collect();
        let area = frame.area;
        let capacity = ((area.height - chrome::MENU_HEIGHT - 12.0) / MENU_ROW_HEIGHT)
            .floor()
            .max(1.0) as usize;
        let columns = choices.len().div_ceil(capacity);
        let rows = choices.len().div_ceil(columns);
        let cell = DROPDOWN_WIDTH.min((area.width - 12.0).max(1.0) / columns as f32);
        let width = columns as f32 * cell + 12.0;
        let anchor = chrome::MenuLayout::new(area, MENUS.len()).menu(2).x;
        let panel = Rect::new(
            anchor.min((area.right() - width).max(area.x)),
            area.y + chrome::MENU_HEIGHT,
            width,
            rows as f32 * MENU_ROW_HEIGHT + 12.0,
        );
        let palette = self.palette();
        frame.painter().fill_rect(panel, palette.raised, 8.0);
        frame.painter().stroke_rect(panel, palette.border, 1.0, 8.0);
        for (index, theme) in choices.into_iter().enumerate() {
            let position = Rect::new(
                panel.x + 6.0 + (index / rows) as f32 * cell,
                panel.y + 6.0 + (index % rows) as f32 * MENU_ROW_HEIGHT,
                cell - 2.0,
                MENU_ROW_HEIGHT - 2.0,
            );
            let selected = theme == self.mode;
            let background = if selected {
                palette.selection
            } else {
                palette.raised
            };
            self.chip(
                theme.name(),
                theme.control_id(),
                Msg::ChooseTheme(theme),
                position,
                background,
                palette.text,
                frame,
            );
            if position.width >= 190.0 {
                let swatch = Rect::new(position.x + 8.0, position.y + 8.0, 12.0, 12.0);
                frame
                    .painter()
                    .fill_rect(swatch, Palette::for_mode(theme).accent, 3.0);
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
            if button.width < 12.0 {
                continue;
            }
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
                    if selected {
                        palette.selection
                    } else {
                        palette.surface
                    },
                    palette.text,
                    frame,
                );
            } else {
                // Not a Button: dewey paints a disabled button as a solid grey
                // block, which reads as a pressed control. The control is
                // registered for the agent through a Tooltip, which dewey does
                // not draw; the visible hint is `view_rail_tooltip`.
                Tooltip::new(" ", format!("{} is not available yet", workspace.label()))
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
            .render(
                Rect::new(panel.x + 6.0, panel.y, panel.width - 6.0, panel.height),
                frame,
            );
    }

    /// The page, list or search results, inside the content region.
    fn view_content(&self, area: Rect, frame: &mut Frame<'_>) {
        if self.pane == Pane::Page
            && let Some(session) = self.session().filter(|session| session.is_notebook())
        {
            if let Some(page) = self.view_notebook_chrome(session, area, frame) {
                self.view_page(page, frame);
            }
            return;
        }
        if self.pane == Pane::Page
            && let Some(session) = self.session()
            && session.workbook().is_none()
        {
            let page = self.view_document_toolbar(area, session, frame);
            self.view_page(page, frame);
            return;
        }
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
        if self.tabs.active().is_some_and(Tab::is_busy) {
            if self.inline_active() && self.draw_pending_inline_page(frame, None) {
                return;
            }
            Label::new("Working…")
                .agent_id("background_activity")
                .fg(palette.text_muted)
                .render(Rect::new(inner.x, inner.y, inner.width, 36.0), frame);
            return;
        }
        match self.pane {
            Pane::Page if self.session().and_then(Session::workbook).is_some() => {
                self.view_sheet(inner, frame)
            }
            Pane::Page => self.view_page(inner, frame),
            Pane::Outline => self.view_outline(inner, frame),
            Pane::Search => self.view_search(inner, frame),
        }
    }

    fn view_document_toolbar(&self, area: Rect, session: &Session, frame: &mut Frame<'_>) -> Rect {
        frame.painter().fill_rect(area, self.palette().canvas, 0.0);
        let inner = area.inner(&Margin::uniform(16.0));
        let left = if session.is_pdf() {
            self.view_pdf_toolbar(inner, session, frame)
        } else if let Some(format) = session.typesetting_source() {
            self.view_source_toolbar(inner, format, frame)
        } else if inner.width >= 94.0 {
            let button = Rect::new(inner.x, inner.y, 94.0, 28.0);
            self.button(
                "Edit text",
                "show_text_editor",
                Msg::EditPageText,
                button,
                frame,
            );
            94.0
        } else {
            0.0
        };
        let start = inner.x + left + if left > 0.0 { 8.0 } else { 0.0 };
        let mut right = inner.right();
        let page = session.page();
        let count = session.page_count();
        let nav_width = 144.0;
        let zoom_width = 128.0;
        let show_pages = count > 1 && right - start >= nav_width;
        let zoom_room = right - start - if show_pages { nav_width + 8.0 } else { 0.0 };
        if zoom_room >= zoom_width {
            let x = right - zoom_width;
            let zoom = session.zoom();
            let mode = session.zoom_mode();
            let (fit, fit_msg, fit_tip) = if (zoom - 1.0).abs() < 0.001 {
                match mode {
                    canvas::ZoomMode::FitWidth => (
                        "Fit width".to_string(),
                        Msg::FitPage,
                        "Fit whole page to the viewport",
                    ),
                    canvas::ZoomMode::FitPage => (
                        "Fit page".to_string(),
                        Msg::FitWidth,
                        "Fit page width to the viewport",
                    ),
                }
            } else {
                (
                    format!("{:.0}%", zoom * 100.0),
                    Msg::FitWidth,
                    "Reset zoom to fit page width",
                )
            };
            for (label, id, message, tip, offset, width) in [
                ("−", "page_zoom_out", Msg::ZoomOut, "Zoom out", 0.0, 28.0),
                (fit.as_str(), "page_fit", fit_msg, fit_tip, 30.0, 68.0),
                ("+", "page_zoom_in", Msg::ZoomIn, "Zoom in", 100.0, 28.0),
            ] {
                let button = Rect::new(x + offset, inner.y, width, 28.0);
                self.button(label, id, message, button, frame);
                self.tips.borrow_mut().push((button, tip.into()));
            }
            right = x - 8.0;
        }
        if show_pages {
            let centered = inner.x + (inner.width - nav_width) / 2.0;
            let x = centered.clamp(start, (right - nav_width).max(start));
            for (glyph, id, message, tip, enabled, offset) in [
                (
                    "‹",
                    "page_previous",
                    Msg::PreviousPage,
                    "Previous page",
                    page > 1,
                    0.0,
                ),
                (
                    "›",
                    "page_next",
                    Msg::NextPage,
                    "Next page",
                    page < count,
                    116.0,
                ),
            ] {
                let button = Rect::new(x + offset, inner.y, 28.0, 28.0);
                if enabled {
                    self.button(glyph, id, message, button, frame);
                    self.tips.borrow_mut().push((button, tip.into()));
                } else {
                    Label::new(glyph)
                        .fg(self.palette().disabled)
                        .render(button, frame);
                }
            }
            let text = format!("{page} / {count}");
            let style = Style::new().text_size(12.0).resolved_text();
            let width = frame.painter().measure_text(&text, &style).width;
            let label = Rect::new(x + 72.0 - width / 2.0 - 4.0, inner.y, width + 8.0, 28.0);
            Label::new(text)
                .agent_id("page_toolbar_position")
                .fg(self.palette().text_muted)
                .text_size(12.0)
                .render(label, frame);
        }
        Rect::new(
            inner.x,
            inner.y + 36.0,
            inner.width,
            (inner.height - 36.0).max(0.0),
        )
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
        self.view_side_tabs(Rect::new(inner.x, inner.y - 6.0, inner.width, 26.0), frame);
        let body = Rect::new(
            inner.x,
            inner.y + 32.0,
            inner.width,
            (inner.height - 32.0).max(0.0),
        );
        match self.side_panel {
            SidePanel::Proposals => return self.view_proposals(body, frame),
            SidePanel::History => return self.view_history(body, frame),
            SidePanel::Agent => return self.view_agent(body, frame),
            SidePanel::Slides => return self.view_slides(body, frame),
            SidePanel::Details => {}
        }

        let mut y = inner.y + 40.0;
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
        let mut rows = vec![
            ("Title", session.display_title()),
            ("Format", session.format().label().to_string()),
            ("Pages", session.page_count().to_string()),
            ("State", state.to_string()),
        ];
        rows.extend(self.attribution_rows(session));
        let row_height = if self.page_view.details {
            rows.extend(self.document_detail_rows(session));
            38.0
        } else {
            48.0
        };
        for (name, value) in rows {
            Label::new(name)
                .fg(palette.text_muted)
                .text_size(12.0)
                .render(Rect::new(inner.x, y, inner.width, 16.0), frame);
            let value_color = if name == "State" {
                if session.is_dirty() {
                    palette.warn
                } else {
                    palette.success
                }
            } else {
                palette.text
            };
            Label::new(value)
                .fg(value_color)
                .text_size(BODY_TEXT)
                .render(Rect::new(inner.x, y + 18.0, inner.width, 20.0), frame);
            y += row_height;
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
        let pending_proposals = self.session().map_or(0, |session| {
            session
                .proposals()
                .iter()
                .filter(|p| p.state == irondocuments::proposal::State::Pending)
                .count()
        });
        let proposal_suffix = match pending_proposals {
            0 => String::new(),
            1 => "  ·  1 proposal".to_string(),
            n => format!("  ·  {n} proposals"),
        };
        let position = match self.session() {
            Some(session) if self.active_cell().is_some() => {
                let (sheet, row, column) = self.active_cell().unwrap();
                let name = &session.workbook().unwrap().sheets[sheet].name;
                format!(
                    "{}   {}   {}{}",
                    name,
                    irondocuments::sheet::a1(row, column),
                    if session.is_dirty() {
                        "Edited"
                    } else {
                        "Saved"
                    },
                    proposal_suffix
                )
            }
            Some(session) if area.width < 580.0 => format!(
                "{}/{} · {:.0}% · {}{}",
                session.page(),
                session.page_count(),
                session.zoom() * 100.0,
                if session.is_dirty() {
                    "Edited"
                } else {
                    "Saved"
                },
                proposal_suffix
            ),
            Some(session) => format!(
                "Page {} of {}   {:.0}%   {}{}",
                session.page(),
                session.page_count(),
                session.zoom() * 100.0,
                if session.is_dirty() {
                    "Edited"
                } else {
                    "Saved"
                },
                proposal_suffix
            ),
            None => String::new(),
        };
        let right_width = if position.is_empty() {
            0.0
        } else {
            (area.width * 0.50).min(380.0)
        };
        let status = Rect::new(
            area.x + 12.0,
            area.y,
            (area.width - right_width - 36.0).max(0.0),
            area.height,
        );
        let text = fit_title(frame.painter(), &self.status, (status.width - 8.0).max(0.0));
        Label::new(text)
            .agent_id("status")
            .fg(palette.text)
            .text_size(12.0)
            .render(status, frame);
        if right_width > 0.0 {
            if let Some(session) = self.session() {
                let dot_color = if session.is_dirty() {
                    palette.warn
                } else {
                    palette.success
                };
                frame.painter().fill_circle(
                    Position::new(
                        area.right() - 18.0 - right_width,
                        area.y + area.height / 2.0,
                    ),
                    3.0,
                    dot_color,
                );
            }
            let information = Rect::new(
                area.right() - 12.0 - right_width,
                area.y,
                right_width,
                area.height,
            );
            let text = fit_title(frame.painter(), &position, (right_width - 8.0).max(0.0));
            Label::new(text)
                .agent_id("page_position")
                .fg(palette.text_muted)
                .text_size(12.0)
                .render(information, frame);
        }
    }

    fn view_start(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let width = (area.width - 16.0).clamp(0.0, 480.0);
        let horizontal = width >= 332.0;
        let compact = area.height < if horizontal { 172.0 } else { 218.0 };
        let padding_y = if compact { 12.0 } else { 18.0 };
        let icon_height = if compact { 0.0 } else { 48.0 };
        let heading_height = if compact { 38.0 } else { 42.0 };
        let button_height = if compact { 30.0 } else { 36.0 };
        let controls_height = if horizontal {
            button_height
        } else {
            button_height * 2.0 + 8.0
        };
        let subtitle_height = if compact { 0.0 } else { 24.0 };
        let height =
            padding_y * 2.0 + icon_height + heading_height + subtitle_height + controls_height;
        let card = Rect::new(
            area.x + (area.width - width) / 2.0,
            area.y + ((area.height - height) * 0.42).max(0.0),
            width,
            height,
        );
        frame.painter().push_clip(area);
        frame.painter().fill_rect(
            Rect::new(card.x + 2.0, card.y + 5.0, card.width, card.height),
            Color::rgba(0.0, 0.0, 0.0, 0.12),
            12.0,
        );
        frame.painter().fill_rect(card, palette.surface, 12.0);
        frame.painter().stroke_rect(card, palette.border, 1.0, 12.0);
        frame.painter().fill_rect(
            Rect::new(
                card.x + 16.0,
                card.y + 1.0,
                (card.width - 32.0).max(0.0),
                3.0,
            ),
            palette.accent,
            1.5,
        );
        let padding = if width >= 280.0 { 24.0 } else { 12.0 };
        let left = card.x + padding;
        let top = card.y + padding_y;
        if !compact {
            let icon = Rect::new(left, top, 42.0, 42.0);
            frame.painter().fill_rect(icon, palette.selection, 10.0);
            chrome::draw_workspace_icon(frame.painter(), self.workspace, icon, palette.accent_ink);
        }
        let title = Rect::new(
            left - 4.0,
            top + icon_height,
            (width - padding * 2.0 + 8.0).max(0.0),
            31.0,
        );
        Label::new("No files open")
            .agent_id("empty_state")
            .fg(palette.text)
            .text_size(if compact { 18.0 } else { 22.0 })
            .bold()
            .render(title, frame);
        if !compact {
            let hint = fit_title(
                frame.painter(),
                "Ctrl+O open  ·  Ctrl+K commands  ·  Ctrl+N new",
                (width - padding * 2.0).max(0.0),
            );
            Label::new(hint)
                .fg(palette.text_muted)
                .text_size(12.0)
                .render(
                    Rect::new(
                        left,
                        top + icon_height + 34.0,
                        (width - padding * 2.0).max(0.0),
                        18.0,
                    ),
                    frame,
                );
        }
        let (kind, new_label) = match self.workspace {
            Workspace::Spreadsheets => ("spreadsheet", "New spreadsheet"),
            Workspace::Slides => ("presentation", "New presentation"),
            Workspace::Notes => ("notebook", "New notebook"),
            _ => ("document", "New document"),
        };
        let room = (card.right() - padding - left).max(0.0);
        let open = Rect::new(
            left,
            top + icon_height + heading_height + subtitle_height,
            if horizontal { 130.0 } else { room },
            button_height,
        );
        let create = if horizontal {
            Rect::new(
                open.right() + 8.0,
                open.y,
                (room - 138.0).min(170.0),
                button_height,
            )
        } else {
            Rect::new(left, open.bottom() + 8.0, room, button_height)
        };
        if let Some(open) = open.intersection(&area) {
            let (fill, ink) = if self.pointer.is_some_and(|point| open.contains(point)) {
                (palette.selection, palette.text)
            } else {
                (palette.accent, palette.accent_text)
            };
            self.chip(
                "Open file",
                "empty_open",
                Msg::OpenDialog,
                open,
                fill,
                ink,
                frame,
            );
            self.tips
                .borrow_mut()
                .push((open, "Open a file (Ctrl+O)".into()));
        }
        if let Some(create) = create.intersection(&area) {
            self.button(new_label, "empty_new", Msg::New(kind), create, frame);
        }
        frame.painter().pop_clip();
    }

    /// The slide show: the current page on black, as large as the window
    /// allows. No chrome, no notes, no editing. False when there is no page to
    /// show, so the window draws as usual.
    fn view_present(&self, area: Rect, frame: &mut Frame<'_>) -> bool {
        let Some(session) = self.session() else {
            return false;
        };
        let Ok(list) = session.display_list_view() else {
            return false;
        };
        frame
            .painter()
            .fill_rect(area, Color::rgb(0.0, 0.0, 0.0), 0.0);
        let transform = canvas::Transform::fit(&list, area, 1.0);
        canvas::paint_page_in(
            frame.painter(),
            &list,
            transform,
            &[],
            session.fonts(),
            area,
        );
        Label::new(format!("{} / {}", session.page(), session.page_count()))
            .fg(Color::rgb(0.47, 0.47, 0.47))
            .text_size(12.0)
            .render(
                Rect::new(area.right() - 80.0, area.bottom() - 20.0, 72.0, 16.0),
                frame,
            );
        true
    }

    fn view_page(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let Some(session) = self.session() else {
            self.view_start(area, frame);
            return;
        };

        match session.display_list_view() {
            Ok(list) => {
                let transform = self.document_transform(
                    &list,
                    area,
                    session.zoom(),
                    session.zoom_mode(),
                    frame,
                );
                // Registered before painting so the page is addressable by an
                // agent even while its pixels are still being produced.
                Self::register_page_canvas(
                    area,
                    session.page(),
                    session.page_count(),
                    &list,
                    frame,
                );
                // Only as many pixels as the page area can show.
                let budget = (area.width as f64 * area.height as f64).max(1.0) as usize;
                let textures = session.textures(budget);
                canvas::paint_page_in(
                    frame.painter(),
                    &list,
                    transform,
                    &textures,
                    session.fonts(),
                    area,
                );
                self.draw_page_marks(
                    &list,
                    transform,
                    area,
                    (session.page(), session.page_count()),
                    session.page_layout(),
                    frame,
                );
                if self.pane == Pane::Page && session.is_pdf() {
                    self.view_pdf_annotations(session, transform.page_rect(&list), area, frame);
                } else if self.pane == Pane::Page {
                    self.view_page_editing(session, &list, transform, area, frame);
                    if self.inline_active() {
                        self.update_inline_view(session, area, list, textures);
                    }
                }
                if self.pane == Pane::Page && !self.presenting {
                    self.view_frames(transform, area, frame);
                }
                self.draw_page_scrollbar(area, frame);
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

    fn reset_page_scroll(&self, scroll: f32) {
        if let Some(tab) = self.tabs.active() {
            tab.page_scroll.set(scroll);
        }
    }

    fn scroll_rect_into_view(&self, rect: Rect) {
        let page_area = self.last_page_area.get();
        if page_area.height <= 0.0 {
            return;
        }
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let max = tab.page_max_scroll.get();
        if max <= 0.5 {
            return;
        }
        let current = tab.page_scroll.get().clamp(0.0, max);
        let pad = 24.0;
        let next = if rect.y < page_area.y {
            current - (page_area.y - rect.y + pad)
        } else if rect.bottom() > page_area.bottom() {
            current + (rect.bottom() - page_area.bottom() + pad)
        } else {
            current
        };
        tab.page_scroll.set(next.clamp(0.0, max));
    }

    fn scroll_page(&mut self, delta: f32) {
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        let max = tab.page_max_scroll.get();
        let current = tab.page_scroll.get().clamp(0.0, max);
        if delta > 0.0 && (max <= 0.5 || current >= max - 0.5) {
            if let Some(session) = tab.session_mut()
                && session.page() < session.page_count()
            {
                session.next_page();
                let (page, count) = (session.page(), session.page_count());
                tab.page_scroll.set(0.0);
                self.status = format!("Page {page} of {count}.");
            } else {
                tab.page_scroll.set(max);
            }
        } else if delta < 0.0 && (max <= 0.5 || current <= 0.5) {
            if let Some(session) = tab.session_mut()
                && session.page() > 1
            {
                session.previous_page();
                let (page, count) = (session.page(), session.page_count());
                tab.page_scroll.set(f32::MAX);
                self.status = format!("Page {page} of {count}.");
            } else {
                tab.page_scroll.set(0.0);
            }
        } else {
            tab.page_scroll.set((current + delta).clamp(0.0, max));
        }
    }

    fn document_transform(
        &self,
        list: &irondocuments::engine::DisplayList,
        area: Rect,
        zoom: f32,
        mode: canvas::ZoomMode,
        frame: &mut Frame<'_>,
    ) -> canvas::Transform {
        self.last_page_area.set(area);
        let inner = area.inner(&Margin::uniform(6.0));
        let scroll = self.tabs.active().map_or(0.0, |tab| tab.page_scroll.get());
        let (transform, max_scroll) = canvas::Transform::for_mode(list, inner, zoom, mode, scroll);
        if let Some(tab) = self.tabs.active() {
            tab.page_max_scroll.set(max_scroll);
            tab.page_scroll.set(scroll.clamp(0.0, max_scroll));
        }
        let paper = transform.page_rect(list);
        let shadow = Rect::new(paper.x + 2.0, paper.y + 3.0, paper.width, paper.height);
        if let Some(visible) = shadow.intersection(&area) {
            let mut colour = Color::BLACK;
            colour.a = 0.16;
            frame.painter().fill_rect(visible, colour, 2.0);
        }
        transform
    }

    fn draw_page_scrollbar(&self, area: Rect, frame: &mut Frame<'_>) {
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let max = tab.page_max_scroll.get();
        if max <= 0.5 || area.height <= 32.0 {
            return;
        }
        let scroll = tab.page_scroll.get().clamp(0.0, max);
        let track_h = (area.height - 12.0).max(1.0);
        let total = area.height + max;
        let thumb_h = (track_h * (area.height / total)).clamp(28.0, track_h);
        let thumb_y = area.y + 6.0 + (scroll / max) * (track_h - thumb_h);
        let palette = self.palette();
        let mut track_col = palette.text_muted;
        track_col.a = 0.08;
        frame.painter().fill_rect(
            Rect::new(area.right() - 8.0, area.y + 6.0, 4.0, track_h),
            track_col,
            2.0,
        );
        let mut thumb_col = palette.text_muted;
        thumb_col.a = 0.42;
        frame.painter().fill_rect(
            Rect::new(area.right() - 8.0, thumb_y, 4.0, thumb_h),
            thumb_col,
            2.0,
        );
    }

    fn extract_accessible_page_text(list: &irondocuments::engine::DisplayList) -> String {
        const MAX_BYTES: usize = 16 * 1024;
        let mut out = String::new();
        let mut last_y: Option<f64> = None;
        for op in &list.ops {
            if let irondocuments::engine::RenderOp::Text { text, y, .. } = op {
                let piece = text.trim();
                if piece.is_empty() {
                    continue;
                }
                if !out.is_empty() {
                    let newline = last_y.is_some_and(|prev| (prev - *y).abs() > 3.5);
                    out.push(if newline { '\n' } else { ' ' });
                }
                if out.len() + piece.len() > MAX_BYTES {
                    out.push('…');
                    break;
                }
                out.push_str(piece);
                last_y = Some(*y);
            }
        }
        out
    }

    fn register_page_canvas(
        area: Rect,
        page: usize,
        page_count: usize,
        list: &irondocuments::engine::DisplayList,
        frame: &mut Frame<'_>,
    ) {
        let page_text = Self::extract_accessible_page_text(list);
        let words = page_text.split_whitespace().count();
        let summary = if words == 0 {
            format!("Page {page} of {page_count}, graphic content")
        } else {
            format!("Page {page} of {page_count}, {words} words")
        };
        let mut node = UiNode::new("DocumentCanvas", SemanticRole::Canvas)
            .with_id("page_canvas")
            .with_label(format!("Document page {page} of {page_count}"))
            .with_bounds(area.into())
            .with_property("page", serde_json::json!(page))
            .with_property("page_count", serde_json::json!(page_count))
            .with_property("ops", serde_json::json!(list.ops.len()));
        if !page_text.is_empty() {
            node = node.with_accessibility(dewey::ontology::Accessibility {
                description: Some(summary),
                value_text: Some(page_text),
                live: Some("polite".into()),
                ..Default::default()
            });
        }
        frame.register_widget(node);
    }

    fn view_page_editing(
        &self,
        session: &Session,
        list: &irondocuments::engine::DisplayList,
        transform: canvas::Transform,
        area: Rect,
        frame: &mut Frame<'_>,
    ) {
        let Some(page) = area.intersection(&transform.page_rect(list)) else {
            return;
        };
        let is_source = session.typesetting_source().is_some();
        let edit_regions = session.edit_regions();
        let regions = edit_regions.iter().filter_map(|region| {
            let [left, bottom, right, top] = region.bounds;
            let a = transform.point(left, top);
            let b = transform.point(right, bottom);
            let rect = Rect::new(a.x, a.y, b.x - a.x, b.y - a.y);
            rect.intersection(&area).map(|rect| {
                (
                    rect,
                    InlineTarget {
                        section: region.section,
                        block: Some(region.block),
                    },
                )
            })
        });
        self.layout_inline_rows(&edit_regions, list, transform, area, frame, false);
        self.inline_rows_page.set(session.page());
        if self.inline_active() {
            self.draw_inline_caret(list, transform, area, frame, false);
        }
        let mut buttons = self.buttons.borrow_mut();
        if is_source {
            buttons.push((
                page,
                Msg::EditInline(InlineTarget {
                    section: 0,
                    block: Some(0),
                }),
            ));
        } else if edit_regions.is_empty()
            && session
                .editable_blocks(self.prose_section())
                .is_some_and(|blocks| blocks.is_empty())
        {
            buttons.push((
                page,
                Msg::EditInline(InlineTarget {
                    section: self.prose_section(),
                    block: None,
                }),
            ));
        } else {
            buttons.extend(regions.map(|(rect, target)| (rect, Msg::EditInline(target))));
            buttons.extend(self.inline_rows.borrow().iter().filter_map(|row| {
                row.area
                    .intersection(&area)
                    .map(|visible| (visible, Msg::EditInline(row.target)))
            }));
        }
    }

    fn view_source_toolbar(
        &self,
        area: Rect,
        format: irondocuments::detect::Format,
        frame: &mut Frame<'_>,
    ) -> f32 {
        let extension = format.extensions()[0];
        let mut used = 0.0;
        for (index, (label, id, message)) in [
            ("Edit source".into(), "edit_source", Msg::EditSource),
            ("Preview PDF".into(), "preview_source", Msg::PreviewSource),
            (
                format!("Export .{extension}"),
                "export_source",
                Msg::Export(extension.into()),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let x = area.x + index as f32 * 112.0;
            if x + 104.0 <= area.right() {
                self.button(
                    &label,
                    id,
                    message,
                    Rect::new(x, area.y, 104.0, 28.0),
                    frame,
                );
                used = x + 104.0 - area.x;
            }
        }
        used
    }

    /// The outline's own controls, shown only where they apply.
    fn view_outline_actions(&self, area: Rect, frame: &mut Frame<'_>) {
        if let Some(format) = self.session().and_then(Session::typesetting_source) {
            self.view_source_toolbar(area, format, frame);
            return;
        }
        let palette = self.palette();
        let columns = Layout::new(
            Direction::Horizontal,
            [
                Constraint::Length(120.0),
                Constraint::Length(120.0),
                Constraint::Length(120.0),
                Constraint::Length(120.0),
                Constraint::Fill(1.0),
            ],
        )
        .split(area);

        if self
            .session()
            .is_some_and(|session| session.workbook().is_none() && !session.is_pdf())
        {
            self.button(
                "Edit text",
                "edit_block",
                Msg::EditBlock(false),
                columns[0],
                frame,
            );
            self.button(
                "Add paragraph",
                "add_paragraph",
                Msg::EditBlock(true),
                columns[1],
                frame,
            );
            self.button(
                "Delete block",
                "delete_block",
                Msg::DeleteSelected,
                columns[2],
                frame,
            );
        }
        self.button(
            "Export .md",
            "export_markdown",
            Msg::Export("markdown".into()),
            columns[3],
            frame,
        );

        let selection = match self.selected_entry() {
            Some((_, entry)) => match entry.child {
                Some(place) => match (place.kind, place.index, place.column) {
                    (irondocuments::adf::oplog::ChildKind::ListItem, Some(item), _) => {
                        format!("  list item {} selected", item + 1)
                    }
                    (irondocuments::adf::oplog::ChildKind::TableCell, Some(row), Some(col)) => {
                        format!("  table R{}C{} selected", row + 1, col + 1)
                    }
                    (irondocuments::adf::oplog::ChildKind::TableRow, Some(row), _) => {
                        format!("  table row {} selected", row + 1)
                    }
                    _ => format!("  block {} selected", entry.block_index),
                },
                None => format!("  block {} selected", entry.block_index),
            },
            None => "  select a block to edit it".to_string(),
        };
        Label::new(selection)
            .agent_id("outline_selection")
            .fg(palette.text_muted)
            .text_size(BODY_TEXT)
            .render(columns[4], frame);
    }

    fn view_outline(&self, area: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        let Some(session) = self.session() else {
            return;
        };
        let preview = area.width >= 720.0;
        let outline_width = if preview {
            area.width * 0.56
        } else {
            area.width
        };
        let toolbar = Rect::new(area.x, area.y, area.width, 36.0);
        self.view_outline_actions(toolbar, frame);
        let mut body = Rect::new(
            area.x,
            area.y + 40.0,
            area.width,
            (area.height - 40.0).max(0.0),
        );
        let section = self.prose_section();
        if session.section_count() > 1 {
            let name = if session.is_presentation() {
                "Slide"
            } else {
                "Section"
            };
            let info = format!("{name} {} of {}", section + 1, session.section_count());
            Label::new(info)
                .fg(palette.text)
                .render(Rect::new(body.x + 40.0, body.y, 144.0, 28.0), frame);
            if section > 0 {
                self.button(
                    "‹",
                    "prev_section",
                    Msg::SelectSection(section - 1),
                    Rect::new(body.x, body.y, 32.0, 28.0),
                    frame,
                );
            }
            if (section as usize + 1) < session.section_count() {
                self.button(
                    "›",
                    "next_section",
                    Msg::SelectSection(section + 1),
                    Rect::new(body.x + 184.0, body.y, 32.0, 28.0),
                    frame,
                );
            }
            body.y += 36.0;
            body.height = (body.height - 36.0).max(0.0);
        }
        if preview {
            self.view_page(
                Rect::new(
                    body.x + outline_width + 12.0,
                    body.y,
                    body.width - outline_width - 12.0,
                    body.height,
                ),
                frame,
            );
        }
        let area = Rect::new(body.x, body.y, outline_width, body.height);

        // Recorded so a click can be turned into a selection, the same way the
        // toolbar buttons are.
        *self.outline_rect.borrow_mut() = area;

        let entries = self.outline_entries(section);
        frame.painter().fill_rect(area, palette.panel, 0.0);
        let first = self
            .tabs
            .active()
            .map_or(0, |tab| tab.outline_scroll)
            .min(entries.len().saturating_sub(1));
        let selected = self.selected();
        for (line, (index, entry)) in entries.into_iter().enumerate().skip(first).enumerate() {
            let y = area.y + line as f32 * OUTLINE_ROW_HEIGHT;
            if y + OUTLINE_ROW_HEIGHT > area.bottom() {
                break;
            }
            let row = Rect::new(area.x, y, area.width, OUTLINE_ROW_HEIGHT);
            let background = if selected == Some(index) {
                palette.selection
            } else {
                palette.panel
            };
            self.chip(
                "",
                "outline",
                Msg::SelectBlock(index),
                row,
                background,
                palette.text,
                frame,
            );
            // Attribution in the outline, because "who wrote this" is the
            // question a document edited by agents raises constantly.
            let text = match session.attribution(entry.id) {
                Some((who, true, _)) => format!("[{who}] {}", entry.text),
                _ => entry.text,
            };
            let indent = 4.0 + entry.depth.min(6) as f32 * OUTLINE_INDENT;
            let width = (area.width - indent - 4.0).max(0.0);
            let text = fit_title(frame.painter(), &text, width);
            Label::new(text)
                .fg(if entry.heading {
                    palette.text
                } else {
                    palette.text_muted
                })
                .text_size(BODY_TEXT)
                .render(Rect::new(area.x + indent, y + 3.0, width, 18.0), frame);
        }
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

        if self.session().is_some_and(Session::is_notebook) {
            let capacity = (rows[2].height / 30.0) as usize;
            for (i, hit) in self.hits.iter().take(capacity).enumerate() {
                self.button(
                    &truncate(&hit.text, 80),
                    "note_search_hit",
                    Msg::NotePage(hit.section),
                    Rect::new(rows[2].x, rows[2].y + i as f32 * 30.0, rows[2].width, 28.0),
                    frame,
                );
            }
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
            'h' => Some(Msg::Run("doc_replace")),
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
fn export_bytes(session: &Session, to: &str) -> std::result::Result<Vec<u8>, String> {
    if to == "pdf"
        && let Some(original) = session.original_pdf()
    {
        return Ok(original.to_vec());
    }
    match to {
        "xlsx" => session.export_xlsx(),
        "ods" => session.export_ods(),
        "docx" => session.export_docx(),
        "pptx" => session.export_pptx(),
        "odt" => session.export_odt(),
        "odp" => session.export_odp(),
        "pdf" => session.export_pdf(),
        _ => session.export(to).map(String::into_bytes),
    }
    .map_err(|why| format!("Could not export: {why}"))
}

fn write_export(path: &Path, bytes: &[u8]) -> std::result::Result<String, String> {
    irondocuments::file_io::write_atomic(path, bytes)
        .map(|()| format!("Exported {}.", path.display()))
        .map_err(|why| format!("Could not write {}: {why}", path.display()))
}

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

    // Edits are made as this device's replica, kept in the local state folder
    // the CLI and MCP server use. With none, refuse to start rather than edit as
    // replica 0, which would collide with every other device's edits.
    match irondocuments::replica::local().and_then(session::set_local_replica) {
        Ok(()) => {}
        Err(error) => {
            eprintln!("irondoc-reader: cannot choose this device's replica id: {error}");
            std::process::exit(2);
        }
    }

    let mut app = App::new();
    // Driven runs answer their own dialogs and leave the person's recovery
    // store alone.
    let automated = std::env::args().any(|arg| arg == "--automation");
    if automated {
        let dialogs = desktop_automation::QueuedDialogs::default();
        app.dialogs = Box::new(dialogs.clone());
        app.automation = Some(desktop_automation::Automation::from_stdin(dialogs));
    }
    match Backend::start() {
        Ok(backend) => app.backend = Some(backend),
        Err(error) => app.status = format!("Background backend unavailable: {error}"),
    }
    if !automated {
        match RecoveryStore::user_default() {
            Ok(store) => app.recovery = Some(store),
            Err(error) => app.status = format!("Recovery unavailable: {error}"),
        }
    }
    usage::start();
    app.open_paths(&paths_from_arguments(std::env::args().skip(1)));

    let result = desktop_host::run(app);
    usage::stop();
    result
}

/// Opt-out usage telemetry: the reader's launch (`session.start`) and a few
/// top-level actions (open, save, export, search) by name, with a format id
/// from a fixed list where there is one. Never a path, a file name, a query
/// or any content. Desktop only: this binary is the desktop shell, and the
/// Android, iOS and web builds of the reader do not link the engine's
/// `telemetry` feature. Off under IRONDOCUMENTS_NO_TELEMETRY=1,
/// IRONDOCUMENTS_OFFLINE=1, DO_NOT_TRACK=1 or CI; see the README.
mod usage {
    use irondocuments::telemetry::{self, EventType, Severity, Span, Surface, otlp};

    pub fn start() {
        telemetry::start(Surface::Reader, env!("CARGO_PKG_VERSION"));
    }

    /// `action` is always a literal from this file. `format` is kept only if
    /// it is one of the engine's format ids.
    pub fn feature(action: &'static str, format: Option<&str>, ok: Option<bool>) {
        if !telemetry::enabled() {
            return;
        }
        let mut span = Span::new(EventType::FeatureUsed, action);
        if let Some(format) = format.and_then(otlp::format_id) {
            span = span.str("format", format);
        }
        if let Some(ok) = ok {
            span = span
                .severity(if ok { Severity::Info } else { Severity::Warn })
                .str("outcome", if ok { "success" } else { "failure" });
        }
        telemetry::record(span);
    }

    pub fn stop() {
        telemetry::shutdown(telemetry::CLI_EXIT_BUDGET);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dewey::event::{KeyEventKind, KeyModifiers};
    use session::ACTOR_USER;

    #[test]
    fn the_export_dialog_names_what_docx_cannot_hold_and_writes_nothing() {
        let session = Session::open_with_hint(
            b"Intro

---

Outro
"
            .to_vec(),
            Some("a.md"),
        )
        .unwrap();
        let why = export_bytes(&session, "docx").unwrap_err();
        assert!(why.contains("dividers") && why.contains("refused"), "{why}");
        // Formats that can hold it still export.
        assert!(export_bytes(&session, "markdown").is_ok());
        assert!(export_bytes(&session, "html").is_ok());
    }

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
            reopened
                .session()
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
    fn desktop_compacts_into_a_sibling_and_says_when_there_is_nothing_to_do() {
        let directory =
            std::env::temp_dir().join(format!("irondoc-desktop-compact-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();

        let mut app = App::new();
        let _ = app.update(Msg::CompactHistory);
        assert!(
            app.status.starts_with("Compaction refused"),
            "{}",
            app.status
        );

        let write = |name: &str, edits: usize| {
            let mut seed = Session::create("document").unwrap();
            for index in 0..edits {
                seed.insert_block(
                    ACTOR_USER,
                    None,
                    irondocuments::doc::Block::paragraph(format!("Line {index}.")),
                )
                .unwrap();
            }
            let path = directory.join(name);
            std::fs::write(&path, seed.prepare_save().unwrap().bytes).unwrap();
            path
        };
        let short = write("short.adf", 1);
        let long = write("long.adf", irondocuments::compaction::DEFAULT_KEEP_LAST + 5);

        app.open_path(short.to_str().unwrap());
        let _ = app.update(Msg::CompactHistory);
        assert!(
            app.status.starts_with("Nothing to compact"),
            "{}",
            app.status
        );
        assert!(!directory.join("short.compacted.adf").exists());

        app.open_path(long.to_str().unwrap());
        let before = std::fs::read(&long).unwrap();
        let _ = app.update(Msg::CompactHistory);
        assert!(app.status.starts_with("Compacted copy"), "{}", app.status);
        assert!(directory.join("long.compacted.adf").exists());
        assert_eq!(std::fs::read(&long).unwrap(), before);
        assert!(app.session().is_some());

        // Create-only: a second run refuses instead of overwriting.
        let _ = app.update(Msg::CompactHistory);
        assert!(
            app.status.starts_with("Compaction refused"),
            "{}",
            app.status
        );
        std::fs::remove_dir_all(&directory).unwrap();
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
        assert_eq!(app.handle_event(Event::Mouse(click)), Some(Msg::CloseMenu));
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
    fn notes_and_slides_are_available_workspaces() {
        let mut app = App::new();
        let _ = app.update(Msg::ShowWorkspace(Workspace::Notes));
        assert_eq!(app.workspace, Workspace::Notes);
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
        let directory =
            std::env::temp_dir().join(format!("irondoc-g1-{name}-{}", std::process::id()));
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
        assert!(
            app.session()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("First tab edit.")
        );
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

    /// An imported file has no target the person chose: Save asks, a taken
    /// name is refused in words, and the chosen file is kept for later saves.
    #[test]
    fn saving_an_imported_file_asks_where_and_names_a_taken_file() {
        let directory = scratch("import-save");
        let source = directory.join("report.md");
        std::fs::write(&source, "# Title\n").unwrap();
        let sibling = directory.join("report.adf");
        std::fs::write(&sibling, b"someone else's").unwrap();
        let chosen = directory.join("mine.adf");
        let dialogs = Scripted {
            saves: vec![None, Some(sibling.clone()), Some(chosen.clone())],
            ..Scripted::default()
        };
        let mut app = App::with_dialogs(Box::new(dialogs));
        app.open_path(&source.to_string_lossy());
        type_into_active(&mut app, "Added.");

        let _ = app.update(Msg::Save);
        assert_eq!(app.status, "Save cancelled.");
        let _ = app.update(Msg::Save);
        assert!(
            app.status.contains("report.adf already exists"),
            "{}",
            app.status
        );
        assert_eq!(std::fs::read(&sibling).unwrap(), b"someone else's");
        assert!(app.tabs.active().unwrap().is_dirty());
        let _ = app.update(Msg::Save);
        assert!(app.status.starts_with("Saved"), "{}", app.status);
        type_into_active(&mut app, "More.");
        let _ = app.update(Msg::Save);
        assert!(
            app.status.starts_with("Saved"),
            "no dialog is left to answer: {}",
            app.status
        );
        assert!(chosen.exists());
        assert_eq!(std::fs::read_to_string(&source).unwrap(), "# Title\n");
        let _ = std::fs::remove_dir_all(directory);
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
            .insert_block(
                ACTOR_USER,
                None,
                irondocuments::doc::Block::paragraph("Shared."),
            )
            .unwrap();
        let reader_bytes = session.save().unwrap();
        let editor =
            irondocuments::editing::Editor::open(&reader_bytes, Some("shared.adf")).unwrap();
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
            (ctrl(KeyCode::Char('h')), Msg::Run("doc_replace")),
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
        assert_eq!(
            app.handle_event(chord(KeyCode::Char('s'), KeyModifiers::NONE)),
            None
        );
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

        assert_eq!(
            app.handle_event(ctrl(KeyCode::Char('k'))),
            Some(Msg::OpenPalette)
        );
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
    use session::ACTOR_USER;

    const WIDTH: f32 = 1400.0;
    const HEIGHT: f32 = 800.0;

    #[test]
    fn compact_window_keeps_menus_commands_and_open_tabs_reachable() {
        let mut window = Window::sized(
            App::with_dialogs(Box::new(Scripted::default())),
            420.0,
            272.0,
        );
        for (menu, id) in MENUS {
            let control = window.rect_of(&Msg::OpenMenu(menu));
            assert_eq!(window.hits.hit_test(centre(control)), Some(id));
        }
        let new_file = window.rect_of(&Msg::New("document"));
        assert!(new_file.bottom() <= 272.0 - chrome::STATUS_HEIGHT);
        let slides = window.rect_of(&Msg::Run("ws_slides"));
        assert!(slides.bottom() <= 272.0 - chrome::STATUS_HEIGHT);
        window.click(Msg::OpenMenu("View"));
        let themes = window.rect_of(&Msg::Run("choose_color_theme"));
        assert!(themes.right() <= 420.0 && themes.bottom() <= 272.0);
        window.press(KeyCode::Esc, KeyModifiers::empty());
        window.click(Msg::OpenPalette);
        for _ in 0..6 {
            window.press(KeyCode::Down, KeyModifiers::empty());
        }
        let selected = window.app.command_palette.as_ref().unwrap().selected;
        let result = window.rect_of(&Msg::PaletteRun(selected));
        assert!(result.x >= 0.0 && result.right() <= 420.0 && result.bottom() <= 272.0);
        window.press(KeyCode::Esc, KeyModifiers::empty());

        for _ in 0..8 {
            window.app.update(Msg::New("document"));
        }
        window.draw();
        let active = window.app.tabs.active_index().unwrap();
        let tab = window.rect_of(&Msg::ActivateTab(active));
        assert!(tab.right() <= 420.0);
        let strip = chrome::shell(window.backend.area(), false).tabs;
        let layout = chrome::TabLayout::new(strip, window.app.tabs.len(), active, TAB_IDS.len());
        let previous = layout.first - 1;
        let arrow = window.rect_of(&Msg::ActivateTab(previous));
        assert_eq!(window.hits.hit_test(centre(arrow)), Some("tabs_earlier"));
        window.click_at(centre(arrow));
        assert_eq!(window.app.tabs.active_index(), Some(previous));
        assert!(window.rect_of(&Msg::CloseTabAt(previous)).right() <= 420.0);
    }

    #[test]
    fn start_screen_creates_a_file_for_the_selected_workspace() {
        let mut window = window();
        assert!(window.drawn_exactly("No files open"));
        window.click(Msg::Run("ws_spreadsheets"));
        assert!(window.drawn_exactly("New spreadsheet"));
        window.click(Msg::New("spreadsheet"));
        assert!(window.app.session().unwrap().workbook().is_some());
    }

    #[test]
    fn document_toolbar_turns_pages_and_returns_to_fit_zoom() {
        let mut window = window();
        let text = "wide ".repeat(2000);
        window
            .app
            .open_session(Session::open_with_hint(text.into_bytes(), Some("story.md")).unwrap());
        window.draw();
        assert!(matches!(
            window.app.session().unwrap().display_list_view().unwrap(),
            std::borrow::Cow::Borrowed(_)
        ));
        let count = window.app.session().unwrap().page_count();
        assert!(window.drawn_exactly(&format!("1 / {count}")));
        window.click(Msg::NextPage);
        assert_eq!(window.app.session().unwrap().page(), 2);
        window.click(Msg::ZoomIn);
        assert!(window.app.session().unwrap().zoom() > 1.0);
        // A zoomed page offers a reset back to the default, fit width.
        window.click(Msg::FitWidth);
        assert_eq!(window.app.session().unwrap().zoom(), 1.0);
        assert_eq!(
            window.app.session().unwrap().zoom_mode(),
            canvas::ZoomMode::FitWidth
        );
        // At fit width the same button switches to fit page, and back.
        window.click(Msg::FitPage);
        assert_eq!(
            window.app.session().unwrap().zoom_mode(),
            canvas::ZoomMode::FitPage
        );
        window.click(Msg::FitWidth);
        assert_eq!(
            window.app.session().unwrap().zoom_mode(),
            canvas::ZoomMode::FitWidth
        );
        window.click(Msg::PreviousPage);
        assert_eq!(window.app.session().unwrap().page(), 1);
    }

    #[test]
    fn documents_open_at_fit_width_and_the_wheel_scrolls_then_turns_pages() {
        let mut window = window();
        let text = "wide ".repeat(2000);
        window
            .app
            .open_session(Session::open_with_hint(text.into_bytes(), Some("story.md")).unwrap());
        window.draw();
        let session = window.app.session().unwrap();
        assert_eq!(session.zoom_mode(), canvas::ZoomMode::FitWidth);
        assert!(window.drawn_exactly("Fit width"));
        let max = window.app.tabs.active().unwrap().page_max_scroll.get();
        assert!(
            max > 0.0,
            "a portrait page at fit width is taller than the window"
        );

        let content = chrome::shell(window.app.last_area.get(), window.app.inspector_open).content;
        let inside = centre(content);
        window.mouse(MouseEventKind::Move, inside);
        let wheel = |window: &mut Window, delta_y: f32| {
            window.mouse(
                MouseEventKind::Scroll {
                    delta_x: 0.0,
                    delta_y,
                },
                inside,
            );
            window.draw();
        };
        wheel(&mut window, -1.0);
        let scrolled = window.app.tabs.active().unwrap().page_scroll.get();
        assert!(scrolled > 0.0, "wheel down scrolls the page");
        assert_eq!(window.app.session().unwrap().page(), 1);
        // Scroll to the bottom, then one more notch turns to the next page top.
        for _ in 0..200 {
            wheel(&mut window, -1.0);
            if window.app.session().unwrap().page() == 2 {
                break;
            }
        }
        assert_eq!(window.app.session().unwrap().page(), 2);
        assert_eq!(window.app.tabs.active().unwrap().page_scroll.get(), 0.0);
        // Wheel up at the top goes back to the bottom of the previous page.
        wheel(&mut window, 1.0);
        assert_eq!(window.app.session().unwrap().page(), 1);
        let tab = window.app.tabs.active().unwrap();
        assert_eq!(tab.page_scroll.get(), tab.page_max_scroll.get());
    }

    #[test]
    fn clicking_the_page_edits_the_chosen_block_in_place() {
        let mut window = window();
        window.app.open_session(
            Session::open_with_hint(
                b"# Title\n\nRepeated.\n\nRepeated.\n".to_vec(),
                Some("story.md"),
            )
            .unwrap(),
        );
        window.draw();
        let target = InlineTarget {
            section: 0,
            block: Some(2),
        };
        let hit = window
            .app
            .buttons
            .borrow()
            .iter()
            .find(|(_, message)| *message == Msg::EditInline(target))
            .unwrap()
            .0;

        window.click_at(centre(hit));
        assert_eq!(window.app.draft.as_ref().unwrap().inline, Some(target));
        window.press(KeyCode::End, KeyModifiers::empty());
        window.type_text(" Edited.");
        window.type_text(" More.");
        assert!(!window.drawn_exactly("Apply"));
        let export = window.app.session().unwrap().export("markdown").unwrap();
        assert!(export.contains("Repeated.\n\nRepeated. Edited. More."));
        assert!(window.app.draft.is_some());
        window.press(KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert!(
            !window
                .app
                .session()
                .unwrap()
                .export("markdown")
                .unwrap()
                .contains("Edited.")
        );
    }

    #[test]
    fn clicking_and_typing_follow_the_painted_text() {
        let mut window = window();
        window.app.open_session(
            Session::open_with_hint(b"WWWWiiii\n".to_vec(), Some("story.md")).unwrap(),
        );
        window.draw();

        let Some(RenderOp::Text { position, size, .. }) =
            window.backend.find_text("WWWWiiii").first().copied()
        else {
            panic!("paragraph was not painted");
        };
        let click = Position::new(position.x + size * 0.6 * 4.0, position.y + size * 0.5);
        window.click_at(click);
        assert_eq!(window.app.draft.as_ref().unwrap().base_caret().1.offset, 4);
        window.type_text("X");
        assert!(
            window
                .app
                .session()
                .unwrap()
                .export("markdown")
                .unwrap()
                .contains("WWWWXiiii")
        );

        let Some(RenderOp::Text { position, size, .. }) =
            window.backend.find_text("WWWWXiiii").first().copied()
        else {
            panic!("edited paragraph was not painted");
        };
        let expected_x = position.x + size * 0.6 * 5.0;
        assert!(window.backend.ops().iter().any(|op| matches!(
            op,
            RenderOp::FillRect { rect, color, .. }
                if *color == window.app.palette().accent
                    && rect.width <= 1.5
                    && (rect.x - expected_x).abs() < 0.1
                    && rect.y <= position.y + size * 0.5
                    && rect.bottom() >= position.y + size * 0.5
        )));
    }

    #[test]
    fn a_click_on_a_wrapped_line_edits_that_occurrence() {
        let mut window = window();
        let text = vec!["wide"; 64].join(" ");
        window.app.open_session(
            Session::open_with_hint(text.as_bytes().to_vec(), Some("story.md")).unwrap(),
        );
        window.draw();

        let lines = window.backend.find_text("wide wide");
        let [
            RenderOp::Text {
                text: first_line, ..
            },
            RenderOp::Text { position, size, .. },
            ..,
        ] = lines.as_slice()
        else {
            panic!("expected at least two rendered lines");
        };
        let first_end = first_line.len();
        let offset = first_end + 1 + "wide".len();
        let click = Position::new(position.x + size * 0.6 * 4.0, position.y + size * 0.5);
        window.click_at(click);
        assert_eq!(
            window.app.draft.as_ref().unwrap().base_caret().1.offset,
            offset
        );
        window.press(KeyCode::Up, KeyModifiers::empty());
        assert_eq!(window.app.draft.as_ref().unwrap().base_caret().1.offset, 4);
        window.press(KeyCode::Down, KeyModifiers::empty());
        assert_eq!(
            window.app.draft.as_ref().unwrap().base_caret().1.offset,
            offset
        );
        window.press(KeyCode::Home, KeyModifiers::empty());
        assert_eq!(
            window.app.draft.as_ref().unwrap().base_caret().1.offset,
            first_end + 1
        );
        window.press(KeyCode::Left, KeyModifiers::empty());
        assert_eq!(
            window.app.draft.as_ref().unwrap().base_caret().1.offset,
            first_end
        );
        window.press(KeyCode::Right, KeyModifiers::empty());
        assert_eq!(
            window.app.draft.as_ref().unwrap().base_caret().1.offset,
            first_end + 1
        );
        for _ in 0.."wide".len() {
            window.press(KeyCode::Right, KeyModifiers::empty());
        }
        window.type_text("X");
        let mut expected = text;
        expected.insert(offset, 'X');
        assert!(
            window
                .app
                .session()
                .unwrap()
                .export("markdown")
                .unwrap()
                .contains(&expected)
        );
    }

    #[test]
    fn vertical_arrows_keep_the_column_through_shorter_paragraphs() {
        let mut window = window();
        window.app.open_session(
            Session::open_with_hint(b"WWWWWWWW\n\nHi\n\nWWWWWWWW".to_vec(), Some("story.md"))
                .unwrap(),
        );
        window.draw();
        let Some(RenderOp::Text { position, size, .. }) =
            window.backend.find_text("WWWWWWWW").first().copied()
        else {
            panic!("first paragraph was not painted");
        };
        let click = Position::new(position.x + size * 0.6 * 6.0, position.y + size * 0.5);
        window.click_at(click);
        window.press(KeyCode::Down, KeyModifiers::empty());
        let draft = window.app.draft.as_ref().unwrap();
        assert_eq!(draft.inline.unwrap().block, Some(1));
        assert_eq!(draft.base_caret().1.offset, 2);
        window.press(KeyCode::Down, KeyModifiers::empty());
        let draft = window.app.draft.as_ref().unwrap();
        assert_eq!(draft.inline.unwrap().block, Some(2));
        assert_eq!(draft.base_caret().1.offset, 6);
        window.type_text("X");
        let export = window.app.session().unwrap().export("markdown").unwrap();
        assert!(export.contains("Hi\n\nWWWWWWXWW"));
    }

    #[test]
    fn vertical_arrows_continue_into_the_neighboring_page() {
        let mut window = window();
        let text = "wide ".repeat(2000);
        window
            .app
            .open_session(Session::open_with_hint(text.into_bytes(), Some("story.md")).unwrap());
        // Fit page shows the whole page, so its last line is on screen to click.
        window.draw();
        window.click(Msg::FitPage);
        window.draw();
        assert!(window.app.session().unwrap().page_count() > 1);
        let Some(RenderOp::Text { position, size, .. }) =
            window.backend.find_text("wide wide").last().copied()
        else {
            panic!("first page was not painted");
        };
        let click = Position::new(position.x + size * 0.15, position.y + size * 0.5);
        window.click_at(click);
        let first_offset = window.app.draft.as_ref().unwrap().base_caret().1.offset;
        window.press(KeyCode::Down, KeyModifiers::empty());
        window.send(Event::Tick);
        assert_eq!(window.app.session().unwrap().page(), 2);
        assert!(window.app.draft.as_ref().unwrap().base_caret().1.offset > first_offset);
        window.press(KeyCode::Up, KeyModifiers::empty());
        window.send(Event::Tick);
        assert_eq!(window.app.session().unwrap().page(), 1);
        assert_eq!(
            window.app.draft.as_ref().unwrap().base_caret().1.offset,
            first_offset
        );
        window.press(KeyCode::End, KeyModifiers::empty());
        window.press(KeyCode::Right, KeyModifiers::empty());
        window.send(Event::Tick);
        assert_eq!(window.app.session().unwrap().page(), 2);
        window.press(KeyCode::Left, KeyModifiers::empty());
        window.send(Event::Tick);
        assert_eq!(window.app.session().unwrap().page(), 1);
    }

    #[test]
    fn the_keyboard_can_select_every_palette_command_and_keep_it_in_view() {
        let mut window = Window::sized(App::new(), 900.0, 600.0);
        window.press(KeyCode::Char('k'), KeyModifiers::CONTROL);
        let entries = palette::entries();
        assert!(entries.len() > PALETTE_ROWS);
        let search = window
            .nodes
            .iter()
            .find(|node| node.agent_id.as_deref() == Some("palette_query"))
            .unwrap();
        assert_eq!(search.role, SemanticRole::Input);
        assert_eq!(search.label.as_deref(), Some("Search commands"));
        for (index, entry) in entries.iter().enumerate() {
            assert_eq!(window.app.command_palette.as_ref().unwrap().selected, index);
            let rect = window.rect_of(&Msg::PaletteRun(index));
            assert!(rect.height > 0.0 && rect.bottom() <= 600.0, "{entry:?}");
            let id = format!("palette_{index}");
            let selected = window
                .nodes
                .iter()
                .find(|node| node.agent_id.as_deref() == Some(&id))
                .unwrap();
            assert_eq!(selected.role, SemanticRole::Action);
            assert_eq!(selected.label.as_deref(), Some(entry.label.as_str()));
            assert_eq!(selected.accessibility.selected, Some(true));
            let enter = Event::Key(KeyEvent {
                code: KeyCode::Enter,
                modifiers: KeyModifiers::empty(),
                kind: dewey::event::KeyEventKind::Press,
            });
            assert_eq!(
                window.app.handle_event(enter),
                Some(Msg::PaletteRun(index)),
                "{entry:?}"
            );
            window.press(KeyCode::Down, KeyModifiers::empty());
        }
        assert_eq!(window.app.command_palette.as_ref().unwrap().selected, 0);
        window.press(KeyCode::Esc, KeyModifiers::empty());
        assert!(window.app.command_palette.is_none());
    }

    #[test]
    fn reduced_motion_keeps_the_editing_caret_visible() {
        let mut window = window();
        window.press(KeyCode::Char('k'), KeyModifiers::CONTROL);
        window.type_text("reduce_motion");
        window.press(KeyCode::Enter, KeyModifiers::empty());
        window.app.caret_blink_started =
            std::time::Instant::now() - std::time::Duration::from_millis(600);
        assert!(window.app.reduced_motion);
        assert!(window.app.caret_visible());
    }

    #[test]
    fn the_inline_caret_blinks_and_shows_again_after_input() {
        use std::time::{Duration, Instant};
        let mut window = window();
        window.app.open_session(
            Session::open_with_hint(b"A paragraph.".to_vec(), Some("story.md")).unwrap(),
        );
        window.draw();
        window.click(Msg::EditPageText);
        let caret_drawn = |window: &Window| {
            window.backend.ops().iter().any(|op| {
                matches!(
                    op, RenderOp::FillRect { rect, color, .. }
                        if rect.width == 1.5 && *color == window.app.palette().accent
                )
            })
        };
        assert!(caret_drawn(&window));
        window.app.caret_blink_started = Instant::now() - Duration::from_millis(600);
        window.draw();
        assert!(!caret_drawn(&window));
        window.app.caret_blink_started = Instant::now() - Duration::from_millis(1100);
        window.draw();
        assert!(caret_drawn(&window));
        window.app.caret_blink_started = Instant::now() - Duration::from_millis(600);
        window.press(KeyCode::Left, KeyModifiers::empty());
        assert!(caret_drawn(&window));
    }

    #[test]
    fn the_theme_picker_offers_the_rodeo_and_office_palettes() {
        let mut window = window();
        window.app.update(Msg::Run("choose_color_theme"));
        window.draw();
        assert_eq!(Mode::choices().count(), 20);
        for theme in Mode::choices() {
            assert!(
                window.drawn_exactly(theme.name()),
                "missing {}",
                theme.name()
            );
        }
        window.click(Msg::ChooseTheme(Mode::HighContrastDark));
        assert_eq!(window.app.palette().window, Color::hex("#000000"));
        assert_eq!(window.app.palette().focus_ring, Color::hex("#ffe600"));
        window.app.update(Msg::Run("choose_color_theme"));
        window.draw();
        let tokyo = Mode::choices()
            .find(|theme| theme.name() == "Tokyo Night")
            .unwrap();
        window.click(Msg::ChooseTheme(tokyo));
        assert_eq!(window.app.palette().window, Color::hex("#1a1b26"));
        assert_eq!(window.app.palette().accent, Color::hex("#7aa2f7"));
    }

    #[test]
    fn view_options_show_pagination_margins_and_page_size_on_request() {
        let mut window = window();
        window.app.open_session(
            Session::open_with_hint(b"A paragraph.".to_vec(), Some("story.md")).unwrap(),
        );
        window.draw();
        assert!(!window.drawn_exactly("Page 1 of 1"));
        assert!(!window.drawn_exactly("Page size"));

        for id in [
            "toggle_page_numbers",
            "toggle_margin_guides",
            "toggle_document_details",
        ] {
            window.app.update(Msg::Run(id));
        }
        window.draw();
        assert!(window.drawn_exactly("Page 1 of 1"));
        assert!(window.drawn_exactly("Page size"));
        assert!(window.drawn("612.0 × 792.0 pt"));
        assert!(window.backend.ops().iter().any(|op| matches!(
            op, RenderOp::StrokeRect { color, .. } if color.a == 0.42
        )));
    }

    #[test]
    fn direct_typing_paints_before_the_worker_finishes() {
        use std::{sync::mpsc, time::Duration};

        let mut window = window();
        window.app.update(Msg::New("document"));
        window.app.open_session(
            Session::open_with_hint(
                b"First paragraph.\n\nSecond paragraph.".to_vec(),
                Some("story.md"),
            )
            .unwrap(),
        );
        window.app.backend = Some(Backend::start().unwrap());
        window.app.inspector_open = true;
        window.draw();
        let toolbar = window.rect_of(&Msg::EditPageText);
        let shell = chrome::shell(window.backend.area(), true);
        let chrome_labels = |window: &Window| {
            window
                .backend
                .ops()
                .iter()
                .filter_map(|op| match op {
                    RenderOp::Text { position, text, .. }
                        if position.y < toolbar.bottom() + 8.0
                            || position.y >= shell.status.y
                            || position.x >= shell.inspector.x =>
                    {
                        Some((text.clone(), *position))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let (started, waiting) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        assert!(
            window
                .app
                .submit_tab(0, Activity::LiveEdit, None, move |_, _| {
                    started.send(()).unwrap();
                    blocked.recv_timeout(Duration::from_secs(10)).unwrap();
                    Ok(String::new())
                })
        );
        waiting.recv_timeout(Duration::from_secs(10)).unwrap();

        window.click(Msg::EditInline(InlineTarget {
            section: 0,
            block: Some(0),
        }));
        window.press(KeyCode::End, KeyModifiers::empty());
        let chrome_before = chrome_labels(&window);
        window.type_text(" Live.");
        window.type_text(" Buffered.");
        let busy = window.app.tabs.active().unwrap().is_busy();
        let visible = window.drawn_exactly("First paragraph. Live. Buffered.");
        let surrounding = window.drawn_exactly("Second paragraph.");
        let old = window.drawn_exactly("First paragraph.");
        let next_paragraph_y = |window: &Window| {
            window
                .backend
                .find_text("Second paragraph.")
                .into_iter()
                .find_map(|op| match op {
                    RenderOp::Text { position, .. } => Some(position.y),
                    _ => None,
                })
        };
        let before_wrap = next_paragraph_y(&window);
        window.type_text(&(" wrapping test".repeat(24) + " tail marker."));
        let wrapped = window.drawn("tail marker.")
            && next_paragraph_y(&window)
                .zip(before_wrap)
                .is_some_and(|(after, before)| after > before);
        let chrome_after = chrome_labels(&window);
        let toolbar_hit = window.hits.hit_test(centre(toolbar)).map(str::to_owned);
        release.send(()).unwrap();

        assert!(busy);
        assert!(visible);
        assert!(surrounding);
        assert!(!old);
        assert!(wrapped);
        assert!(chrome_before.iter().any(|(label, _)| label == "Details"));
        assert!(
            chrome_before
                .iter()
                .any(|(label, _)| label.starts_with("Page 1 of "))
        );
        assert_eq!(chrome_before, chrome_after);
        assert_eq!(toolbar_hit.as_deref(), Some("show_text_editor"));
    }

    #[test]
    fn the_source_editor_preserves_format_after_an_adf_save_and_reopen() {
        let mut window = window();
        let source = "= Original\r\n\r\nUnicode: λ\r\n";
        let session =
            Session::open_with_hint(source.as_bytes().to_vec(), Some("example.typ")).unwrap();
        window.app.open_session(session);
        assert_eq!(window.app.export_target(), "typ");
        assert_eq!(window.app.session().unwrap().export("typ").unwrap(), source);

        window.app.update(Msg::EditSource);
        window.press(KeyCode::Char('a'), KeyModifiers::CONTROL);
        window.type_text("= Edited λ");
        window.press(KeyCode::Enter, KeyModifiers::CONTROL);
        assert_eq!(
            window.app.session().unwrap().export("typ").unwrap(),
            "= Edited λ"
        );

        let snapshot = window.app.session_mut().unwrap().save().unwrap();
        let reopened = Session::open(snapshot).unwrap();
        assert_eq!(
            reopened.typesetting_source(),
            Some(irondocuments::detect::Format::Typst)
        );
        assert_eq!(reopened.export("typ").unwrap(), "= Edited λ");
    }

    #[test]
    fn pdf_canvas_tools_keep_highlights_notes_and_original_bytes_after_save() {
        use desktop_pdf::Tool;
        use irondocuments::pdf_overlay::Annotation;

        let original = include_bytes!("../../../../demos/sample.pdf").as_slice();
        let mut w = window();
        w.app
            .open_session(Session::open(original.to_vec()).unwrap());
        w.draw();
        assert!(w.app.session().unwrap().is_pdf());
        w.click(Msg::PdfTool(Some(Tool::Highlight)));
        let visible = w.app.pdf_overlay.canvas.get().unwrap().visible;
        let point = |x, y| {
            Position::new(
                visible.x + visible.width * x,
                visible.y + visible.height * y,
            )
        };
        w.mouse(MouseEventKind::Click(MouseButton::Left), point(0.22, 0.24));
        w.mouse(MouseEventKind::Move, point(0.60, 0.28));
        w.mouse(
            MouseEventKind::Release(MouseButton::Left),
            point(0.60, 0.28),
        );
        w.click(Msg::PdfTool(Some(Tool::Note)));
        w.mouse(MouseEventKind::Click(MouseButton::Left), point(0.73, 0.34));
        w.type_text("Check this paragraph.");
        w.press(KeyCode::Enter, KeyModifiers::CONTROL);
        let session = w.app.session_mut().unwrap();
        let annotations = session.log().pdf_annotations();
        assert!(matches!(
            annotations[0].annotation,
            Annotation::Highlight { page: 1, .. }
        ));
        assert!(
            matches!(&annotations[1].annotation, Annotation::Note { page: 1, text, .. } if text == "Check this paragraph.")
        );
        let revision = irondocuments::command::revision(session.log());
        let saved = session.save().unwrap();
        let reopened = Session::open(saved.clone()).unwrap();
        assert_eq!(reopened.original_pdf(), Some(original));
        assert_eq!(reopened.log().pdf_annotations(), annotations);
        assert_eq!(irondocuments::command::revision(reopened.log()), revision);
        let editor = irondocuments::editing::Editor::open(&saved, None).unwrap();
        assert_eq!(
            editor.state()["pdf_annotations"],
            serde_json::json!(annotations)
        );
        let mut reader = Some(reopened);
        let inspected = irondoc_reader::actions::execute(
            &mut reader,
            "get_pdf_annotations",
            &serde_json::json!({}),
        );
        assert_eq!(inspected["revision"], editor.state()["revision"]);
        assert_eq!(
            inspected["pdf_annotations"],
            editor.state()["pdf_annotations"]
        );
        w.app.open_session(reader.unwrap());
        w.draw();
        w.click(Msg::PdfSelect(annotations[1].id));
        assert!(w.app.draft.is_some());
        w.press(KeyCode::Esc, KeyModifiers::empty());
        w.click(Msg::PdfRemove);
        assert_eq!(
            w.app.session().unwrap().log().pdf_annotations(),
            annotations[..1]
        );
    }

    #[test]
    fn keyboard_edit_in_the_grid_recalculates_and_exports_the_selected_cell() {
        let mut window = window();
        window.app.update(Msg::New("spreadsheet"));
        window.draw();
        window.press(KeyCode::Right, KeyModifiers::empty());
        window.press(KeyCode::Down, KeyModifiers::empty());
        window.type_text("=6*7");
        window.press(KeyCode::Enter, KeyModifiers::empty());

        let session = window.app.session().unwrap();
        let xlsx = session.export_xlsx().unwrap();
        let reopened = Session::open(xlsx).unwrap();
        let sheet = &reopened.workbook().unwrap().sheets[0];
        assert!(sheet.cell(0, 0).is_none());
        let cell = sheet.cell(1, 1).unwrap();
        assert_eq!(cell.value, irondocuments::sheet::Value::Number(42.0));
        assert_eq!(cell.formula.as_deref(), Some("6*7"));
    }

    #[test]
    fn editing_a_heading_preserves_structure_and_undo_restores_its_text() {
        let mut window = window();
        window.app.open_session(
            Session::open_with_hint(b"# Before\n".to_vec(), Some("sample.md")).unwrap(),
        );
        window.app.update(Msg::ShowPane(Pane::Outline));
        window.app.update(Msg::SelectBlock(0));
        window.app.update(Msg::EditBlock(false));
        window.type_text("After");
        window.press(KeyCode::Enter, KeyModifiers::CONTROL);

        let session = window.app.session().unwrap();
        assert_eq!(session.export("markdown").unwrap().trim(), "# After");
        let docx = session.export_docx().unwrap();
        let reopened = Session::open(docx).unwrap();
        let blocks = reopened.blocks();
        assert!(matches!(&blocks[0].1, Block::Heading { level: 1, .. }));
        let mut text = String::new();
        irondocuments::doc::block_text_into(&blocks[0].1, &mut text);
        assert_eq!(text.trim(), "After");
        window.press(KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(
            window
                .app
                .session()
                .unwrap()
                .export("markdown")
                .unwrap()
                .trim(),
            "# Before"
        );
    }

    #[test]
    fn the_active_tab_drives_the_workbook_and_slide_ribbons() {
        let mut window = window();
        window.app.update(Msg::New("spreadsheet"));
        window.app.update(Msg::New("presentation"));
        assert_eq!(window.app.workspace, Workspace::Slides);
        window.app.update(Msg::ActivateTab(0));
        assert_eq!(window.app.workspace, Workspace::Spreadsheets);
        window.app.update(Msg::NextTab);
        assert_eq!(window.app.workspace, Workspace::Slides);
    }

    /// The window as a person sees it: the app, and what its last frame drew.
    struct Window {
        app: App,
        hits: HitMap,
        backend: TestBackend,
        nodes: Vec<UiNode>,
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
                nodes: Vec::new(),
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
            self.nodes = frame.take_nodes();
        }

        /// One event: answered, applied, then the next frame drawn.
        fn send(&mut self, event: Event) {
            if let Some(msg) = self.app.handle_event(event) {
                let command = self.app.update(msg);
                assert!(
                    matches!(command, Command::None),
                    "an update asked for a side effect"
                );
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
            self.backend.ops().iter().any(
                |op| matches!(op, RenderOp::Text { text: drawn, .. } if drawn.as_str() == text),
            )
        }

        /// Whether a label containing `needle` starts inside `rect`.
        fn label_inside(&self, needle: &str, rect: Rect) -> bool {
            self.backend
                .find_text(needle)
                .iter()
                .any(|op| matches!(op, RenderOp::Text { position, .. } if rect.contains(*position)))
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
    fn ten_thousand_rows_scroll_under_fixed_headers_and_every_sheet_tab_is_reachable() {
        use irondocuments::sheet::{Cell, Sheet, Value, Workbook};
        let mut data = Sheet::new("Data");
        for row in 0..10_000 {
            data.set(Cell::new(row, 0, Value::Text(format!("item{row}"))));
        }
        let mut sheets = vec![data];
        sheets.extend((2..=20).map(|n| Sheet::new(format!("Tab{n}"))));
        let bytes = irondocuments::adf::write::AdfWriter::new().write_workbook(
            &Workbook {
                sheets,
                ..Default::default()
            },
            &irondocuments::doc::SemanticDoc::default(),
            "adf",
        );
        let mut w = window();
        w.app.open_session(Session::open(bytes).unwrap());
        w.draw();
        assert!(w.drawn_exactly("item0"));
        let origin = |w: &Window| w.app.tabs.active().unwrap().origin.get();
        let selected = |w: &Window| w.app.active_cell().map(|(_, row, column)| (row, column));

        // The wheel scrolls the grid and leaves the selection.
        let at = chrome::shell(w.app.last_area.get(), w.app.inspector_open).content;
        let middle = Position::new(at.x + at.width / 2.0, at.y + at.height / 2.0);
        w.mouse(MouseEventKind::Move, middle);
        w.mouse(
            MouseEventKind::Scroll {
                delta_x: 0.0,
                delta_y: -1.0,
            },
            middle,
        );
        assert_eq!(origin(&w), (3, 0));
        assert_eq!(selected(&w), Some((0, 0)));
        // `item0` stays in the formula bar, so row two stands for the rows gone.
        assert!(w.drawn_exactly("item3") && !w.drawn_exactly("item1"));
        assert!(w.drawn_exactly("A"), "the column header stays");

        // Paging reaches the last row, drawing only a window of cells.
        for _ in 0..500 {
            let _ = w.app.update(Msg::MoveCell(20, 0));
            w.draw();
        }
        assert_eq!(selected(&w), Some((10_000, 0)));
        assert!(w.drawn_exactly("item9999") && w.drawn_exactly("A"));
        assert!(
            w.app.buttons.borrow().len() < 600,
            "{}",
            w.app.buttons.borrow().len()
        );
        // One row up stays inside the window; the grid does not jump.
        let before = origin(&w);
        let _ = w.app.update(Msg::MoveCell(-1, 0));
        w.draw();
        assert_eq!(origin(&w), before);

        // Ctrl+PageDown reaches a sheet whose tab did not fit, and its tab shows.
        assert!(!w.drawn_exactly("Tab20"));
        for _ in 0..30 {
            w.send(Event::Key(KeyEvent {
                code: KeyCode::PageDown,
                modifiers: KeyModifiers::CONTROL,
                kind: KeyEventKind::Press,
            }));
        }
        assert_eq!(w.app.tabs.active().unwrap().worksheet, 19);
        assert!(w.drawn_exactly("Tab20"));
        w.send(Event::Key(KeyEvent {
            code: KeyCode::PageUp,
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Press,
        }));
        assert_eq!(w.app.tabs.active().unwrap().worksheet, 18);

        // The formula bar edits the cell it shows.
        w.click(Msg::EditCell(None));
        assert!(w.app.draft.is_some());
    }

    #[test]
    fn a_menu_title_opens_its_dropdown_and_a_second_click_closes_it() {
        let mut w = window();
        let title = w.rect_of(&Msg::OpenMenu("File"));
        assert!(
            w.label_inside("File", title),
            "the File label is drawn inside its control"
        );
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
        assert!(
            saved.exists(),
            "Save As wrote the path the dialog chose: {}",
            w.app.status
        );
        assert!(w.app.status.starts_with("Saved"), "{}", w.app.status);

        w.click(Msg::OpenMenu("File"));
        w.click(Msg::Run("open"));
        assert_eq!(
            w.app.tabs.len(),
            2,
            "Open added the chosen file: {}",
            w.app.status
        );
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
        assert!(
            !w.drawn("Save As..."),
            "entries that do not match are not drawn"
        );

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

        assert!(
            w.app.command_palette.is_none(),
            "running an entry closes the palette"
        );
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

        w.click_at(centre(chrome::rail_button(rail, 2)));
        assert_eq!(
            w.app.workspace,
            Workspace::Notes,
            "Notes is enabled and selectable"
        );
    }

    #[test]
    fn hovering_a_rail_icon_names_it_and_disabled_icons_say_why_not() {
        let mut w = window();
        let rail = chrome::shell(w.backend.area(), w.app.inspector_open).rail;

        w.move_to(centre(chrome::rail_button(rail, 1)));
        assert!(
            w.drawn_exactly("Spreadsheets"),
            "an enabled icon shows its workspace name"
        );

        w.move_to(centre(chrome::rail_button(rail, 2)));
        assert!(
            w.drawn_exactly("Notes"),
            "Notes is enabled and shows its workspace name"
        );

        w.move_to(Position::new(800.0, 400.0));
        assert!(
            !w.drawn_exactly("Spreadsheets"),
            "the tip goes when the pointer leaves"
        );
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
        assert!(
            w.drawn("Save changes to"),
            "the Save / Discard / Cancel prompt is drawn"
        );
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
        assert_eq!(
            w.app.tabs.active_index(),
            Some(0),
            "Ctrl+Tab moves on, wrapping"
        );

        w.press(KeyCode::Char('w'), ctrl);
        assert_eq!(w.app.tabs.len(), 1, "Ctrl+W closes a clean tab");

        edit_active(&mut w.app, "Dirty now.");
        w.draw();
        w.press(KeyCode::Char('w'), ctrl);
        assert_eq!(
            w.app.confirm_close,
            Some(0),
            "Ctrl+W on a dirty tab asks first"
        );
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
        assert!(
            w.filled(edit, palette.hover),
            "a hovered title is drawn in the hover colour"
        );

        w.click(Msg::OpenMenu("Edit"));
        assert!(
            w.filled(edit, palette.selection),
            "an open title keeps the selection colour"
        );
        assert!(!w.filled(edit, palette.hover));

        w.move_to(Position::new(800.0, 400.0));
        w.click_at(Position::new(800.0, 400.0));
        assert!(
            !w.filled(edit, palette.selection),
            "closing the menu clears the open state"
        );
    }

    /// The window at the smaller held size, where the ribbon collapses.
    fn small() -> Window {
        Window::sized(
            App::with_dialogs(Box::new(Scripted::default())),
            900.0,
            600.0,
        )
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
        let layout = ribbon::layout(
            w.app.workspace,
            w.app.ribbon_tab_name(),
            band,
            w.app.ribbon_scroll,
        );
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
            if w.app
                .buttons
                .borrow()
                .iter()
                .any(|(_, msg)| *msg == Msg::Run(id))
            {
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
        assert!(
            w.drawn_exactly("Proofing"),
            "the Review groups replace Home's"
        );
        assert!(!w.drawn_exactly("Clipboard"));
        assert!(
            w.app
                .buttons
                .borrow()
                .iter()
                .any(|(_, msg)| *msg == Msg::Run("doc_accept"))
        );
    }

    #[test]
    fn a_collapsed_ribbon_is_its_tabs_and_a_tab_opens_its_groups_as_a_drop_down() {
        let mut w = small();
        assert!(!w.app.ribbon_expanded(), "900 by 600 collapses the ribbon");
        assert!(
            !w.drawn_exactly("Clipboard"),
            "no group band while collapsed"
        );
        assert!(w.drawn_exactly("Home"), "the tab row is still drawn");

        w.click(Msg::RibbonTab(0));
        assert!(
            w.drawn_exactly("Clipboard"),
            "the active tab opens its groups"
        );
        w.click(Msg::RibbonTab(0));
        assert!(
            !w.drawn_exactly("Clipboard"),
            "clicking the open tab closes its groups"
        );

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
        assert!(
            w.drawn_exactly("Clipboard"),
            "a pinned ribbon is open at any size"
        );
    }

    #[test]
    fn the_group_band_scrolls_so_every_group_is_reachable() {
        let mut w = small();
        w.click(Msg::RibbonTab(0));
        let before = w
            .app
            .buttons
            .borrow()
            .iter()
            .any(|(_, msg)| *msg == Msg::Run("delete_block"));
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
        let region = actions::execute(
            &mut slot,
            "get_cell_region",
            &serde_json::json!({"rows": 1, "columns": 1}),
        );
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
                "scope": {"scope": "cells", "range": "A1"},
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
        let listed = w
            .app
            .run_for_person("list_proposals", &serde_json::json!({}));
        assert!(
            listed["proposals"].as_array().unwrap().is_empty(),
            "{listed}"
        );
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
    fn the_proposals_panel_lists_an_agent_edit_and_its_buttons_decide_it() {
        let mut w = window();
        new_spreadsheet(&mut w);
        type_a1(&mut w);
        agent_proposes_bold(&mut w);
        w.click(Msg::SidePanel(SidePanel::Proposals));
        assert!(w.drawn("waiting for review"));
        assert!(w.drawn("Bold the label"));
        let listed = w
            .app
            .run_for_person("list_proposals", &serde_json::json!({}));
        let id: irondocuments::id::NodeId =
            serde_json::from_value(listed["proposals"][0]["id"].clone()).unwrap();
        assert!(a1_style(&mut w).is_null(), "a proposal changes no content");
        assert!(!w.drawn("Cell look changes"));
        w.click(Msg::SelectProposal(id));
        assert!(
            w.drawn("Cell look changes"),
            "the preview opens under the proposal"
        );
        w.click(Msg::SelectProposal(id));
        assert!(!w.drawn("Cell look changes"), "a second click closes it");
        w.click(Msg::Decide(id, true));
        assert_eq!(w.app.status, "The proposal is accepted.");
        assert_eq!(a1_style(&mut w)["font"]["bold"], true);
        // The history panel now lists the accepted edit.
        w.click(Msg::SidePanel(SidePanel::History));
        assert!(w.drawn("Edit by"));
    }

    #[test]
    fn a_proposal_the_preview_cannot_itemize_is_named_and_a_stale_one_can_be_rejected() {
        let mut w = window();
        new_spreadsheet(&mut w);
        type_a1(&mut w);
        let propose = |w: &mut Window, commands: serde_json::Value| -> irondocuments::id::NodeId {
            let base = w.app.base_revision().unwrap();
            let mut slot = w.app.tabs.active_mut().unwrap().take_session();
            let made = actions::execute(
                &mut slot,
                "propose_transaction",
                &serde_json::json!({"base_revision": base, "commands": commands}),
            );
            w.app.tabs.active_mut().unwrap().put_session(slot);
            serde_json::from_value(made["proposal"]["id"].clone())
                .unwrap_or_else(|_| panic!("{made}"))
        };
        let id = propose(
            &mut w,
            serde_json::json!([
                {"command": "add_sheet", "name": "Extra"},
                {"command": "rename_sheet", "sheet": 0, "name": "Main"},
                {"command": "merge_cells", "sheet": 0, "range": "A2:B2"},
                {"command": "structural_edit", "sheet": 0,
                 "edit": {"axis": "column", "delete": true, "at": 2, "count": 1}},
            ]),
        );
        w.click(Msg::SidePanel(SidePanel::Proposals));
        w.click(Msg::SelectProposal(id));
        for line in [
            "Add sheet Extra",
            "Rename sheet",
            "Merge A2:B2",
            "Delete 1 column(s) at C",
        ] {
            assert!(w.drawn(line), "{line} is not shown");
        }
        assert!(!w.drawn("No visible change."));

        // The document moves on, so the proposal goes stale.
        let _ = w.app.update(Msg::Ribbon("cell_bold"));
        w.draw();
        assert!(w.drawn("stale"));
        assert!(
            w.app
                .buttons
                .borrow()
                .iter()
                .all(|(_, msg)| *msg != Msg::Decide(id, true))
        );
        w.click(Msg::Decide(id, false));
        assert_eq!(w.app.status, "The proposal is rejected.");
    }

    /// A deck on screen with one new text box picked.
    fn deck_with_a_box() -> Window {
        let mut w = window();
        w.app.open_path(&format!(
            "{}/../../tests/cross_surface/deck.pptx",
            env!("CARGO_MANIFEST_DIR")
        ));
        w.draw();
        let _ = w.app.update(Msg::Ribbon("slide_text_box"));
        w.draw();
        w
    }

    fn boxes(w: &Window) -> Vec<irondocuments::doc::Frame> {
        w.app.slide_frames().map_or_else(Vec::new, |(_, frames)| {
            frames.into_iter().map(|(_, frame)| frame).collect()
        })
    }

    fn place(frame: &irondocuments::doc::Frame) -> [f64; 4] {
        [frame.x, frame.y, frame.width, frame.height]
    }

    fn press(w: &mut Window, event: Event) {
        if let Some(message) = w.app.route_event(event) {
            let _ = w.app.update(message);
        }
        w.draw();
    }

    fn key(w: &mut Window, code: KeyCode, modifiers: KeyModifiers) {
        press(
            w,
            Event::Key(KeyEvent {
                code,
                modifiers,
                kind: dewey::event::KeyEventKind::Press,
            }),
        );
    }

    fn drag(w: &mut Window, control: Msg, dx: f32, dy: f32) {
        let rect = w
            .app
            .buttons
            .borrow()
            .iter()
            .find(|(_, msg)| *msg == control)
            .unwrap()
            .0;
        let from = Position::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
        let to = Position::new(from.x + dx, from.y + dy);
        for (kind, position) in [
            (
                dewey::event::MouseEventKind::Click(dewey::event::MouseButton::Left),
                from,
            ),
            (dewey::event::MouseEventKind::Move, to),
            (
                dewey::event::MouseEventKind::Release(dewey::event::MouseButton::Left),
                to,
            ),
        ] {
            press(
                w,
                Event::Mouse(dewey::event::MouseEvent {
                    kind,
                    position,
                    modifiers: KeyModifiers::empty(),
                }),
            );
        }
    }

    #[test]
    fn a_text_box_is_added_moved_by_the_arrows_and_each_step_undoes() {
        let mut w = deck_with_a_box();
        assert_eq!(boxes(&w).len(), 1, "{}", w.app.status);
        let start = place(&boxes(&w)[0]);
        assert!(w.drawn("Text"));
        key(&mut w, KeyCode::Right, KeyModifiers::empty());
        key(&mut w, KeyCode::Down, KeyModifiers::SHIFT);
        let after = place(&boxes(&w)[0]);
        assert_eq!(
            after,
            [start[0] + 8.0, start[1], start[2], start[3] + 8.0],
            "{}",
            w.app.status
        );
        let _ = w.app.update(Msg::Undo);
        assert_eq!(
            place(&boxes(&w)[0])[3],
            start[3],
            "one undo takes back one step"
        );
        let _ = w.app.update(Msg::Undo);
        assert_eq!(place(&boxes(&w)[0]), start);
        key(&mut w, KeyCode::Delete, KeyModifiers::empty());
        assert!(boxes(&w).is_empty(), "{}", w.app.status);
        let _ = w.app.update(Msg::Undo);
        assert_eq!(boxes(&w).len(), 1);
    }

    #[test]
    fn dragging_a_frame_moves_it_and_dragging_its_corner_resizes_it() {
        let mut w = deck_with_a_box();
        let start = place(&boxes(&w)[0]);
        let scale = f64::from(w.app.page_transform.get().unwrap().scale);
        drag(&mut w, Msg::PickFrame(0), 40.0, 20.0);
        let moved = place(&boxes(&w)[0]);
        assert!(
            (moved[0] - start[0] - 40.0 / scale).abs() < 0.5,
            "{moved:?} from {start:?}"
        );
        assert!(
            (moved[1] - start[1] - 20.0 / scale).abs() < 0.5,
            "{moved:?}"
        );
        assert_eq!(&moved[2..], &start[2..]);
        drag(&mut w, Msg::SizeFrame(0), 30.0, 0.0);
        let sized = place(&boxes(&w)[0]);
        assert_eq!(&sized[..2], &moved[..2]);
        assert!(
            (sized[2] - moved[2] - 30.0 / scale).abs() < 0.5,
            "{sized:?}"
        );
        // A press without movement picks and changes nothing.
        let revision = w.app.base_revision();
        drag(&mut w, Msg::PickFrame(0), 0.0, 0.0);
        assert_eq!(w.app.base_revision(), revision);
    }

    #[test]
    fn a_text_box_takes_typed_words_and_typed_geometry() {
        let mut w = deck_with_a_box();
        key(&mut w, KeyCode::Enter, KeyModifiers::empty());
        assert!(w.drawn("Text box"), "{}", w.app.status);
        let _ = w.app.update(Msg::DraftText("Words in the box".into()));
        let _ = w.app.update(Msg::CommitDraft);
        w.draw();
        let mut words = String::new();
        irondocuments::doc::block_text_into(&boxes(&w)[0].blocks[0], &mut words);
        assert_eq!(words.trim(), "Words in the box", "{}", w.app.status);
        let _ = w.app.update(Msg::Ribbon("slide_arrange"));
        w.draw();
        assert!(w.drawn("Left, top, width, height"), "{}", w.app.status);
        for _ in 0..60 {
            key(&mut w, KeyCode::Backspace, KeyModifiers::empty());
        }
        let _ = w.app.update(Msg::DraftText("10, 20, 300, 40".into()));
        let _ = w.app.update(Msg::CommitDraft);
        assert_eq!(
            place(&boxes(&w)[0]),
            [10.0, 20.0, 300.0, 40.0],
            "{}",
            w.app.status
        );
    }

    #[test]
    fn the_slides_tab_lists_a_deck_and_a_click_shows_that_slide() {
        let mut w = window();
        let path = format!(
            "{}/../../tests/cross_surface/deck.pptx",
            env!("CARGO_MANIFEST_DIR")
        );
        w.app.open_path(&path);
        w.draw();
        w.click(Msg::SidePanel(SidePanel::Slides));
        assert!(w.drawn("Quarterly Review"));
        assert!(w.drawn("Outlook"));
        assert!(w.drawn("has speaker notes"));
        // Slide 2 is not on screen, so its body text is only here as a thumbnail.
        assert!(w.drawn("Growth expected to continue"));
        w.click(Msg::GoToSlide(2));
        assert_eq!(w.app.session().unwrap().page(), 2);
        assert_eq!(w.app.status, "Slide 2.");
    }

    #[test]
    fn slide_buttons_add_move_and_delete_and_undo_reverts_each() {
        let mut w = window();
        let path = format!(
            "{}/../../tests/cross_surface/deck.pptx",
            env!("CARGO_MANIFEST_DIR")
        );
        w.app.open_path(&path);
        w.draw();
        let titles = |w: &Window| -> Vec<String> {
            w.app
                .session()
                .unwrap()
                .slides()
                .into_iter()
                .map(|slide| slide.title.unwrap_or_default())
                .collect()
        };
        assert_eq!(titles(&w), ["Quarterly Review", "Outlook"]);
        w.app.update(Msg::Ribbon("slide_move_down"));
        assert_eq!(titles(&w), ["Outlook", "Quarterly Review"]);
        assert_eq!(
            w.app.session().unwrap().page(),
            2,
            "the view follows the slide"
        );
        w.app.update(Msg::Ribbon("slide_new"));
        assert_eq!(w.app.session().unwrap().slides().len(), 3);
        assert_eq!(w.app.session().unwrap().page(), 3);
        w.draw();
        w.app.update(Msg::Ribbon("slide_delete"));
        assert_eq!(titles(&w), ["Outlook", "Quarterly Review"]);
        w.app.update(Msg::Undo);
        assert_eq!(
            w.app.session().unwrap().slides().len(),
            3,
            "undo brings the slide back"
        );
        w.app.update(Msg::Ribbon("slide_move_up"));
        assert!(w.app.status.starts_with("Moved slide"), "{}", w.app.status);
    }

    #[test]
    fn the_slides_tab_edits_notes_and_title_as_one_undo_step_each() {
        let mut w = window();
        let path = format!(
            "{}/../../tests/cross_surface/deck.pptx",
            env!("CARGO_MANIFEST_DIR")
        );
        w.app.open_path(&path);
        w.draw();
        w.click(Msg::SidePanel(SidePanel::Slides));
        assert!(w.drawn("Edit notes"));
        assert!(w.drawn("Edit title"));
        w.click(Msg::EditSlide(true));
        assert!(w.app.draft.is_some(), "a notes draft is open");
        w.type_text("X");
        w.press(KeyCode::Enter, KeyModifiers::CONTROL);
        let slides = w.app.session().unwrap().slides();
        assert!(slides[0].notes.contains('X'), "{:?}", slides[0].notes);
        w.click(Msg::EditSlide(false));
        w.type_text("!");
        w.press(KeyCode::Enter, KeyModifiers::empty());
        let slides = w.app.session().unwrap().slides();
        assert!(
            slides[0].title.as_deref().unwrap().ends_with('!'),
            "{:?}",
            slides[0].title
        );
        w.app.update(Msg::Undo);
        assert_eq!(
            w.app.session().unwrap().slides()[0].title.as_deref(),
            Some("Quarterly Review")
        );
        assert!(
            w.app.session().unwrap().slides()[0].notes.contains('X'),
            "undo reverts only the title"
        );
    }

    #[test]
    fn the_slide_show_fills_the_window_and_the_keys_run_it() {
        let mut w = window();
        let path = format!(
            "{}/../../tests/cross_surface/deck.pptx",
            env!("CARGO_MANIFEST_DIR")
        );
        w.app.open_path(&path);
        w.draw();
        w.press(KeyCode::F(5), KeyModifiers::empty());
        assert!(w.app.presenting);
        w.draw();
        assert!(w.drawn("Quarterly Review"));
        assert!(!w.drawn("Slides"), "no chrome while presenting");
        assert!(!w.drawn("Speaker notes"));
        w.press(KeyCode::Right, KeyModifiers::empty());
        assert_eq!(w.app.session().unwrap().page(), 2);
        w.draw();
        assert!(w.drawn("Outlook"));
        assert!(
            !w.drawn("lambda tolerance"),
            "notes are never shown to the audience"
        );
        w.press(KeyCode::Left, KeyModifiers::empty());
        assert_eq!(w.app.session().unwrap().page(), 1);
        w.press(KeyCode::Esc, KeyModifiers::empty());
        assert!(!w.app.presenting);
        w.press(KeyCode::Right, KeyModifiers::empty());
        w.press(KeyCode::F(5), KeyModifiers::SHIFT);
        assert!(w.app.presenting);
        assert_eq!(
            w.app.session().unwrap().page(),
            2,
            "Shift+F5 starts at the current slide"
        );
        w.press(KeyCode::Esc, KeyModifiers::empty());
        w.app.update(Msg::Ribbon("slide_from_start"));
        assert_eq!(
            w.app.session().unwrap().page(),
            1,
            "From beginning starts at slide 1"
        );
    }

    #[test]
    fn history_warns_of_later_edits_and_the_wheel_scrolls_the_panel() {
        let mut w = window();
        new_spreadsheet(&mut w);
        type_a1(&mut w);
        w.press(KeyCode::Up, KeyModifiers::empty());
        w.type_text("2");
        w.press(KeyCode::Enter, KeyModifiers::empty());
        w.click(Msg::SidePanel(SidePanel::History));
        assert!(
            w.drawn("applied; 1 later edit"),
            "the first write to A1 is built on"
        );

        let inspector = chrome::shell(w.app.last_area.get(), w.app.inspector_open).inspector;
        let inside = centre(inspector);
        w.mouse(MouseEventKind::Move, inside);
        w.mouse(
            MouseEventKind::Scroll {
                delta_x: 0.0,
                delta_y: -1.0,
            },
            inside,
        );
        assert_eq!(w.app.side_scroll, 1, "wheel down moves one row");
        for _ in 0..5 {
            w.mouse(
                MouseEventKind::Scroll {
                    delta_x: 0.0,
                    delta_y: -1.0,
                },
                inside,
            );
        }
        let rows = irondocuments::history::items(w.app.session().unwrap().log()).len();
        assert_eq!(w.app.side_scroll, rows - 1, "it stops at the last row");
        // The timeline lists one entry for every recorded transaction.
        let transactions = w
            .app
            .session()
            .unwrap()
            .log()
            .ops()
            .filter(|op| {
                matches!(
                    op.change,
                    irondocuments::adf::oplog::Change::Transaction { .. }
                )
            })
            .count();
        assert_eq!(rows, transactions);
        w.app.side_scroll = 0;
        w.draw();
        let listed = w
            .backend
            .ops()
            .iter()
            .filter(|op| matches!(op, RenderOp::Text { text, .. } if text.starts_with("Edit by ")))
            .count();
        assert_eq!(listed, rows);
        w.app.side_scroll = rows - 1;
        w.mouse(
            MouseEventKind::Scroll {
                delta_x: 0.0,
                delta_y: 1.0,
            },
            inside,
        );
        assert_eq!(w.app.side_scroll, rows - 2);
    }

    #[test]
    fn details_and_get_cell_author_name_who_last_wrote_the_cell() {
        let mut w = window();
        new_spreadsheet(&mut w);
        assert!(w.drawn("not recorded"), "an untouched cell has no author");
        type_a1(&mut w);
        w.press(KeyCode::Up, KeyModifiers::empty());
        w.draw();
        assert!(w.drawn("Last changed by"));
        assert!(w.drawn_exactly("you"));
        let read = w.app.run_for_person(
            "get_cell_author",
            &serde_json::json!({"sheet":0,"row":0,"column":0}),
        );
        assert_eq!(read["known"], true, "{read}");
        assert_eq!(read["by_agent"], false);
        // Inserting a row moves A1, so the old address can no longer be trusted.
        w.app.update(Msg::Ribbon("cell_insert_row"));
        let read = w.app.run_for_person(
            "get_cell_author",
            &serde_json::json!({"sheet":0,"row":0,"column":0}),
        );
        assert_eq!(read["known"], false, "{read}");
        let refused = w.app.run_for_person(
            "get_cell_author",
            &serde_json::json!({"sheet":9,"row":0,"column":0}),
        );
        assert!(refused["error"].is_string(), "{refused}");
    }

    #[test]
    fn the_outline_nests_headings_scrolls_and_a_click_shows_that_page() {
        let mut markdown = String::from(
            "# Top\n\nintro\n\n### Skipped level\n\ndeep text\n\n## Second\n\n# Next\n\n",
        );
        for n in 0..120 {
            markdown.push_str(&format!("Paragraph number {n}.\n\n"));
        }
        markdown.push_str("# Far heading\n");
        let session = Session::open_with_hint(markdown.into_bytes(), Some("long.md")).unwrap();
        let blocks = session.editable_blocks(0).unwrap();
        let depths: Vec<(usize, bool)> = outline_rows(blocks.iter().map(|(_, block)| block))
            .iter()
            .take(6)
            .map(|row| (row.0, row.1))
            .collect();
        assert_eq!(
            depths,
            [
                (0, true),
                (1, false),
                (1, true),
                (2, false),
                (1, true),
                (0, true)
            ]
        );

        let mut w = window();
        w.app.open_session(session);
        w.app.update(Msg::ShowPane(Pane::Outline));
        w.draw();
        let last = blocks.len() - 1;
        // The preview draws the same words; the outline's copy is the leftmost.
        let x_of = |w: &Window, text: &str| {
            let x = w
                .backend
                .find_text(text)
                .iter()
                .filter_map(|op| match op {
                    RenderOp::Text { position, .. } => Some(position.x),
                    _ => None,
                })
                .fold(f32::INFINITY, f32::min);
            assert!(x.is_finite(), "{text} is not drawn");
            x
        };
        assert!(x_of(&w, "Skipped level") > x_of(&w, "Second") - 1.0);
        assert!(x_of(&w, "deep text") > x_of(&w, "Skipped level"));

        let inside = centre(*w.app.outline_rect.borrow());
        w.mouse(MouseEventKind::Move, inside);
        for _ in 0..60 {
            w.mouse(
                MouseEventKind::Scroll {
                    delta_x: 0.0,
                    delta_y: -1.0,
                },
                inside,
            );
        }
        assert_eq!(
            w.app.tabs.active().unwrap().outline_scroll,
            last,
            "scrolling stops at the last block"
        );
        w.draw();
        w.click(Msg::SelectBlock(last));
        assert_eq!(
            w.app.selected(),
            Some(last),
            "a scrolled row selects its own block"
        );
        let page = w.app.session().unwrap().page();
        assert!(
            page > 1,
            "the preview turned to the block's page, not page {page}"
        );
        w.app.update(Msg::OutlineScroll(isize::MIN));
        w.draw();
        w.click(Msg::SelectBlock(0));
        assert_eq!(w.app.session().unwrap().page(), 1);
    }

    #[test]
    fn automation_clicks_like_a_person_and_reports_what_happened() {
        let mut w = window();
        let path = format!(
            "{}/../../tests/cross_surface/deck.pptx",
            env!("CARGO_MANIFEST_DIR")
        );
        w.app.open_path(&path);
        w.draw();
        let ask = |w: &mut Window, request: serde_json::Value| {
            let (body, command) = w.app.automate(&request);
            assert!(matches!(command, Command::None), "{body}");
            w.draw();
            body
        };
        let controls = ask(&mut w, serde_json::json!({"op":"controls"}));
        assert!(
            controls["controls"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["control"] == "SidePanel(Slides)"),
            "{controls}"
        );
        let clicked = ask(
            &mut w,
            serde_json::json!({"op":"click","control":"SidePanel(Slides)"}),
        );
        assert_eq!(clicked["sent"], "SidePanel(Slides)", "{clicked}");
        assert_eq!(
            ask(&mut w, serde_json::json!({"op":"state"}))["side_panel"],
            "Slides"
        );
        ask(&mut w, serde_json::json!({"op":"key","key":"F5"}));
        assert_eq!(
            ask(&mut w, serde_json::json!({"op":"state"}))["presenting"],
            true
        );
        ask(&mut w, serde_json::json!({"op":"key","key":"Esc"}));
        let missing = ask(
            &mut w,
            serde_json::json!({"op":"click","control":"Nothing"}),
        );
        assert!(
            missing["error"].as_str().unwrap().contains("no control"),
            "{missing}"
        );
        let text = ask(&mut w, serde_json::json!({"op":"text"}));
        assert!(
            text["text"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["text"] == "Slides"),
            "{text}"
        );
        let ontology = ask(&mut w, serde_json::json!({"op":"ontology"}));
        assert!(
            ontology["operations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| o["operation"] == "slide_new"
                    && o["workspace"] == "Slides"
                    && o["controls"][0] == "Run(\"slide_new\")"),
            "{ontology}"
        );
        let met = ask(
            &mut w,
            serde_json::json!({"op":"wait","expect":{"side_panel":"Slides"}}),
        );
        assert!(met.get("error").is_none(), "{met}");
        let unmet = ask(
            &mut w,
            serde_json::json!({"op":"wait","status":"no such status"}),
        );
        assert_eq!(unmet["error"], "wait not met", "{unmet}");
        let events = ask(&mut w, serde_json::json!({"op":"events"}));
        assert!(
            events["events"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["source"] == "automation"),
            "{events}"
        );
        let read = ask(
            &mut w,
            serde_json::json!({"op":"action","action":"get_slides"}),
        );
        assert_eq!(
            read["result"]["slides"].as_array().unwrap().len(),
            2,
            "{read}"
        );
        assert!(matches!(
            w.app.automate(&serde_json::json!({"op":"quit"})).1,
            Command::Quit
        ));
    }

    /// Click every enabled control of a fresh window and require that something
    /// changes. The exceptions are controls that are already where they lead.
    #[test]
    fn every_enabled_control_does_something_when_clicked() {
        let directory = scratch("sweep");
        for file in ["", "report.docx", "book.xlsx", "deck.pptx"] {
            // A copy, afresh for each click: Save writes beside the file.
            let open = || {
                let mut w = window();
                if !file.is_empty() {
                    let copy = directory.join(RecoveryStore::new_id());
                    std::fs::create_dir_all(&copy).unwrap();
                    let fixture =
                        format!("{}/../../tests/fixtures/{file}", env!("CARGO_MANIFEST_DIR"));
                    std::fs::copy(fixture, copy.join(file)).unwrap();
                    w.app.open_path(&copy.join(file).to_string_lossy());
                }
                w.draw();
                w
            };
            // The temporary directory differs per window, so it is not compared.
            let seen = |w: &Window| {
                let mut state = w.app.automation_state();
                state.as_object_mut().unwrap().remove("status");
                let status = if w.app.status.contains("sweep") {
                    ""
                } else {
                    w.app.status.as_str()
                };
                format!("{state} {status} {:?}", w.app.buttons.borrow())
            };
            let controls = open().app.automate(&serde_json::json!({"op":"controls"})).0["controls"]
                .as_array()
                .unwrap()
                .clone();
            assert!(controls.len() > 30, "{file}: {}", controls.len());
            // The file dialog is cancelled here; the rest are already selected,
            // already at their limit, or have no document to act on.
            let mut idle = vec![
                "Run(\"open\")",
                "OpenDialog",
                "RibbonTab(0)",
                "RibbonScroll(-360.0)",
                "SidePanel(Details)",
                "ActivateTab(0)",
                "FitPage",
                "SelectSheet(0)",
                "SelectCell(0, 0)",
            ];
            if file.is_empty() {
                idle.extend(["Run(\"undo\")", "Run(\"redo\")"]);
            }
            for control in controls.iter().filter(|control| control["enabled"] == true) {
                let name = control["control"].as_str().unwrap();
                let mut w = open();
                let before = seen(&w);
                let (body, _) = w
                    .app
                    .automate(&serde_json::json!({"op":"click","control":name}));
                assert!(body.get("error").is_none(), "{file} {name}: {body}");
                w.draw();
                assert!(
                    !w.app.status.contains("not wired"),
                    "{file} {name}: {}",
                    w.app.status
                );
                assert!(
                    idle.contains(&name) || seen(&w) != before,
                    "{file}: {name} does nothing"
                );
            }
        }
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn disabled_controls_draw_no_placeholder_mark() {
        let mut w = window();
        new_document(&mut w);
        assert!(!w.drawn("(?)"));
    }

    #[test]
    fn the_agent_tab_counts_waiting_proposals_and_actions() {
        let mut w = window();
        new_spreadsheet(&mut w);
        type_a1(&mut w);
        agent_proposes_bold(&mut w);
        w.click(Msg::SidePanel(SidePanel::Agent));
        assert!(w.drawn("Agent actions"));
        assert!(w.drawn_exactly("1"), "one proposal is waiting");
        assert!(w.drawn("Planned, not built"));
        let first = crate::actions::ACTIONS[0];
        let last = *crate::actions::ACTIONS.last().unwrap();
        assert!(w.drawn_exactly(first));
        assert!(!w.drawn_exactly(last), "the list is longer than the panel");
        w.app.update(Msg::SideScroll(isize::MAX));
        w.draw();
        assert!(w.drawn_exactly(last), "scrolling reaches the last action");
    }

    #[test]
    fn rejecting_in_the_panel_leaves_the_document_unchanged() {
        let mut w = window();
        new_spreadsheet(&mut w);
        type_a1(&mut w);
        agent_proposes_bold(&mut w);
        w.click(Msg::SidePanel(SidePanel::Proposals));
        let listed = w
            .app
            .run_for_person("list_proposals", &serde_json::json!({}));
        let id: irondocuments::id::NodeId =
            serde_json::from_value(listed["proposals"][0]["id"].clone()).unwrap();
        w.click(Msg::Decide(id, false));
        assert_eq!(w.app.status, "The proposal is rejected.");
        assert!(a1_style(&mut w).is_null());
        assert!(w.drawn("rejected"));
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
    fn scrolling_past_the_end_of_the_ribbon_is_undone_by_one_click_back() {
        let mut w = window();
        new_spreadsheet(&mut w);
        for _ in 0..30 {
            w.click(Msg::RibbonScroll(ribbon::SCROLL_STEP));
        }
        let end = w.app.ribbon_scroll;
        assert!(end > 0.0, "the Home tab overflows");
        w.click(Msg::RibbonScroll(ribbon::SCROLL_STEP));
        assert_eq!(w.app.ribbon_scroll, end);
        w.click(Msg::RibbonScroll(-ribbon::SCROLL_STEP));
        assert!(w.app.ribbon_scroll < end);
    }

    #[test]
    fn cell_borders_are_painted_after_every_cell_fill() {
        let mut w = window();
        new_spreadsheet(&mut w);
        reveal(&mut w, "cell_border_all");
        w.click(Msg::Run("cell_border_all"));
        let cells: Vec<Rect> = w
            .app
            .buttons
            .borrow()
            .iter()
            .filter(|(_, msg)| matches!(msg, Msg::SelectCell(..)))
            .map(|(rect, _)| *rect)
            .collect();
        let ops = w.backend.ops();
        let last_fill = ops
            .iter()
            .rposition(|op| matches!(op, RenderOp::FillRect { rect, .. } if cells.contains(rect)))
            .expect("cells are filled");
        let a1 = cells[0];
        let right_edge = ops
            .iter()
            .rposition(|op| matches!(op, RenderOp::Line { from, to, .. }
                if from.x == a1.right() && to.x == a1.right() && from.y == a1.y && to.y == a1.bottom()))
            .expect("A1's right border is drawn");
        assert!(right_edge > last_fill, "{right_edge} then {last_fill}");
    }

    #[test]
    fn the_grid_draws_a_number_in_its_format_and_the_cell_keeps_the_number() {
        let mut w = window();
        new_spreadsheet(&mut w);
        let base = w.app.base_revision().unwrap();
        w.app.run_for_person(
            "execute_transaction",
            &serde_json::json!({"base_revision": base, "commands": [
                {"command": "set_cell", "sheet": 0,
                 "cell": {"row": 0, "column": 0, "value": {"type": "number", "value": 0.25}}}]}),
        );
        reveal(&mut w, "cell_num_percent");
        w.click(Msg::Run("cell_num_percent"));
        assert!(w.drawn_exactly("25%"), "{}", w.app.status);
        let book = w.app.session().unwrap().workbook().unwrap();
        let cell = book.sheets[0].cell(0, 0).unwrap();
        assert_eq!(cell.value, irondocuments::sheet::Value::Number(0.25));
    }

    #[test]
    fn the_number_format_buttons_write_the_active_cell_as_the_person() {
        let mut w = window();
        new_spreadsheet(&mut w);
        reveal(&mut w, "cell_num_percent");
        w.click(Msg::Run("cell_num_percent"));
        assert!(!w.app.status.contains("error"), "{}", w.app.status);
        let cell = w.app.session().unwrap().workbook().unwrap().sheets[0]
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
        let block = w
            .app
            .session()
            .unwrap()
            .blocks()
            .into_iter()
            .next()
            .unwrap()
            .1;
        assert!(
            matches!(block, Block::Heading { level: 1, .. }),
            "{block:?}"
        );
    }

    /// The block an agent inserts before the person's selection must not take
    /// the person's next edit: the selection follows the block, not its row.
    #[test]
    fn the_selection_follows_its_block_when_an_agent_inserts_above_it() {
        let mut w = window();
        new_document(&mut w);
        edit_active(&mut w.app, "Quarterly plan");
        let _ = w.app.update(Msg::SelectBlock(0));
        let base = w.app.base_revision().unwrap();
        let tab = w.app.tabs.active_mut().unwrap();
        let mut slot = tab.take_session();
        let inserted = actions::execute(
            &mut slot,
            "insert_block",
            &serde_json::json!({"base_revision": base, "after": null, "markdown": "Agent preface"}),
        );
        tab.put_session(slot);
        assert!(inserted.get("error").is_none(), "{inserted}");
        w.draw();
        reveal(&mut w, "doc_style_heading_1");
        w.click(Msg::Run("doc_style_heading_1"));
        let blocks = w.app.session().unwrap().blocks();
        let text = |block: &Block| {
            let mut out = String::new();
            irondocuments::doc::block_text_into(block, &mut out);
            out
        };
        let (preface, plan) = (&blocks[0].1, &blocks[1].1);
        assert_eq!(text(preface).trim(), "Agent preface");
        assert!(
            !matches!(preface, Block::Heading { .. }),
            "the agent's block took the person's restyle: {preface:?}"
        );
        assert!(
            matches!(plan, Block::Heading { level: 1, .. }),
            "the selected block was not restyled: {plan:?}"
        );
        assert_eq!(
            w.app.selected(),
            Some(1),
            "the selection moved with its block"
        );
    }

    /// A selected block an agent deletes leaves nothing selected: the next
    /// edit must not fall to the block that slid into its row.
    #[test]
    fn a_selection_whose_block_an_agent_deletes_selects_nothing() {
        let mut w = window();
        new_document(&mut w);
        edit_active(&mut w.app, "Quarterly plan");
        w.app.insert_typed_block("Paragraph", serde_json::json!({"block": "paragraph", "content": [{"inline": "run", "text": "Second"}]}));
        let _ = w.app.update(Msg::SelectBlock(0));
        let (doomed, _) = w.app.selected_block().unwrap();
        let base = w.app.base_revision().unwrap();
        let tab = w.app.tabs.active_mut().unwrap();
        let mut slot = tab.take_session();
        let deleted = actions::execute(
            &mut slot,
            "delete_block",
            &serde_json::json!({"base_revision": base, "target": {"counter": doomed.counter, "actor": doomed.actor}}),
        );
        tab.put_session(slot);
        assert!(deleted.get("error").is_none(), "{deleted}");
        assert_eq!(
            w.app.selected(),
            None,
            "no row is selected once the block is gone"
        );
        w.draw();
        reveal(&mut w, "doc_style_heading_1");
        w.click(Msg::Run("doc_style_heading_1"));
        assert_eq!(w.app.status, "Heading 1: the selected block is gone.");
        let blocks = w.app.session().unwrap().blocks();
        assert!(
            blocks
                .iter()
                .all(|(_, block)| !matches!(block, Block::Heading { .. })),
            "the block that slid into the row was restyled: {blocks:?}"
        );
    }

    /// Selecting a promoted table cell keys the selection on that cell's node
    /// id: when an agent inserts a row above it, the selection follows the cell,
    /// automation reports its new row/column, and Edit text edits only that cell.
    #[test]
    fn a_selected_table_cell_follows_its_cell_when_an_agent_inserts_a_row_above_it() {
        let mut w = window();
        w.app.open_session(
            Session::open_with_hint(
                b"Plan.\n\n| Region | Lead |\n|---|---|\n| north | Ana |\n| south | Bo |\n"
                    .to_vec(),
                Some("plan.md"),
            )
            .unwrap(),
        );
        // Unpromoted table is a single outline row (2 rows total: paragraph + table).
        assert_eq!(w.app.outline_entries(0).len(), 2);

        // Promote the table by editing Ana's cell as an agent.
        let base = w.app.base_revision().unwrap();
        let table_id = w.app.session().unwrap().blocks()[1].0;
        let tab = w.app.tabs.active_mut().unwrap();
        let mut slot = tab.take_session();
        let promoted = actions::execute(
            &mut slot,
            "execute_transaction",
            &serde_json::json!({
                "base_revision": base,
                "commands": [{
                    "command": "edit_table_cell",
                    "target": {"counter": table_id.counter, "actor": table_id.actor},
                    "row": 1,
                    "column": 1,
                    "blocks": [Block::paragraph("Ana Diaz")]
                }]
            }),
        );
        tab.put_session(slot);
        assert!(promoted.get("error").is_none(), "{promoted}");

        // Outline now lists 2 top-level blocks + 6 promoted cells = 8 rows.
        let entries = w.app.outline_entries(0);
        assert_eq!(entries.len(), 8);
        let bo_row = entries
            .iter()
            .position(|entry| entry.child.is_some() && entry.text.contains("Bo"))
            .expect("Bo cell in outline");
        let bo_id = entries[bo_row].id;

        let _ = w.app.update(Msg::SelectBlock(bo_row));
        assert_eq!(w.app.selected_node(), Some(bo_id));
        assert_eq!(w.app.selected(), Some(bo_row));
        assert_eq!(
            w.app.selected_within(),
            Some(serde_json::json!({
                "block": table_id,
                "kind": "table_cell",
                "row": 2,
                "column": 1,
            }))
        );

        // Agent inserts a new row above Bo's row.
        let base = w.app.base_revision().unwrap();
        let tab = w.app.tabs.active_mut().unwrap();
        let mut slot = tab.take_session();
        let inserted = actions::execute(
            &mut slot,
            "execute_transaction",
            &serde_json::json!({
                "base_revision": base,
                "commands": [{
                    "command": "insert_table_row",
                    "target": {"counter": table_id.counter, "actor": table_id.actor},
                    "at": 1,
                    "cells": [[Block::paragraph("east")], [Block::paragraph("Cy")]]
                }]
            }),
        );
        tab.put_session(slot);
        assert!(inserted.get("error").is_none(), "{inserted}");

        // Selection stayed on Bo's cell id, shifted down by 2 cell rows, and
        // reports its new row=3, column=1 in automation state.
        assert_eq!(w.app.selected_node(), Some(bo_id));
        assert_eq!(w.app.selected(), Some(bo_row + 2));
        let auto = w.app.automation_state();
        assert_eq!(auto["selected"], serde_json::json!(bo_row + 2));
        assert_eq!(auto["selected_node"], serde_json::json!(bo_id));
        assert_eq!(
            auto["selected_within"],
            serde_json::json!({
                "block": table_id,
                "kind": "table_cell",
                "row": 3,
                "column": 1,
            })
        );

        // Editing the selected cell pre-populates its text and changes only Bo,
        // leaving Cy and Ana untouched.
        let _ = w.app.update(Msg::EditBlock(false));
        assert_eq!(
            w.app.draft.as_ref().map(|draft| draft.inline_text()),
            Some("Bo"),
            "{}",
            w.app.status
        );
        let _ = w.app.update(Msg::DraftText("Bo Li".into()));
        let _ = w.app.update(Msg::CommitDraft);
        assert_eq!(w.app.status, "Table cell updated.");
        let Block::Table(table) = &w.app.session().unwrap().blocks()[1].1 else {
            panic!("expected table");
        };
        let cell_text = |r: usize, c: usize| {
            let mut out = String::new();
            for b in &table.rows[r].cells[c].blocks {
                irondocuments::doc::block_text_into(b, &mut out);
            }
            out.trim().to_string()
        };
        assert_eq!(cell_text(1, 1), "Cy");
        assert_eq!(cell_text(2, 1), "Ana Diaz");
        assert_eq!(cell_text(3, 1), "Bo Li");

        // Details attribution reports the cell's own last editor.
        let details = w.app.attribution_rows(w.app.session().unwrap());
        assert_eq!(details[0].0, "Cell last changed by");
    }

    /// Deleting the row that holds a selected table cell leaves nothing
    /// selected so Edit text and Delete refuse rather than hitting a sibling.
    #[test]
    fn a_selected_table_cell_whose_row_an_agent_deletes_selects_nothing() {
        let mut w = window();
        w.app.open_session(
            Session::open_with_hint(
                b"Plan.\n\n| Region | Lead |\n|---|---|\n| north | Ana |\n| south | Bo |\n"
                    .to_vec(),
                Some("plan.md"),
            )
            .unwrap(),
        );
        let base = w.app.base_revision().unwrap();
        let table_id = w.app.session().unwrap().blocks()[1].0;
        let tab = w.app.tabs.active_mut().unwrap();
        let mut slot = tab.take_session();
        let promoted = actions::execute(
            &mut slot,
            "execute_transaction",
            &serde_json::json!({
                "base_revision": base,
                "commands": [{
                    "command": "edit_table_cell",
                    "target": {"counter": table_id.counter, "actor": table_id.actor},
                    "row": 2,
                    "column": 1,
                    "blocks": [Block::paragraph("Bo Li")]
                }]
            }),
        );
        tab.put_session(slot);
        assert!(promoted.get("error").is_none(), "{promoted}");

        let bo_row = w
            .app
            .outline_entries(0)
            .iter()
            .position(|entry| entry.child.is_some() && entry.text.contains("Bo Li"))
            .unwrap();
        let _ = w.app.update(Msg::SelectBlock(bo_row));
        assert!(w.app.selected_child().is_some());

        // Agent deletes row 2 (holding Bo Li).
        let base = w.app.base_revision().unwrap();
        let tab = w.app.tabs.active_mut().unwrap();
        let mut slot = tab.take_session();
        let deleted = actions::execute(
            &mut slot,
            "execute_transaction",
            &serde_json::json!({
                "base_revision": base,
                "commands": [{
                    "command": "delete_table_row",
                    "target": {"counter": table_id.counter, "actor": table_id.actor},
                    "row": 2
                }]
            }),
        );
        tab.put_session(slot);
        assert!(deleted.get("error").is_none(), "{deleted}");

        assert_eq!(w.app.selected(), None);
        assert_eq!(w.app.selected_within(), None);
        assert!(w.app.selected_child().is_none());

        let _ = w.app.update(Msg::EditBlock(false));
        assert!(w.app.draft.is_none());
        assert_eq!(w.app.status, "Edit text: the selected block is gone.");

        let _ = w.app.update(Msg::DeleteSelected);
        assert_eq!(w.app.status, "Delete: the selected block is gone.");
        let Block::Table(table) = &w.app.session().unwrap().blocks()[1].1 else {
            panic!("expected table");
        };
        assert_eq!(table.rows.len(), 2, "neighboring rows stay intact");
    }

    /// Selecting a promoted list item follows inserts above it, edits only that
    /// item, deletes only that item, and refuses deleting the last item.
    #[test]
    fn a_selected_list_item_follows_inserts_and_can_be_edited_and_deleted() {
        let mut w = window();
        w.app.open_session(
            Session::open_with_hint(b"Groceries.\n\n- milk\n- eggs\n".to_vec(), Some("list.md"))
                .unwrap(),
        );
        let base = w.app.base_revision().unwrap();
        let list_id = w.app.session().unwrap().blocks()[1].0;
        let tab = w.app.tabs.active_mut().unwrap();
        let mut slot = tab.take_session();
        let promoted = actions::execute(
            &mut slot,
            "execute_transaction",
            &serde_json::json!({
                "base_revision": base,
                "commands": [{
                    "command": "edit_list_item",
                    "target": {"counter": list_id.counter, "actor": list_id.actor},
                    "item": 0,
                    "blocks": [Block::paragraph("oat milk")]
                }]
            }),
        );
        tab.put_session(slot);
        assert!(promoted.get("error").is_none(), "{promoted}");

        let entries = w.app.outline_entries(0);
        assert_eq!(entries.len(), 4);
        let eggs_row = entries
            .iter()
            .position(|entry| entry.child.is_some() && entry.text.contains("eggs"))
            .unwrap();
        let eggs_id = entries[eggs_row].id;
        let _ = w.app.update(Msg::SelectBlock(eggs_row));
        assert_eq!(w.app.selected_node(), Some(eggs_id));
        assert_eq!(w.app.selected(), Some(eggs_row));
        assert_eq!(
            w.app.selected_within(),
            Some(serde_json::json!({
                "block": list_id,
                "kind": "list_item",
                "item": 1,
            }))
        );

        // Agent inserts a new item at index 0.
        let base = w.app.base_revision().unwrap();
        let tab = w.app.tabs.active_mut().unwrap();
        let mut slot = tab.take_session();
        let inserted = actions::execute(
            &mut slot,
            "execute_transaction",
            &serde_json::json!({
                "base_revision": base,
                "commands": [{
                    "command": "insert_list_item",
                    "target": {"counter": list_id.counter, "actor": list_id.actor},
                    "at": 0,
                    "blocks": [Block::paragraph("butter")]
                }]
            }),
        );
        tab.put_session(slot);
        assert!(inserted.get("error").is_none(), "{inserted}");

        // Selection follows eggs to item index 2.
        assert_eq!(w.app.selected(), Some(eggs_row + 1));
        assert_eq!(
            w.app.selected_within(),
            Some(serde_json::json!({
                "block": list_id,
                "kind": "list_item",
                "item": 2,
            }))
        );

        // Edit eggs -> eggs (organic), then delete it.
        let _ = w.app.update(Msg::EditBlock(false));
        assert_eq!(
            w.app.draft.as_ref().map(|draft| draft.inline_text()),
            Some("eggs"),
            "{}",
            w.app.status
        );
        let _ = w.app.update(Msg::DraftText("eggs (organic)".into()));
        let _ = w.app.update(Msg::CommitDraft);
        assert_eq!(w.app.status, "List item updated.");
        assert!(
            w.app
                .session()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("eggs (organic)")
        );

        let _ = w.app.update(Msg::DeleteSelected);
        assert_eq!(w.app.status, "Deleted a list item.");
        assert_eq!(w.app.selected(), None);
        let Block::List(list) = &w.app.session().unwrap().blocks()[1].1 else {
            panic!("expected list");
        };
        assert_eq!(list.items.len(), 2);

        // Delete down to one item, then verify deleting the last item is refused.
        assert!(w.app.outline_entries(0)[2].child.is_some());
        let _ = w.app.update(Msg::SelectBlock(2));
        let _ = w.app.update(Msg::DeleteSelected);
        assert_eq!(w.app.status, "Deleted a list item.");
        assert!(w.app.outline_entries(0)[2].child.is_some());
        let _ = w.app.update(Msg::SelectBlock(2));
        let _ = w.app.update(Msg::DeleteSelected);
        assert!(
            w.app.status.contains("last item"),
            "last item delete should be refused: {}",
            w.app.status
        );
    }

    #[test]
    fn a_planned_button_changes_nothing_and_says_what_it_waits_for() {
        let mut w = window();
        new_document(&mut w);
        w.click(Msg::RibbonTab(3));
        let dirty = w.app.active_dirty();
        let rect = ribbon_button_rect(&w, "doc_thesaurus");

        w.click_at(centre(rect));
        assert_eq!(
            w.app.status, "Thesaurus is not available yet: needs a spellcheck engine (Q3, R3).",
            "a click says why"
        );
        assert_eq!(w.app.active_dirty(), dirty);

        w.move_to(centre(rect));
        assert!(
            w.drawn_exactly(
                "Thesaurus (Shift+F7) - not available yet: needs a spellcheck engine (Q3, R3)"
            ),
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
            assert!(
                app.command_msg(button.id).is_some(),
                "{} resolves to no message",
                button.id
            );
            if let Binding::Action(_) = button.binding {
                let mut app = App::new();
                let _ = app.update(Msg::Ribbon(button.id));
                if matches!(app.command_msg(button.id), Some(Msg::Ribbon(_))) {
                    assert!(
                        !app.status.contains("not wired"),
                        "{} has no handler: {}",
                        button.id,
                        app.status
                    );
                }
            }
        }
    }

    #[test]
    fn ctrl_n_and_ctrl_f_and_ctrl_f1_reach_their_commands() {
        let press = |code: KeyCode, modifiers: KeyModifiers| {
            Event::Key(KeyEvent {
                code,
                modifiers,
                kind: KeyEventKind::Press,
            })
        };
        let app = App::new();
        let ctrl = KeyModifiers::CONTROL;
        assert_eq!(
            app.handle_event(press(KeyCode::Char('n'), ctrl)),
            Some(Msg::Run("new_document"))
        );
        assert_eq!(
            app.handle_event(press(KeyCode::Char('f'), ctrl)),
            Some(Msg::Run("find"))
        );
        assert_eq!(
            app.handle_event(press(KeyCode::F(1), ctrl)),
            Some(Msg::Run("ribbon_pin"))
        );
        assert_eq!(
            app.handle_event(press(KeyCode::Char('k'), ctrl)),
            Some(Msg::OpenPalette)
        );
    }

    #[test]
    fn a_tab_row_and_its_quick_access_stay_inside_the_window_at_both_sizes() {
        for w in [window(), small()] {
            let shell = chrome::shell(w.backend.area(), w.app.inspector_open);
            let row = w.rect_of(&Msg::RibbonTab(0));
            assert!(
                ribbon::inside(row, shell.content),
                "{row:?} leaves {:?}",
                shell.content
            );
            let save = w.rect_of(&Msg::Run("save"));
            assert!(
                ribbon::inside(save, shell.menu),
                "{save:?} leaves the menu bar"
            );
            let commands = w.rect_of(&Msg::OpenPalette);
            assert!(
                save.right() <= commands.x + 1e-3,
                "{save:?} runs into {commands:?}"
            );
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
        assert_eq!(
            app.tabs.active_index(),
            Some(0),
            "the first file is the one shown"
        );

        let mut single = App::with_dialogs(Box::new(Scripted::default()));
        single.open_paths(&names[..1]);
        assert_eq!(single.tabs.len(), 1);
        assert_eq!(
            single.tabs.active_index(),
            Some(0),
            "a single file behaves as it always did"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn command_line_flags_are_not_files() {
        let paths = paths_from_arguments(
            ["--capabilities-check", "a.adf", "b.pdf"]
                .iter()
                .map(|s| s.to_string()),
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
        assert_eq!(
            w.app.tabs.len(),
            2,
            "every dropped file opens: {}",
            w.app.status
        );
        assert_eq!(w.app.tabs.active_index(), Some(0));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn notes_workspace_creates_two_sections_three_pages_edits_and_reopens() {
        let dir = scratch("notes-workspace");
        let saved_path = dir.join("field.adf");

        let mut w = window();
        let _ = w.app.update(Msg::New("notebook"));
        w.draw();
        assert_eq!(w.app.workspace, Workspace::Notes);

        // Add a second section, then add two pages into it (including Ctrl+Alt+N quick note)
        // for two sections and three pages total.
        w.click(Msg::Run("notes_new_section"));
        w.click(Msg::Run("notes_new_page"));
        w.press(
            KeyCode::Char('n'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );

        let notebook = w.app.session().unwrap().notebook().unwrap();
        assert_eq!(notebook.sections.len(), 2);
        assert_eq!(notebook.pages().count(), 3);
        let section_id = notebook.sections[1].id;
        let section_old_len = notebook.sections[1].title.chars().count();
        let target_page = notebook.sections[1].pages[1].id;
        let page_old_len = notebook.sections[1].pages[1].title.chars().count();
        assert_eq!(w.app.session().unwrap().note_on_page(), Some(target_page));

        // Rename the second section and the third page.
        w.click(Msg::NoteTitle(section_id, true));
        for _ in 0..section_old_len {
            w.press(KeyCode::Backspace, KeyModifiers::empty());
        }
        w.type_text("Field work");
        w.press(KeyCode::Enter, KeyModifiers::empty());

        w.click(Msg::NoteTitle(target_page, false));
        for _ in 0..page_old_len {
            w.press(KeyCode::Backspace, KeyModifiers::empty());
        }
        w.type_text("Outcrop log");
        w.press(KeyCode::Enter, KeyModifiers::empty());

        // Add a paragraph inline on the note page.
        w.click(Msg::EditInline(InlineTarget {
            section: target_page,
            block: None,
        }));
        w.type_text("Basalt ridge sample collected.");
        w.press(KeyCode::Enter, KeyModifiers::empty());

        // Add a task, check it off, and tag the page Important.
        w.click(Msg::Run("notes_tag"));
        w.type_text("Pack core boxes");
        w.press(KeyCode::Enter, KeyModifiers::empty());
        let task_node = w
            .app
            .session()
            .unwrap()
            .search_notebook("Pack core boxes")
            .unwrap()[0]
            .block
            .unwrap();
        w.click(Msg::NoteTask(task_node, 0, true));
        w.click(Msg::Run("notes_tag_important"));

        // Save to disk and reopen in a fresh window.
        let save = w.app.run_for_person(
            "save",
            &serde_json::json!({"path": saved_path.to_string_lossy()}),
        );
        assert!(save.get("error").is_none(), "{save}");

        let mut reopened = window();
        reopened.app.open_path(&saved_path.to_string_lossy());
        reopened.draw();
        assert_eq!(reopened.app.workspace, Workspace::Notes);

        let restored = reopened.app.session().unwrap().notebook().unwrap();
        assert_eq!(restored.sections.len(), 2);
        assert_eq!(restored.sections[1].title, "Field work");
        assert_eq!(restored.pages().count(), 3);
        assert_eq!(restored.sections[1].pages[1].title, "Outcrop log");
        assert_eq!(restored.sections[1].pages[1].tags, vec!["Important"]);

        let md = reopened.app.session().unwrap().export("markdown").unwrap();
        assert!(md.contains("- [x] Pack core boxes"), "{md}");
        assert!(md.contains("Basalt ridge sample collected."), "{md}");

        // Search from page 1 for text on the closed third page, then click the hit.
        assert_eq!(reopened.app.session().unwrap().note_on_page(), Some(1));
        reopened.click(Msg::Run("notes_find"));
        reopened.type_text("Basalt");
        reopened.press(KeyCode::Enter, KeyModifiers::empty());
        assert_eq!(reopened.app.hits.len(), 1);
        reopened.click(Msg::NotePage(reopened.app.hits[0].section));
        assert_eq!(
            reopened.app.session().unwrap().note_on_page(),
            Some(target_page)
        );

        let page_path = dir.join("page.md");
        reopened.app.dialogs = Box::new(Scripted::answering_save(&page_path));
        reopened.click(Msg::OpenMenu("File"));
        reopened.click(Msg::Run("export_note_page_markdown"));
        let page = std::fs::read_to_string(page_path).unwrap();
        assert!(page.contains("## Outcrop log") && page.contains("- [x] Pack core boxes"));
        assert!(!page.contains("## Field work") && !page.contains("## General"));

        let section_path = dir.join("section.html");
        reopened.app.dialogs = Box::new(Scripted::answering_save(&section_path));
        reopened.click(Msg::OpenMenu("File"));
        reopened.click(Msg::Run("export_note_section_html"));
        let section = std::fs::read_to_string(section_path).unwrap();
        assert!(section.contains("<h2>Field work</h2>") && section.contains("<h2>Page 1</h2>"));
        assert!(section.contains("<h2>Outcrop log</h2>") && !section.contains("<h2>General</h2>"));

        let _ = std::fs::remove_dir_all(dir);
    }
}
