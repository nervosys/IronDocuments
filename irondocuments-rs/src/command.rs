// SPDX-License-Identifier: AGPL-3.0-or-later
//! Atomic block and workbook commands shared by human and agent clients.
//! Prose commands currently address the root block sequence.

use crate::adf::oplog::{Actor, Change, OpLog, section_of_parent, section_parent};
use crate::doc::Block;
use crate::id::NodeId;
use crate::sheet_edit::{SheetEdit, SheetRestore};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Why an insert into a prose section is refused when that section has no
/// blocks in the log: it was empty at import, or predates section parents.
/// Readers show this text as the reason the section is read-only.
pub const UNLOGGED_SECTION_REFUSAL: &str =
    "that section has no blocks in this document's history and cannot take edits";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Command {
    /// Create an annotation, or update or restore a previously assigned ID.
    SetPdfAnnotation {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<NodeId>,
        annotation: crate::pdf_overlay::Annotation,
    },
    RemovePdfAnnotation {
        id: NodeId,
    },
    /// Change a notebook's sections or pages. Its content uses normal block commands.
    EditNotebook {
        #[serde(flatten)]
        edit: crate::notebook::NotebookEdit,
    },
    SetNoteTask {
        target: NodeId,
        item: usize,
        checked: bool,
    },
    /// Insert a block after `after`, or first in its section when `after` is
    /// absent. `section` names the prose section (0 when omitted); with an
    /// anchor the anchor's section decides, and a disagreeing value is refused.
    InsertBlock {
        after: Option<NodeId>,
        block: Block,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        section: Option<u32>,
    },
    ReplaceBlock {
        target: NodeId,
        block: Block,
    },
    DeleteBlock {
        target: NodeId,
    },
    /// Move or resize a frame on a slide, keeping what it holds. In points from
    /// the slide's top left corner; `z` omitted keeps the drawing order. It
    /// applies as a block replacement, so it is one undo step. ADF 1.18.
    PlaceFrame {
        target: NodeId,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        z: Option<u32>,
    },
    /// Replace the nested blocks inside one cell of a prose table without
    /// resending the whole table. Preserves `col_span` and `row_span`.
    EditTableCell {
        target: NodeId,
        row: usize,
        column: usize,
        blocks: Vec<Block>,
    },
    /// Insert a new row of cells into a prose table at `at` (`0..=rows.len()`).
    InsertTableRow {
        target: NodeId,
        at: usize,
        cells: Vec<Vec<Block>>,
    },
    /// Delete row `row` from a prose table. Refuses deleting the last row.
    DeleteTableRow {
        target: NodeId,
        row: usize,
    },
    /// Replace the blocks (and optionally task checkbox state) of one item in
    /// a prose list without resending sibling items.
    EditListItem {
        target: NodeId,
        item: usize,
        blocks: Vec<Block>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checked: Option<bool>,
    },
    /// Insert a new item into a prose list at `at` (`0..=items.len()`).
    InsertListItem {
        target: NodeId,
        at: usize,
        blocks: Vec<Block>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checked: Option<bool>,
    },
    /// Delete item `item` from a prose list. Refuses deleting the last item.
    DeleteListItem {
        target: NodeId,
        item: usize,
    },
    /// Replace one child block inside a `Quote` or `Frame` without resending
    /// sibling blocks or frame coordinates.
    EditNestedBlock {
        target: NodeId,
        index: usize,
        block: Block,
    },
    /// Update text and/or inline [`TextStyle`] on a single `Inline::Run` inside
    /// a `Paragraph` or `Heading` without replacing the whole block.
    EditInlineRun {
        target: NodeId,
        index: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<crate::doc::TextStyle>,
    },
    /// Update paragraph alignment/indent, heading level (`1..=6`), or a list's
    /// numbering (`ordered`, and `start` for the first number) without resending
    /// block content.
    SetBlockStyle {
        target: NodeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        align: Option<crate::doc::Align>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        indent: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        heading_level: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ordered: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<u64>,
    },
    /// Set a prose table's caption, number of header rows and column widths,
    /// keeping its rows. Absolute: the three values the table is to have, so
    /// an absent caption or empty widths remove them. It is also the undo of a
    /// change to them, which leaves the rows and cells alone.
    SetTableAttributes {
        target: NodeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
        #[serde(default)]
        header_rows: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        column_widths: Vec<f64>,
    },
    SetCell {
        sheet: u32,
        cell: crate::sheet::Cell,
    },
    Recalculate,
    RestoreBlock {
        target: NodeId,
    },
    ClearCell {
        sheet: u32,
        row: u32,
        column: u32,
    },
    /// Give every cell of a range, or whole rows or columns, the look `look`.
    /// The look is absolute: the whole look the position must have, by value,
    /// never a change relative to the old one. `None` is the default look. A
    /// cell scope of more than 250,000 cells is refused. A default look cannot
    /// reach an empty cell that a styled row or column covers, since that would
    /// need an explicit cell; such a change is refused by name. Each change
    /// takes one undo entry, and its undo is the change with `restore` set to the
    /// looks the scope had (design stage S4, part 2).
    SetStyle {
        sheet: u32,
        scope: crate::cell_style::StyleScope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        look: Option<crate::cell_style::Style>,
        /// Set only by undo: the exact look of each listed position. Every other
        /// position of the scope takes `look`, which an undo leaves `None`, so
        /// the positions that had no look return to none. `None` on a request
        /// means an ordinary change.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        restore: Option<Vec<crate::cell_style::StyleEntry>>,
    },
    /// Insert or delete rows or columns of a worksheet. Formulas that refer to
    /// the moved cells follow them. `restore` is set afterwards; it exists so
    /// that the undo of a delete can bring back what the delete destroyed.
    /// `layout` does the same for row heights, column widths and hidden
    /// flags, and is only accepted on an insert.
    StructuralEdit {
        sheet: u32,
        edit: crate::sheet_edit::Structure,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        restore: Vec<(u32, crate::sheet::Cell)>,
        /// The look of each `restore` cell by value, aligned with it; empty when
        /// no restored cell is styled (design stage S4).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        restore_looks: Vec<Option<crate::cell_style::Style>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layout: Option<crate::sheet_edit::StructureLayout>,
    },
    /// Merge a range into one cell, keeping its top-left cell. The cells it
    /// covers must hold nothing, unless `discard` is set; cells that hold only a
    /// style are removed. The undo gives the removed cells back. The range is
    /// `"A1:C3"` or the object form `{first_row, first_column, last_row,
    /// last_column}`.
    MergeCells {
        sheet: u32,
        #[serde(deserialize_with = "range_argument")]
        range: crate::sheet::Range,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        discard: bool,
    },
    /// Remove the merge that is exactly `range`. `restore` sets the covered cells
    /// that an undo of a merge gives back; each must lie inside the range.
    UnmergeCells {
        sheet: u32,
        #[serde(deserialize_with = "range_argument")]
        range: crate::sheet::Range,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        restore: Vec<(u32, crate::sheet::Cell)>,
        /// The look of each `restore` cell, as for `StructuralEdit`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        restore_looks: Vec<Option<crate::cell_style::Style>>,
    },
    /// Add a worksheet, empty, named `name`, at position `index` (the end when
    /// omitted). The name follows Excel's rules and is unique without regard to
    /// case. `restore` is set only by undo: it carries the sheet a removal took
    /// away, and the formulas and defined names the removal changed.
    AddSheet {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        restore: Option<Box<crate::sheet_edit::SheetRestore>>,
    },
    /// Remove a worksheet with its cells, merges and layout. Every formula that
    /// refers to it becomes `#REF!`, and defined names scoped to it are removed.
    /// The last sheet of a workbook cannot be removed. `restore` is set only by
    /// undo.
    RemoveSheet {
        sheet: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        restore: Option<Box<crate::sheet_edit::SheetRestore>>,
    },
    /// Rename a worksheet. Formulas and defined names that qualify references with
    /// the old name follow the new one. `restore` is set only by undo.
    RenameSheet {
        sheet: u32,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        restore: Option<Box<crate::sheet_edit::SheetRestore>>,
    },
    /// Move a worksheet to position `to`.
    MoveSheet {
        sheet: u32,
        to: u32,
    },
    /// Hide a worksheet, or show it. The last visible sheet cannot be hidden.
    SetSheetHidden {
        sheet: u32,
        hidden: bool,
    },
    /// Set row heights (points) or column widths (characters) from `at`, one
    /// size for each; `0` returns to the default.
    Resize {
        sheet: u32,
        axis: crate::sheet_edit::Axis,
        at: u32,
        sizes: Vec<f64>,
    },
    /// Add a slide at position `at` (the end when omitted). `id` and `notes` are
    /// set only by undo and redo: an undo of a removal names the removed slide,
    /// which brings its blocks back with it.
    AddSlide {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notes: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u32>,
    },
    /// Remove a slide. Its blocks stay in the history, so undo restores them.
    /// The last slide of a deck cannot be removed.
    RemoveSlide {
        id: u32,
    },
    /// Copy a slide and put the copy straight after it. Applied as an
    /// `add_slide` followed by one `insert_block` per block, so the history
    /// holds only those and no new operation kind.
    DuplicateSlide {
        id: u32,
    },
    /// Move a slide to position `to`.
    MoveSlide {
        id: u32,
        to: u32,
    },
    SetSlideTitle {
        id: u32,
        #[serde(default)]
        title: Option<String>,
    },
    /// Replace the speaker notes, one paragraph per line.
    SetSlideNotes {
        id: u32,
        notes: String,
    },
    Undo {
        transaction: NodeId,
    },
    Redo {
        transaction: NodeId,
    },
}

/// A range as an agent writes it (`"A1:C3"`), or in the object form it serializes to.
pub(crate) fn range_argument<'de, D>(deserializer: D) -> Result<crate::sheet::Range, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Argument {
        Text(String),
        Span(crate::sheet::Range),
    }
    match Argument::deserialize(deserializer)? {
        Argument::Text(text) => crate::sheet::Range::parse(&text).ok_or_else(|| {
            serde::de::Error::custom(format!("{text} is not a cell range such as A1:C3"))
        }),
        Argument::Span(range) => Ok(range),
    }
}

/// Refusal message returned when a transaction is aborted via [`CancelToken`].
pub const CANCELLED_REFUSAL: &str = "transaction cancelled";

/// Longest transaction rationale accepted, in UTF-8 bytes.
pub const MAX_RATIONALE_BYTES: usize = crate::proposal::MAX_TEXT_BYTES;

/// Cooperative cancellation token for transaction staging and recalculation.
///
/// Cloning shares the same cancellation state. Signalling [`CancelToken::cancel`]
/// causes in-flight [`execute_cancellable`], [`execute_with_workbook_cancellable`],
/// or [`preview_cancellable`] calls to abort cleanly without mutating live state.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// Downstream cache and view regions invalidated by a committed transaction.
///
/// Replayed idempotent retries apply no new operations and omit this field.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invalidation {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sheets: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slides: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub layout: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub index: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workbook_structure: bool,
}

impl Invalidation {
    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
            && self.sheets.is_empty()
            && self.slides.is_empty()
            && self.pages.is_empty()
            && !self.layout
            && !self.index
            && !self.workbook_structure
    }

    fn normalize(&mut self) {
        self.sections.sort_unstable();
        self.sections.dedup();
        self.sheets.sort_unstable();
        self.sheets.dedup();
        self.slides.sort_unstable();
        self.slides.dedup();
        self.pages.sort_unstable();
        self.pages.dedup();
    }
}

/// Structured recalculation effects captured when `Command::Recalculate` runs
/// inside a transaction.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecalcEffects {
    pub evaluated: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_cells: Vec<(u32, u32, u32)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cycles: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unparsed: Vec<(String, String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsupported: Vec<(String, String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transaction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    pub actor: u64,
    pub base_revision: Option<Revision>,
    pub timestamp: u64,
    pub commands: Vec<Command>,
    /// Opt-in undo units for a run of edits to one block or one cell, such as
    /// keystrokes. Absent for every other transaction. See [`Coalesce`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coalesce: Option<Coalesce>,
    /// Optional cause / rationale for this transaction (at most 4096 UTF-8
    /// bytes). Persisted on the history entry and echoed in receipts/history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
}

/// Asks for this edit to join the undo unit of the previous edit in the same
/// `group`, by the same actor on the same block or cell. It joins only when
/// that edit is still in effect, was made within `window_ms` of this
/// transaction's `timestamp` (the caller's clock, default 1500 ms), and no other
/// transaction has touched the target since. Otherwise it starts a new unit.
/// Undo of any member reverts the whole unit; see `history`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coalesce {
    pub group: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeSet {
    /// True when a persisted request was recognized without new operations.
    #[serde(default)]
    pub replayed: bool,
    pub transaction: Option<NodeId>,
    pub revision: Option<Revision>,
    pub operations: Vec<NodeId>,
    pub changed_nodes: Vec<NodeId>,
    pub changed_cells: Vec<(u32, u32, u32)>,
    pub warnings: Vec<String>,
    /// Optional cause / rationale recorded on the transaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    /// Downstream layout, index, section, sheet, slide, and page regions
    /// invalidated by this commit. Omitted on no-op or replayed retries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalidated: Option<Invalidation>,
    /// Structured recalculation summary when `Command::Recalculate` ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recalc: Option<RecalcEffects>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub because: String,
}

/// Authority is supplied by the trusted host, never by transaction JSON.
#[derive(Debug, Clone, Copy)]
pub struct EditAuthority {
    pub actor: u64,
    pub can_edit: bool,
}

/// The revision token schema this build issues: a digest of the log's content
/// and causal structure, with wall-clock timestamps left out.
pub const REVISION_SCHEMA: u8 = 3;

impl Command {
    fn is_cell_write(&self) -> bool {
        matches!(self, Self::SetCell { .. } | Self::ClearCell { .. })
    }

    pub(crate) fn is_pdf_annotation(&self) -> bool {
        matches!(
            self,
            Self::SetPdfAnnotation { .. } | Self::RemovePdfAnnotation { .. }
        )
    }

    /// Whether this command carries or places a slide frame (ADF 1.18).
    pub fn uses_frames(&self) -> bool {
        match self {
            Command::InsertBlock { block, .. } | Command::ReplaceBlock { block, .. } => {
                crate::doc::holds_frame(std::slice::from_ref(block))
            }
            Command::PlaceFrame { .. } => true,
            _ => false,
        }
    }
}

/// The schema of tokens issued before schema 3: a digest of the complete
/// timestamped encoding. Still accepted as a base revision; see
/// `docs/implementation/TRANSACTION_PROTOCOL.md` for the deprecation.
pub const LEGACY_REVISION_SCHEMA: u8 = 2;

fn legacy_revision_schema() -> u8 {
    LEGACY_REVISION_SCHEMA
}

/// A complete-history token, not merely the highest Lamport clock.
/// Older unseen operations and actor metadata changes invalidate this token.
///
/// The fingerprint is a digest of the history. Its schema says which digest:
/// schema 3 hashes content and causal structure only, so the same commands
/// from the same start state give the same token on every surface. A token
/// without a schema field is schema 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub head: NodeId,
    pub fingerprint: [u8; 32],
    #[serde(default = "legacy_revision_schema")]
    pub schema: u8,
}

