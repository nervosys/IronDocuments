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

/// One open document.
pub struct Tab {
    /// `None` only while an action has the session out of the tab; every other
    /// caller sees a tab that holds its document.
    session: Option<Session>,
    /// The outline row the user selected in this document.
    pub selected: Option<usize>,
    /// Autosave timing for this document alone.
    pub autosave: Autosave<Option<OpId>>,
    /// The recovery checkpoint identity this tab writes to.
    pub recovery_id: String,
    /// The revision last checkpointed, so an unchanged tab is not rewritten.
    pub checkpoint_revision: Option<serde_json::Value>,
}

impl Tab {
    pub fn new(session: Session, recovery_id: String) -> Tab {
        Tab {
            session: Some(session),
            selected: None,
            autosave: Autosave::default(),
            recovery_id,
            checkpoint_revision: None,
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

    /// Whether this document has changes nobody has saved.
    pub fn is_dirty(&self) -> bool {
        self.session.as_ref().is_some_and(Session::is_dirty)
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
        self.session
            .as_ref()
            .map_or_else(|| "Untitled".to_string(), Session::display_title)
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
            Some(tab) if tab.is_dirty() => Err(DIRTY_CLOSE_REFUSAL),
            Some(_) => Ok(self.remove(index)),
        }
    }

    /// Close `index` and drop its unsaved changes. Only call this once a person
    /// has chosen Discard, or an agent has passed `discard`.
    pub fn discard(&mut self, index: usize) -> Option<Tab> {
        (index < self.tabs.len()).then(|| self.remove(index))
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
        strip.get_mut(index).unwrap().session_mut().unwrap().mark_unsaved();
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
