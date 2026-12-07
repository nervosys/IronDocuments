// SPDX-License-Identifier: AGPL-3.0-or-later
//! The file dialogs the window asks for a path with.
//!
//! The window uses the operating system's own open and save dialogs (through
//! the `rfd` crate, in the desktop binary only). The window depends on this
//! trait rather than on `rfd`, so a headless test can answer "the person chose
//! this path" without a window, and so the portable core stays free of any
//! platform dialog code.
//!
//! A dialog answering `None` means the person cancelled. Callers treat that as
//! "nothing changed", never as a default path.

use std::path::{Path, PathBuf};

pub trait FileDialogs {
    /// Ask for an existing file to open.
    fn pick_open(&mut self) -> Option<PathBuf>;

    /// Ask for a destination to write. `suggested_name` is offered as the
    /// default; `extension` (without the dot) filters the choices shown.
    fn pick_save(&mut self, suggested_name: &str, extension: &str) -> Option<PathBuf>;
}

/// The dialog answers a test scripted in advance. Each request takes the next
/// scripted answer, or cancels when none is left.
#[derive(Debug, Default)]
pub struct Scripted {
    pub opens: Vec<Option<PathBuf>>,
    pub saves: Vec<Option<PathBuf>>,
    /// The suggested names the window offered, in order.
    pub suggested: Vec<String>,
}

impl Scripted {
    pub fn answering_save(path: impl AsRef<Path>) -> Scripted {
        Scripted {
            saves: vec![Some(path.as_ref().to_path_buf())],
            ..Scripted::default()
        }
    }
}

impl FileDialogs for Scripted {
    fn pick_open(&mut self) -> Option<PathBuf> {
        if self.opens.is_empty() {
            None
        } else {
            self.opens.remove(0)
        }
    }

    fn pick_save(&mut self, suggested_name: &str, _extension: &str) -> Option<PathBuf> {
        self.suggested.push(suggested_name.to_string());
        if self.saves.is_empty() {
            None
        } else {
            self.saves.remove(0)
        }
    }
}