/// The token for `log`'s current state, in [`REVISION_SCHEMA`].
///
/// The head is the last content operation. Review-queue operations are skipped,
/// so queueing or resolving a proposal leaves every token unchanged.
pub fn revision(log: &OpLog) -> Option<Revision> {
    log.ops()
        .rev()
        .find(|op| !op.change.is_outside_revision())
        .map(|op| Revision {
            head: op.id,
            fingerprint: log.revision_digest(),
            schema: REVISION_SCHEMA,
        })
}

/// Whether `token` names the current state of `log`.
///
/// A schema-3 token must equal the current token. A schema-2 token is checked
/// against the schema-2 digest of the current log, computed here on demand, so
/// a token a client already holds matches exactly the history it was issued
/// for: any later edit changes the digest, and the token is then stale. Any
/// other schema is refused.
pub fn revision_matches(log: &OpLog, token: Option<Revision>) -> bool {
    matches_current(log, revision(log), token)
}

fn matches_current(log: &OpLog, current: Option<Revision>, token: Option<Revision>) -> bool {
    match (current, token) {
        (None, None) => true,
        (Some(current), Some(token)) if token.head == current.head => match token.schema {
            REVISION_SCHEMA => token.fingerprint == current.fingerprint,
            LEGACY_REVISION_SCHEMA => {
                token.fingerprint == crate::adf::sha256::sha256(&log.encode_without_queue())
            }
            _ => false,
        },
        _ => false,
    }
}

/// The schema a retry record's fingerprint is recorded under: `Some(3)` for a
/// schema-3 base, `None` (schema 2, the historical form) for any other base.
fn retry_schema(base: Option<Revision>) -> Option<u8> {
    base.filter(|base| base.schema == REVISION_SCHEMA)
        .map(|_| REVISION_SCHEMA)
}

/// The digest a keyed request is recorded and recognized by: the actor, the base
/// token exactly as sent, and the commands. A schema-3 base hashes with its
/// schema field. A schema-2 base, or none, hashes in the shape earlier writers
/// used, so a record they wrote still matches the same request. The transaction
/// timestamp is not part of it.
fn request_fingerprint(
    actor: u64,
    base: Option<Revision>,
    commands: &[Command],
    rationale: Option<&str>,
) -> serde_json::Result<[u8; 32]> {
    #[derive(Serialize)]
    struct SchemaTwoBase {
        head: NodeId,
        fingerprint: [u8; 32],
    }
    let bytes = match (base, rationale) {
        (Some(base), None) if base.schema == REVISION_SCHEMA => {
            serde_json::to_vec(&(actor, Some(base), commands))?
        }
        (Some(base), None) => serde_json::to_vec(&(
            actor,
            Some(SchemaTwoBase {
                head: base.head,
                fingerprint: base.fingerprint,
            }),
            commands,
        ))?,
        (None, None) => serde_json::to_vec(&(actor, None::<SchemaTwoBase>, commands))?,
        (Some(base), Some(reason)) if base.schema == REVISION_SCHEMA => {
            serde_json::to_vec(&(actor, Some(base), commands, reason))?
        }
        (Some(base), Some(reason)) => serde_json::to_vec(&(
            actor,
            Some(SchemaTwoBase {
                head: base.head,
                fingerprint: base.fingerprint,
            }),
            commands,
            reason,
        ))?,
        (None, Some(reason)) => {
            serde_json::to_vec(&(actor, None::<SchemaTwoBase>, commands, reason))?
        }
    };
    Ok(crate::adf::sha256::sha256(&bytes))
}

/// One prose section's live blocks, each with the node that produced it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SectionBlocks {
    pub section: u32,
    pub blocks: Vec<(NodeId, Block)>,
}

