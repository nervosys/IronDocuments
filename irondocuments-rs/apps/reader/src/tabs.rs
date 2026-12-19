// SPDX-License-Identifier: AGPL-3.0-or-later
//! Open documents as tabs: each owns its session, its selection and its
//! autosave and checkpoint state, and the strip keeps which one is active.
//!
//! The strip knows nothing about windows, dialogs or keys, so it compiles on
//! every platform and a headless test can drive it. Two rules live here and
//! nowhere else, so the window and an agent cannot disagree about them:
//!
//! - A dirty tab is never closed silently. [`TabStrip::close`] refuses it with
//!   [`DIRTY_CLOSE_REFUSAL`]; [`TabStrip::discard`] is the only way to drop
//!   unsaved work, and the caller must have asked a person (or an agent that
//!   passed `discard`).
//! - Where a tab saves is the session's own save target. The strip adds no
//!   second copy of it that could drift.

use crate::autosave::Autosave;
use crate::session::Session;
use irondocuments::adf::oplog::OpId;

/// The one error a dirty close produces, whether it comes from the window's
/// Save / Discard / Cancel prompt or from an agent's `close` action.
pub const DIRTY_CLOSE_REFUSAL: &str =
    "This document has unsaved changes. Save it, or discard the changes, before closing it.";

struct BackgroundTab {
    title: String,
    dirty: bool,
    workbook: bool,
    presentation: bool,
    #[cfg(not(target_arch = "wasm32"))]
    save_path: Option<std::path::PathBuf>,
}

/// One open document.
pub struct Tab {
    /// `None` only while an action has the session out of the tab; every other
    /// caller sees a tab that holds its document.
    session: Option<Session>,
    background: Option<BackgroundTab>,
    /// The block, promoted list item, or promoted table cell the user selected
    /// in the outline of `prose_section`, by node id, so an edit elsewhere (an
    /// agent's insert above it, an inserted table row or list item, an accepted
    /// proposal, inline typing) cannot hand the selection to another node. The
    /// outline row is derived from it when drawn; a deleted node (or a cell
    /// whose row or table was deleted) leaves no row selected.
    pub selected: Option<OpId>,
    /// The prose section selected in the desktop outline.
    pub prose_section: u32,
    pub empty_note_section: Option<u32>,
    /// Vertical scroll offset on the active document page (in screen pixels),
    /// clamped by the frame when the page is taller than the viewport.
    pub page_scroll: std::cell::Cell<f32>,
    /// Maximum vertical scroll offset observed on the last rendered page frame.
    pub page_max_scroll: std::cell::Cell<f32>,
    /// The first outline row shown for this document.
    pub outline_scroll: usize,
    /// The caption of a compiled preview tab.
    pub preview_title: Option<String>,
    /// The worksheet and cell selected in the desktop grid.
    pub worksheet: usize,
    pub cell: (u32, u32),
    /// The far corner of a range selection; `cell` is the other corner.
    pub extent: Option<(u32, u32)>,
    /// The first row and column the grid shows. The frame keeps it, so that
    /// moving the selection scrolls no further than it must.
    pub origin: std::cell::Cell<(u32, u32)>,
    /// The grid was scrolled by hand and need not show the selection.
    pub scrolled: bool,
    /// Autosave timing for this document alone.
    pub autosave: Autosave<Option<OpId>>,
    /// The recovery checkpoint identity this tab writes to.
    pub recovery_id: String,
    /// The revision last checkpointed, so an unchanged tab is not rewritten.
    pub checkpoint_revision: Option<serde_json::Value>,
    /// Recovery writes for live typing are collected into one idle job.
    pub recovery_due: Option<std::time::Instant>,
}

impl Tab {
    pub fn new(session: Session, recovery_id: String) -> Tab {
        Tab {
            session: Some(session),
            background: None,
            selected: None,
            prose_section: 0,
            empty_note_section: None,
            page_scroll: std::cell::Cell::new(0.0),
            page_max_scroll: std::cell::Cell::new(0.0),
            outline_scroll: 0,
            preview_title: None,
            worksheet: 0,
            cell: (0, 0),
            extent: None,
            origin: Default::default(),
            scrolled: false,
            autosave: Autosave::default(),
            recovery_id,
            checkpoint_revision: None,
            recovery_due: None,
        }
    }

    /// The recovery checkpoint identity this tab writes to.
    pub fn recovery_id(&self) -> &str {
        &self.recovery_id
    }

    pub fn session(&self) -> Option<&Session> {
        self.session.as_ref()
    }

    pub fn session_mut(&mut self) -> Option<&mut Session> {
        self.session.as_mut()
    }

    pub fn is_busy(&self) -> bool {
        self.background.is_some()
    }

    pub fn begin_background(&mut self) -> Option<Session> {
        let session = self.session.take()?;
        self.background = Some(BackgroundTab {
            title: session.display_title(),
            dirty: session.is_dirty(),
            workbook: session.workbook().is_some(),
            presentation: session.is_presentation(),
            #[cfg(not(target_arch = "wasm32"))]
            save_path: session.save_path().map(std::path::Path::to_path_buf),
        });
        Some(session)
    }

    pub fn finish_background(&mut self, session: Session) {
        self.background = None;
        self.put_session(Some(session));
    }

