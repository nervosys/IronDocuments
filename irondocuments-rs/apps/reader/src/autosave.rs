// SPDX-License-Identifier: AGPL-3.0-or-later
//! Autosave timing for shells that drive saves from their own event loop.
//!
//! The policy, shared by every shell so one document saves the same way on
//! each: after an edit, save once the document has been idle for [`DEBOUNCE`],
//! or [`MAX_WAIT`] after the first unsaved edit, whichever comes first. A
//! failed save waits [`BACKOFF`] before the next attempt, which lengthens on
//! each consecutive failure. The browser shell implements the same rules in
//! `web/autosave.js`.
//!
//! This module performs no I/O and reads no clock. Callers pass the time and
//! the current revision, and act on the answer, so the timing is testable
//! without sleeping. Callers must still refuse to autosave a session whose
//! target the user has not chosen; see `Session::autosave_target_ready`.

use std::time::{Duration, Instant};

/// Idle time after the last edit before an autosave runs.
pub const DEBOUNCE: Duration = Duration::from_secs(2);
/// Longest an unsaved edit may wait, however often the user keeps editing.
pub const MAX_WAIT: Duration = Duration::from_secs(30);
/// Waits after the first, second and every later consecutive failure.
pub const BACKOFF: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(60),
];

/// Timing state for one open document. `R` identifies a revision: any value
/// that changes whenever an edit is made, such as the log's head operation.
#[derive(Debug, Clone)]
pub struct Autosave<R> {
    seen: Option<R>,
    first_unsaved: Option<Instant>,
    last_edit: Option<Instant>,
    failures: u32,
    retry_at: Option<Instant>,
}

impl<R> Default for Autosave<R> {
    fn default() -> Self {
        Autosave {
            seen: None,
            first_unsaved: None,
            last_edit: None,
            failures: 0,
            retry_at: None,
        }
    }
}

impl<R: PartialEq> Autosave<R> {
    /// Forget everything: a new or newly opened document starts clean.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Record the document as it is now. Call on every tick. A revision that
    /// differs from the last one seen counts as an edit at `now`.
    pub fn observe(&mut self, now: Instant, dirty: bool, revision: R) {
        if !dirty {
            self.first_unsaved = None;
            self.last_edit = None;
            self.seen = Some(revision);
            return;
        }
        if self.seen.as_ref() != Some(&revision) {
            self.seen = Some(revision);
            self.last_edit = Some(now);
            self.first_unsaved.get_or_insert(now);
        }
    }

    /// Whether a save should run now.
    pub fn is_due(&self, now: Instant) -> bool {
        let (Some(first), Some(last)) = (self.first_unsaved, self.last_edit) else {
            return false;
        };
        if self.retry_at.is_some_and(|retry| now < retry) {
            return false;
        }
        now.duration_since(last) >= DEBOUNCE || now.duration_since(first) >= MAX_WAIT
    }

    /// A save completed and was acknowledged.
    pub fn saved(&mut self) {
        self.failures = 0;
        self.retry_at = None;
        self.first_unsaved = None;
        self.last_edit = None;
    }

    /// A save failed. The document stays unsaved. Returns how long to wait
    /// before the next attempt.
    pub fn failed(&mut self, now: Instant) -> Duration {
        let index = usize::try_from(self.failures)
            .unwrap_or(usize::MAX)
            .min(BACKOFF.len() - 1);
        let wait = BACKOFF[index];
        self.failures = self.failures.saturating_add(1);
        self.retry_at = Some(now + wait);
        wait
    }

    /// Consecutive failed saves since the last success.
    pub fn failures(&self) -> u32 {
        self.failures
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(base: Instant, millis: u64) -> Instant {
        base + Duration::from_millis(millis)
    }

    #[test]
    fn a_clean_document_is_never_due() {
        let base = Instant::now();
        let mut policy = Autosave::default();
        policy.observe(base, false, 0u32);
        assert!(!policy.is_due(at(base, 120_000)));
    }

    #[test]
    fn one_edit_waits_for_the_debounce_then_saves() {
        let base = Instant::now();
        let mut policy = Autosave::default();
        policy.observe(base, false, 0u32);
        policy.observe(base, true, 1u32);
        assert!(!policy.is_due(at(base, 1_999)));
        assert!(policy.is_due(at(base, 2_000)));
    }

    #[test]
    fn continued_editing_extends_the_debounce_but_not_past_the_max_wait() {
        let base = Instant::now();
        let mut policy = Autosave::default();
        policy.observe(base, false, 0u32);
        // An edit every second: idle never reaches two seconds, so only the
        // thirty-second cap can make the save due.
        for second in 0..30u64 {
            let now = at(base, second * 1_000);
            policy.observe(now, true, second as u32 + 1);
            assert!(!policy.is_due(now), "due early at {second}s");
        }
        assert!(policy.is_due(at(base, 30_000)));
    }

    #[test]
    fn unchanged_revisions_are_not_edits() {
        let base = Instant::now();
        let mut policy = Autosave::default();
        policy.observe(base, false, 0u32);
        policy.observe(base, true, 1u32);
        policy.observe(at(base, 1_500), true, 1u32);
        assert!(policy.is_due(at(base, 2_000)));
    }

    #[test]
    fn failures_back_off_five_fifteen_then_sixty_seconds() {
        let base = Instant::now();
        let mut policy = Autosave::default();
        policy.observe(base, false, 0u32);
        policy.observe(base, true, 1u32);
        assert!(policy.is_due(at(base, 2_000)));

        let first = policy.failed(at(base, 2_000));
        assert_eq!(first, Duration::from_secs(5));
        assert!(!policy.is_due(at(base, 6_999)));
        assert!(policy.is_due(at(base, 7_000)));

        let second = policy.failed(at(base, 7_000));
        assert_eq!(second, Duration::from_secs(15));
        assert!(policy.is_due(at(base, 22_000)));

        assert_eq!(policy.failed(at(base, 22_000)), Duration::from_secs(60));
        assert_eq!(policy.failed(at(base, 82_000)), Duration::from_secs(60));
        assert_eq!(policy.failures(), 4);
    }

    #[test]
    fn a_success_clears_the_backoff_and_the_pending_edit() {
        let base = Instant::now();
        let mut policy = Autosave::default();
        policy.observe(base, false, 0u32);
        policy.observe(base, true, 1u32);
        policy.failed(at(base, 2_000));
        policy.saved();
        policy.observe(at(base, 3_000), false, 1u32);
        assert_eq!(policy.failures(), 0);
        assert!(!policy.is_due(at(base, 60_000)));
        // The next failure starts again at the shortest wait.
        policy.observe(at(base, 60_000), true, 2u32);
        assert_eq!(policy.failed(at(base, 62_000)), Duration::from_secs(5));
    }

    #[test]
    fn reset_forgets_a_pending_edit_from_the_previous_document() {
        let base = Instant::now();
        let mut policy = Autosave::default();
        policy.observe(base, false, 0u32);
        policy.observe(base, true, 1u32);
        policy.reset();
        assert!(!policy.is_due(at(base, 60_000)));
    }
}