/// The node ids of the live items, rows and cells of the promoted lists and
/// tables among `blocks`, so an agent can cite, comment on or edit one of them
/// by id: `{"block", "items"}` for a list, `{"block", "rows": [{"row",
/// "cells"}]}` for a table, in document order. A list or table that was never
/// promoted has no child ids and is not listed; its items and cells are
/// addressed by position.
pub fn child_ids<'a>(
    log: &OpLog,
    blocks: impl IntoIterator<Item = &'a (NodeId, Block)>,
) -> Vec<serde_json::Value> {
    blocks
        .into_iter()
        .filter_map(|(id, block)| match block {
            Block::List(_) => log.list_items(*id).map(|items| {
                serde_json::json!({
                    "block": id,
                    "items": items.into_iter().map(|(item, _)| item).collect::<Vec<_>>(),
                })
            }),
            Block::Table(_) => log.table_rows(*id).map(|rows| {
                let rows: Vec<_> = rows
                    .into_iter()
                    .map(|(row, cells)| {
                        serde_json::json!({
                            "row": row,
                            "cells": cells.into_iter().map(|(cell, _)| cell).collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                serde_json::json!({ "block": id, "rows": rows })
            }),
            _ => None,
        })
        .collect()
}

/// Every prose section's live blocks, in section order. Section 0 is always first.
pub fn section_views(log: &OpLog) -> Vec<SectionBlocks> {
    let mut views: BTreeMap<u32, Vec<(NodeId, Block)>> =
        log.sections_with_ids().into_iter().collect();
    if let Some(notebook) = log.notebook() {
        return notebook
            .pages()
            .map(|page| SectionBlocks {
                section: page.id,
                blocks: views.remove(&page.id).unwrap_or_default(),
            })
            .collect();
    }
    // A section empty at import can take its first block, so it is listed
    // (with no blocks) as soon as it can be addressed.
    for section in log.empty_at_import() {
        views.entry(section).or_default();
    }
    views
        .into_iter()
        .map(|(section, blocks)| SectionBlocks { section, blocks })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preview {
    pub base_revision: Option<Revision>,
    pub receipt: ChangeSet,
    /// Proposed blocks of the first prose section. Every section is in
    /// `sections`; workbook edits use the typed workbook below.
    pub blocks: Vec<(NodeId, Block)>,
    /// Proposed blocks of every prose section, in section order.
    pub sections: Vec<SectionBlocks>,
    pub workbook: Option<crate::sheet::Workbook>,
    /// Net modeled changes, in stable identity/address order. Includes hidden
    /// content and cached formula values; absence is represented by null.
    pub diff: Vec<SemanticChange>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SemanticChange {
    PdfAnnotation {
        id: NodeId,
        before: Option<crate::pdf_overlay::Annotation>,
        after: Option<crate::pdf_overlay::Annotation>,
    },
    Block {
        target: NodeId,
        /// The prose section the block is in, after the change (before it, for
        /// a deletion).
        section: u32,
        before: Option<Box<Block>>,
        after: Option<Box<Block>>,
        /// Positions in the flattened block sequence of all sections, in
        /// section order.
        before_index: Option<usize>,
        after_index: Option<usize>,
    },
    Cell {
        sheet: u32,
        row: u32,
        column: u32,
        before: Option<crate::sheet::Cell>,
        after: Option<crate::sheet::Cell>,
    },
    /// A style change, by value: the scope, the look every position takes, and
    /// the restore list of an undo. Its cells are not itemized, so a reviewer
    /// sees the change as it was requested. Its look is part of the proposal
    /// digest.
    Style {
        sheet: u32,
        scope: crate::cell_style::StyleScope,
        look: Option<crate::cell_style::Style>,
        restore: Option<Vec<crate::cell_style::StyleEntry>>,
    },
}

/// Every block of every section, keyed by node, with its position in the
/// flattened sequence and its section.
fn index_blocks(sections: &[SectionBlocks]) -> BTreeMap<NodeId, (usize, u32, &Block)> {
    let mut index = 0;
    let mut out = BTreeMap::new();
    for division in sections {
        for (id, block) in &division.blocks {
            out.insert(*id, (index, division.section, block));
            index += 1;
        }
    }
    out
}

fn semantic_diff(
    log: &OpLog,
    workbook: Option<&crate::sheet::Workbook>,
    staged: &Staged,
    sections: &[SectionBlocks],
) -> Vec<SemanticChange> {
    use std::collections::BTreeSet;
    let original = section_views(log);
    let before = index_blocks(&original);
    let after = index_blocks(sections);
    let mut diff = Vec::new();
    for target in staged
        .receipt
        .changed_nodes
        .iter()
        .copied()
        .map(|id| {
            if staged.log.is_child(id) {
                staged.log.owning_block(id)
            } else {
                id
            }
        })
        .collect::<BTreeSet<_>>()
    {
        let old = before.get(&target);
        let new = after.get(&target);
        // Compare the full modeled block, including runs and hidden content.
        // Unchanged peers whose positions shift are not separate edits.
        if serde_json::to_value(old.map(|(_, _, block)| *block)).expect("serializable block")
            == serde_json::to_value(new.map(|(_, _, block)| *block)).expect("serializable block")
        {
            continue;
        }
        diff.push(SemanticChange::Block {
            target,
            section: new.or(old).map_or(0, |(_, section, _)| *section),
            before: old.map(|(_, _, block)| Box::new((*block).clone())),
            after: new.map(|(_, _, block)| Box::new((*block).clone())),
            before_index: old.map(|(i, _, _)| *i),
            after_index: new.map(|(i, _, _)| *i),
        });
    }
    for (sheet, row, column) in staged
        .receipt
        .changed_cells
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
    {
        let cell = |book: Option<&crate::sheet::Workbook>| {
            book.and_then(|book| book.sheets.get(sheet as usize))
                .and_then(|sheet| sheet.cell(row, column))
                .cloned()
        };
        let before = cell(workbook);
        let after = cell(staged.workbook.as_ref());
        if before != after {
            diff.push(SemanticChange::Cell {
                sheet,
                row,
                column,
                before,
                after,
            });
        }
    }
    // A style change touches a range or whole lines, so it has no per-cell
    // entries. Its request is listed instead, so two changes that differ only in
    // their look do not share a preview, or a proposal digest.
    let applied: std::collections::HashSet<NodeId> =
        staged.receipt.operations.iter().copied().collect();
    for op in staged.log.ops().filter(|op| applied.contains(&op.id)) {
        if let Change::SetStyle {
            sheet,
            scope,
            look,
            restore,
        } = &op.change
        {
            diff.push(SemanticChange::Style {
                sheet: *sheet,
                scope: scope.clone(),
                look: look.clone(),
                restore: restore.clone(),
            });
        }
    }
    diff
}

/// Run exactly the commit validation and calculation on disposable state.
/// No history, actors, cells, saved markers, or UI state are mutated.
pub fn preview(
    log: &OpLog,
    workbook: Option<&crate::sheet::Workbook>,
    actor: Actor,
    authority: EditAuthority,
    transaction: Transaction,
) -> Result<Preview, Refusal> {
    preview_cancellable(log, workbook, actor, authority, transaction, None)
}

/// Cooperative-cancellation variant of [`preview`].
pub fn preview_cancellable(
    log: &OpLog,
    workbook: Option<&crate::sheet::Workbook>,
    actor: Actor,
    authority: EditAuthority,
    transaction: Transaction,
    cancel: Option<&CancelToken>,
) -> Result<Preview, Refusal> {
    let base_revision = transaction.base_revision;
    let mut staged =
        stage_cancellable_with_calc(log, workbook, actor, authority, transaction, cancel, None)?;
    staged.workbook = staged.workbook.or_else(|| workbook.cloned());
    if let Some(book) = staged.workbook.as_mut() {
        staged.pending_cells.flush(book);
    }
    let sections = section_views(&staged.log);
    let diff = if log.pdf_pages().is_some() {
        staged
            .receipt
            .changed_nodes
            .iter()
            .filter_map(|&id| {
                let before = log.pdf_annotation(id).flatten();
                let after = staged.log.pdf_annotation(id).flatten();
                (before != after).then(|| SemanticChange::PdfAnnotation {
                    id,
                    before: before.cloned(),
                    after: after.cloned(),
                })
            })
            .collect()
    } else {
        semantic_diff(log, workbook, &staged, &sections)
    };
    let blocks = sections
        .first()
        .map(|division| division.blocks.clone())
        .unwrap_or_default();
    Ok(Preview {
        base_revision,
        receipt: staged.receipt,
        blocks,
        sections,
        workbook: staged.workbook,
        diff,
    })
}

/// Validate and stage a complete batch before replacing the live log.
pub fn execute(
    log: &mut OpLog,
    actor: Actor,
    authority: EditAuthority,
    transaction: Transaction,
) -> Result<ChangeSet, Refusal> {
    execute_with_workbook(log, None, actor, authority, transaction)
}

/// Cooperative-cancellation variant of [`execute`].
pub fn execute_cancellable(
    log: &mut OpLog,
    actor: Actor,
    authority: EditAuthority,
    transaction: Transaction,
    cancel: Option<&CancelToken>,
) -> Result<ChangeSet, Refusal> {
    execute_with_workbook_cancellable(log, None, actor, authority, transaction, cancel)
}

/// Stage workbook and block changes together before committing either.
pub fn execute_with_workbook(
    log: &mut OpLog,
    workbook: Option<&mut crate::sheet::Workbook>,
    actor: Actor,
    authority: EditAuthority,
    transaction: Transaction,
) -> Result<ChangeSet, Refusal> {
    execute_with_workbook_cancellable(log, workbook, actor, authority, transaction, None)
}

/// Cooperative-cancellation variant of [`execute_with_workbook`]. Aborting at
/// any point returns [`CANCELLED_REFUSAL`] and leaves `log` and `workbook`
/// completely untouched.
pub fn execute_with_workbook_cancellable(
    log: &mut OpLog,
    workbook: Option<&mut crate::sheet::Workbook>,
    actor: Actor,
    authority: EditAuthority,
    transaction: Transaction,
    cancel: Option<&CancelToken>,
) -> Result<ChangeSet, Refusal> {
    execute_with_workbook_and_calc_cancellable(
        log,
        workbook,
        None,
        actor,
        authority,
        transaction,
        cancel,
    )
}

/// Cooperative-cancellation variant of [`execute_with_workbook`] that also
/// maintains a persistent [`crate::calc::CalcGraph`] for incremental
/// recalculation across transactions. On any refusal or cancellation, `log`
/// and `workbook` are left untouched and `calc_graph` is invalidated so its
/// cache cannot drift.
pub fn execute_with_workbook_and_calc_cancellable(
    log: &mut OpLog,
    workbook: Option<&mut crate::sheet::Workbook>,
    mut calc_graph: Option<&mut crate::calc::CalcGraph>,
    actor: Actor,
    authority: EditAuthority,
    transaction: Transaction,
    cancel: Option<&CancelToken>,
) -> Result<ChangeSet, Refusal> {
    if actor.is_agent && log.pdf_pages().is_some() {
        return Err(Refusal {
            because: "PDF annotations from an agent require a proposal".into(),
        });
    }
    let staged = match stage_cancellable_with_calc(
        log,
        workbook.as_deref(),
        actor,
        authority,
        transaction,
        cancel,
        calc_graph.as_deref_mut(),
    ) {
        Ok(staged) => staged,
        Err(refusal) => {
            if let Some(graph) = calc_graph {
                graph.invalidate_all();
            }
            return Err(refusal);
        }
    };
    if cancel.is_some_and(CancelToken::is_cancelled) {
        if let Some(graph) = calc_graph {
            graph.invalidate_all();
        }
        return Err(Refusal {
            because: CANCELLED_REFUSAL.into(),
        });
    }
    if staged.receipt.replayed || staged.receipt.operations.is_empty() {
        return Ok(staged.receipt);
    }
    Ok(staged.commit_with_calc(log, workbook, calc_graph))
}

pub(crate) struct Staged {
    pub(crate) log: OpLog,
    workbook: Option<crate::sheet::Workbook>,
    pending_cells: StagedCells,
    pub(crate) receipt: ChangeSet,
}

impl Staged {
    pub(crate) fn commit(
        self,
        log: &mut OpLog,
        workbook: Option<&mut crate::sheet::Workbook>,
    ) -> ChangeSet {
        self.commit_with_calc(log, workbook, None)
    }

    pub(crate) fn commit_with_calc(
        mut self,
        log: &mut OpLog,
        workbook: Option<&mut crate::sheet::Workbook>,
        mut calc_graph: Option<&mut crate::calc::CalcGraph>,
    ) -> ChangeSet {
        *log = self.log;
        if let Some(destination) = workbook {
            if let Some(mut updated) = self.workbook {
                self.pending_cells
                    .flush_with_calc(&mut updated, calc_graph.as_deref_mut());
                *destination = updated;
            } else {
                self.pending_cells.flush_with_calc(destination, calc_graph);
            }
        }
        self.receipt
    }
}

/// Cell writes a transaction has staged but not yet merged into its workbook.
///
/// Inserting at many addresses would repeatedly shift the sorted cell vector.
/// Keep the latest write at each address here so reads see the staged value.
/// [`StagedCells::flush`] applies the writes when a command needs the complete
/// workbook or when the transaction commits.
#[derive(Default)]
pub(crate) struct StagedCells {
    writes: BTreeMap<(u32, u32, u32), Option<crate::sheet::Cell>>,
}

impl StagedCells {
    /// The cell at an address as the transaction so far leaves it.
    pub(crate) fn cell<'a>(
        &'a self,
        book: &'a crate::sheet::Workbook,
        sheet: u32,
        row: u32,
        column: u32,
    ) -> Option<&'a crate::sheet::Cell> {
        match self.writes.get(&(sheet, row, column)) {
            Some(staged) => staged.as_ref(),
            None => book
                .sheets
                .get(sheet as usize)
                .and_then(|worksheet| worksheet.cell(row, column)),
        }
    }

    fn flush(&mut self, book: &mut crate::sheet::Workbook) {
        self.flush_with_calc(book, None);
    }

    /// Apply a single write directly or merge a batch in one pass per sheet,
    /// marking each written/cleared cell dirty in `calc_graph` if provided.
    fn flush_with_calc(
        &mut self,
        book: &mut crate::sheet::Workbook,
        calc_graph: Option<&mut crate::calc::CalcGraph>,
    ) {
        if self.writes.is_empty() {
            return;
        }
        if self.writes.len() == 1
            && let Some(((sheet, row, column), cell)) = self.writes.pop_first()
        {
            if let Some(worksheet) = book.sheets.get_mut(sheet as usize) {
                match cell {
                    Some(cell) => worksheet.set(cell),
                    None => {
                        worksheet.clear(row, column);
                    }
                }
            }
            if let Some(graph) = calc_graph {
                graph.mark_cell_changed(book, (sheet as usize, row, column));
            }
            return;
        }
        let mut touched: Vec<(usize, u32, u32)> = if calc_graph.is_some() {
            Vec::with_capacity(self.writes.len())
        } else {
            Vec::new()
        };
        let mut per_sheet: BTreeMap<u32, BTreeMap<(u32, u32), Option<crate::sheet::Cell>>> =
            BTreeMap::new();
        for ((sheet, row, column), cell) in std::mem::take(&mut self.writes) {
            if calc_graph.is_some() {
                touched.push((sheet as usize, row, column));
            }
            per_sheet
                .entry(sheet)
                .or_default()
                .insert((row, column), cell);
        }
        for (sheet, mut edits) in per_sheet {
            if let Some(worksheet) = book.sheets.get_mut(sheet as usize) {
                worksheet.apply_batch(&mut edits);
            }
        }
        if let Some(graph) = calc_graph {
            for addr in touched {
                graph.mark_cell_changed(book, addr);
            }
        }
    }
}

/// Splits a sheet command's undo payload into the sheet it carries (only a
/// restored removal has one) and the restore the change applies after it.
/// The command that makes a slide edit, with every identity and position named.
/// The commands that copy slide `id`. The blocks go in last first, each at the
/// head of the new slide, because the identity of an insert is only known once
/// it is applied and so cannot be named as the next one's anchor.
fn duplicate_steps(log: &OpLog, id: u32) -> Result<Vec<Command>, Refusal> {
    let refuse = |because: &str| Refusal {
        because: because.into(),
    };
    if log.slide_base().is_none() {
        return Err(refuse("this document is not a presentation"));
    }
    let slides = log.slides();
    let Some(at) = slides.iter().position(|slide| slide.id == id) else {
        return Err(refuse("that slide does not exist"));
    };
    let copy = crate::slides::next_id(log);
    let mut steps = vec![Command::AddSlide {
        at: Some(at as u32 + 1),
        title: slides[at].title.clone(),
        notes: Some(slides[at].notes.clone()),
        id: Some(copy),
    }];
    let blocks = log
        .sections_with_ids()
        .into_iter()
        .find(|(section, _)| *section == id)
        .map(|(_, blocks)| blocks)
        .unwrap_or_default();
    steps.extend(
        blocks
            .into_iter()
            .rev()
            .map(|(_, block)| Command::InsertBlock {
                after: None,
                block,
                section: Some(copy),
            }),
    );
    Ok(steps)
}

/// Why `block` cannot be put in the document, as far as frames go: a frame is a
/// sound box placed directly on a slide.
fn frame_refusal(log: &OpLog, block: &Block) -> Result<(), &'static str> {
    match block {
        Block::Frame(_) if log.slide_base().is_none() => {
            Err("frames are placed on slides, and this document has none")
        }
        Block::Frame(frame) => frame.problem().map_or(Ok(()), Err),
        other if crate::doc::holds_frame(std::slice::from_ref(other)) => {
            Err("a frame is placed directly on a slide, not inside another block")
        }
        _ => Ok(()),
    }
}

fn slide_command(edit: crate::slides::SlideEdit) -> Command {
    use crate::slides::SlideEdit as E;
    match edit {
        E::Add {
            id,
            at,
            title,
            notes,
        } => Command::AddSlide {
            at: Some(at),
            title,
            notes: Some(notes),
            id: Some(id),
        },
        E::Remove { id } => Command::RemoveSlide { id },
        E::Move { id, to } => Command::MoveSlide { id, to },
        E::SetTitle { id, title } => Command::SetSlideTitle { id, title },
        E::SetNotes { id, notes } => Command::SetSlideNotes { id, notes },
    }
}

fn split_restore(
    restore: Option<Box<SheetRestore>>,
) -> (Option<crate::sheet::Sheet>, SheetRestore) {
    match restore {
        None => (None, SheetRestore::default()),
        Some(restore) => {
            let SheetRestore {
                sheet,
                cells,
                defined_names,
            } = *restore;
            (
                sheet,
                SheetRestore {
                    sheet: None,
                    cells,
                    defined_names,
                },
            )
        }
    }
}

/// Stages one sheet edit on `book`, and returns the edit that undoes it with
/// what that undo must put back. Refused, with `book` unchanged, when the edit
/// does not apply.
fn stage_sheet_edit(
    book: &mut crate::sheet::Workbook,
    edit: &SheetEdit,
    restore: &SheetRestore,
) -> Result<(SheetEdit, SheetRestore), Refusal> {
    let refuse = |because: String| Refusal { because };
    let undo = crate::sheet_edit::sheet_inverse(book, edit, restore).map_err(refuse)?;
    book.apply_sheet_edit(edit, restore).map_err(refuse)?;
    Ok(undo)
}

/// The command that undoes a staged sheet edit. An undo of a removal carries the
/// sheet back; every other undo carries only what it must restore.
fn sheet_undo_command(edit: SheetEdit, restore: SheetRestore) -> Command {
    let optional = |restore: SheetRestore| (!restore.is_empty()).then(|| Box::new(restore));
    match edit {
        SheetEdit::Add { index, sheet } => {
            let name = sheet.name.clone();
            Command::AddSheet {
                name,
                index: Some(index),
                restore: Some(Box::new(SheetRestore {
                    sheet: Some(*sheet),
                    ..restore
                })),
            }
        }
        SheetEdit::Remove { index } => Command::RemoveSheet {
            sheet: index,
            restore: optional(restore),
        },
        SheetEdit::Rename { index, name } => Command::RenameSheet {
            sheet: index,
            name,
            restore: optional(restore),
        },
        SheetEdit::Move { index, to } => Command::MoveSheet { sheet: index, to },
        SheetEdit::SetHidden { index, hidden } => Command::SetSheetHidden {
            sheet: index,
            hidden,
        },
        SheetEdit::Resize {
            index,
            axis,
            at,
            sizes,
        } => Command::Resize {
            sheet: index,
            axis,
            at,
            sizes,
        },
    }
}

fn validate_rationale(raw: Option<String>) -> Result<Option<String>, Refusal> {
    let Some(text) = raw else {
        return Ok(None);
    };
    if text.is_empty() {
        return Ok(None);
    }
    if text.len() > MAX_RATIONALE_BYTES {
        return Err(Refusal {
            because: "the rationale is longer than 4096 bytes".into(),
        });
    }
    if text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t')
    {
        return Err(Refusal {
            because: "rationale must not contain control characters".into(),
        });
    }
    Ok(Some(text))
}

/// Whether two sequences of items, rows or cells are the same.
fn same<T: serde::Serialize>(a: &[T], b: &[T]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| serde_json::to_value(a).ok() == serde_json::to_value(b).ok())
}

/// A list or table change to make as child edits.
enum Lowered<'a> {
    List(&'a crate::doc::List, &'a crate::doc::List),
    Table(&'a crate::doc::Table, &'a crate::doc::Table),
}

/// One step of turning one sequence into another: keep old `i` as new `j`,
/// change old `i` into new `j`, remove old `i`, or add new `j`.
enum Step {
    Keep(usize),
    Change(usize, usize),
    Remove(usize),
    Add(usize),
}

/// The steps from `old` to `new`, in order. Equal elements are matched by a
/// longest common subsequence, so an element inserted or removed in the middle
/// leaves the others untouched; in each gap between matches, elements are
/// changed pairwise, then the rest of old removed or the rest of new added.
fn steps<T: serde::Serialize>(old: &[T], new: &[T]) -> Vec<Step> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    let mut matches = common(old, new).into_iter();
    loop {
        let (to_i, to_j) = matches.next().unwrap_or((old.len(), new.len()));
        while i < to_i && j < to_j {
            out.push(Step::Change(i, j));
            i += 1;
            j += 1;
        }
        out.extend((i..to_i).map(Step::Remove));
        out.extend((j..to_j).map(Step::Add));
        if to_i == old.len() && to_j == new.len() {
            return out;
        }
        out.push(Step::Keep(to_i));
        i = to_i + 1;
        j = to_j + 1;
    }
}

/// The positions of a longest common subsequence of equal elements, in order.
/// Positional (no matches) for sequences too long to compare in quadratic time.
fn common<T: serde::Serialize>(a: &[T], b: &[T]) -> Vec<(usize, usize)> {
    if a.len().saturating_mul(b.len()) > 4_000_000 {
        return Vec::new();
    }
    let key = |item: &T| serde_json::to_vec(item).unwrap_or_default();
    let (a, b): (Vec<_>, Vec<_>) = (a.iter().map(key).collect(), b.iter().map(key).collect());
    let mut table = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            table[i][j] = if a[i] == b[j] {
                table[i + 1][j + 1] + 1
            } else {
                table[i + 1][j].max(table[i][j + 1])
            };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            out.push((i, j));
            i += 1;
            j += 1;
        } else if table[i + 1][j] >= table[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// One child edit, with its undo and redo.
type ChildStep = (NodeId, Command, Command);

/// Pushes child edits onto the staged log, recording what each invalidates.
struct Pusher<'a> {
    staged: &'a mut OpLog,
    invalidated: &'a mut Invalidation,
    at: (u64, u64),
}

impl Pusher<'_> {
    fn push(&mut self, change: Change) -> NodeId {
        record_invalidation(self.staged, &change, None, false, self.invalidated);
        self.staged.push(self.at.0, self.at.1, change)
    }

    fn replace(&mut self, target: NodeId, old: Block, new: Block) -> ChildStep {
        let operation = self.push(Change::Replace {
            target,
            block: new.clone(),
        });
        (
            operation,
            Command::ReplaceBlock { target, block: old },
            Command::ReplaceBlock { target, block: new },
        )
    }

    fn delete(&mut self, target: NodeId) -> ChildStep {
        let operation = self.push(Change::Delete { target });
        (
            operation,
            Command::RestoreBlock { target },
            Command::DeleteBlock { target },
        )
    }

    fn inserted(&mut self, change: Change) -> ChildStep {
        let operation = self.push(change);
        (
            operation,
            Command::DeleteBlock { target: operation },
            Command::RestoreBlock { target: operation },
        )
    }
}

