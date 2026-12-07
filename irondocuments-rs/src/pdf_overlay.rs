// SPDX-License-Identifier: AGPL-3.0-or-later
//! Annotations anchored to the original PDF page, stored in ADF history.

use crate::id::NodeId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Annotation {
    /// One-based page and [left, bottom, right, top] as fractions of its rendered bounds.
    Highlight { page: usize, bounds: [f64; 4] },
    /// One-based page and [x, y] measured from the rendered page's lower-left corner.
    Note {
        page: usize,
        anchor: [f64; 2],
        text: String,
    },
}

impl Annotation {
    pub fn page(&self) -> usize {
        match self {
            Self::Highlight { page, .. } | Self::Note { page, .. } => *page,
        }
    }

    pub(crate) fn validate(&self, pages: usize) -> Result<(), &'static str> {
        if self.page() == 0 || self.page() > pages {
            return Err("the annotation page is outside the PDF");
        }
        let fraction = |value: &f64| (0.0..=1.0).contains(value);
        match self {
            Self::Highlight {
                bounds: [left, bottom, right, top],
                ..
            } => {
                if ![left, bottom, right, top].into_iter().all(fraction)
                    || left >= right
                    || bottom >= top
                {
                    return Err("the highlight must have positive bounds within the page");
                }
            }
            Self::Note { anchor, text, .. } => {
                if !anchor.iter().all(fraction) {
                    return Err("the note anchor must be inside the page");
                }
                if text.trim().is_empty() || text.len() > 4096 {
                    return Err("a PDF note must contain text and fit within 4096 UTF-8 bytes");
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: NodeId,
    #[serde(flatten)]
    pub annotation: Annotation,
}