    pub fn background_kind(&self) -> Option<(bool, bool)> {
        self.background
            .as_ref()
            .map(|tab| (tab.workbook, tab.presentation))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn save_path(&self) -> Option<&std::path::Path> {
        self.session().and_then(Session::save_path).or_else(|| {
            self.background
                .as_ref()
                .and_then(|tab| tab.save_path.as_deref())
        })
    }

    /// Whether this document has changes nobody has saved.
    pub fn is_dirty(&self) -> bool {
        self.session.as_ref().is_some_and(Session::is_dirty)
            || self.background.as_ref().is_some_and(|tab| tab.dirty)
    }

    /// Move the session out so an action can run on it. Pair it with
    /// `put_session` in the same call.
    pub fn take_session(&mut self) -> Option<Session> {
        self.session.take()
    }

    pub fn put_session(&mut self, session: Option<Session>) {
        self.session = session;
    }

    /// The name a person sees for this tab.
    pub fn title(&self) -> String {
        if let Some(title) = &self.preview_title {
            return title.clone();
        }
        self.session.as_ref().map_or_else(
            || {
                self.background
                    .as_ref()
                    .map_or_else(|| "Untitled".into(), |tab| tab.title.clone())
            },
            Session::display_title,
        )
    }
}

/// The open tabs and the active one.
#[derive(Default)]
pub struct TabStrip {
    tabs: Vec<Tab>,
    active: usize,
}

impl TabStrip {
    pub fn new() -> TabStrip {
        TabStrip::default()
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// The index of the active tab, if any tab is open.
    pub fn active_index(&self) -> Option<usize> {
        (!self.tabs.is_empty()).then_some(self.active)
    }

    pub fn active(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub fn active_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    pub fn get(&self, index: usize) -> Option<&Tab> {
        self.tabs.get(index)
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut Tab> {
        self.tabs.get_mut(index)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Tab> {
        self.tabs.iter_mut()
    }

    /// Add a tab after the others and make it active, as a new document or an
    /// open file appears.
    pub fn push(&mut self, tab: Tab) -> usize {
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        self.active
    }

    /// Make `index` active. Returns false, and changes nothing, if it is not a
    /// tab.
    pub fn activate(&mut self, index: usize) -> bool {
        if index < self.tabs.len() {
            self.active = index;
            true
        } else {
            false
        }
    }

    /// Move to the next tab, wrapping around.
    pub fn next(&mut self) {
        if !self.tabs.is_empty() {
            self.active = (self.active + 1) % self.tabs.len();
        }
    }

    /// Close `index` if it holds no unsaved work. A dirty tab is refused and
    /// stays open with its edits.
    pub fn close(&mut self, index: usize) -> Result<Tab, &'static str> {
        match self.tabs.get(index) {
            None => Err("No such tab."),
            Some(tab) if tab.is_busy() => Err("This tab is working. Try again shortly."),
            Some(tab) if tab.is_dirty() => Err(DIRTY_CLOSE_REFUSAL),
            Some(_) => Ok(self.remove(index)),
        }
    }

    /// Close `index` and drop its unsaved changes. Only call this once a person
    /// has chosen Discard, or an agent has passed `discard`.
    pub fn discard(&mut self, index: usize) -> Option<Tab> {
        self.tabs
            .get(index)
            .is_some_and(|tab| !tab.is_busy())
            .then(|| self.remove(index))
    }

    fn remove(&mut self, index: usize) -> Tab {
        let tab = self.tabs.remove(index);
        // Keep the same document active when a tab before it goes; otherwise
        // stay on the same position, clamped to the tabs that remain.
        if index < self.active {
            self.active -= 1;
        } else if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        tab
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(recovery_id: &str) -> Tab {
        let session = Session::create("document").unwrap();
        Tab::new(session, recovery_id.to_string())
    }

    fn dirty(strip: &mut TabStrip, index: usize) {
        strip
            .get_mut(index)
            .unwrap()
            .session_mut()
            .unwrap()
            .mark_unsaved();
    }

    #[test]
    fn a_new_tab_becomes_active_and_next_wraps() {
        let mut strip = TabStrip::new();
        assert!(strip.active_index().is_none());
        strip.push(tab("a"));
        strip.push(tab("b"));
        assert_eq!(strip.active_index(), Some(1));
        strip.next();
        assert_eq!(strip.active_index(), Some(0));
    }

    #[test]
    fn a_dirty_tab_is_refused_with_the_shared_message_and_stays_open() {
        let mut strip = TabStrip::new();
        strip.push(tab("a"));
        dirty(&mut strip, 0);
        let refused = strip.close(0).err().expect("a dirty tab is refused");
        assert_eq!(refused, DIRTY_CLOSE_REFUSAL);
        assert_eq!(strip.len(), 1);
    }

    #[test]
    fn a_clean_tab_closes_and_the_active_document_is_kept() {
        let mut strip = TabStrip::new();
        strip.push(tab("a"));
        strip.push(tab("b"));
        strip.push(tab("c"));
        dirty(&mut strip, 2);
        strip.activate(2);
        assert!(strip.close(0).is_ok());
        assert_eq!(strip.len(), 2);
        assert_eq!(strip.active_index(), Some(1));
        assert!(strip.active().unwrap().is_dirty());
    }

    #[test]
    fn discard_drops_unsaved_work_only_when_asked() {
        let mut strip = TabStrip::new();
        strip.push(tab("a"));
        dirty(&mut strip, 0);
        assert!(strip.discard(0).is_some());
        assert!(strip.is_empty());
        assert!(strip.discard(0).is_none());
    }
}