/// Make the change from list `old` to list `new` as edits to its items, each
/// with its undo and redo: a numbering change to the list itself, then the
/// [`steps`] between the items: a replace of each changed item, a delete of
/// each removed one and an insert of each added one.
///
/// A list that is not promoted is promoted first: an insert of each of its
/// items, under the list, naming its position in `old`. Those inserts change no
/// content, so they take no part in undo, and two replicas promoting the same
/// list name the same items (see [`Change::InsertItem`]).
fn lower_list(
    staged: &mut OpLog,
    list: NodeId,
    old: &crate::doc::List,
    new: &crate::doc::List,
    at: (u64, u64),
    invalidated: &mut Invalidation,
) -> Vec<ChildStep> {
    use crate::adf::oplog::item_block;
    let numbering = |from: &crate::doc::List| Command::SetBlockStyle {
        target: list,
        align: None,
        indent: None,
        heading_level: None,
        ordered: Some(from.ordered),
        start: Some(from.start),
    };
    let ids: Option<Vec<NodeId>> = staged
        .list_items(list)
        .map(|items| items.into_iter().map(|(id, _)| id).collect());
    let mut out = Pusher {
        staged,
        invalidated,
        at,
    };
    let mut steps_made = Vec::new();
    if old.ordered != new.ordered || old.start != new.start {
        // The items a promoted list's own content carries are ignored.
        let block = Block::List(crate::doc::List {
            ordered: new.ordered,
            start: new.start,
            items: Vec::new(),
        });
        let operation = out.push(Change::Replace {
            target: list,
            block,
        });
        steps_made.push((operation, numbering(old), numbering(new)));
    }
    let ids = ids.unwrap_or_else(|| {
        let mut left = None;
        (0..old.items.len())
            .map(|base| {
                let id = out.push(Change::InsertItem {
                    parent: list,
                    left,
                    item: old.items[base].clone(),
                    base: Some(base as u32),
                });
                left = Some(id);
                id
            })
            .collect()
    });
    debug_assert_eq!(ids.len(), old.items.len());
    let mut last: Option<NodeId> = None;
    for step in steps(&old.items, &new.items) {
        match step {
            Step::Keep(i) => last = Some(ids[i]),
            Step::Change(i, j) => {
                steps_made.push(out.replace(
                    ids[i],
                    item_block(old.items[i].clone()),
                    item_block(new.items[j].clone()),
                ));
                last = Some(ids[i]);
            }
            Step::Remove(i) => steps_made.push(out.delete(ids[i])),
            Step::Add(j) => {
                let step = out.inserted(Change::InsertItem {
                    parent: list,
                    left: last,
                    item: new.items[j].clone(),
                    base: None,
                });
                last = Some(step.0);
                steps_made.push(step);
            }
        }
    }
    steps_made
}

/// Make the change from table `old` to table `new` as edits to its rows and
/// cells, as [`lower_list`] does for items: a change to the caption, header
/// rows or column widths to the table itself, undone by
/// `set_table_attributes`; then the [`steps`] between the rows, where a changed
/// row is the steps between its cells, a removed row is deleted with its
/// cells, and an added row is inserted with each of its cells.
///
/// A table that is not promoted is promoted first: an insert of each row under
/// the table and of each cell under its row, naming their positions in `old`.
fn lower_table(
    staged: &mut OpLog,
    table: NodeId,
    old: &crate::doc::Table,
    new: &crate::doc::Table,
    at: (u64, u64),
    invalidated: &mut Invalidation,
) -> Vec<ChildStep> {
    use crate::adf::oplog::cell_block;
    let attributes = |from: &crate::doc::Table| Command::SetTableAttributes {
        target: table,
        caption: from.caption.clone(),
        header_rows: from.header_rows,
        column_widths: from.column_widths.clone(),
    };
    let promoted: Option<Vec<(NodeId, Vec<NodeId>)>> = staged.table_rows(table).map(|rows| {
        rows.into_iter()
            .map(|(row, cells)| (row, cells.into_iter().map(|(id, _)| id).collect()))
            .collect()
    });
    let mut out = Pusher {
        staged,
        invalidated,
        at,
    };
    let mut made = Vec::new();
    if old.caption != new.caption
        || old.header_rows != new.header_rows
        || !same(&old.column_widths, &new.column_widths)
    {
        // The rows a promoted table's own content carries are ignored.
        let block = Block::Table(crate::doc::Table {
            caption: new.caption.clone(),
            header_rows: new.header_rows,
            column_widths: new.column_widths.clone(),
            rows: Vec::new(),
        });
        let operation = out.push(Change::Replace {
            target: table,
            block,
        });
        made.push((operation, attributes(old), attributes(new)));
    }
    let rows = promoted.unwrap_or_else(|| {
        let mut left_row = None;
        old.rows
            .iter()
            .enumerate()
            .map(|(base, row)| {
                let id = out.push(Change::InsertRow {
                    parent: table,
                    left: left_row,
                    base: Some(base as u32),
                });
                left_row = Some(id);
                let mut left = None;
                let cells = row
                    .cells
                    .iter()
                    .enumerate()
                    .map(|(base, cell)| {
                        let cell = out.push(Change::InsertCell {
                            parent: id,
                            left,
                            cell: cell.clone(),
                            base: Some(base as u32),
                        });
                        left = Some(cell);
                        cell
                    })
                    .collect();
                (id, cells)
            })
            .collect()
    });
    debug_assert_eq!(rows.len(), old.rows.len());
    let mut last_row: Option<NodeId> = None;
    for step in steps(&old.rows, &new.rows) {
        match step {
            Step::Keep(i) => last_row = Some(rows[i].0),
            Step::Change(i, j) => {
                let (row, cells) = &rows[i];
                let (before, after) = (&old.rows[i].cells, &new.rows[j].cells);
                let mut last = None;
                for step in steps(before, after) {
                    match step {
                        Step::Keep(c) => last = Some(cells[c]),
                        Step::Change(c, d) => {
                            made.push(out.replace(
                                cells[c],
                                cell_block(before[c].clone()),
                                cell_block(after[d].clone()),
                            ));
                            last = Some(cells[c]);
                        }
                        Step::Remove(c) => made.push(out.delete(cells[c])),
                        Step::Add(d) => {
                            let step = out.inserted(Change::InsertCell {
                                parent: *row,
                                left: last,
                                cell: after[d].clone(),
                                base: None,
                            });
                            last = Some(step.0);
                            made.push(step);
                        }
                    }
                }
                last_row = Some(*row);
            }
            Step::Remove(i) => made.push(out.delete(rows[i].0)),
            Step::Add(j) => {
                let step = out.inserted(Change::InsertRow {
                    parent: table,
                    left: last_row,
                    base: None,
                });
                let row = step.0;
                made.push(step);
                let mut left = None;
                for cell in &new.rows[j].cells {
                    let step = out.inserted(Change::InsertCell {
                        parent: row,
                        left,
                        cell: cell.clone(),
                        base: None,
                    });
                    left = Some(step.0);
                    made.push(step);
                }
                last_row = Some(row);
            }
        }
    }
    made
}

fn record_invalidation(
    log: &OpLog,
    change: &Change,
    previous_pdf_page: Option<u32>,
    is_place_frame: bool,
    invalidated: &mut Invalidation,
) {
    let record_section = |section: u32, invalidated: &mut Invalidation| {
        invalidated.sections.push(section);
        if log.slide_base().is_some() {
            invalidated.slides.push(section);
        }
    };
    match change {
        Change::Insert { parent, .. } => {
            if let Some(section) = section_of_parent(*parent) {
                record_section(section, invalidated);
            }
            invalidated.layout = true;
            invalidated.index = true;
        }
        Change::InsertItem { parent, .. }
        | Change::InsertRow { parent, .. }
        | Change::InsertCell { parent, .. } => {
            let block = log.owning_block(*parent);
            if let Some(section) = log.parent_of(block).and_then(section_of_parent) {
                record_section(section, invalidated);
            }
            invalidated.layout = true;
            invalidated.index = true;
        }
        Change::Replace { target, .. } | Change::Delete { target } | Change::Restore { target } => {
            let block = log.owning_block(*target);
            if let Some(section) = log.parent_of(block).and_then(section_of_parent) {
                record_section(section, invalidated);
            }
            invalidated.layout = true;
            if !is_place_frame {
                invalidated.index = true;
            }
        }
        Change::SetCell { sheet, .. } | Change::ClearCell { sheet, .. } => {
            invalidated.sheets.push(*sheet);
            invalidated.layout = true;
            invalidated.index = true;
        }
        Change::SetStyle { sheet, .. } => {
            invalidated.sheets.push(*sheet);
            invalidated.layout = true;
        }
        Change::Structure { sheet, .. } | Change::MergeCells { sheet, .. } => {
            invalidated.sheets.push(*sheet);
            invalidated.layout = true;
            invalidated.index = true;
            invalidated.workbook_structure = true;
        }
        Change::SheetStructure { edit, .. } => {
            match edit {
                SheetEdit::Add { index, .. }
                | SheetEdit::Remove { index }
                | SheetEdit::Rename { index, .. }
                | SheetEdit::SetHidden { index, .. }
                | SheetEdit::Resize { index, .. } => invalidated.sheets.push(*index),
                SheetEdit::Move { index, to } => {
                    invalidated.sheets.push(*index);
                    invalidated.sheets.push(*to);
                }
            }
            invalidated.layout = true;
            invalidated.workbook_structure = true;
            if !matches!(edit, SheetEdit::Resize { .. }) {
                invalidated.index = true;
            }
        }
        Change::SlideStructure { edit } => {
            use crate::slides::SlideEdit as E;
            let id = match edit {
                E::Add { id, .. }
                | E::Remove { id }
                | E::Move { id, .. }
                | E::SetTitle { id, .. }
                | E::SetNotes { id, .. } => *id,
            };
            invalidated.slides.push(id);
            invalidated.sections.push(id);
            invalidated.layout = true;
            invalidated.index = true;
        }
        Change::NotebookStructure { edit } => {
            use crate::notebook::NotebookEdit as N;
            match edit {
                N::AddPage { id: Some(id), .. }
                | N::RemovePage { id }
                | N::ToggleTag { id, .. }
                | N::RenamePage { id, .. } => invalidated.sections.push(*id),
                _ => {}
            }
            invalidated.layout = true;
            invalidated.index = true;
        }
        Change::PdfAnnotation { annotation, .. } => {
            if let Some(page) = previous_pdf_page {
                invalidated.pages.push(page);
            }
            if let Some(ann) = annotation {
                invalidated.pages.push(ann.page() as u32);
            }
        }
        Change::Transaction { .. }
        | Change::Proposal { .. }
        | Change::ProposalResolution { .. }
        | Change::Compaction { .. }
        | Change::StyleBase { .. }
        | Change::Comment { .. } => {}
    }
}

/// Shared staging avoids a second full log/workbook copy for dry runs.
pub(crate) fn stage(
    log: &OpLog,
    workbook: Option<&crate::sheet::Workbook>,
    actor: Actor,
    authority: EditAuthority,
    transaction: Transaction,
) -> Result<Staged, Refusal> {
    stage_cancellable(log, workbook, actor, authority, transaction, None)
}

pub(crate) fn stage_cancellable(
    log: &OpLog,
    workbook: Option<&crate::sheet::Workbook>,
    actor: Actor,
    authority: EditAuthority,
    transaction: Transaction,
    cancel: Option<&CancelToken>,
) -> Result<Staged, Refusal> {
    stage_cancellable_with_calc(log, workbook, actor, authority, transaction, cancel, None)
}

pub(crate) fn stage_cancellable_with_calc(
    log: &OpLog,
    workbook: Option<&crate::sheet::Workbook>,
    actor: Actor,
    authority: EditAuthority,
    mut transaction: Transaction,
    cancel: Option<&CancelToken>,
    mut calc_graph: Option<&mut crate::calc::CalcGraph>,
) -> Result<Staged, Refusal> {
    let refuse = |because: &str| Refusal {
        because: because.into(),
    };
    let check_cancelled = || {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            Err(Refusal {
                because: CANCELLED_REFUSAL.into(),
            })
        } else {
            Ok(())
        }
    };
    check_cancelled()?;
    if !authority.can_edit || authority.actor != transaction.actor || actor.id != transaction.actor
    {
        return Err(refuse("the caller lacks editing authority for this actor"));
    }
    if actor.id == 0 {
        return Err(refuse("actor zero is reserved for the root"));
    }
    if transaction
        .base_revision
        .is_some_and(|base| base.schema != LEGACY_REVISION_SCHEMA && base.schema != REVISION_SCHEMA)
    {
        return Err(refuse(
            "base_revision uses a revision schema this build does not recognize; refresh the document state",
        ));
    }
    let rationale = validate_rationale(transaction.rationale.take())?;
    let current_revision = revision(log);
    let retry = transaction
        .idempotency_key
        .as_ref()
        .map(|key| {
            if key.is_empty() || key.len() > 256 || key.chars().any(char::is_control) {
                return Err(refuse(
                    "idempotency_key must contain 1–256 UTF-8 bytes without control characters",
                ));
            }
            let fingerprint = request_fingerprint(
                transaction.actor,
                transaction.base_revision,
                &transaction.commands,
                rationale.as_deref(),
            )
            .map_err(|_| refuse("the request cannot be fingerprinted"))?;
            Ok((
                key.clone(),
                fingerprint,
                retry_schema(transaction.base_revision),
            ))
        })
        .transpose()?;
    if let Some((key, fingerprint, schema)) = &retry {
        let matches: Vec<_> = log
            .ops()
            .filter_map(|op| {
                if op.author != transaction.actor {
                    return None;
                }
                let Change::Transaction { entry } = &op.change else {
                    return None;
                };
                entry
                    .retry
                    .as_ref()
                    .filter(|retry| retry.key == *key)
                    .map(|retry| (op.id, retry.as_ref()))
            })
            // Records of transactions a compaction dropped stay recognized.
            .chain(crate::compaction::retained_retries(
                log,
                transaction.actor,
                key,
            ))
            .collect();
        if matches.len() > 1 {
            return Err(refuse(
                "the idempotency key has divergent committed records; resolve history before retrying",
            ));
        }
        if let Some((id, saved)) = matches.first() {
            // A record is recognized only under the same base schema it was
            // recorded with. A schema-2 record cannot be matched by a schema-3
            // base: the old base cannot be recomputed from a later state.
            if saved.base_schema != *schema || saved.fingerprint != *fingerprint {
                return Err(refuse(
                    "the idempotency key was already used for a different request",
                ));
            }
            let mut receipt = saved.receipt.clone();
            receipt.transaction = Some(*id);
            receipt.revision = current_revision;
            receipt.replayed = true;
            return Ok(Staged {
                log: log.clone(),
                workbook: None,
                pending_cells: StagedCells::default(),
                receipt,
            });
        }
    }
    if !matches_current(log, current_revision, transaction.base_revision) {
        if transaction
            .base_revision
            .is_some_and(|base| crate::compaction::token_was_compacted(log, base))
        {
            return Err(refuse(crate::compaction::COMPACTED_TOKEN_REFUSAL));
        }
        return Err(refuse(
            "the document revision changed; refresh before retrying",
        ));
    }
    let (commands, action) = crate::history::expand(log, workbook, &transaction.commands)?;
    transaction.commands = commands;
    let plan = crate::history::plan_coalescing(
        log,
        transaction.actor,
        transaction.timestamp,
        transaction.coalesce.as_ref(),
        &transaction.commands,
        &action,
    )?;
    let mut history = crate::history::Entry {
        operations: Vec::new(),
        undo: Vec::new(),
        redo: Vec::new(),
        action,
        before: [0; 32],
        after: [0; 32],
        retry: None,
        coalesce: None,
        rationale: rationale.clone(),
    };
    let budget = transaction
        .commands
        .iter()
        .try_fold(1_u64, |total, command| {
            let operations = if matches!(command, Command::Recalculate) {
                workbook
                    .map_or(0, |book| book.cell_count() as u64)
                    .saturating_add(transaction.commands.len() as u64)
            } else {
                1
            };
            total.checked_add(operations)
        });
    if budget
        .and_then(|budget| {
            log.ops()
                .next_back()
                .map_or(0, |op| op.id.counter)
                .checked_add(budget)
        })
        .is_none()
    {
        return Err(refuse("the operation counter is exhausted"));
    }
    let mut staged = log.clone();
    if workbook.is_some()
        && transaction.commands.iter().any(|command| {
            !matches!(
                command,
                Command::SetCell { .. }
                    | Command::ClearCell { .. }
                    | Command::SetStyle { .. }
                    | Command::StructuralEdit { .. }
                    | Command::MergeCells { .. }
                    | Command::UnmergeCells { .. }
                    | Command::AddSheet { .. }
                    | Command::RemoveSheet { .. }
                    | Command::RenameSheet { .. }
                    | Command::MoveSheet { .. }
                    | Command::SetSheetHidden { .. }
                    | Command::Resize { .. }
                    | Command::Recalculate
            )
        })
    {
        return Err(refuse(
            "workbooks require typed cell commands, not display-block edits",
        ));
    }
    if log.pdf_pages().is_some()
        && transaction
            .commands
            .iter()
            .any(|command| !command.is_pdf_annotation())
    {
        return Err(refuse("PDF documents accept annotation commands"));
    }
    // Keep cell-only transactions sparse until commit. The full copy is needed
    // when a command can read or change the entire workbook.
    let mut staged_workbook = workbook
        .filter(|_| !transaction.commands.iter().all(Command::is_cell_write))
        .cloned();
    let mut pending = StagedCells::default();
    let mut invalidated = Invalidation::default();
    let mut result = ChangeSet {
        replayed: false,
        transaction: None,
        revision: current_revision,
        operations: Vec::new(),
        changed_nodes: Vec::new(),
        changed_cells: Vec::new(),
        warnings: Vec::new(),
        rationale: rationale.clone(),
        invalidated: None,
        recalc: None,
    };
    let mut queue: std::collections::VecDeque<Command> = transaction.commands.into();
    while let Some(command) = queue.pop_front() {
        check_cancelled()?;
        // A duplicate becomes the operations that build the copy, read from the
        // state this command sees, including earlier commands of the batch.
        if let Command::DuplicateSlide { id } = command {
            for step in duplicate_steps(&staged, id)?.into_iter().rev() {
                queue.push_front(step);
            }
            continue;
        }
        // Only cell writes may stay staged; every other command reads or
        // changes whole sheets, so the workbook must be current first.
        if !command.is_cell_write()
            && let Some(book) = staged_workbook.as_mut()
        {
            pending.flush_with_calc(book, calc_graph.as_deref_mut());
        }
        if matches!(command, Command::Recalculate) {
            let Some(book) = staged_workbook.as_mut() else {
                return Err(refuse("recalculation requires a typed workbook"));
            };
            let Some((report, deltas, unstored)) = crate::calc::recalculate_with_deltas_cancellable(
                book,
                calc_graph.as_deref_mut(),
                cancel,
            ) else {
                return Err(refuse(CANCELLED_REFUSAL));
            };
            let effects = result.recalc.get_or_insert_with(RecalcEffects::default);
            effects.evaluated += report.evaluated;
            effects.cycles.extend(report.cycles.iter().cloned());
            effects.unparsed.extend(
                report
                    .unparsed
                    .iter()
                    .map(|(sheet, cell, why)| (sheet.clone(), cell.clone(), why.to_string())),
            );
            effects
                .unsupported
                .extend(report.unsupported.iter().cloned());
            result
                .warnings
                .extend(report.cycles.iter().map(|(sheet, cell)| {
                    format!("circular formula {sheet}!{cell}: cached value preserved")
                }));
            result
                .warnings
                .extend(report.unparsed.iter().map(|(sheet, cell, why)| {
                    format!("formula {sheet}!{cell} could not be parsed: {why}")
                }));
            // Only a formula with nothing stored takes #NAME?; the others keep
            // what they had, and the warning says which case applied.
            result
                .warnings
                .extend(report.unsupported.iter().map(|(sheet, cell, function)| {
                    let stored = match unstored.contains(&(sheet.clone(), cell.clone())) {
                        true => "no cached value, so it shows #NAME?",
                        false => "cached value preserved",
                    };
                    format!("formula {sheet}!{cell} uses unsupported function {function}: {stored}")
                }));
            for delta in deltas {
                let sheet = delta.sheet as u32;
                let old = delta.previous;
                let updated = delta.updated;
                history.undo.push(Command::SetCell { sheet, cell: old });
                history.redo.push(Command::SetCell {
                    sheet,
                    cell: updated.clone(),
                });
                let operation = staged.push(
                    transaction.actor,
                    transaction.timestamp,
                    Change::SetCell {
                        sheet,
                        cell: updated.clone(),
                        look: crate::cell_style::look_of_index(&book.styles, updated.style),
                    },
                );
                result.operations.push(operation);
                let address = (sheet, updated.row, updated.column);
                if !result.changed_cells.contains(&address) {
                    result.changed_cells.push(address);
                }
                if !effects.changed_cells.contains(&address) {
                    effects.changed_cells.push(address);
                }
                invalidated.sheets.push(sheet);
                invalidated.layout = true;
                invalidated.index = true;
            }
            continue;
        }
        // Materializing clones every block, and a workbook seeds the log with its
        // whole rendered table: doing it per cell command cost ~20 ms each.
        let live = if matches!(
            command,
            Command::InsertBlock { .. }
                | Command::ReplaceBlock { .. }
                | Command::DeleteBlock { .. }
                | Command::RestoreBlock { .. }
                | Command::PlaceFrame { .. }
                | Command::SetNoteTask { .. }
                | Command::EditTableCell { .. }
                | Command::InsertTableRow { .. }
                | Command::DeleteTableRow { .. }
                | Command::EditListItem { .. }
                | Command::InsertListItem { .. }
                | Command::DeleteListItem { .. }
                | Command::EditNestedBlock { .. }
                | Command::EditInlineRun { .. }
                | Command::SetBlockStyle { .. }
                | Command::SetTableAttributes { .. }
        ) {
            staged.live_blocks()
        } else {
            Vec::new()
        };
        let live: Vec<_> = if staged.notebook_base().is_some() {
            let allowed: std::collections::HashSet<_> = staged
                .notebook()
                .unwrap()
                .pages()
                .map(|page| section_parent(page.id))
                .collect();
            live.into_iter()
                .filter(|(node, _)| {
                    staged
                        .parent_of(*node)
                        .is_some_and(|parent| allowed.contains(&parent))
                })
                .collect()
        } else {
            live
        };
        let exists = |id: NodeId| live.iter().any(|(node, _)| *node == id);
        // A child node (a list item, a table row or cell) whose block is live:
        // undo and redo address them by id, and so can an agent that read them.
        let is_child = |id: NodeId| staged.is_child(id);
        let live_child = |id: NodeId| {
            let (block, content) = staged.child_block(id)?;
            (exists(block) && staged.child_is_live(id)).then_some(content)
        };
        let is_layout_only = matches!(
            command,
            Command::PlaceFrame { .. }
                | Command::SetBlockStyle { .. }
                | Command::EditInlineRun { text: None, .. }
        );
        let previous_pdf_page = match &command {
            Command::SetPdfAnnotation { id: Some(id), .. }
            | Command::RemovePdfAnnotation { id } => staged
                .pdf_annotation(*id)
                .flatten()
                .map(|ann| ann.page() as u32),
            _ => None,
        };
        let mut redo = command.clone();
        let mut inverse = None;
        let (change, target) = match command {
            Command::Undo { .. } | Command::Redo { .. } => {
                return Err(refuse("nested undo/redo history is invalid"));
            }
            Command::SetPdfAnnotation { id, annotation } => {
                let pages = staged
                    .pdf_pages()
                    .ok_or_else(|| refuse("this document has no PDF to annotate"))?;
                annotation.validate(pages).map_err(refuse)?;
                let (id, previous) = match id {
                    Some(id) => (
                        id,
                        staged
                            .pdf_annotation(id)
                            .ok_or_else(|| refuse("the PDF annotation ID does not exist"))?,
                    ),
                    None => (
                        NodeId {
                            counter: staged.next_counter(),
                            actor: transaction.actor,
                        },
                        None,
                    ),
                };
                if previous == Some(&annotation) {
                    continue;
                }
                inverse = Some(match previous {
                    Some(before) => Command::SetPdfAnnotation {
                        id: Some(id),
                        annotation: before.clone(),
                    },
                    None => Command::RemovePdfAnnotation { id },
                });
                redo = Command::SetPdfAnnotation {
                    id: Some(id),
                    annotation: annotation.clone(),
                };
                (
                    Change::PdfAnnotation {
                        id,
                        annotation: Some(annotation),
                    },
                    Some(id),
                )
            }
            Command::RemovePdfAnnotation { id } => {
                let previous = staged
                    .pdf_annotation(id)
                    .flatten()
                    .ok_or_else(|| refuse("the PDF annotation is absent or deleted"))?;
                inverse = Some(Command::SetPdfAnnotation {
                    id: Some(id),
                    annotation: previous.clone(),
                });
                (
                    Change::PdfAnnotation {
                        id,
                        annotation: None,
                    },
                    Some(id),
                )
            }
            Command::EditNotebook { mut edit } => {
                let base = staged
                    .notebook_base()
                    .ok_or_else(|| refuse("this document is not a notebook"))?;
                let mut notebook = base.replay(&staged);
                base.assign_id(&staged, &mut edit).map_err(refuse)?;
                let undo = notebook.apply(&edit).map_err(refuse)?;
                inverse = Some(Command::EditNotebook { edit: undo });
                redo = Command::EditNotebook { edit: edit.clone() };
                (Change::NotebookStructure { edit }, None)
            }
            Command::SetNoteTask {
                target,
                item,
                checked,
            } => {
                if staged.notebook_base().is_none() {
                    return Err(refuse("this document is not a notebook"));
                }
                let old = live
                    .iter()
                    .find(|(id, _)| *id == target)
                    .map(|(_, block)| block)
                    .ok_or_else(|| refuse("the task block is absent or deleted"))?;
                let Block::List(mut list) = old.clone() else {
                    return Err(refuse("the target is not a task list"));
                };
                let item = list
                    .items
                    .get_mut(item)
                    .filter(|item| item.checked.is_some())
                    .ok_or_else(|| refuse("that item is not a task"))?;
                item.checked = Some(checked);
                inverse = Some(Command::ReplaceBlock {
                    target,
                    block: old.clone(),
                });
                (
                    Change::Replace {
                        target,
                        block: Block::List(list),
                    },
                    Some(target),
                )
            }
            Command::Recalculate => unreachable!("recalculation is processed above"),
            Command::DuplicateSlide { .. } => unreachable!("a duplicate is expanded above"),
            Command::ClearCell { sheet, row, column } => {
                if row >= 1_048_576 || column >= 16_384 {
                    return Err(refuse("the cell is outside supported worksheet bounds"));
                }
                let Some(book) = staged_workbook
                    .as_ref()
                    .or(workbook)
                    .filter(|book| (sheet as usize) < book.sheets.len())
                else {
                    return Err(refuse("the typed worksheet does not exist"));
                };
                let Some(old) = pending.cell(book, sheet, row, column).cloned() else {
                    return Err(refuse("the cell to clear does not exist"));
                };
                // Clearing removes the content. A cell with a look keeps it as a
                // style-only cell (design stage S4): the look is not content.
                let (kept, change) = if old.style == 0 {
                    (None, Change::ClearCell { sheet, row, column })
                } else {
                    let cleared = crate::sheet::Cell {
                        row,
                        column,
                        style: old.style,
                        ..crate::sheet::Cell::default()
                    };
                    let look = crate::cell_style::look_of_index(&book.styles, old.style);
                    (
                        Some(cleared.clone()),
                        Change::SetCell {
                            sheet,
                            cell: cleared,
                            look,
                        },
                    )
                };
                pending.writes.insert((sheet, row, column), kept);
                inverse = Some(Command::SetCell { sheet, cell: old });
                let address = (sheet, row, column);
                if !result.changed_cells.contains(&address) {
                    result.changed_cells.push(address);
                }
                (change, None)
            }
            Command::SetStyle {
                sheet,
                scope,
                look,
                restore,
            } => {
                let Some(book) = staged_workbook.as_mut() else {
                    return Err(refuse("this document has no typed workbook"));
                };
                book.check_style_scope(sheet as usize, &scope)
                    .map_err(|why| Refusal {
                        because: why.to_string(),
                    })?;
                // An ordinary request cannot reach a cell a styled row or column
                // covers, so it is refused. An undo (`restore` set) is replayed
                // exactly and is not checked.
                if restore.is_none()
                    && look.is_none()
                    && let Some(cell) = book
                        .sheets
                        .get(sheet as usize)
                        .and_then(|sheet| sheet.default_unreachable(&scope))
                {
                    return Err(Refusal {
                        because: format!(
                            "{cell} is inside a styled row or column; setting it to the default needs an explicit cell, which this build does not store yet"
                        ),
                    });
                }
                let prior = book
                    .scope_looks(sheet as usize, &scope)
                    .map_err(|why| Refusal {
                        because: why.to_string(),
                    })?;
                let logged = restore.clone();
                let applied = restore.unwrap_or_default();
                book.apply_style(sheet as usize, &scope, look.as_ref(), &applied)
                    .map_err(|why| Refusal {
                        because: why.to_string(),
                    })?;
                inverse = Some(Command::SetStyle {
                    sheet,
                    scope: scope.clone(),
                    look: None,
                    restore: Some(prior),
                });
                result.warnings.push(format!(
                    "style change on sheet {sheet}: changed cells are not itemized"
                ));
                (
                    Change::SetStyle {
                        sheet,
                        scope,
                        look,
                        restore: logged,
                    },
                    None,
                )
            }
            Command::StructuralEdit {
                sheet,
                edit,
                mut restore,
                restore_looks,
                layout,
            } => {
                let Some(book) = staged_workbook.as_mut() else {
                    return Err(refuse("this document has no typed workbook"));
                };
                crate::cell_style::resolve_cells(&mut book.styles, &mut restore, &restore_looks)
                    .map_err(|why| Refusal {
                        because: why.to_string(),
                    })?;
                let resolved = match &layout {
                    Some(layout) => {
                        Some(layout.resolved(&mut book.styles).map_err(|why| Refusal {
                            because: why.to_string(),
                        })?)
                    }
                    None => None,
                };
                let restore_cells =
                    crate::sheet::Workbook::inverse_restore(book, sheet as usize, edit);
                let restore_layout =
                    crate::sheet::Workbook::inverse_layout(book, sheet as usize, edit);
                book.apply_structure(sheet as usize, edit, &restore, resolved.as_ref())
                    .map_err(|why| Refusal { because: why })?;
                if let Some(graph) = calc_graph.as_deref_mut() {
                    graph.invalidate_all();
                }
                let inverse_looks = crate::cell_style::looks_of(
                    &book.styles,
                    restore_cells.iter().map(|(_, cell)| cell),
                );
                inverse = Some(Command::StructuralEdit {
                    sheet,
                    edit: edit.inverse(),
                    restore: restore_cells,
                    restore_looks: inverse_looks,
                    layout: restore_layout,
                });
                result.warnings.push(format!(
                    "structural edit on sheet {sheet}: cells and references moved; changed cells are not itemized"
                ));
                let looks =
                    crate::cell_style::looks_of(&book.styles, restore.iter().map(|(_, cell)| cell));
                (
                    Change::Structure {
                        sheet,
                        edit,
                        restore,
                        restore_looks: looks,
                        layout,
                    },
                    None,
                )
            }
            Command::MergeCells {
                sheet,
                range,
                discard,
            } => {
                let Some(book) = staged_workbook.as_mut() else {
                    return Err(refuse("this document has no typed workbook"));
                };
                let removed = book
                    .merge_cells(sheet as usize, range, discard)
                    .map_err(|why| Refusal { because: why })?;
                for (_, cell) in &removed {
                    if let Some(graph) = calc_graph.as_deref_mut() {
                        graph.mark_cell_changed(book, (sheet as usize, cell.row, cell.column));
                    }
                    let address = (sheet, cell.row, cell.column);
                    if !result.changed_cells.contains(&address) {
                        result.changed_cells.push(address);
                    }
                }
                let looks =
                    crate::cell_style::looks_of(&book.styles, removed.iter().map(|(_, cell)| cell));
                inverse = Some(Command::UnmergeCells {
                    sheet,
                    range,
                    restore: removed.clone(),
                    restore_looks: looks.clone(),
                });
                (
                    Change::MergeCells {
                        sheet,
                        range,
                        merge: true,
                        restore: removed,
                        restore_looks: looks,
                    },
                    None,
                )
            }
            Command::UnmergeCells {
                sheet,
                range,
                mut restore,
                restore_looks,
            } => {
                let Some(book) = staged_workbook.as_mut() else {
                    return Err(refuse("this document has no typed workbook"));
                };
                crate::cell_style::resolve_cells(&mut book.styles, &mut restore, &restore_looks)
                    .map_err(|why| Refusal {
                        because: why.to_string(),
                    })?;
                book.unmerge_cells(sheet as usize, range, &restore)
                    .map_err(|why| Refusal { because: why })?;
                for (_, cell) in &restore {
                    if let Some(graph) = calc_graph.as_deref_mut() {
                        graph.mark_cell_changed(book, (sheet as usize, cell.row, cell.column));
                    }
                    let address = (sheet, cell.row, cell.column);
                    if !result.changed_cells.contains(&address) {
                        result.changed_cells.push(address);
                    }
                }
                // The undo of an unmerge merges again and discards what the
                // unmerge restored, which is what the merge had discarded.
                inverse = Some(Command::MergeCells {
                    sheet,
                    range,
                    discard: true,
                });
                let looks =
                    crate::cell_style::looks_of(&book.styles, restore.iter().map(|(_, cell)| cell));
                (
                    Change::MergeCells {
                        sheet,
                        range,
                        merge: false,
                        restore,
                        restore_looks: looks,
                    },
                    None,
                )
            }
            Command::AddSheet {
                name,
                index,
                restore,
            } => {
                let Some(book) = staged_workbook.as_mut() else {
                    return Err(refuse("this document has no typed workbook"));
                };
                // The redo names the position the add took. An add with no index
                // would otherwise touch sheet 0 when undone or redone, not the
                // sheet it added, and the history check would refuse it.
                let position = index.unwrap_or(book.sheets.len() as u32);
                redo = Command::AddSheet {
                    name: name.clone(),
                    index: Some(position),
                    restore: restore.clone(),
                };
                let (sheet, change_restore) = split_restore(restore);
                let sheet = match sheet {
                    Some(sheet) if sheet.name != name => {
                        return Err(refuse(
                            "the restored sheet does not have the name the command gives",
                        ));
                    }
                    Some(sheet) => sheet,
                    None => crate::sheet::Sheet::new(name),
                };
                let edit = SheetEdit::Add {
                    index: position,
                    sheet: Box::new(sheet),
                };
                let (undo_edit, undo_restore) = stage_sheet_edit(book, &edit, &change_restore)?;
                if let Some(graph) = calc_graph.as_deref_mut() {
                    graph.invalidate_all();
                }
                inverse = Some(sheet_undo_command(undo_edit, undo_restore));
                (
                    Change::SheetStructure {
                        edit,
                        restore: change_restore,
                    },
                    None,
                )
            }
            Command::RemoveSheet { sheet, restore } => {
                let Some(book) = staged_workbook.as_mut() else {
                    return Err(refuse("this document has no typed workbook"));
                };
                let (_, change_restore) = split_restore(restore);
                let edit = SheetEdit::Remove { index: sheet };
                // Checked here and not in the model, so that a log written
                // before this rule still replays.
                let shown = |i: usize| book.sheets.get(i).is_some_and(|s| !s.hidden);
                if book.sheets.len() > 1
                    && shown(sheet as usize)
                    && !(0..book.sheets.len()).any(|i| i != sheet as usize && shown(i))
                {
                    return Err(refuse("a workbook keeps at least one visible sheet"));
                }
                let (undo_edit, undo_restore) = stage_sheet_edit(book, &edit, &change_restore)?;
                if let Some(graph) = calc_graph.as_deref_mut() {
                    graph.invalidate_all();
                }
                inverse = Some(sheet_undo_command(undo_edit, undo_restore));
                (
                    Change::SheetStructure {
                        edit,
                        restore: change_restore,
                    },
                    None,
                )
            }
            Command::RenameSheet {
                sheet,
                name,
                restore,
            } => {
                let Some(book) = staged_workbook.as_mut() else {
                    return Err(refuse("this document has no typed workbook"));
                };
                let (_, change_restore) = split_restore(restore);
                let edit = SheetEdit::Rename { index: sheet, name };
                let (undo_edit, undo_restore) = stage_sheet_edit(book, &edit, &change_restore)?;
                if let Some(graph) = calc_graph.as_deref_mut() {
                    graph.invalidate_all();
                }
                inverse = Some(sheet_undo_command(undo_edit, undo_restore));
                (
                    Change::SheetStructure {
                        edit,
                        restore: change_restore,
                    },
                    None,
                )
            }
            command @ (Command::MoveSheet { .. }
            | Command::SetSheetHidden { .. }
            | Command::Resize { .. }) => {
                let Some(book) = staged_workbook.as_mut() else {
                    return Err(refuse("this document has no typed workbook"));
                };
                let edit = match command {
                    Command::MoveSheet { sheet, to } => SheetEdit::Move { index: sheet, to },
                    Command::SetSheetHidden { sheet, hidden } => SheetEdit::SetHidden {
                        index: sheet,
                        hidden,
                    },
                    Command::Resize {
                        sheet,
                        axis,
                        at,
                        sizes,
                    } => SheetEdit::Resize {
                        index: sheet,
                        axis,
                        at,
                        sizes,
                    },
                    _ => unreachable!("only layout commands reach this arm"),
                };
                let restore = SheetRestore::default();
                let (undo_edit, undo_restore) = stage_sheet_edit(book, &edit, &restore)?;
                if matches!(edit, SheetEdit::Move { .. })
                    && let Some(graph) = calc_graph.as_deref_mut()
                {
                    graph.invalidate_all();
                }
                inverse = Some(sheet_undo_command(undo_edit, undo_restore));
                (Change::SheetStructure { edit, restore }, None)
            }
            Command::AddSlide { .. }
            | Command::RemoveSlide { .. }
            | Command::MoveSlide { .. }
            | Command::SetSlideTitle { .. }
            | Command::SetSlideNotes { .. } => {
                if staged.slide_base().is_none() {
                    return Err(refuse("this document is not a presentation"));
                }
                let mut slides = staged.slides();
                let edit = match command {
                    Command::AddSlide {
                        at,
                        title,
                        notes,
                        id,
                    } => crate::slides::SlideEdit::Add {
                        id: id.unwrap_or_else(|| crate::slides::next_id(&staged)),
                        at: at.unwrap_or(slides.len() as u32),
                        title,
                        notes: notes.unwrap_or_default(),
                    },
                    Command::RemoveSlide { id } => crate::slides::SlideEdit::Remove { id },
                    Command::MoveSlide { id, to } => crate::slides::SlideEdit::Move { id, to },
                    Command::SetSlideTitle { id, title } => {
                        crate::slides::SlideEdit::SetTitle { id, title }
                    }
                    Command::SetSlideNotes { id, notes } => {
                        crate::slides::SlideEdit::SetNotes { id, notes }
                    }
                    _ => unreachable!("only slide commands reach this arm"),
                };
                let undo = crate::slides::apply(&mut slides, &edit).map_err(refuse)?;
                inverse = Some(slide_command(undo));
                redo = slide_command(edit.clone());
                (Change::SlideStructure { edit }, None)
            }
            Command::RestoreBlock { target } if is_child(target) => {
                let block = staged.owning_block(target);
                let parent_live = staged
                    .child_parent(target)
                    .is_some_and(|parent| !is_child(parent) || staged.child_is_live(parent));
                if !staged.deleted().contains(&target) || !parent_live || !exists(block) {
                    return Err(refuse(
                        "the restore target is not a deleted list item, table row or cell",
                    ));
                }
                inverse = Some(Command::DeleteBlock { target });
                (Change::Restore { target }, Some(target))
            }
            Command::RestoreBlock { target } => {
                if !staged.deleted().contains(&target)
                    || !staged.parent_of(target).is_some_and(|parent| {
                        section_of_parent(parent)
                            .is_some_and(|section| staged.section_is_logged(section))
                    })
                {
                    return Err(refuse("the restore target is not a deleted prose block"));
                }
                inverse = Some(Command::DeleteBlock { target });
                (Change::Restore { target }, Some(target))
            }
            Command::SetCell { sheet, cell } => {
                let Some(book) = staged_workbook.as_ref().or(workbook) else {
                    return Err(refuse("this document has no typed workbook"));
                };
                if (sheet as usize) >= book.sheets.len() {
                    return Err(refuse("the worksheet does not exist"));
                }
                if cell.row >= 1_048_576 || cell.column >= 16_384 {
                    return Err(refuse("the cell is outside supported worksheet bounds"));
                }
                if matches!(cell.value, crate::sheet::Value::Number(n) if !n.is_finite()) {
                    return Err(refuse("numeric cells must contain finite values"));
                }
                let address = (sheet, cell.row, cell.column);
                let old = pending.cell(book, sheet, cell.row, cell.column);
                inverse = Some(match old {
                    Some(old) => Command::SetCell {
                        sheet,
                        cell: old.clone(),
                    },
                    None => Command::ClearCell {
                        sheet,
                        row: cell.row,
                        column: cell.column,
                    },
                });
                // A value edit keeps the look the cell has: the new content takes
                // the existing cell's style, and a new cell has the default look.
                // The caller's own style field is not read (design stage S4).
                let mut cell = cell;
                cell.style = old.map_or(0, |old| old.style);
                let look = crate::cell_style::look_of_index(&book.styles, cell.style);
                pending
                    .writes
                    .insert((sheet, cell.row, cell.column), Some(cell.clone()));
                if !result.changed_cells.contains(&address) {
                    result.changed_cells.push(address);
                }
                (Change::SetCell { sheet, cell, look }, None)
            }
            Command::InsertBlock {
                after,
                block,
                section,
            } => {
                frame_refusal(&staged, &block).map_err(refuse)?;
                // The section comes from the anchor when there is one, so a
                // block can never be placed under a parent other than its own
                // neighbour's. Without an anchor the block opens the section.
                let parent = match after {
                    Some(anchor) => {
                        if !exists(anchor) {
                            return Err(refuse("the insertion anchor is absent or deleted"));
                        }
                        let parent = staged
                            .parent_of(anchor)
                            .ok_or_else(|| refuse("the insertion anchor is not a block"))?;
                        if section.is_some_and(|wanted| section_parent(wanted) != parent) {
                            return Err(refuse("the insertion anchor is not in that section"));
                        }
                        parent
                    }
                    None => {
                        let wanted = section.unwrap_or(0);
                        if !staged.section_is_logged(wanted) {
                            return Err(refuse(UNLOGGED_SECTION_REFUSAL));
                        }
                        section_parent(wanted)
                    }
                };
                (
                    Change::Insert {
                        parent,
                        left: after,
                        block,
                    },
                    None,
                )
            }
            Command::ReplaceBlock { target, block } if is_child(target) => {
                let Some(old) = live_child(target) else {
                    return Err(refuse("the replacement target is absent or deleted"));
                };
                let blocks = match (crate::adf::oplog::block_item(&old), &block) {
                    (Some(_), block) => crate::adf::oplog::block_item(block)
                        .map(|item| &item.blocks)
                        .ok_or_else(|| {
                            refuse("a list item is replaced by a list holding exactly one item")
                        })?,
                    (None, _) if staged.child_parent(target).is_some_and(&is_child) => {
                        crate::adf::oplog::block_cell(&block)
                            .map(|cell| &cell.blocks)
                            .ok_or_else(|| {
                                refuse("a table cell is replaced by a table of one row of one cell")
                            })?
                    }
                    (None, _) => {
                        return Err(refuse(
                            "a table row holds only its cells; replace or edit those",
                        ));
                    }
                };
                if crate::doc::holds_frame(blocks) {
                    return Err(refuse(
                        "a frame is placed directly on a slide, not inside another block",
                    ));
                }
                inverse = Some(Command::ReplaceBlock { target, block: old });
                (Change::Replace { target, block }, Some(target))
            }
            Command::DeleteBlock { target } if is_child(target) => {
                if live_child(target).is_none() {
                    return Err(refuse("the deletion target is absent or deleted"));
                }
                inverse = Some(Command::RestoreBlock { target });
                (Change::Delete { target }, Some(target))
            }
            Command::ReplaceBlock { target, block } => {
                if !exists(target) {
                    return Err(refuse("the replacement target is absent or deleted"));
                }
                frame_refusal(&staged, &block).map_err(refuse)?;
                inverse = Some(Command::ReplaceBlock {
                    target,
                    block: live.iter().find(|(id, _)| *id == target).unwrap().1.clone(),
                });
                (Change::Replace { target, block }, Some(target))
            }
            Command::PlaceFrame {
                target,
                x,
                y,
                width,
                height,
                z,
            } => {
                let Some((_, old)) = live.iter().find(|(id, _)| *id == target) else {
                    return Err(refuse("the frame to place is absent or deleted"));
                };
                let Block::Frame(frame) = old else {
                    return Err(refuse("the block to place is not a slide frame"));
                };
                let block = Block::Frame(crate::doc::Frame {
                    x,
                    y,
                    width,
                    height,
                    z: z.unwrap_or(frame.z),
                    blocks: frame.blocks.clone(),
                });
                frame_refusal(&staged, &block).map_err(refuse)?;
                inverse = Some(Command::ReplaceBlock {
                    target,
                    block: old.clone(),
                });
                redo = Command::ReplaceBlock {
                    target,
                    block: block.clone(),
                };
                (Change::Replace { target, block }, Some(target))
            }
            Command::EditTableCell {
                target,
                row,
                column,
                blocks,
            } => {
                if crate::doc::holds_frame(&blocks) {
                    return Err(refuse(
                        "a frame is placed directly on a slide, not inside another block",
                    ));
                }
                let Some((_, old)) = live.iter().find(|(id, _)| *id == target) else {
                    return Err(refuse("the table block is absent or deleted"));
                };
                let Block::Table(mut table) = old.clone() else {
                    return Err(refuse("the target block is not a table"));
                };
                let cell = table
                    .rows
                    .get_mut(row)
                    .and_then(|r| r.cells.get_mut(column))
                    .ok_or_else(|| refuse("the table cell coordinate is out of bounds"))?;
                cell.blocks = blocks;
                let block = Block::Table(table);
                inverse = Some(Command::ReplaceBlock {
                    target,
                    block: old.clone(),
                });
                redo = Command::ReplaceBlock {
                    target,
                    block: block.clone(),
                };
                (Change::Replace { target, block }, Some(target))
            }
            Command::InsertTableRow { target, at, cells } => {
                if cells.is_empty() {
                    return Err(refuse(
                        "an inserted table row must contain at least one cell",
                    ));
                }
                if cells.iter().any(|c| crate::doc::holds_frame(c)) {
                    return Err(refuse(
                        "a frame is placed directly on a slide, not inside another block",
                    ));
                }
                let Some((_, old)) = live.iter().find(|(id, _)| *id == target) else {
                    return Err(refuse("the table block is absent or deleted"));
                };
                let Block::Table(mut table) = old.clone() else {
                    return Err(refuse("the target block is not a table"));
                };
                if at > table.rows.len() {
                    return Err(refuse("the table row insertion index is out of bounds"));
                }
                let row = crate::doc::Row {
                    cells: cells
                        .into_iter()
                        .map(|blocks| crate::doc::Cell {
                            blocks,
                            ..crate::doc::Cell::default()
                        })
                        .collect(),
                };
                table.rows.insert(at, row);
                let block = Block::Table(table);
                inverse = Some(Command::ReplaceBlock {
                    target,
                    block: old.clone(),
                });
                redo = Command::ReplaceBlock {
                    target,
                    block: block.clone(),
                };
                (Change::Replace { target, block }, Some(target))
            }
            Command::DeleteTableRow { target, row } => {
                let Some((_, old)) = live.iter().find(|(id, _)| *id == target) else {
                    return Err(refuse("the table block is absent or deleted"));
                };
                let Block::Table(mut table) = old.clone() else {
                    return Err(refuse("the target block is not a table"));
                };
                if row >= table.rows.len() {
                    return Err(refuse("the table row index is out of bounds"));
                }
                if table.rows.len() <= 1 {
                    return Err(refuse(
                        "cannot delete the last row of a table; use delete_block instead",
                    ));
                }
                table.rows.remove(row);
                if row < table.header_rows {
                    table.header_rows -= 1;
                }
                let block = Block::Table(table);
                inverse = Some(Command::ReplaceBlock {
                    target,
                    block: old.clone(),
                });
                redo = Command::ReplaceBlock {
                    target,
                    block: block.clone(),
                };
                (Change::Replace { target, block }, Some(target))
            }
            Command::EditListItem {
                target,
                item,
                blocks,
                checked,
            } => {
                if crate::doc::holds_frame(&blocks) {
                    return Err(refuse(
                        "a frame is placed directly on a slide, not inside another block",
                    ));
                }
                let Some((_, old)) = live.iter().find(|(id, _)| *id == target) else {
                    return Err(refuse("the list block is absent or deleted"));
                };
                let Block::List(mut list) = old.clone() else {
                    return Err(refuse("the target block is not a list"));
                };
                let entry = list
                    .items
                    .get_mut(item)
                    .ok_or_else(|| refuse("the list item index is out of bounds"))?;
                entry.blocks = blocks;
                if let Some(state) = checked {
                    entry.checked = Some(state);
                }
                let block = Block::List(list);
                inverse = Some(Command::ReplaceBlock {
                    target,
                    block: old.clone(),
                });
                redo = Command::ReplaceBlock {
                    target,
                    block: block.clone(),
                };
                (Change::Replace { target, block }, Some(target))
            }
            Command::InsertListItem {
                target,
                at,
                blocks,
                checked,
            } => {
                if crate::doc::holds_frame(&blocks) {
                    return Err(refuse(
                        "a frame is placed directly on a slide, not inside another block",
                    ));
                }
                let Some((_, old)) = live.iter().find(|(id, _)| *id == target) else {
                    return Err(refuse("the list block is absent or deleted"));
                };
                let Block::List(mut list) = old.clone() else {
                    return Err(refuse("the target block is not a list"));
                };
                if at > list.items.len() {
                    return Err(refuse("the list item insertion index is out of bounds"));
                }
                list.items
                    .insert(at, crate::doc::ListItem { blocks, checked });
                let block = Block::List(list);
                inverse = Some(Command::ReplaceBlock {
                    target,
                    block: old.clone(),
                });
                redo = Command::ReplaceBlock {
                    target,
                    block: block.clone(),
                };
                (Change::Replace { target, block }, Some(target))
            }
            Command::DeleteListItem { target, item } => {
                let Some((_, old)) = live.iter().find(|(id, _)| *id == target) else {
                    return Err(refuse("the list block is absent or deleted"));
                };
                let Block::List(mut list) = old.clone() else {
                    return Err(refuse("the target block is not a list"));
                };
                if item >= list.items.len() {
                    return Err(refuse("the list item index is out of bounds"));
                }
                if list.items.len() <= 1 {
                    return Err(refuse(
                        "cannot delete the last item of a list; use delete_block instead",
                    ));
                }
                list.items.remove(item);
                let block = Block::List(list);
                inverse = Some(Command::ReplaceBlock {
                    target,
                    block: old.clone(),
                });
                redo = Command::ReplaceBlock {
                    target,
                    block: block.clone(),
                };
                (Change::Replace { target, block }, Some(target))
            }
            Command::EditNestedBlock {
                target,
                index,
                block: child,
            } => {
                if crate::doc::holds_frame(std::slice::from_ref(&child)) {
                    return Err(refuse(
                        "a frame is placed directly on a slide, not inside another block",
                    ));
                }
                let Some((_, old)) = live.iter().find(|(id, _)| *id == target) else {
                    return Err(refuse("the container block is absent or deleted"));
                };
                let mut updated = old.clone();
                let children = match &mut updated {
                    Block::Quote { blocks } => blocks,
                    Block::Frame(frame) => &mut frame.blocks,
                    _ => {
                        return Err(refuse(
                            "the target block is not a quote or slide frame container",
                        ));
                    }
                };
                let slot = children
                    .get_mut(index)
                    .ok_or_else(|| refuse("the nested block index is out of bounds"))?;
                *slot = child;
                inverse = Some(Command::ReplaceBlock {
                    target,
                    block: old.clone(),
                });
                redo = Command::ReplaceBlock {
                    target,
                    block: updated.clone(),
                };
                (
                    Change::Replace {
                        target,
                        block: updated,
                    },
                    Some(target),
                )
            }
            Command::EditInlineRun {
                target,
                index,
                text,
                style,
            } => {
                if text.is_none() && style.is_none() {
                    return Err(refuse("edit_inline_run requires text, style, or both"));
                }
                let Some((_, old)) = live.iter().find(|(id, _)| *id == target) else {
                    return Err(refuse("the text block is absent or deleted"));
                };
                let mut updated = old.clone();
                let content = match &mut updated {
                    Block::Paragraph { content, .. } | Block::Heading { content, .. } => content,
                    _ => {
                        return Err(refuse(
                            "inline runs can only be edited on paragraph or heading blocks",
                        ));
                    }
                };
                let slot = content
                    .get_mut(index)
                    .ok_or_else(|| refuse("the inline run index is out of bounds"))?;
                let crate::doc::Inline::Run(run) = slot else {
                    return Err(refuse("the inline element at that index is not a text run"));
                };
                if let Some(new_text) = text {
                    run.text = new_text;
                }
                if let Some(new_style) = style {
                    run.style = new_style;
                }
                inverse = Some(Command::ReplaceBlock {
                    target,
                    block: old.clone(),
                });
                redo = Command::ReplaceBlock {
                    target,
                    block: updated.clone(),
                };
                (
                    Change::Replace {
                        target,
                        block: updated,
                    },
                    Some(target),
                )
            }
            Command::SetBlockStyle {
                target,
                align,
                indent,
                heading_level,
                ordered,
                start,
            } => {
                if align.is_none()
                    && indent.is_none()
                    && heading_level.is_none()
                    && ordered.is_none()
                    && start.is_none()
                {
                    return Err(refuse(
                        "set_block_style requires align, indent, heading_level, ordered, or start",
                    ));
                }
                let is_list = live
                    .iter()
                    .any(|(id, block)| *id == target && matches!(block, Block::List(_)));
                if (ordered.is_some() || start.is_some()) && !is_list {
                    return Err(refuse("ordered and start apply only to list blocks"));
                }
                let Some((_, old)) = live.iter().find(|(id, _)| *id == target) else {
                    return Err(refuse("the target block is absent or deleted"));
                };
                let mut updated = old.clone();
                match &mut updated {
                    Block::Paragraph {
                        align: cur_align,
                        indent: cur_indent,
                        ..
                    } => {
                        if heading_level.is_some() {
                            return Err(refuse("heading_level applies only to heading blocks"));
                        }
                        if let Some(new_align) = align {
                            *cur_align = new_align;
                        }
                        if let Some(new_indent) = indent {
                            if !new_indent.is_finite()
                                || !(0.0..=crate::doc::MAX_FRAME).contains(&new_indent)
                            {
                                return Err(refuse(
                                    "paragraph indent must be finite and within supported bounds",
                                ));
                            }
                            *cur_indent = new_indent;
                        }
                    }
                    Block::List(list) => {
                        if align.is_some() || indent.is_some() || heading_level.is_some() {
                            return Err(refuse(
                                "align, indent and heading_level do not apply to list blocks",
                            ));
                        }
                        if let Some(ordered) = ordered {
                            list.ordered = ordered;
                        }
                        if let Some(start) = start {
                            list.start = start;
                        }
                    }
                    Block::Heading { level, .. } => {
                        if align.is_some() || indent.is_some() {
                            return Err(refuse("align and indent apply only to paragraph blocks"));
                        }
                        let new_level = heading_level.expect("validated above");
                        if !(1..=6).contains(&new_level) {
                            return Err(refuse("heading_level must be between 1 and 6"));
                        }
                        *level = new_level;
                    }
                    _ => {
                        return Err(refuse(
                            "block styles apply only to paragraph, heading or list blocks",
                        ));
                    }
                }
                inverse = Some(Command::ReplaceBlock {
                    target,
                    block: old.clone(),
                });
                redo = Command::ReplaceBlock {
                    target,
                    block: updated.clone(),
                };
                (
                    Change::Replace {
                        target,
                        block: updated,
                    },
                    Some(target),
                )
            }
            Command::SetTableAttributes {
                target,
                caption,
                header_rows,
                column_widths,
            } => {
                let Some((_, Block::Table(old))) = live.iter().find(|(id, _)| *id == target) else {
                    return Err(refuse("the target block is not a live table"));
                };
                if header_rows > old.rows.len() {
                    return Err(refuse("header_rows exceeds the table's row count"));
                }
                if column_widths
                    .iter()
                    .any(|width| !width.is_finite() || *width < 0.0)
                {
                    return Err(refuse("column widths must be finite and not negative"));
                }
                let block = Block::Table(crate::doc::Table {
                    caption,
                    header_rows,
                    column_widths,
                    rows: old.rows.clone(),
                });
                inverse = Some(Command::ReplaceBlock {
                    target,
                    block: Block::Table(old.clone()),
                });
                redo = Command::ReplaceBlock {
                    target,
                    block: block.clone(),
                };
                (Change::Replace { target, block }, Some(target))
            }
            Command::DeleteBlock { target } => {
                if !exists(target) {
                    return Err(refuse("the deletion target is absent or deleted"));
                }
                inverse = Some(Command::RestoreBlock { target });
                (Change::Delete { target }, Some(target))
            }
        };
        // A change to a list's items, or to a table's rows and cells, is made to
        // them, so edits to different items or cells on two replicas merge. The
        // block is promoted first if it is not yet; see `lower_list`.
        let lowered = match &change {
            Change::Replace { target, block } => {
                match (block, live.iter().find(|(id, _)| id == target)) {
                    (Block::List(new), Some((_, Block::List(old))))
                        if staged.is_promoted(*target) || !same(&old.items, &new.items) =>
                    {
                        Some((*target, Lowered::List(old, new)))
                    }
                    (Block::Table(new), Some((_, Block::Table(old))))
                        if staged.is_promoted(*target) || !same(&old.rows, &new.rows) =>
                    {
                        Some((*target, Lowered::Table(old, new)))
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some((list, lowered)) = lowered {
            let at = (transaction.actor, transaction.timestamp);
            let steps = match lowered {
                Lowered::List(old, new) => {
                    lower_list(&mut staged, list, old, new, at, &mut invalidated)
                }
                Lowered::Table(old, new) => {
                    lower_table(&mut staged, list, old, new, at, &mut invalidated)
                }
            };
            for (operation, undo, again) in steps {
                history.undo.push(undo);
                history.redo.push(again);
                result.operations.push(operation);
            }
            if !result.changed_nodes.contains(&list) {
                result.changed_nodes.push(list);
            }
            continue;
        }
        record_invalidation(
            &staged,
            &change,
            previous_pdf_page,
            is_layout_only,
            &mut invalidated,
        );
        let is_cell = matches!(
            change,
            Change::SetCell { .. }
                | Change::ClearCell { .. }
                | Change::Structure { .. }
                | Change::MergeCells { .. }
                | Change::SheetStructure { .. }
                | Change::SetStyle { .. }
                | Change::SlideStructure { .. }
        );
        let is_insert = matches!(change, Change::Insert { .. });
        let operation = staged.push(transaction.actor, transaction.timestamp, change);
        if is_insert {
            inverse = Some(Command::DeleteBlock { target: operation });
            redo = Command::RestoreBlock { target: operation };
        }
        history
            .undo
            .push(inverse.expect("every staged edit has an inverse"));
        history.redo.push(redo);
        let changed = staged.owning_block(target.unwrap_or(operation));
        result.operations.push(operation);
        if !is_cell && !result.changed_nodes.contains(&changed) {
            result.changed_nodes.push(changed);
        }
    }
    check_cancelled()?;
    if let Some(book) = staged_workbook.as_mut() {
        pending.flush(book);
    }
    if !result.operations.is_empty() {
        invalidated.normalize();
        if !invalidated.is_empty() {
            result.invalidated = Some(invalidated);
        }
        history.before = crate::history::fingerprint(log, workbook, &result.operations, &staged);
        history.after = crate::history::fingerprint_with_pending_cells(
            &staged,
            staged_workbook.as_ref().or(workbook),
            &result.operations,
            &staged,
            (!pending.writes.is_empty()).then_some(&pending),
        );
        history.operations = result.operations.clone();
        if let Some(plan) = plan {
            // A new unit is named by its first operation, which exists only now.
            history.coalesce = Some(crate::history::Grouping {
                group: plan.group,
                unit: plan.joins.unwrap_or(result.operations[0]),
            });
        }
        history.undo.reverse();
        if let Some((key, fingerprint, base_schema)) = retry {
            // Revision includes this record, so persist only the receipt's
            // non-circular fields and return the live revision on retries.
            // Replays apply no new ops, so they carry no live invalidation.
            let mut receipt = result.clone();
            receipt.revision = None;
            receipt.invalidated = None;
            history.retry = Some(Box::new(crate::history::Retry {
                key,
                fingerprint,
                receipt,
                base_schema,
            }));
        }
        if serde_json::to_vec(&history)
            .map_err(|_| refuse("transaction history cannot be encoded"))?
            .len()
            > 64 * 1024 * 1024
        {
            return Err(refuse(
                "transaction history exceeds the 64 MiB record limit",
            ));
        }
        result.transaction = Some(staged.push(
            transaction.actor,
            transaction.timestamp,
            Change::Transaction { entry: history },
        ));
        staged.register_actor(actor);
        result.revision = revision(&staged);
    } else if retry.is_some() {
        return Err(refuse(
            "idempotency keys require a transaction with content operations",
        ));
    }
    Ok(Staged {
        log: staged,
        workbook: staged_workbook,
        pending_cells: pending,
        receipt: result,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent() -> Actor {
        Actor {
            id: 2,
            name: "agent".into(),
            is_agent: true,
        }
    }
    fn authority() -> EditAuthority {
        EditAuthority {
            actor: 2,
            can_edit: true,
        }
    }

    #[test]
    fn idempotency_keys_are_actor_scoped_and_divergent_merged_keys_refuse() {
        let mut log = OpLog::new();
        let request = Transaction {
            idempotency_key: Some("shared".into()),
            actor: 2,
            base_revision: None,
            coalesce: None,
            rationale: None,
            timestamp: 1,
            commands: vec![Command::InsertBlock {
                after: None,
                block: Block::paragraph("left"),
                section: None,
            }],
        };
        let mut left = log.clone();
        execute(&mut left, agent(), authority(), request.clone()).unwrap();
        let mut divergent = request.clone();
        divergent.commands = vec![Command::InsertBlock {
            after: None,
            block: Block::paragraph("right"),
            section: None,
        }];
        // Give the other branch a distinct clock while retaining the same base.
        divergent.timestamp = 2;
        let mut right = log.clone();
        // Same actor with a divergent operation payload merges by operation ID;
        // distinct counters are needed to retain both conflicting markers.
        right.push(
            7,
            0,
            Change::Insert {
                parent: NodeId::ROOT,
                left: None,
                block: Block::paragraph("seed"),
            },
        );
        right.push(
            7,
            0,
            Change::Insert {
                parent: NodeId::ROOT,
                left: None,
                block: Block::paragraph("second seed"),
            },
        );
        divergent.base_revision = revision(&right);
        execute(&mut right, agent(), authority(), divergent).unwrap();
        left.merge(&right);
        let before = left.encode();
        assert!(
            execute(&mut left, agent(), authority(), request.clone())
                .unwrap_err()
                .because
                .contains("divergent")
        );
        assert_eq!(left.encode(), before);
        execute(&mut log, agent(), authority(), request.clone()).unwrap();
        let mut other = request;
        other.actor = 3;
        other.base_revision = revision(&log);
        let receipt = execute(
            &mut log,
            Actor {
                id: 3,
                name: "other".into(),
                is_agent: true,
            },
            EditAuthority {
                actor: 3,
                can_edit: true,
            },
            other,
        )
        .unwrap();
        assert!(!receipt.replayed);
    }

    #[test]
    fn merging_older_history_invalidates_a_request_even_when_the_head_is_unchanged() {
        let mut log = crate::adf::oplog::from_blocks(
            &[
                Block::paragraph("one"),
                Block::paragraph("two"),
                Block::paragraph("three"),
            ],
            1,
            0,
        );
        let old = revision(&log);
        let request = Transaction {
            idempotency_key: None,
            actor: 2,
            base_revision: old,
            coalesce: None,
            rationale: None,
            timestamp: 7,
            commands: vec![Command::InsertBlock {
                after: None,
                block: Block::paragraph("stale insertion"),
                section: None,
            }],
        };
        log.apply(crate::adf::oplog::Op {
            id: NodeId {
                counter: 1,
                actor: 7,
            },
            author: 7,
            timestamp: 1,
            change: Change::Insert {
                parent: NodeId::ROOT,
                left: None,
                block: Block::paragraph("merged older edit"),
            },
        });
        assert_eq!(old.unwrap().head, revision(&log).unwrap().head);
        assert_ne!(old, revision(&log));
        let before = log.encode();
        assert!(
            execute(&mut log, agent(), authority(), request)
                .unwrap_err()
                .because
                .contains("revision")
        );
        assert_eq!(before, log.encode());
    }

    #[test]
    fn revisions_include_payload_and_canonicalize_history_order() {
        let left = crate::adf::oplog::from_blocks(&[Block::paragraph("left")], 1, 0);
        let right = crate::adf::oplog::from_blocks(&[Block::paragraph("right")], 1, 0);
        assert_eq!(
            revision(&left).unwrap().head,
            revision(&right).unwrap().head
        );
        assert_ne!(revision(&left), revision(&right));
        let mut reordered = OpLog::new();
        for actor in left.actors() {
            reordered.register_actor(actor.clone());
        }
        for op in left.ops().rev() {
            reordered.apply(op.clone());
        }
        assert_eq!(revision(&left), revision(&reordered));
    }

    #[test]
    fn prose_preview_is_nonmutating_and_matches_commit() {
        let mut log = crate::adf::oplog::from_blocks(&[Block::paragraph("original")], 1, 0);
        let target = log.materialize_with_ids(NodeId::ROOT)[0].0;
        let request = Transaction {
            idempotency_key: None,
            actor: 2,
            base_revision: revision(&log),
            coalesce: None,
            rationale: None,
            timestamp: 9,
            commands: vec![Command::ReplaceBlock {
                target,
                block: Block::paragraph("proposed"),
            }],
        };
        let before = log.encode();
        let proposed = preview(&log, None, agent(), authority(), request.clone()).unwrap();
        assert_eq!(before, log.encode());
        assert!(log.actor(2).is_none());
        let mut text = String::new();
        crate::doc::block_text_into(&proposed.blocks[0].1, &mut text);
        assert!(text.contains("proposed"));
        let receipt = execute(&mut log, agent(), authority(), request).unwrap();
        assert_eq!(proposed.receipt, receipt);
    }

    #[test]
    fn workbook_preview_calculates_without_changing_live_cells() {
        use crate::sheet::{Cell, Sheet, Value, Workbook};
        let mut sheet = Sheet::new("Budget");
        sheet.set(Cell::computed(0, 1, "A1*2", Value::Number(0.0)));
        let mut book = Workbook {
            styles: Default::default(),
            sheets: vec![sheet],
            defined_names: vec![],
            import_notes: Vec::new(),
            date_1904: false,
        };
        let mut log = OpLog::new();
        let request = Transaction {
            idempotency_key: None,
            actor: 2,
            base_revision: None,
            coalesce: None,
            rationale: None,
            timestamp: 8,
            commands: vec![
                Command::SetCell {
                    sheet: 0,
                    cell: Cell::new(0, 0, Value::Number(4.0)),
                },
                Command::Recalculate,
            ],
        };
        let proposed = preview(&log, Some(&book), agent(), authority(), request.clone()).unwrap();
        let diff = serde_json::to_value(&proposed.diff).unwrap();
        assert_eq!(diff.as_array().unwrap().len(), 2);
        assert_eq!(diff[0]["kind"], "cell");
        assert!(diff[0]["before"].is_null());
        assert_eq!(
            diff[1]["before"]["value"],
            serde_json::to_value(Value::Number(0.0)).unwrap()
        );
        assert_eq!(
            diff[1]["after"]["value"],
            serde_json::to_value(Value::Number(8.0)).unwrap()
        );
        assert_eq!(diff[1]["before"]["formula"], diff[1]["after"]["formula"]);
        assert!(log.is_empty());
        assert!(book.sheets[0].cell(0, 0).is_none());
        assert_eq!(book.sheets[0].cell(0, 1).unwrap().value, Value::Number(0.0));
        assert_eq!(
            proposed.workbook.as_ref().unwrap().sheets[0]
                .cell(0, 1)
                .unwrap()
                .value,
            Value::Number(8.0)
        );
        let receipt =
            execute_with_workbook(&mut log, Some(&mut book), agent(), authority(), request)
                .unwrap();
        assert_eq!(proposed.receipt, receipt);
        assert_eq!(
            serde_json::to_value(&book).unwrap(),
            serde_json::to_value(proposed.workbook.unwrap()).unwrap()
        );
    }

    #[test]
    fn recalculation_warns_about_unsupported_functions_and_records_no_change_for_them() {
        use crate::sheet::{Cell, Sheet, Value, Workbook};
        let mut sheet = Sheet::new("Budget");
        sheet.set(Cell::new(0, 0, Value::Number(2.0)));
        // A stored result from the source: it must survive.
        sheet.set(Cell::computed(0, 1, "OFFSET(A1,1,0)", Value::Number(42.0)));
        // A drifted formula the engine can compute: it is recomputed and recorded.
        sheet.set(Cell::computed(0, 2, "A1*3", Value::Number(0.0)));
        // Nothing stored: it shows #NAME?, and that is recorded.
        sheet.set(Cell::computed(0, 3, "INDIRECT(\"A1\")", Value::Empty));
        let mut book = Workbook {
            styles: Default::default(),
            sheets: vec![sheet],
            defined_names: vec![],
            import_notes: Vec::new(),
            date_1904: false,
        };
        let mut log = OpLog::new();
        let request = Transaction {
            idempotency_key: None,
            actor: 2,
            base_revision: None,
            coalesce: None,
            rationale: None,
            timestamp: 9,
            commands: vec![Command::Recalculate],
        };
        let receipt =
            execute_with_workbook(&mut log, Some(&mut book), agent(), authority(), request)
                .unwrap();

        assert!(
            receipt.warnings.contains(
                &"formula Budget!B1 uses unsupported function OFFSET: cached value preserved"
                    .to_string()
            )
        );
        assert!(receipt.warnings.contains(
            &"formula Budget!D1 uses unsupported function INDIRECT: no cached value, so it shows #NAME?"
                .to_string()
        ));
        assert_eq!(
            book.sheets[0].cell(0, 1).unwrap().value,
            Value::Number(42.0)
        );
        assert_eq!(book.sheets[0].cell(0, 2).unwrap().value, Value::Number(6.0));
        // Only the drifted cell and the new #NAME? are changes. The preserved
        // cell has no operation and so no undo entry.
        assert_eq!(receipt.changed_cells, vec![(0, 0, 2), (0, 0, 3)]);
        assert_eq!(receipt.operations.len(), 2);
    }

    #[test]
    fn preview_enforces_authority_and_invalid_batches_and_noops_do_not_register_actors() {
        let mut log = OpLog::new();
        let before = log.encode();
        let request = Transaction {
            idempotency_key: None,
            actor: 2,
            base_revision: None,
            coalesce: None,
            rationale: None,
            timestamp: 1,
            commands: vec![],
        };
        assert!(
            preview(
                &log,
                None,
                agent(),
                EditAuthority {
                    actor: 2,
                    can_edit: false
                },
                request.clone()
            )
            .is_err()
        );
        assert!(
            preview(
                &log,
                None,
                agent(),
                authority(),
                Transaction {
                    commands: vec![Command::DeleteBlock {
                        target: NodeId::ROOT
                    }],
                    ..request.clone()
                }
            )
            .is_err()
        );
        execute(&mut log, agent(), authority(), request).unwrap();
        assert_eq!(before, log.encode());
    }

    #[test]
    fn a_failed_batch_leaves_content_history_and_actors_unchanged() {
        let mut log = crate::adf::oplog::from_blocks(&[Block::paragraph("original")], 1, 0);
        let before = log.encode();
        let request = Transaction {
            idempotency_key: None,
            actor: 2,
            base_revision: revision(&log),
            coalesce: None,
            rationale: None,
            timestamp: 1,
            commands: vec![
                Command::InsertBlock {
                    after: None,
                    block: Block::paragraph("must roll back"),
                    section: None,
                },
                Command::DeleteBlock {
                    target: NodeId::ROOT,
                },
            ],
        };
        assert!(
            execute(
                &mut log,
                Actor {
                    id: 2,
                    name: "agent".into(),
                    is_agent: true
                },
                EditAuthority {
                    actor: 2,
                    can_edit: true
                },
                request
            )
            .is_err()
        );
        assert_eq!(before, log.encode());
    }

    #[test]
    fn receipts_name_changed_nodes_and_stale_requests_are_refused() {
        let mut log = crate::adf::oplog::from_blocks(&[Block::paragraph("original")], 1, 0);
        let target = log.materialize_with_ids(NodeId::ROOT)[0].0;
        let request = Transaction {
            idempotency_key: None,
            actor: 1,
            base_revision: revision(&log),
            coalesce: None,
            rationale: None,
            timestamp: 1,
            commands: vec![Command::ReplaceBlock {
                target,
                block: Block::paragraph("updated"),
            }],
        };
        let actor = Actor {
            id: 1,
            name: "user".into(),
            is_agent: false,
        };
        let authority = EditAuthority {
            actor: 1,
            can_edit: true,
        };
        let result = execute(&mut log, actor.clone(), authority, request.clone()).unwrap();
        assert_eq!(result.changed_nodes, vec![target]);
        assert!(
            execute(&mut log, actor, authority, request)
                .unwrap_err()
                .because
                .contains("revision")
        );
    }
}
