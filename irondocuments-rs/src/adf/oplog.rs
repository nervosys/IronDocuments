// SPDX-License-Identifier: AGPL-3.0-or-later
//! The append-only edit log.
//!
//! A document being edited by a person and one or more agents at the same time
//! cannot be a file that each of them rewrites. So the content is not the
//! authority here — the log is. Saving appends operations to the end of the
//! file; the block tree is what you get by replaying them.
//!
//! # Why this converges
//!
//! Materialisation is a pure function of the *set* of operations: the log is
//! sorted by operation id and replayed deterministically, so two replicas
//! holding the same set produce byte-identical documents regardless of the
//! order they received them in. Merging is therefore just a set union, which is
//! commutative, associative and idempotent — the three properties that make
//! this a CRDT rather than a merge algorithm that usually works.
//!
//! Ordering among siblings uses RGA: an insert names the node it goes after,
//! and concurrent inserts at the same anchor are ordered by descending id, so
//! every replica breaks the tie the same way.
//!
//! # What this does and does not merge
//!
//! Granularity is the **block**. Two edits to different paragraphs always
//! merge. Two edits to the *same* paragraph resolve last-writer-wins by
//! Lamport clock, with the actor id breaking exact ties — meaning one of them
//! is discarded rather than the two being woven together character by
//! character. Character-level merging needs a text CRDT per paragraph, which is
//! a much larger object with a per-character storage cost; block granularity is
//! the right trade for documents whose paragraphs are edited whole, and it is
//! stated here rather than discovered later.
//!
//! Every operation carries who performed it — including *which model*, when the
//! actor is an agent — so attribution and history come from the storage layer
//! instead of being maintained beside it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, btree_map::Entry};
use std::ops::Bound::{Excluded, Unbounded};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use serde::{Deserialize, Serialize};

use crate::doc::{Block, Cell, ListItem, Row};

use super::AdfError;
use super::codec;
use super::wire::{Reader, Writer};

/// Identifies one operation, and thereby the node it creates.
///
/// Ordered by `counter` then `actor`: the Lamport clock gives causality, and
/// the actor id makes the order total so that concurrent operations still sort
/// deterministically on every replica.
pub type OpId = crate::id::NodeId;

/// Who performed an operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    /// Stable id, unique within a document.
    pub id: u64,
    /// Display name — a person, or a model identifier such as `claude-opus-5`.
    pub name: String,
    /// Whether this actor is an agent rather than a person. Kept explicit
    /// because "who changed this" has a different weight in review depending on
    /// the answer, and a name alone does not reliably say.
    pub is_agent: bool,
}

/// One edit.
#[derive(Debug, Clone)]
pub enum Change {
    /// Insert a block under `parent`, positioned after `left` (or first when
    /// `left` is `None`).
    Insert {
        parent: OpId,
        left: Option<OpId>,
        block: Block,
    },
    /// Insert one item of the list block `parent`, after the item `left` (or
    /// first when `left` is `None`). A list with any item insert is *promoted*:
    /// its items are its live item nodes in RGA order, and the items its own
    /// content carries are ignored. An item is edited by [`Change::Replace`] with
    /// [`item_block`] as the content, and deleted and restored like a block.
    ///
    /// `base` is set when the insert promotes item `base` of the list's content.
    /// Two replicas can promote the same list without seeing each other, so
    /// promotion inserts with the same parent, base and item name one node, the
    /// one with the lowest id; operations on the others apply to it. Added in ADF
    /// 1.22 as tag 25.
    InsertItem {
        parent: OpId,
        left: Option<OpId>,
        item: ListItem,
        base: Option<u32>,
    },
    /// Insert one row of the table block `parent`, after the row `left` (or
    /// first). A table with any row insert is promoted, as a list is by
    /// [`Change::InsertItem`]: its rows are its live row nodes, each holding its
    /// live cell nodes, and the rows its own content carries are ignored; its
    /// caption, header rows and column widths stay its own. A row has no content
    /// of its own; it is deleted and restored like a block, its cells with it.
    /// `base` names the row's position in the table's content when the insert
    /// promotes it; promotion inserts with the same table and base name one row.
    /// Added in ADF 1.23 as tag 26.
    InsertRow {
        parent: OpId,
        left: Option<OpId>,
        base: Option<u32>,
    },
    /// Insert one cell of the row `parent`, after the cell `left` (or first). A
    /// cell is edited by [`Change::Replace`] with [`cell_block`] as the content.
    /// Promotion inserts with the same row, base and cell name one cell. Added
    /// in ADF 1.23 as tag 27.
    InsertCell {
        parent: OpId,
        left: Option<OpId>,
        cell: Cell,
        base: Option<u32>,
    },
    /// Tombstone a node. Its children go with it.
    Delete {
        target: OpId,
    },
    /// Replace a node's content, last-writer-wins.
    Replace {
        target: OpId,
        block: Block,
    },
    /// Replace a typed cell, retaining its formula and cached value. `look` is
    /// the cell's look by value (`None` is the default), so the log does not
    /// depend on a table index. Design stage S4: a value edit keeps the look the
    /// cell had, so the caller passes that look here.
    SetCell {
        sheet: u32,
        cell: crate::sheet::Cell,
        look: Option<crate::cell_style::Style>,
    },
    Restore {
        target: OpId,
    },
    ClearCell {
        sheet: u32,
        row: u32,
        column: u32,
    },
    Transaction {
        entry: crate::history::Entry,
    },
    /// Insert or delete rows or columns, moving cells and rewriting formulas.
    /// `restore` cells are set afterwards; an undo of a delete carries the
    /// cells the delete destroyed there. Added in ADF 1.5. `layout` is the row
    /// heights, column widths and hidden flags the delete destroyed, which the
    /// undo puts back; added in ADF 1.6 as a separate tag so 1.5 operations
    /// keep their bytes. From ADF 1.7 the layout can also carry the frozen
    /// count the undo restores, under its own tag.
    Structure {
        sheet: u32,
        edit: crate::sheet_edit::Structure,
        restore: Vec<(u32, crate::sheet::Cell)>,
        /// The look of each `restore` cell, by value, aligned with it. Empty
        /// when no restored cell is styled (design stage S4).
        restore_looks: Vec<Option<crate::cell_style::Style>>,
        layout: Option<crate::sheet_edit::StructureLayout>,
    },
    /// Merge (`merge` true) or unmerge one range of a sheet. A merge removes the
    /// cells the range covers, which `restore` lists so the log says what was
    /// discarded; an unmerge removes the merge and sets `restore`, the covered
    /// cells an undo gives back. Added in ADF 1.8 as tag 12.
    MergeCells {
        sheet: u32,
        range: crate::sheet::Range,
        merge: bool,
        restore: Vec<(u32, crate::sheet::Cell)>,
        /// The look of each `restore` cell, as for [`Change::Structure`].
        restore_looks: Vec<Option<crate::cell_style::Style>>,
    },
    /// A transaction held for review. It changes no content and no revision;
    /// accepting it later applies `commands` as an ordinary transaction. Added
    /// in ADF 1.11 as tag 13. `base` is the schema-3 revision it was previewed
    /// against, and `preview_digest` covers the modeled diff that preview showed.
    Proposal {
        base: Option<crate::command::Revision>,
        proposer_name: String,
        proposer_is_agent: bool,
        commands: Vec<crate::command::Command>,
        rationale: String,
        preview_digest: [u8; 32],
    },
    /// The outcome of one proposal, appended by its reviewer or proposer. Added
    /// in ADF 1.11 as tag 14.
    ProposalResolution {
        proposal: OpId,
        outcome: ProposalOutcome,
    },
    /// The record a compaction leaves in the log: what was folded or dropped,
    /// the token of the state before it, the import lineage, and the idempotency
    /// records of dropped keyed transactions. It changes content by nothing and
    /// is a content operation, so the revision token moves past it. Added in ADF
    /// 1.13 as tag 16; a 1.12 reader refuses the tag. See `crate::compaction`.
    Compaction {
        record: Box<CompactionRecord>,
    },
    /// Add, remove or rename a worksheet. `restore` is set by an undo, and is
    /// applied after the structure, as for [`Change::Structure`]. Added in ADF
    /// 1.14 as tag 17, stored as deflated JSON; a 1.13 reader refuses the tag.
    SheetStructure {
        edit: crate::sheet_edit::SheetEdit,
        restore: crate::sheet_edit::SheetRestore,
    },
    /// The digest (SHA-256) of the workbook's `Styles` chunks, which are the
    /// authoritative base of the cell styles. Not an edit: it changes no cell and
    /// replays as nothing. Its presence is what makes an older reader refuse a
    /// styled file. Added in ADF 1.15 as tag 18; see `adf::styles`.
    StyleBase {
        digest: [u8; 32],
    },
    /// Give a scope of a sheet the look `look` (`None` the default), then set
    /// each `restore` entry to its exact look. `restore` is `None` for an
    /// ordinary change and `Some` for an undo, which is why it is kept apart from
    /// an empty list. Added in ADF 1.15 as tag 19; see `CELL_STYLES_DESIGN.md`.
    SetStyle {
        sheet: u32,
        scope: crate::cell_style::StyleScope,
        look: Option<crate::cell_style::Style>,
        restore: Option<Vec<crate::cell_style::StyleEntry>>,
    },
    /// Add, remove or move a slide, or set its title or notes. Added in ADF 1.16
    /// as tag 21, stored as deflated JSON; a 1.15 reader refuses the tag. See
    /// `crate::slides`.
    SlideStructure {
        edit: crate::slides::SlideEdit,
    },
    /// ADF 1.19 notebook hierarchy edit.
    NotebookStructure {
        edit: crate::notebook::NotebookEdit,
    },
    PdfAnnotation {
        id: OpId,
        annotation: Option<crate::pdf_overlay::Annotation>,
    },
    /// Anchored agentic comment thread operation (ADF 1.21, tag 24).
    /// Outside the document revision token so discussions never invalidate open
    /// transactions.
    Comment {
        action: crate::comments::CommentAction,
    },
}

/// What a compaction recorded. Stored as deflated JSON under tag 16.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionRecord {
    /// The schema-3 token of the state compacted away. `None` when the log held
    /// no content operation.
    pub previous: Option<crate::command::Revision>,
    /// The schema-2 digest of that same state, so a token issued before schema 3
    /// is refused with the same explanation.
    pub previous_legacy: Option<[u8; 32]>,
    /// The oldest content operation kept. Every transaction whose operations all
    /// lie below it has been dropped; a reference to one is refused as compacted.
    pub cut: OpId,
    /// Transactions dropped from history by this compaction.
    pub dropped_transactions: u64,
    /// Content operations dropped from the log by this compaction.
    pub dropped_operations: u64,
    /// SHA-256 of the file bytes this compaction consumed.
    pub source_sha256: [u8; 32],
    /// The import nodes of each section, in import order. Provenance rows name
    /// blocks by their import position; this is how a position maps to a node
    /// once the import's own operations are folded.
    pub lineage: Vec<Lineage>,
    /// Idempotency records of the dropped keyed transactions, so a retry of one
    /// is still recognized (and not applied a second time).
    pub retries: Vec<RetainedRetry>,
    /// Nodes that were deleted when this compaction ran and whose operations it
    /// dropped, sorted. Without it a citation to one reads as an unknown node.
    /// Absent in a record written by an older build, which reads as empty; an
    /// older reader ignores it, so the ADF minor is unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folded_deleted: Vec<OpId>,
}

/// The import nodes of one prose section, in import order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lineage {
    pub section: u32,
    pub nodes: Vec<OpId>,
}

/// An idempotency record kept after its transaction was dropped.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetainedRetry {
    /// The dropped transaction's id, which a recognized retry reports.
    pub transaction: OpId,
    /// The actor the transaction was committed by. Keys are scoped to actors.
    pub author: u64,
    pub retry: crate::history::Retry,
}

/// How a proposal was resolved. See [`Change::ProposalResolution`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProposalOutcome {
    /// Applied. `transaction` is the history entry the acceptance created, or
    /// `None` when the commands changed nothing.
    Accepted {
        transaction: Option<OpId>,
    },
    Rejected {
        reason: String,
    },
    /// Withdrawn by the proposer.
    Withdrawn,
}

impl Change {
    /// Whether this change belongs to the review queue. Queue changes never
    /// alter content, history or the revision token; see
    /// [`OpLog::revision_digest`].
    pub fn is_queue(&self) -> bool {
        matches!(
            self,
            Change::Proposal { .. } | Change::ProposalResolution { .. }
        )
    }

    pub fn is_comment(&self) -> bool {
        matches!(self, Change::Comment { .. })
    }

    /// Whether this change is left out of the revision token. The review queue is,
    /// anchored comment threads are, and so is the style base marker: the writer
    /// sets it at save time to describe the styles chunks in the file, not an edit.
    pub fn is_outside_revision(&self) -> bool {
        self.is_queue() || self.is_comment() || matches!(self, Change::StyleBase { .. })
    }
}

/// An operation: an identified, attributed, timestamped change.
#[derive(Debug, Clone)]
pub struct Op {
    pub id: OpId,
    /// Actor id, matching [`Actor::id`].
    pub author: u64,
    /// Milliseconds since the Unix epoch. Advisory only — ordering uses the
    /// Lamport clock, because wall clocks on different machines disagree and
    /// trusting them would make merges depend on whose clock was fast.
    pub timestamp: u64,
    pub change: Change,
}

impl Op {
    /// Whether `other` is this operation: equal in everything the revision
    /// digest covers (id, author, change), the wall-clock timestamp aside. A
    /// copy of an operation always is. Two different edits that were given one
    /// id, by copies edited apart under the same actor, are not, and a merge
    /// must not treat one as a duplicate of the other.
    pub fn same_as(&self, other: &Op) -> bool {
        let encode = |op: &Op| {
            let mut out = Writer::new();
            encode_op(
                &mut out,
                op,
                false,
                &mut codec::StandaloneBlockEncoder::default(),
            );
            out.bytes
        };
        self.id == other.id && encode(self) == encode(other)
    }
}

// Change tags.
const TAG_INSERT: u8 = 1;
const TAG_DELETE: u8 = 2;
const TAG_REPLACE: u8 = 3;
const TAG_SET_CELL: u8 = 4;
const TAG_RESTORE: u8 = 5;
const TAG_CLEAR_CELL: u8 = 6;
const TAG_TRANSACTION: u8 = 7;
const TAG_STRUCTURE: u8 = 8;
/// A structural operation that also carries a layout. Its own tag, not a tail
/// on [`TAG_STRUCTURE`]: an operation has no length framing, so a 1.5 reader
/// could not tell an optional tail from the next operation.
const TAG_STRUCTURE_LAYOUT: u8 = 9;
/// A structural layout that also carries the frozen count the undo restores,
/// as a trailing `u32` after the tag-9 layout bytes. Its own tag rather than a
/// new field on tag 9, so tag 9 keeps its bytes for every layout without a
/// frozen pane. Added in ADF 1.7.
const TAG_STRUCTURE_LAYOUT_FROZEN: u8 = 10;
/// A structural layout that carries the merged ranges an undo of a delete puts
/// back. Its own tag: the frozen count is an optional field here, not a trailing
/// `u32`, so tags 9 and 10 keep their bytes. Added in ADF 1.8.
const TAG_STRUCTURE_LAYOUT_MERGES: u8 = 11;
/// A merge or unmerge of one range. Added in ADF 1.8; a 1.7 reader rejects it.
const TAG_MERGE_CELLS: u8 = 12;
/// A proposal in the review queue. Added in ADF 1.11; a 1.10 reader rejects it.
const TAG_PROPOSAL: u8 = 13;
/// The resolution of a proposal. Added in ADF 1.11; a 1.10 reader rejects it.
const TAG_PROPOSAL_RESOLUTION: u8 = 14;
/// A transaction history entry that belongs to an undo unit
/// (`history::Entry::coalesce`). Its own tag, so a reader without undo units
/// refuses the file rather than undo one member of a unit. Added in ADF 1.12.
const TAG_GROUPED_TRANSACTION: u8 = 15;
/// The record a compaction leaves behind. Added in ADF 1.13; a 1.12 reader refuses it.
const TAG_COMPACTION: u8 = 16;
/// A worksheet added, removed or renamed. Added in ADF 1.14; a 1.13 reader refuses it.
const TAG_SHEET_STRUCTURE: u8 = 17;
/// The base of the cell styles: the digest of the workbook's `Styles` chunks.
/// Added in ADF 1.15; a 1.14 reader refuses the tag, so it refuses a styled file
/// rather than open it unformatted. Written once per styled file, by the writer.
const TAG_STYLE_BASE: u8 = 18;
/// A structural layout that carries the style runs of the edit's axis, by value,
/// so an undo after reopen restores them (design stage S4). Its own tag, so a
/// layout without runs keeps the bytes of tags 9 to 11.
const TAG_STRUCTURE_LAYOUT_STYLES: u8 = 20;
/// A style change to a scope of a sheet, by value (design stage S4, part 2).
/// Body: the sheet, the scope (kind byte, then its coordinates), the look
/// (presence byte, then the look), and the restore list (presence byte, then a
/// count and `(first, last, look)` entries). Added in ADF 1.15; a reader built
/// before it refuses the tag, as it refuses 18 and 20.
const TAG_SET_STYLE: u8 = 19;
/// Slide add, remove, move, title and notes (ADF 1.16).
const TAG_SLIDE_STRUCTURE: u8 = 21;
const TAG_NOTEBOOK_STRUCTURE: u8 = 22;
const TAG_PDF_ANNOTATION: u8 = 23;
const TAG_COMMENT: u8 = 24;
/// One item of a promoted list (ADF 1.22).
const TAG_INSERT_ITEM: u8 = 25;
/// One row of a promoted table (ADF 1.23).
const TAG_INSERT_ROW: u8 = 26;
/// One cell of a promoted table's row (ADF 1.23).
const TAG_INSERT_CELL: u8 = 27;

/// The id of the style-base marker. Operation ids count from 1, and section
/// parents are `{counter 0, actor n}` for small `n`, so the largest actor id
/// under counter 0 cannot collide with either.
pub const STYLE_BASE_ID: OpId = OpId {
    counter: 0,
    actor: u64::MAX,
};

/// Limit the temporary encoding retained by a log after hashing its revision.
const MAX_REVISION_PREFIX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug)]
struct RevisionPrefix {
    bytes: Box<[u8]>,
    operations_offset: usize,
    count: usize,
    last: OpId,
}

impl RevisionPrefix {
    fn operations(&self) -> &[u8] {
        &self.bytes[self.operations_offset..]
    }
}

#[derive(Debug, Default)]
struct RevisionCache {
    digest: OnceLock<[u8; 32]>,
    prefix: Mutex<Option<Arc<RevisionPrefix>>>,
}

impl Clone for RevisionCache {
    fn clone(&self) -> Self {
        Self {
            digest: self.digest.clone(),
            prefix: Mutex::new(self.prefix().clone()),
        }
    }
}

impl RevisionCache {
    fn prefix(&self) -> MutexGuard<'_, Option<Arc<RevisionPrefix>>> {
        self.prefix.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn operation_changed(&mut self, id: OpId) {
        self.digest.take();
        let prefix = self
            .prefix
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        // An out-of-order insert, replacement, or removal can change the
        // bytes already in the prefix.
        if prefix.as_ref().is_some_and(|prefix| id <= prefix.last) {
            *prefix = None;
        }
    }
}

/// The log, plus the actors that wrote it.
#[derive(Debug, Clone, Default)]
pub struct OpLog {
    ops: BTreeMap<OpId, Op>,
    actors: BTreeMap<u64, Actor>,
    revision_cache: RevisionCache,
    /// Later sections that the imported snapshot holds empty. The log has no
    /// block under them until the first insert, so nothing in it says they
    /// exist; the loader that holds the snapshot records them here. Not
    /// serialised: the file bytes and the revision do not depend on it.
    empty_at_import: BTreeSet<u32>,
    /// The slides the imported file held, when it is a presentation. Not
    /// serialised, like `empty_at_import`: the loader that holds the snapshot
    /// records it, and [`OpLog::slides`] replays the log's slide edits over it.
    slide_base: Option<Vec<crate::slides::SlideMeta>>,
    notebook_base: Option<crate::notebook::Notebook>,
    /// The embedded or imported PDF's page count, supplied by the loader.
    pdf_pages: Option<usize>,
}

impl OpLog {
    pub fn new() -> OpLog {
        OpLog::default()
    }

    pub fn len(&self) -> usize {
        self.ops.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    pub fn ops(&self) -> impl DoubleEndedIterator<Item = &Op> {
        self.ops.values()
    }

    pub fn actors(&self) -> impl Iterator<Item = &Actor> {
        self.actors.values()
    }

    pub fn actor(&self, id: u64) -> Option<&Actor> {
        self.actors.get(&id)
    }

    pub fn register_actor(&mut self, actor: Actor) {
        if self.actors.get(&actor.id) != Some(&actor) {
            self.actors.insert(actor.id, actor);
            self.revision_cache.digest.take();
        }
    }

    /// The next counter value this replica should use.
    ///
    /// One past the highest seen, which is what keeps a new operation ordered
    /// after everything it could have been aware of.
    pub fn next_counter(&self) -> u64 {
        self.ops.keys().next_back().map_or(1, |id| id.counter + 1)
    }

    /// Append a change by `author`, allocating its id.
    pub fn push(&mut self, author: u64, timestamp: u64, change: Change) -> OpId {
        let id = OpId {
            counter: self.next_counter(),
            actor: author,
        };
        self.insert_operation(Op {
            id,
            author,
            timestamp,
            change,
        });
        id
    }

    fn insert_operation(&mut self, op: Op) {
        let id = op.id;
        let affects_revision = !op.change.is_outside_revision();
        let previous = self.ops.insert(id, op);
        if affects_revision || previous.is_some_and(|op| !op.change.is_outside_revision()) {
            self.revision_cache.operation_changed(id);
        }
    }

    /// Add an operation that came from elsewhere. Idempotent: an operation
    /// already present is ignored, so replaying a log twice is harmless.
    pub fn apply(&mut self, op: Op) {
        if let Entry::Vacant(slot) = self.ops.entry(op.id) {
            let inserted = slot.insert(op);
            if !inserted.change.is_outside_revision() {
                self.revision_cache.operation_changed(inserted.id);
            }
        }
    }

    /// Union another log into this one.
    ///
    /// This is the whole merge algorithm. It is a set union because operation
    /// ids are globally unique and operations are immutable.
    pub fn merge(&mut self, other: &OpLog) {
        for op in other.ops.values() {
            self.apply(op.clone());
        }
        for actor in other.actors.values() {
            if let Entry::Vacant(slot) = self.actors.entry(actor.id) {
                slot.insert(actor.clone());
                self.revision_cache.digest.take();
            }
        }
    }

    /// Replay the log into the blocks under `parent`.
    pub fn materialize(&self, parent: OpId) -> Vec<Block> {
        let view = self.view();
        self.order(parent)
            .into_iter()
            .filter_map(|id| self.resolve(id, &view))
            .collect()
    }

    /// Replay into blocks, each paired with the node id that produced it, for
    /// callers that need to address nodes afterwards — an editor selection, or
    /// an agent citing what it just changed.
    pub fn materialize_with_ids(&self, parent: OpId) -> Vec<(OpId, Block)> {
        let view = self.view();
        self.order(parent)
            .into_iter()
            .filter_map(|id| self.resolve(id, &view).map(|block| (id, block)))
            .collect()
    }

    /// The content each insert carries under its winning operation, for every
    /// insert in the log: what [`OpLog::winning_block`] answers for each, computed
    /// in one pass instead of one scan of the log per node.
    pub fn winning_blocks(&self) -> HashMap<OpId, Block> {
        let view = self.view();
        self.ops
            .values()
            .filter_map(|op| match &op.change {
                Change::Insert { .. } => self.resolve(op.id, &view).map(|block| (op.id, block)),
                _ => None,
            })
            .collect()
    }

    /// Every section the log addresses, in section order, each with its live
    /// blocks. Section 0 is always present; a later section appears only when
    /// the log holds blocks under its section parent.
    ///
    /// The log is indexed once: one pass groups the inserts by parent, and the
    /// latest replaces and the tombstones are computed once for all sections.
    /// The result is what materializing each section with
    /// [`OpLog::materialize_with_ids`] gives, which the tests check.
    pub fn sections_with_ids(&self) -> Vec<(u32, Vec<(OpId, Block)>)> {
        let mut sections: BTreeSet<u32> = BTreeSet::from([0]);
        let mut inserts: HashMap<OpId, Vec<(&OpId, Option<OpId>)>> = HashMap::new();
        for op in self.ops.values() {
            if let Change::Insert { parent, left, .. } = op.change {
                if let Some(section) = section_of_parent(parent) {
                    sections.insert(section);
                }
                inserts.entry(parent).or_default().push((&op.id, left));
            }
        }
        let view = self.view();
        sections
            .into_iter()
            .map(|section| {
                let under = inserts
                    .get(&section_parent(section))
                    .map_or(&[][..], Vec::as_slice);
                let blocks = sequence(under, &view.deleted)
                    .into_iter()
                    .filter_map(|id| self.resolve(id, &view).map(|block| (id, block)))
                    .collect();
                (section, blocks)
            })
            .collect()
    }

    /// The live blocks of every section, flattened in section order.
    pub fn live_blocks(&self) -> Vec<(OpId, Block)> {
        self.sections_with_ids()
            .into_iter()
            .flat_map(|(_, blocks)| blocks)
            .collect()
    }

    /// The parent an inserted block hangs under, or `None` if `node` is not an
    /// insert in this log.
    pub fn parent_of(&self, node: OpId) -> Option<OpId> {
        match self.ops.get(&node)?.change {
            Change::Insert { parent, .. } => Some(parent),
            _ => None,
        }
    }

    /// The block a node belongs to: the list of a list item, the table of a
    /// table row or cell, otherwise the node itself.
    pub fn owning_block(&self, node: OpId) -> OpId {
        match self.ops.get(&node).map(|op| &op.change) {
            Some(Change::InsertItem { parent, .. } | Change::InsertRow { parent, .. }) => *parent,
            Some(Change::InsertCell { parent, .. }) => self.owning_block(*parent),
            _ => node,
        }
    }

    /// The node a child node hangs under: a list item's list, a row's table, a
    /// cell's row. `None` for any other node.
    pub fn child_parent(&self, node: OpId) -> Option<OpId> {
        match &self.ops.get(&node)?.change {
            Change::InsertItem { parent, .. }
            | Change::InsertRow { parent, .. }
            | Change::InsertCell { parent, .. } => Some(*parent),
            _ => None,
        }
    }

    /// Whether `node` is a child node: a list item, a table row or a table cell.
    pub fn is_child(&self, node: OpId) -> bool {
        matches!(
            self.ops.get(&node).map(|op| &op.change),
            Some(Change::InsertItem { .. } | Change::InsertRow { .. } | Change::InsertCell { .. })
        )
    }

    /// Whether section `section` can take edits through this log. Section 0
    /// always can. A later section can once the log holds its blocks, deleted
    /// ones included. A section the snapshot holds empty can too, from the
    /// first insert on; see [`OpLog::mark_empty_at_import`]. Any other section
    /// has blocks the log does not address, and is refused.
    pub fn section_is_logged(&self, section: u32) -> bool {
        if let Some(notebook) = self.notebook() {
            return notebook.pages().any(|page| page.id == section);
        }
        section == 0
            || self.empty_at_import.contains(&section)
            || (self.slide_base.is_some() && self.slides().iter().any(|slide| slide.id == section))
            || self.ops.values().any(|op| {
                matches!(op.change, Change::Insert { parent, .. } if parent == section_parent(section))
            })
    }

    /// Record that section `section` is empty in the imported snapshot, so its
    /// first insert is allowed. The caller must hold that snapshot: a section
    /// that is not empty there, and has no blocks in the log, would lose its
    /// snapshot content on the first insert, so it must not be recorded. Section 0
    /// is always addressable and is ignored.
    pub fn mark_empty_at_import(&mut self, section: u32) {
        if section != 0 {
            self.empty_at_import.insert(section);
        }
    }

    /// The later sections recorded by [`OpLog::mark_empty_at_import`], in
    /// section order.
    pub fn empty_at_import(&self) -> impl Iterator<Item = u32> + '_ {
        self.empty_at_import.iter().copied()
    }

    /// Whether any block sits under a section other than the first. Only such
    /// a log needs the newer file minor; every other log keeps the old bytes.
    pub fn has_section_blocks(&self) -> bool {
        self.ops.values().any(|op| {
            matches!(op.change, Change::Insert { parent, .. }
                if section_of_parent(parent).is_some_and(|section| section != 0))
        })
    }

    /// Tombstoned nodes, so a caller can distinguish "never existed" from
    /// "deleted" — the two need different answers when resolving a citation.
    ///
    /// An operation on a duplicate promotion of a list item applies to the item
    /// it duplicates (see [`Change::InsertItem`]), so both ids are reported.
    pub fn deleted(&self) -> HashSet<OpId> {
        self.deleted_with(&self.item_aliases())
    }

    fn deleted_with(&self, aliases: &HashMap<OpId, OpId>) -> HashSet<OpId> {
        let mut deleted = HashSet::new();
        for op in self.ops.values() {
            match op.change {
                Change::Delete { target } => {
                    deleted.insert(canonical(aliases, target));
                }
                Change::Restore { target } => {
                    deleted.remove(&canonical(aliases, target));
                }
                _ => {}
            }
        }
        for (alias, item) in aliases {
            if deleted.contains(item) {
                deleted.insert(*alias);
            }
        }
        deleted
    }

    /// The duplicate promotion inserts of child nodes, each mapped to the insert
    /// that names the child: the lowest id among promotion inserts with the same
    /// parent, base position and content (a row's content is its position). A
    /// cell's parent is taken as the row its row duplicates, so the cells of two
    /// promotions of one row pair up. Empty for a log without child nodes.
    pub(crate) fn item_aliases(&self) -> HashMap<OpId, OpId> {
        let mut aliases: HashMap<OpId, OpId> = HashMap::new();
        let mut first: HashMap<(u8, OpId, u32, Vec<u8>), OpId> = HashMap::new();
        // Id order, so the first insert seen for a key is the lowest, and a row
        // is seen before its cells, which were inserted after it.
        for op in self.ops.values() {
            let key = match &op.change {
                Change::InsertItem {
                    parent,
                    item,
                    base: Some(base),
                    ..
                } => (
                    TAG_INSERT_ITEM,
                    *parent,
                    *base,
                    serde_json::to_vec(item).expect("list items serialize"),
                ),
                Change::InsertRow {
                    parent,
                    base: Some(base),
                    ..
                } => (TAG_INSERT_ROW, *parent, *base, Vec::new()),
                Change::InsertCell {
                    parent,
                    cell,
                    base: Some(base),
                    ..
                } => (
                    TAG_INSERT_CELL,
                    canonical(&aliases, *parent),
                    *base,
                    serde_json::to_vec(cell).expect("table cells serialize"),
                ),
                _ => continue,
            };
            match first.entry(key) {
                std::collections::hash_map::Entry::Occupied(named) => {
                    aliases.insert(op.id, *named.get());
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(op.id);
                }
            }
        }
        aliases
    }

    /// Everything materializing needs, computed once: the winning replaces, the
    /// tombstones, and the live items of each promoted list.
    fn view(&self) -> View<'_> {
        let aliases = self.item_aliases();
        let deleted = self.deleted_with(&aliases);
        let latest = self.latest_replaces_with(&aliases);
        let mut inserts: HashMap<OpId, Vec<(&OpId, Option<OpId>)>> = HashMap::new();
        for op in self.ops.values() {
            if let Change::InsertItem { parent, left, .. }
            | Change::InsertRow { parent, left, .. }
            | Change::InsertCell { parent, left, .. } = &op.change
                && !aliases.contains_key(&op.id)
            {
                let left = left.map(|left| canonical(&aliases, left));
                inserts
                    .entry(canonical(&aliases, *parent))
                    .or_default()
                    .push((&op.id, left));
            }
        }
        let items = inserts
            .into_iter()
            .map(|(list, under)| (list, sequence(&under, &deleted)))
            .collect();
        View {
            latest,
            deleted,
            items,
            aliases,
        }
    }

    /// Whether a list or table is promoted: whether any item or row insert
    /// hangs under it.
    pub fn is_promoted(&self, block: OpId) -> bool {
        self.ops.values().any(|op| {
            matches!(op.change, Change::InsertItem { parent, .. } | Change::InsertRow { parent, .. } if parent == block)
        })
    }

    /// What a promoted list or table held when it was promoted: the children
    /// its promotion inserts name, in their original order, as block content
    /// (a list of those items or a table of those rows; nothing else in it is
    /// meaningful), with the id of the lowest promotion insert. Where two
    /// replicas promoted it, the duplicates are left out. `None` when `block`
    /// is not promoted.
    pub fn promotion_base(&self, block: OpId) -> Option<(OpId, Block)> {
        let aliases = self.item_aliases();
        let mut first: Option<OpId> = None;
        let mut items: BTreeMap<u32, ListItem> = BTreeMap::new();
        let mut rows: BTreeMap<u32, OpId> = BTreeMap::new();
        let mut cells: HashMap<OpId, BTreeMap<u32, Cell>> = HashMap::new();
        for op in self.ops.values() {
            if aliases.contains_key(&op.id) {
                continue;
            }
            match &op.change {
                Change::InsertItem {
                    parent,
                    item,
                    base: Some(base),
                    ..
                } if *parent == block => {
                    first.get_or_insert(op.id);
                    items.entry(*base).or_insert_with(|| item.clone());
                }
                Change::InsertRow {
                    parent,
                    base: Some(base),
                    ..
                } if *parent == block => {
                    first.get_or_insert(op.id);
                    rows.entry(*base).or_insert(op.id);
                }
                Change::InsertCell {
                    parent,
                    cell,
                    base: Some(base),
                    ..
                } => {
                    cells
                        .entry(canonical(&aliases, *parent))
                        .or_default()
                        .entry(*base)
                        .or_insert_with(|| cell.clone());
                }
                _ => {}
            }
        }
        let first = first?;
        let content = if rows.is_empty() {
            Block::List(crate::doc::List {
                ordered: false,
                start: 1,
                items: items.into_values().collect(),
            })
        } else {
            Block::Table(crate::doc::Table {
                rows: rows
                    .into_values()
                    .map(|row| Row {
                        cells: cells
                            .remove(&row)
                            .unwrap_or_default()
                            .into_values()
                            .collect(),
                    })
                    .collect(),
                ..crate::doc::Table::default()
            })
        };
        Some((first, content))
    }

    /// Whether the log holds table rows or cells, which a reader before ADF 1.23
    /// would replay as the table's stale content.
    pub fn has_table_cells(&self) -> bool {
        self.ops.values().any(|op| {
            matches!(
                op.change,
                Change::InsertRow { .. } | Change::InsertCell { .. }
            )
        })
    }

    /// The live rows of a promoted table, in order, each with its node id and
    /// its live cells with theirs. `None` when `table` is not promoted.
    pub fn table_rows(&self, table: OpId) -> Option<Vec<TableRow>> {
        let view = self.view();
        let rows = view.items.get(&table)?;
        Some(
            rows.iter()
                .map(|row| (*row, self.row_cells(*row, &view)))
                .collect(),
        )
    }

    /// A child node's content now, as block content: a list item as
    /// [`item_block`], a cell as [`cell_block`], a row as a one-row table of its
    /// live cells. With the top-level block it belongs to. `None` when `id` is
    /// not a child node; whether it is deleted is [`OpLog::deleted`]'s answer.
    pub fn child_block(&self, id: OpId) -> Option<(OpId, Block)> {
        let view = self.view();
        let id = canonical(&view.aliases, id);
        let block = match &self.ops.get(&id)?.change {
            Change::InsertItem { .. } => item_block(self.item_content(id, &view)?),
            Change::InsertCell { .. } => cell_block(self.cell_content(id, &view)?),
            Change::InsertRow { .. } => row_block(
                self.row_cells(id, &view)
                    .into_iter()
                    .map(|(_, cell)| cell)
                    .collect(),
            ),
            _ => return None,
        };
        Some((self.owning_block(id), block))
    }

    /// Whether a child node and every node above it are live: not deleted, up
    /// to its top-level block, which the caller checks.
    pub fn child_is_live(&self, id: OpId) -> bool {
        let deleted = self.deleted();
        let mut node = self.canonical_child(id);
        while self.is_child(node) {
            if deleted.contains(&node) {
                return false;
            }
            node = match &self.ops[&node].change {
                Change::InsertItem { parent, .. }
                | Change::InsertRow { parent, .. }
                | Change::InsertCell { parent, .. } => *parent,
                _ => unreachable!("is_child"),
            };
        }
        true
    }

    /// What a child node held before the transaction that promoted its block,
    /// as [`OpLog::child_block`] gives it: the content its promotion insert
    /// carries, a promoted row's promoted cells. `None` for a child that was not
    /// promoted, which did not exist then.
    pub fn promoted_child_block(&self, id: OpId) -> Option<(OpId, Block)> {
        let block = match &self.ops.get(&id)?.change {
            Change::InsertItem {
                item,
                base: Some(_),
                ..
            } => item_block(item.clone()),
            Change::InsertCell {
                cell,
                base: Some(_),
                ..
            } => cell_block(cell.clone()),
            Change::InsertRow { base: Some(_), .. } => {
                let mut cells: Vec<(u32, Cell)> = self
                    .ops
                    .values()
                    .filter_map(|op| match &op.change {
                        Change::InsertCell {
                            parent,
                            cell,
                            base: Some(base),
                            ..
                        } if *parent == id => Some((*base, cell.clone())),
                        _ => None,
                    })
                    .collect();
                cells.sort_by_key(|(base, _)| *base);
                row_block(cells.into_iter().map(|(_, cell)| cell).collect())
            }
            _ => return None,
        };
        Some((self.owning_block(id), block))
    }

    /// Whether the log holds list items, which a reader before ADF 1.22 would
    /// replay as the list's stale content.
    pub fn has_list_items(&self) -> bool {
        self.ops
            .values()
            .any(|op| matches!(op.change, Change::InsertItem { .. }))
    }

    /// The live items of a promoted list, in order, each with its node id.
    /// `None` when `list` is not promoted.
    pub fn list_items(&self, list: OpId) -> Option<Vec<(OpId, ListItem)>> {
        let view = self.view();
        let ids = view.items.get(&list)?;
        Some(
            ids.iter()
                .filter_map(|id| self.item_content(*id, &view).map(|item| (*id, item)))
                .collect(),
        )
    }

    /// A list item node: the list it belongs to, and its content now, or `None`
    /// when `item` is not an item insert. Its content is reported deleted or not
    /// by [`OpLog::deleted`]. A duplicate promotion answers for its item.
    pub fn list_item(&self, item: OpId) -> Option<(OpId, ListItem)> {
        let view = self.view();
        let item = canonical(&view.aliases, item);
        let Change::InsertItem { parent, .. } = &self.ops.get(&item)?.change else {
            return None;
        };
        Some((*parent, self.item_content(item, &view)?))
    }

    /// The child node an id names: itself, or the item, row or cell a
    /// duplicate promotion insert duplicates. Any other id names itself.
    pub fn canonical_child(&self, node: OpId) -> OpId {
        canonical(&self.item_aliases(), node)
    }

    /// Where a child node sits now: what kind it is, the top-level block it
    /// belongs to, and its position among its live siblings (a cell's as row
    /// and column). The position is `None` when it or a node above it is
    /// deleted. `None` when `node` is not a child node.
    pub fn child_place(&self, node: OpId) -> Option<ChildPlace> {
        let node = self.canonical_child(node);
        let parent = self.child_parent(node)?;
        let live = |siblings: &[OpId]| siblings.iter().position(|id| *id == node);
        let (kind, position) = match &self.ops[&node].change {
            Change::InsertItem { .. } => {
                let items = self.list_items(parent).unwrap_or_default();
                let ids: Vec<OpId> = items.into_iter().map(|(id, _)| id).collect();
                (ChildKind::ListItem, live(&ids).map(|index| (index, None)))
            }
            Change::InsertRow { .. } => {
                let rows = self.table_rows(parent).unwrap_or_default();
                let ids: Vec<OpId> = rows.into_iter().map(|(id, _)| id).collect();
                (ChildKind::TableRow, live(&ids).map(|index| (index, None)))
            }
            _ => {
                let table = self.owning_block(parent);
                let rows = self.table_rows(table).unwrap_or_default();
                let position = rows.iter().enumerate().find_map(|(row, (id, cells))| {
                    (*id == parent)
                        .then(|| cells.iter().position(|(cell, _)| *cell == node))
                        .flatten()
                        .map(|column| (row, Some(column)))
                });
                (ChildKind::TableCell, position)
            }
        };
        let position = position.filter(|_| self.child_is_live(node));
        let base = |id: OpId| match self.ops.get(&id).map(|op| &op.change) {
            Some(
                Change::InsertItem { base, .. }
                | Change::InsertRow { base, .. }
                | Change::InsertCell { base, .. },
            ) => base.map(|base| base as usize),
            _ => None,
        };
        let promoted_at = match kind {
            ChildKind::TableCell => base(parent)
                .zip(base(node))
                .map(|(row, column)| (row, Some(column))),
            _ => base(node).map(|index| (index, None)),
        };
        Some(ChildPlace {
            node,
            kind,
            block: self.owning_block(node),
            index: position.map(|(index, _)| index),
            column: position.and_then(|(_, column)| column),
            promoted_at,
        })
    }

    /// Who last changed a node, and when.
    pub fn attribution(&self, node: OpId) -> Option<(&Actor, u64)> {
        let winner = self.winning_op(node)?;
        self.actors
            .get(&winner.author)
            .map(|actor| (actor, winner.timestamp))
    }

    /// The operation whose content currently wins for `node`.
    ///
    /// The insert, unless a later `Replace` beats it. "Later" is by operation
    /// id, so the Lamport counter decides and the actor id breaks exact ties —
    /// never the wall clock.
    fn winning_op(&self, node: OpId) -> Option<&Op> {
        let aliases = self.item_aliases();
        let node = canonical(&aliases, node);
        let mut winner = self.ops.get(&node)?;
        for op in self.ops.values() {
            if let Change::Replace { target, .. } = &op.change
                && canonical(&aliases, *target) == node
                && op.id > winner.id
            {
                winner = op;
            }
        }
        Some(winner)
    }

    /// The greatest `Replace` of each target. [`OpLog::winning_op`] takes the
    /// greatest replace of a node that is later than its insert, so the winner
    /// is the greater of the insert and this entry. Computed once per
    /// materialization, not once per node.
    fn latest_replaces_with(&self, aliases: &HashMap<OpId, OpId>) -> HashMap<OpId, &Op> {
        let mut latest: HashMap<OpId, &Op> = HashMap::new();
        for op in self.ops.values() {
            if let Change::Replace { target, .. } = &op.change {
                let target = canonical(aliases, *target);
                match latest.get(&target) {
                    Some(best) if best.id >= op.id => {}
                    _ => {
                        latest.insert(target, op);
                    }
                }
            }
        }
        latest
    }

    /// The content a node carries under its winning operation, given the
    /// replaces from [`OpLog::latest_replaces`]. Same answer as `winning_op`.
    fn content_with(&self, node: OpId, latest: &HashMap<OpId, &Op>) -> Option<Block> {
        let mut winner = self.ops.get(&node)?;
        if let Some(replace) = latest.get(&node)
            && replace.id > winner.id
        {
            winner = replace;
        }
        match &winner.change {
            Change::Insert { block, .. } | Change::Replace { block, .. } => Some(block.clone()),
            _ => None,
        }
    }

    /// The current content of a node that `order` kept, or `None` if it is
    /// deleted. `order` drops deleted nodes, so this does not check them again.
    /// A promoted list carries its live items rather than its own.
    fn resolve(&self, node: OpId, view: &View<'_>) -> Option<Block> {
        let mut block = self.content_with(node, &view.latest)?;
        match (&mut block, view.items.get(&node)) {
            (Block::List(list), Some(items)) => {
                list.items = items
                    .iter()
                    .filter_map(|id| self.item_content(*id, view))
                    .collect();
            }
            (Block::Table(table), Some(rows)) => {
                table.rows = rows
                    .iter()
                    .map(|row| Row {
                        cells: self
                            .row_cells(*row, view)
                            .into_iter()
                            .map(|(_, cell)| cell)
                            .collect(),
                    })
                    .collect();
            }
            _ => {}
        }
        Some(block)
    }

    /// The live cells of a row node, in order.
    fn row_cells(&self, row: OpId, view: &View<'_>) -> Vec<(OpId, Cell)> {
        view.items.get(&row).map_or_else(Vec::new, |cells| {
            cells
                .iter()
                .filter_map(|id| self.cell_content(*id, view).map(|cell| (*id, cell)))
                .collect()
        })
    }

    /// A table cell's content under its winning operation, as for an item.
    fn cell_content(&self, cell: OpId, view: &View<'_>) -> Option<Cell> {
        let insert = self.ops.get(&cell)?;
        let winner = match view.latest.get(&cell) {
            Some(replace) if replace.id > insert.id => replace,
            _ => insert,
        };
        match &winner.change {
            Change::InsertCell { cell, .. } => Some(cell.clone()),
            Change::Replace { block, .. } => block_cell(block).cloned(),
            _ => None,
        }
    }

    /// A list item's content under its winning operation: its insert, unless a
    /// later replace of it, or of a duplicate of it, beats that.
    fn item_content(&self, item: OpId, view: &View<'_>) -> Option<ListItem> {
        let insert = self.ops.get(&item)?;
        let winner = match view.latest.get(&item) {
            Some(replace) if replace.id > insert.id => replace,
            _ => insert,
        };
        match &winner.change {
            Change::InsertItem { item, .. } => Some(item.clone()),
            Change::Replace { block, .. } => block_item(block).cloned(),
            _ => None,
        }
    }

    /// RGA ordering of `parent`'s live children.
    fn order(&self, parent: OpId) -> Vec<OpId> {
        // Inserts under this parent, oldest first. Replaying in id order is
        // what makes the result a function of the set rather than of arrival.
        let inserts: Vec<(&OpId, Option<OpId>)> = self
            .ops
            .values()
            .filter_map(|op| match &op.change {
                Change::Insert {
                    parent: p, left, ..
                } if *p == parent => Some((&op.id, *left)),
                _ => None,
            })
            .collect();
        sequence(&inserts, &self.deleted())
    }

    // ------------------------------------------------------------------
    // Serialisation
    // ------------------------------------------------------------------

    /// Encode the whole log.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer::new();

        out.usize(self.actors.len());
        for actor in self.actors.values() {
            out.u64(actor.id);
            out.bytes_with_len(actor.name.as_bytes());
            out.u8(u8::from(actor.is_agent));
        }

        out.usize(self.ops.len());
        encode_ops(&mut out, self.ops.values(), true);
        out.bytes
    }

    /// The schema-3 revision digest: SHA-256 over the log's content and causal
    /// structure. The encoding is [`OpLog::encode`] with two things left out:
    /// every operation's wall-clock timestamp, which each surface stamps
    /// differently, and the request fingerprint inside a keyed transaction
    /// entry, which hashes the base token and so inherits the clock. Operation
    /// ids, authors, parents, anchors, changes, actors and the rest of each
    /// transaction entry stay in, so any change to what the log says changes the
    /// digest.
    ///
    /// Review-queue operations ([`Change::is_queue`]) are left out entirely, so
    /// proposing, rejecting or withdrawing changes no revision. An accepted
    /// proposal is an ordinary transaction and does change it. A log with no
    /// queue operations digests exactly as it did before the queue existed.
    pub fn revision_digest(&self) -> [u8; 32] {
        *self
            .revision_cache
            .digest
            .get_or_init(|| self.compute_revision_digest(&mut self.revision_cache.prefix()))
    }

    fn compute_revision_digest(&self, prefix: &mut Option<Arc<RevisionPrefix>>) -> [u8; 32] {
        let retained = prefix.as_deref();
        let start = retained.map_or(Unbounded, |prefix| Excluded(prefix.last));
        let content = self
            .ops
            .range((start, Unbounded))
            .map(|(_, op)| op)
            .filter(|op| !op.change.is_outside_revision());
        let count = retained.map_or(0, |prefix| prefix.count) + content.clone().count();
        let last = content
            .clone()
            .next_back()
            .map(|op| op.id)
            .or_else(|| retained.map(|prefix| prefix.last));

        let mut out = Writer::new();
        out.bytes.extend_from_slice(REVISION_DIGEST_DOMAIN);
        out.usize(self.actors.len());
        for actor in self.actors.values() {
            out.u64(actor.id);
            out.bytes_with_len(actor.name.as_bytes());
            out.u8(u8::from(actor.is_agent));
        }
        out.usize(count);
        let operations_offset = out.len();
        if let Some(retained) = retained {
            let mut suffix = Writer::new();
            encode_ops(&mut suffix, content, false);
            let operations = retained.operations();
            out.bytes.reserve_exact(operations.len() + suffix.len());
            out.raw(operations);
            out.raw(&suffix.bytes);
        } else {
            encode_ops(&mut out, content, false);
        }

        let digest = crate::adf::sha256::sha256(&out.bytes);
        *prefix = last
            .filter(|_| out.len() <= MAX_REVISION_PREFIX_BYTES)
            .map(|last| {
                Arc::new(RevisionPrefix {
                    bytes: out.bytes.into_boxed_slice(),
                    operations_offset,
                    count,
                    last,
                })
            });
        digest
    }

    /// SHA-256 over the review-queue operations alone, in id order, with their
    /// timestamps. It moves whenever the queue changes and never when content
    /// does, so a client can detect queue changes that the revision token
    /// cannot show. Empty when the log has no queue operations.
    pub fn queue_digest(&self) -> [u8; 32] {
        let mut out = Writer::new();
        out.bytes.extend_from_slice(QUEUE_DIGEST_DOMAIN);
        let queue: Vec<&Op> = self
            .ops
            .values()
            .filter(|op| op.change.is_queue())
            .collect();
        out.usize(queue.len());
        encode_ops(&mut out, queue, true);
        crate::adf::sha256::sha256(&out.bytes)
    }

    /// SHA-256 over the anchored comment operations alone, in id order, with
    /// their timestamps.
    pub fn comments_digest(&self) -> [u8; 32] {
        let mut out = Writer::new();
        out.bytes.extend_from_slice(COMMENTS_DIGEST_DOMAIN);
        let comments: Vec<&Op> = self
            .ops
            .values()
            .filter(|op| op.change.is_comment())
            .collect();
        out.usize(comments.len());
        encode_ops(&mut out, comments, true);
        crate::adf::sha256::sha256(&out.bytes)
    }

    /// Whether the log holds anchored comment operations (ADF minor 21).
    pub fn has_comments(&self) -> bool {
        self.ops.values().any(|op| op.change.is_comment())
    }

    /// Whether the log holds review-queue operations. Such a log needs ADF
    /// minor 11, which older readers refuse by tag.
    pub fn has_proposals(&self) -> bool {
        self.ops.values().any(|op| op.change.is_queue())
    }

    /// Whether the log holds an edit in an undo unit. Such a log needs ADF minor
    /// 12, which older readers refuse by tag.
    pub fn has_coalescing(&self) -> bool {
        self.ops.values().any(
            |op| matches!(&op.change, Change::Transaction { entry } if entry.coalesce.is_some()),
        )
    }

    /// The encoding the schema-2 revision digest is computed over: [`OpLog::encode`]
    /// with the review queue and comments left out, so a schema-2 token keeps
    /// matching the history it was issued for when proposals or comments are added
    /// beside it. Identical to `encode` for a log without queue or comment ops.
    pub fn encode_without_queue(&self) -> Vec<u8> {
        if !self.has_proposals() && !self.has_comments() {
            return self.encode();
        }
        let mut content = OpLog::new();
        for actor in self.actors.values() {
            content.register_actor(actor.clone());
        }
        for op in self
            .ops
            .values()
            .filter(|op| !op.change.is_queue() && !op.change.is_comment())
        {
            content.apply(op.clone());
        }
        content.encode()
    }

    /// Whether an operation carries a cell look by value, so that replaying the log
    /// interns looks into the workbook's table.
    pub fn carries_looks(&self) -> bool {
        self.ops.values().any(|op| carries_look(&op.change))
    }

    /// Whether the log holds the style base marker. Such a log needs ADF minor 15,
    /// which older readers refuse by tag.
    pub fn has_styles(&self) -> bool {
        self.ops
            .values()
            .any(|op| matches!(op.change, Change::StyleBase { .. }) || carries_look(&op.change))
    }

    /// The digests of every style base marker in the log. One is the rule; more
    /// than one is a malformed file.
    pub fn style_base_digests(&self) -> Vec<[u8; 32]> {
        self.ops
            .values()
            .filter_map(|op| match op.change {
                Change::StyleBase { digest } => Some(digest),
                _ => None,
            })
            .collect()
    }

    /// Set the style base marker to `digest`, or remove it when `None`. The writer
    /// calls this with the digest of the chunks it writes, so the marker always
    /// describes the file it sits in.
    pub fn set_style_base(&mut self, digest: Option<[u8; 32]>) {
        match digest {
            Some(digest) => {
                self.insert_operation(Op {
                    id: STYLE_BASE_ID,
                    author: 0,
                    timestamp: 0,
                    change: Change::StyleBase { digest },
                });
            }
            None => {
                if self
                    .ops
                    .remove(&STYLE_BASE_ID)
                    .is_some_and(|op| !op.change.is_outside_revision())
                {
                    self.revision_cache.operation_changed(STYLE_BASE_ID);
                }
            }
        }
    }

    /// Whether the log holds nothing but the style base marker, so it has no edit
    /// in it and is still the log a freshly imported workbook starts with.
    pub fn holds_only_style_base(&self) -> bool {
        self.ops
            .values()
            .all(|op| matches!(op.change, Change::StyleBase { .. }))
    }

    /// Record the slides of the imported presentation.
    pub fn set_slide_base(&mut self, base: Vec<crate::slides::SlideMeta>) {
        self.slide_base = Some(base);
    }

    /// The imported slides, or `None` when the document is not a presentation.
    pub fn slide_base(&self) -> Option<&[crate::slides::SlideMeta]> {
        self.slide_base.as_deref()
    }

    /// The slides in their current order, after every slide edit in the log.
    /// Empty when the document is not a presentation.
    pub fn slides(&self) -> Vec<crate::slides::Slide> {
        self.slide_base
            .as_deref()
            .map(|base| crate::slides::replay(base, self))
            .unwrap_or_default()
    }

    /// Whether the log holds a slide edit. Such a log needs ADF minor 16, which
    /// older readers refuse by tag.
    /// Whether the log holds a slide frame, as content, as a proposed change or
    /// in its history (ADF 1.18).
    pub fn has_frames(&self) -> bool {
        self.ops().any(|op| match &op.change {
            Change::Insert { block, .. } | Change::Replace { block, .. } => {
                crate::doc::holds_frame(std::slice::from_ref(block))
            }
            Change::Proposal { commands, .. } => commands.iter().any(|c| c.uses_frames()),
            Change::Transaction { entry } => entry
                .undo
                .iter()
                .chain(&entry.redo)
                .any(|c| c.uses_frames()),
            _ => false,
        })
    }

    /// Whether a sheet was moved, hidden or shown, or resized (ADF 1.17).
    pub fn has_sheet_layout(&self) -> bool {
        self.ops()
            .any(|op| matches!(&op.change, Change::SheetStructure { edit, .. } if edit.is_layout()))
    }

    pub fn set_notebook_base(&mut self, notebook: crate::notebook::Notebook) {
        self.notebook_base = Some(notebook);
    }

    pub fn notebook_base(&self) -> Option<&crate::notebook::Notebook> {
        self.notebook_base.as_ref()
    }

    pub fn notebook(&self) -> Option<crate::notebook::Notebook> {
        self.notebook_base().map(|base| base.replay(self))
    }

    pub fn has_notebook_structure(&self) -> bool {
        self.ops().any(|op| match &op.change {
            Change::NotebookStructure { .. } => true,
            Change::Proposal { commands, .. } => commands
                .iter()
                .any(|command| matches!(command, crate::command::Command::EditNotebook { .. })),
            _ => false,
        })
    }

    pub fn set_pdf_pages(&mut self, pages: usize) {
        self.pdf_pages = Some(pages);
    }

    pub fn pdf_pages(&self) -> Option<usize> {
        self.pdf_pages
    }

    pub fn has_pdf_annotations(&self) -> bool {
        self.ops().any(|op| match &op.change {
            Change::PdfAnnotation { .. } => true,
            Change::Proposal { commands, .. } => commands
                .iter()
                .any(crate::command::Command::is_pdf_annotation),
            _ => false,
        })
    }

    /// Distinguish an unknown annotation from a deleted one so undo can restore it.
    pub fn pdf_annotation(&self, target: OpId) -> Option<Option<&crate::pdf_overlay::Annotation>> {
        self.ops().rev().find_map(|op| match &op.change {
            Change::PdfAnnotation { id, annotation } if *id == target => Some(annotation.as_ref()),
            _ => None,
        })
    }

    pub fn pdf_annotations(&self) -> Vec<crate::pdf_overlay::Entry> {
        let mut live = BTreeMap::new();
        for op in self.ops() {
            if let Change::PdfAnnotation { id, annotation } = &op.change {
                match annotation {
                    Some(annotation) => {
                        live.insert(*id, annotation);
                    }
                    None => {
                        live.remove(id);
                    }
                }
            }
        }
        live.into_iter()
            .map(|(id, annotation)| crate::pdf_overlay::Entry {
                id,
                annotation: annotation.clone(),
            })
            .collect()
    }

    pub fn has_slide_structure(&self) -> bool {
        self.ops
            .values()
            .any(|op| matches!(op.change, Change::SlideStructure { .. }))
    }

    /// Whether the log adds, removes or renames a worksheet. Such a log needs ADF
    /// minor 14, which older readers refuse by tag.
    pub fn has_sheet_structure(&self) -> bool {
        self.ops
            .values()
            .any(|op| matches!(op.change, Change::SheetStructure { .. }))
    }

    /// Whether the log holds a compaction record. Such a log needs ADF minor 13,
    /// which older readers refuse by tag.
    pub fn has_compaction(&self) -> bool {
        self.ops
            .values()
            .any(|op| matches!(op.change, Change::Compaction { .. }))
    }

    /// Every compaction record in the log, in log order.
    pub fn compactions(&self) -> impl Iterator<Item = &CompactionRecord> {
        self.ops.values().filter_map(|op| match &op.change {
            Change::Compaction { record } => Some(record.as_ref()),
            _ => None,
        })
    }

    /// The newest cut any compaction made. Operations below it may have been
    /// folded or dropped, so a reference to one of them is refused as compacted.
    pub fn compaction_cut(&self) -> Option<OpId> {
        self.compactions().map(|record| record.cut).max()
    }

    /// The content a node carries under the replay's winning operation, whether
    /// or not it is deleted. Compaction folds this into a baseline insert, so a
    /// node later restored still carries its last content.
    pub fn winning_block(&self, node: OpId) -> Option<Block> {
        match &self.ops.get(&node)?.change {
            Change::Insert { .. } => self.resolve(node, &self.view()),
            _ => match &self.winning_op(node)?.change {
                Change::Insert { block, .. } | Change::Replace { block, .. } => Some(block.clone()),
                _ => None,
            },
        }
    }

    /// Whether a keyed transaction records a schema-3 request fingerprint. Such
    /// a log needs ADF minor 10, which an older reader would not match.
    pub fn has_schema3_retry(&self) -> bool {
        self.ops.values().any(|op| {
            matches!(&op.change, Change::Transaction { entry }
                if entry.retry.as_ref().is_some_and(|retry| retry.base_schema == Some(crate::command::REVISION_SCHEMA)))
        })
    }

    /// Encode only operations after `since`, which is what an append writes.
    ///
    /// This is why the log is last in the file: appending an edit copies the
    /// new operations and nothing else, so saving a large document after a
    /// one-word change stays proportional to the change.
    pub fn encode_since(&self, since: Option<OpId>) -> Vec<u8> {
        let mut out = Writer::new();
        let new: Vec<&Op> = self
            .ops
            .values()
            .filter(|op| since.is_none_or(|mark| op.id > mark))
            .collect();

        if new.is_empty() {
            return Vec::new();
        }
        // An agent may first join after the initial save. Include actor
        // records so reopened operations retain attribution.
        out.usize(self.actors.len());
        for actor in self.actors.values() {
            out.u64(actor.id);
            out.bytes_with_len(actor.name.as_bytes());
            out.u8(u8::from(actor.is_agent));
        }
        out.usize(new.len());
        encode_ops(&mut out, new, true);
        out.bytes
    }

    /// Encode operations absent from a saved replica. A clock watermark is
    /// insufficient after merging concurrent operations with smaller IDs.
    pub fn encode_missing(&self, persisted: &OpLog) -> Vec<u8> {
        let mut missing = OpLog::new();
        for operation in self.ops.values() {
            if !persisted.ops.contains_key(&operation.id) {
                missing.apply(operation.clone());
            }
        }
        if missing.is_empty() {
            return Vec::new();
        }
        for actor in self.actors.values() {
            missing.register_actor(actor.clone());
        }
        missing.encode()
    }

    /// Parse a log region.
    ///
    /// The region is a *sequence* of segments, not one record: every append
    /// writes a fresh segment on the end rather than rewriting what is already
    /// there, so reading continues until the bytes run out. Because merging is
    /// a set union, segments that repeat an operation are harmless.
    pub fn parse(bytes: &[u8]) -> Result<OpLog, AdfError> {
        OpLog::parse_upto(bytes, u8::MAX)
    }

    /// [`OpLog::parse`] as a build whose newest known tag is `ceiling` reads it.
    /// Only the tests call this: it is the older-reader simulation.
    pub(crate) fn parse_upto(bytes: &[u8], ceiling: u8) -> Result<OpLog, AdfError> {
        let mut reader = Reader::new(bytes);
        let mut log = OpLog::new();

        while !reader.is_empty() {
            let actor_count = reader.count()?;
            for _ in 0..actor_count {
                let id = reader.u64()?;
                let name = std::str::from_utf8(reader.bytes_with_len()?)
                    .map_err(|_| AdfError::Malformed("actor name is not UTF-8"))?
                    .to_string();
                let is_agent = reader.u8()? != 0;
                log.register_actor(Actor { id, name, is_agent });
            }

            let op_count = reader.count()?;
            for _ in 0..op_count {
                let op = decode_op_upto(&mut reader, ceiling)?;
                log.apply(op);
            }
        }
        Ok(log)
    }

    /// Decode as much of a log region as is complete, for salvage.
    ///
    /// Returns every operation that decodes whole, in file order, and a
    /// [`LogScan`] saying where decoding stopped. Use it only on bytes known to
    /// be a prefix of the original region (a truncated file): an operation that
    /// decodes is then exactly the one that was written. Bytes altered in place
    /// can decode to different operations, which nothing here can detect.
    pub fn scan_prefix(bytes: &[u8]) -> (OpLog, LogScan) {
        let mut reader = Reader::new(bytes);
        let mut log = OpLog::new();
        let mut scan = LogScan {
            recovered: 0,
            declared: 0,
            valid_bytes: 0,
            stopped: None,
        };

        'segments: while !reader.is_empty() {
            let actor_count = match reader.count() {
                Ok(count) => count,
                Err(error) => {
                    scan.stopped = Some(error);
                    break;
                }
            };
            for _ in 0..actor_count {
                let actor = (|| -> Result<Actor, AdfError> {
                    let id = reader.u64()?;
                    let name = std::str::from_utf8(reader.bytes_with_len()?)
                        .map_err(|_| AdfError::Malformed("actor name is not UTF-8"))?
                        .to_string();
                    let is_agent = reader.u8()? != 0;
                    Ok(Actor { id, name, is_agent })
                })();
                match actor {
                    Ok(actor) => log.register_actor(actor),
                    Err(error) => {
                        scan.stopped = Some(error);
                        break 'segments;
                    }
                }
            }

            let op_count = match reader.count() {
                Ok(count) => count,
                Err(error) => {
                    scan.stopped = Some(error);
                    break;
                }
            };
            scan.declared += op_count;
            for _ in 0..op_count {
                match decode_op(&mut reader) {
                    Ok(op) => {
                        log.apply(op);
                        scan.recovered += 1;
                        scan.valid_bytes = reader.position();
                    }
                    Err(error) => {
                        scan.stopped = Some(error);
                        break 'segments;
                    }
                }
            }
            scan.valid_bytes = reader.position();
        }
        (log, scan)
    }
}

/// What a salvage read of an op-log region found. See [`OpLog::scan_prefix`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogScan {
    /// Operations decoded whole.
    pub recovered: usize,
    /// Operations declared by the segment headers that were read completely: a
    /// lower bound on what the region holds. A segment whose operation count
    /// was cut off, and every segment after it, is not counted, and the region
    /// does not say how many operations those held.
    pub declared: usize,
    /// Bytes through the last whole operation, or through the last complete
    /// segment when that is later.
    pub valid_bytes: usize,
    /// The decode error that ended the scan, if it did not reach the end.
    pub stopped: Option<AdfError>,
}

/// Domain separator for [`OpLog::revision_digest`], so no other digest of the
/// same bytes can be mistaken for a revision.
const REVISION_DIGEST_DOMAIN: &[u8] = b"irondocuments revision schema 3\0";

/// Domain separator for [`OpLog::queue_digest`].
const QUEUE_DIGEST_DOMAIN: &[u8] = b"irondocuments review queue\0";

/// Domain separator for [`OpLog::comments_digest`].
const COMMENTS_DIGEST_DOMAIN: &[u8] = b"irondocuments comment threads\0";

fn encode_ops<'a>(out: &mut Writer, ops: impl IntoIterator<Item = &'a Op>, stamped: bool) {
    let mut blocks = codec::StandaloneBlockEncoder::default();
    for op in ops {
        encode_op(out, op, stamped, &mut blocks);
    }
}

/// Encode one operation. `stamped` false leaves out the wall-clock timestamp
/// and the request fingerprint of a keyed transaction, for the revision digest.
fn encode_op(out: &mut Writer, op: &Op, stamped: bool, blocks: &mut codec::StandaloneBlockEncoder) {
    out.u64(op.id.counter);
    out.u64(op.id.actor);
    out.u64(op.author);
    if stamped {
        out.u64(op.timestamp);
    }

    match &op.change {
        Change::Insert {
            parent,
            left,
            block,
        } => {
            out.u8(TAG_INSERT);
            out.u64(parent.counter);
            out.u64(parent.actor);
            out.option(*left, |w, id| {
                w.u64(id.counter);
                w.u64(id.actor);
            });
            out.bytes_with_len(blocks.encode(block));
        }
        Change::InsertItem {
            parent,
            left,
            item,
            base,
        } => {
            out.u8(TAG_INSERT_ITEM);
            out.u64(parent.counter);
            out.u64(parent.actor);
            out.option(*left, |w, id| {
                w.u64(id.counter);
                w.u64(id.actor);
            });
            out.option(*base, |w, base| w.u32(base));
            out.bytes_with_len(blocks.encode(&item_block(item.clone())));
        }
        Change::InsertRow { parent, left, base } => {
            out.u8(TAG_INSERT_ROW);
            out.u64(parent.counter);
            out.u64(parent.actor);
            out.option(*left, |w, id| {
                w.u64(id.counter);
                w.u64(id.actor);
            });
            out.option(*base, |w, base| w.u32(base));
        }
        Change::InsertCell {
            parent,
            left,
            cell,
            base,
        } => {
            out.u8(TAG_INSERT_CELL);
            out.u64(parent.counter);
            out.u64(parent.actor);
            out.option(*left, |w, id| {
                w.u64(id.counter);
                w.u64(id.actor);
            });
            out.option(*base, |w, base| w.u32(base));
            out.bytes_with_len(blocks.encode(&cell_block(cell.clone())));
        }
        Change::Delete { target } => {
            out.u8(TAG_DELETE);
            out.u64(target.counter);
            out.u64(target.actor);
        }
        Change::Replace { target, block } => {
            out.u8(TAG_REPLACE);
            out.u64(target.counter);
            out.u64(target.actor);
            out.bytes_with_len(blocks.encode(block));
        }
        Change::SetCell { sheet, cell, look } => {
            out.u8(TAG_SET_CELL);
            out.u32(*sheet);
            out.bytes_with_len(&codec::encode_cell_look(cell, look.as_ref()));
        }
        Change::Restore { target } => {
            out.u8(TAG_RESTORE);
            out.u64(target.counter);
            out.u64(target.actor);
        }
        Change::ClearCell { sheet, row, column } => {
            out.u8(TAG_CLEAR_CELL);
            out.u32(*sheet);
            out.u32(*row);
            out.u32(*column);
        }
        Change::Structure {
            sheet,
            edit,
            restore,
            restore_looks,
            layout,
        } => {
            out.u8(match layout {
                Some(layout) if layout.style_runs.is_some() => TAG_STRUCTURE_LAYOUT_STYLES,
                Some(layout) if layout.merges.is_some() => TAG_STRUCTURE_LAYOUT_MERGES,
                Some(layout) if layout.frozen.is_some() => TAG_STRUCTURE_LAYOUT_FROZEN,
                Some(_) => TAG_STRUCTURE_LAYOUT,
                None => TAG_STRUCTURE,
            });
            out.u32(*sheet);
            out.u8(u8::from(edit.axis == crate::sheet_edit::Axis::Column));
            out.u8(u8::from(edit.delete));
            out.u32(edit.at);
            out.u32(edit.count);
            write_restore(out, restore, restore_looks);
            if let Some(layout) = layout {
                out.u32(layout.len);
                out.usize(layout.sizes.len());
                for size in &layout.sizes {
                    out.f64(*size);
                }
                out.usize(layout.hidden.len());
                for (position, index) in &layout.hidden {
                    out.u32(*position);
                    out.u32(*index);
                }
                if let Some(runs) = &layout.style_runs {
                    out.option(layout.frozen, |w, frozen| w.u32(frozen));
                    out.option(layout.merges.as_ref(), |w, merges| write_merges(w, merges));
                    out.usize(runs.len());
                    for (first, last, look) in runs {
                        out.u32(*first);
                        out.u32(*last);
                        out.raw(&super::styles::encode_look(look));
                    }
                } else if let Some(merges) = &layout.merges {
                    out.option(layout.frozen, |w, frozen| w.u32(frozen));
                    out.usize(merges.len());
                    for merge in merges {
                        out.u32(merge.first_row);
                        out.u32(merge.first_column);
                        out.u32(merge.last_row);
                        out.u32(merge.last_column);
                    }
                } else if let Some(frozen) = layout.frozen {
                    out.u32(frozen);
                }
            }
        }
        Change::MergeCells {
            sheet,
            range,
            merge,
            restore,
            restore_looks,
        } => {
            out.u8(TAG_MERGE_CELLS);
            out.u32(*sheet);
            out.u8(u8::from(*merge));
            out.u32(range.first_row);
            out.u32(range.first_column);
            out.u32(range.last_row);
            out.u32(range.last_column);
            write_restore(out, restore, restore_looks);
        }
        Change::Transaction { entry } => {
            out.u8(if entry.coalesce.is_some() {
                TAG_GROUPED_TRANSACTION
            } else {
                TAG_TRANSACTION
            });
            let encoded = if stamped || entry.retry.is_none() {
                serde_json::to_vec(entry).expect("history entries are serializable")
            } else {
                // The fingerprint binds the base token as sent, so it carries
                // the clock whenever a schema-2 token was sent. The revision
                // digest zeroes it; the entry's other fields are content.
                let mut clock_free = entry.clone();
                if let Some(retry) = clock_free.retry.as_mut() {
                    retry.fingerprint = [0; 32];
                }
                serde_json::to_vec(&clock_free).expect("history entries are serializable")
            };
            out.bytes_with_len(&miniz_oxide::deflate::compress_to_vec(&encoded, 6));
        }
        Change::Proposal {
            base,
            proposer_name,
            proposer_is_agent,
            commands,
            rationale,
            preview_digest,
        } => {
            out.u8(TAG_PROPOSAL);
            out.option(*base, |w, revision| {
                w.u64(revision.head.counter);
                w.u64(revision.head.actor);
                w.raw(&revision.fingerprint);
            });
            out.bytes_with_len(proposer_name.as_bytes());
            out.u8(u8::from(*proposer_is_agent));
            out.bytes_with_len(&serde_json::to_vec(commands).expect("commands are serializable"));
            out.bytes_with_len(rationale.as_bytes());
            out.raw(preview_digest);
        }
        Change::ProposalResolution { proposal, outcome } => {
            out.u8(TAG_PROPOSAL_RESOLUTION);
            out.u64(proposal.counter);
            out.u64(proposal.actor);
            match outcome {
                ProposalOutcome::Accepted { transaction } => {
                    out.u8(0);
                    out.option(*transaction, |w, id| {
                        w.u64(id.counter);
                        w.u64(id.actor);
                    });
                }
                ProposalOutcome::Rejected { reason } => {
                    out.u8(1);
                    out.bytes_with_len(reason.as_bytes());
                }
                ProposalOutcome::Withdrawn => out.u8(2),
            }
        }
        Change::Compaction { record } => {
            out.u8(TAG_COMPACTION);
            let json = serde_json::to_vec(record.as_ref()).expect("compaction records serialize");
            out.bytes_with_len(&miniz_oxide::deflate::compress_to_vec(&json, 6));
        }
        Change::SheetStructure { edit, restore } => {
            out.u8(TAG_SHEET_STRUCTURE);
            let json = serde_json::to_vec(&(edit, restore)).expect("sheet edits serialize");
            out.bytes_with_len(&miniz_oxide::deflate::compress_to_vec(&json, 6));
        }
        Change::SlideStructure { edit } => {
            out.u8(TAG_SLIDE_STRUCTURE);
            let json = serde_json::to_vec(edit).expect("slide edits serialize");
            out.bytes_with_len(&miniz_oxide::deflate::compress_to_vec(&json, 6));
        }
        Change::NotebookStructure { edit } => {
            out.u8(TAG_NOTEBOOK_STRUCTURE);
            out.bytes_with_len(&serde_json::to_vec(edit).expect("notebook edits serialize"));
        }
        Change::PdfAnnotation { id, annotation } => {
            out.u8(TAG_PDF_ANNOTATION);
            out.bytes_with_len(
                &serde_json::to_vec(&(id, annotation)).expect("PDF annotations serialize"),
            );
        }
        Change::Comment { action } => {
            out.u8(TAG_COMMENT);
            out.bytes_with_len(&serde_json::to_vec(action).expect("comments serialize"));
        }
        Change::StyleBase { digest } => {
            out.u8(TAG_STYLE_BASE);
            out.raw(digest);
        }
        Change::SetStyle {
            sheet,
            scope,
            look,
            restore,
        } => {
            out.u8(TAG_SET_STYLE);
            out.u32(*sheet);
            write_scope(out, scope);
            match look {
                None => out.u8(0),
                Some(look) => {
                    out.u8(1);
                    out.raw(&super::styles::encode_look(look));
                }
            }
            match restore {
                None => out.u8(0),
                Some(entries) => {
                    out.u8(1);
                    out.usize(entries.len());
                    for (first, last, look) in entries {
                        out.u32(*first);
                        out.u32(*last);
                        out.raw(&super::styles::encode_look(look));
                    }
                }
            }
        }
    }
}

fn decode_op(reader: &mut Reader<'_>) -> Result<Op, AdfError> {
    decode_op_upto(reader, u8::MAX)
}

/// Whether an operation carries a cell look by value, which only a styled
/// workbook can hold. Such a log is stamped minor 15 like one with a marker.
fn carries_look(change: &Change) -> bool {
    match change {
        Change::SetCell { look, .. } => look.is_some(),
        Change::Structure {
            restore_looks,
            layout,
            ..
        } => {
            !restore_looks.is_empty()
                || layout
                    .as_ref()
                    .is_some_and(|layout| layout.style_runs.is_some())
        }
        Change::MergeCells { restore_looks, .. } => !restore_looks.is_empty(),
        // Every style change is a style operation, so a log holding one is
        // stamped 1.15 even when it carries no look (a default with no restore).
        Change::SetStyle { .. } => true,
        _ => false,
    }
}

/// The scope of a style change: a kind byte, then its coordinates.
fn write_scope(out: &mut Writer, scope: &crate::cell_style::StyleScope) {
    use crate::cell_style::StyleScope;
    match scope {
        StyleScope::Cells { range } => {
            out.u8(0);
            out.u32(range.first_row);
            out.u32(range.first_column);
            out.u32(range.last_row);
            out.u32(range.last_column);
        }
        StyleScope::Rows { first, last } => {
            out.u8(1);
            out.u32(*first);
            out.u32(*last);
        }
        StyleScope::Columns { first, last } => {
            out.u8(2);
            out.u32(*first);
            out.u32(*last);
        }
    }
}

/// Read a scope written by [`write_scope`].
fn read_scope(reader: &mut Reader<'_>) -> Result<crate::cell_style::StyleScope, AdfError> {
    use crate::cell_style::StyleScope;
    match reader.u8()? {
        0 => Ok(StyleScope::Cells {
            range: crate::sheet::Range {
                first_row: reader.u32()?,
                first_column: reader.u32()?,
                last_row: reader.u32()?,
                last_column: reader.u32()?,
            },
        }),
        1 => Ok(StyleScope::Rows {
            first: reader.u32()?,
            last: reader.u32()?,
        }),
        2 => Ok(StyleScope::Columns {
            first: reader.u32()?,
            last: reader.u32()?,
        }),
        _ => Err(AdfError::Malformed("unknown style scope")),
    }
}

/// The restored cells of an undo, each with its look. A list with no styled cell
/// is written as it always was: the looks are written beside each cell record,
/// which is the only place a look appears.
fn write_restore(
    out: &mut Writer,
    restore: &[(u32, crate::sheet::Cell)],
    looks: &[Option<crate::cell_style::Style>],
) {
    out.usize(restore.len());
    for (index, (target, cell)) in restore.iter().enumerate() {
        out.u32(*target);
        let look = looks.get(index).and_then(Option::as_ref);
        out.bytes_with_len(&codec::encode_cell_look(cell, look));
    }
}

/// A restored cell list and the look of each cell, as [`read_restore`] returns it.
type RestoreWithLooks = (
    Vec<(u32, crate::sheet::Cell)>,
    Vec<Option<crate::cell_style::Style>>,
);

/// Read a list written by [`write_restore`]. The looks come back empty when no
/// cell carried one, which is the form the in-memory lists use for unstyled cells.
fn read_restore(reader: &mut Reader<'_>) -> Result<RestoreWithLooks, AdfError> {
    let count = reader.count()?;
    let mut restore = Vec::with_capacity(count.min(4096));
    let mut looks = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        let target = reader.u32()?;
        let (cell, look) = codec::decode_cell_look(reader.bytes_with_len()?)?;
        restore.push((target, cell));
        looks.push(look);
    }
    if looks.iter().all(Option::is_none) {
        looks.clear();
    }
    Ok((restore, looks))
}

fn write_merges(out: &mut Writer, merges: &[crate::sheet::Range]) {
    out.usize(merges.len());
    for merge in merges {
        out.u32(merge.first_row);
        out.u32(merge.first_column);
        out.u32(merge.last_row);
        out.u32(merge.last_column);
    }
}

fn read_merges(reader: &mut Reader<'_>) -> Result<Vec<crate::sheet::Range>, AdfError> {
    let count = reader.count()?;
    let mut merges = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        merges.push(crate::sheet::Range {
            first_row: reader.u32()?,
            first_column: reader.u32()?,
            last_row: reader.u32()?,
            last_column: reader.u32()?,
        });
    }
    Ok(merges)
}

/// Decode one operation, refusing any tag above `ceiling` as an unknown tag.
/// `u8::MAX` decodes every tag this build knows. A lower ceiling is how the
/// tests show what an older build does with a newer tag: it refuses it by name.
fn decode_op_upto(reader: &mut Reader<'_>, ceiling: u8) -> Result<Op, AdfError> {
    let id = OpId {
        counter: reader.u64()?,
        actor: reader.u64()?,
    };
    let author = reader.u64()?;
    let timestamp = reader.u64()?;

    let tag = reader.u8()?;
    if tag > ceiling {
        return Err(AdfError::Malformed("unknown operation tag"));
    }
    let change = match tag {
        TAG_INSERT => {
            let parent = OpId {
                counter: reader.u64()?,
                actor: reader.u64()?,
            };
            let left = reader.option(|r| {
                Ok(OpId {
                    counter: r.u64()?,
                    actor: r.u64()?,
                })
            })?;
            let block = codec::decode_block_standalone(reader.bytes_with_len()?)?;
            Change::Insert {
                parent,
                left,
                block,
            }
        }
        TAG_DELETE => Change::Delete {
            target: OpId {
                counter: reader.u64()?,
                actor: reader.u64()?,
            },
        },
        TAG_REPLACE => {
            let target = OpId {
                counter: reader.u64()?,
                actor: reader.u64()?,
            };
            let block = codec::decode_block_standalone(reader.bytes_with_len()?)?;
            Change::Replace { target, block }
        }
        TAG_SET_CELL => {
            let sheet = reader.u32()?;
            let (cell, look) = codec::decode_cell_look(reader.bytes_with_len()?)?;
            Change::SetCell { sheet, cell, look }
        }
        TAG_RESTORE => Change::Restore {
            target: OpId {
                counter: reader.u64()?,
                actor: reader.u64()?,
            },
        },
        TAG_CLEAR_CELL => Change::ClearCell {
            sheet: reader.u32()?,
            row: reader.u32()?,
            column: reader.u32()?,
        },
        tag @ (TAG_TRANSACTION | TAG_GROUPED_TRANSACTION) => {
            let entry: crate::history::Entry = serde_json::from_slice(
                &miniz_oxide::inflate::decompress_to_vec_with_limit(
                    reader.bytes_with_len()?,
                    64 * 1024 * 1024,
                )
                .map_err(|_| AdfError::Malformed("invalid or oversized transaction history"))?,
            )
            .map_err(|_| AdfError::Malformed("invalid transaction history"))?;
            // The tag says whether the edit belongs to an undo unit, so a reader
            // that ignores the grouping never sees a grouped edit under tag 7.
            if entry.coalesce.is_some() != (tag == TAG_GROUPED_TRANSACTION) {
                return Err(AdfError::Malformed(
                    "transaction history uses the wrong tag for its undo unit",
                ));
            }
            Change::Transaction { entry }
        }
        TAG_MERGE_CELLS => {
            let sheet = reader.u32()?;
            let merge = match reader.u8()? {
                0 => false,
                1 => true,
                _ => return Err(AdfError::Malformed("unknown merge kind")),
            };
            let range = crate::sheet::Range {
                first_row: reader.u32()?,
                first_column: reader.u32()?,
                last_row: reader.u32()?,
                last_column: reader.u32()?,
            };
            let (restore, restore_looks) = read_restore(reader)?;
            Change::MergeCells {
                sheet,
                range,
                merge,
                restore,
                restore_looks,
            }
        }
        tag @ (TAG_STRUCTURE
        | TAG_STRUCTURE_LAYOUT
        | TAG_STRUCTURE_LAYOUT_FROZEN
        | TAG_STRUCTURE_LAYOUT_MERGES
        | TAG_STRUCTURE_LAYOUT_STYLES) => {
            let sheet = reader.u32()?;
            let axis = match reader.u8()? {
                0 => crate::sheet_edit::Axis::Row,
                1 => crate::sheet_edit::Axis::Column,
                _ => return Err(AdfError::Malformed("unknown structural axis")),
            };
            let delete = match reader.u8()? {
                0 => false,
                1 => true,
                _ => return Err(AdfError::Malformed("unknown structural kind")),
            };
            let edit = crate::sheet_edit::Structure {
                axis,
                delete,
                at: reader.u32()?,
                count: reader.u32()?,
            };
            let (restore, restore_looks) = read_restore(reader)?;
            let layout = if tag == TAG_STRUCTURE {
                None
            } else {
                let len = reader.u32()?;
                let size_count = reader.count()?;
                let mut sizes = Vec::with_capacity(size_count.min(4096));
                for _ in 0..size_count {
                    sizes.push(reader.f64()?);
                }
                let hidden_count = reader.count()?;
                let mut hidden = Vec::with_capacity(hidden_count.min(4096));
                for _ in 0..hidden_count {
                    hidden.push((reader.u32()?, reader.u32()?));
                }
                let mut style_runs = None;
                let (frozen, merges) = if tag == TAG_STRUCTURE_LAYOUT_STYLES {
                    let frozen = reader.option(|r| r.u32())?;
                    let merges = reader.option(|r| read_merges(r))?;
                    let run_count = reader.count()?;
                    let mut runs = Vec::with_capacity(run_count.min(4096));
                    for _ in 0..run_count {
                        let first = reader.u32()?;
                        let last = reader.u32()?;
                        runs.push((first, last, super::styles::decode_look(reader)?));
                    }
                    if !runs.is_empty() {
                        style_runs = Some(runs);
                    }
                    (frozen, merges)
                } else if tag == TAG_STRUCTURE_LAYOUT_MERGES {
                    let frozen = reader.option(|r| r.u32())?;
                    let merge_count = reader.count()?;
                    let mut merges = Vec::with_capacity(merge_count.min(4096));
                    for _ in 0..merge_count {
                        merges.push(crate::sheet::Range {
                            first_row: reader.u32()?,
                            first_column: reader.u32()?,
                            last_row: reader.u32()?,
                            last_column: reader.u32()?,
                        });
                    }
                    (frozen, Some(merges))
                } else {
                    let frozen = if tag == TAG_STRUCTURE_LAYOUT_FROZEN {
                        Some(reader.u32()?)
                    } else {
                        None
                    };
                    (frozen, None)
                };
                Some(crate::sheet_edit::StructureLayout {
                    runs: None,
                    len,
                    sizes,
                    hidden,
                    frozen,
                    merges,
                    style_runs,
                })
            };
            Change::Structure {
                sheet,
                edit,
                restore,
                restore_looks,
                layout,
            }
        }
        TAG_PROPOSAL => {
            let base = reader.option(|r| {
                let head = OpId {
                    counter: r.u64()?,
                    actor: r.u64()?,
                };
                Ok(crate::command::Revision {
                    head,
                    fingerprint: r.digest()?,
                    schema: crate::command::REVISION_SCHEMA,
                })
            })?;
            let proposer_name = std::str::from_utf8(reader.bytes_with_len()?)
                .map_err(|_| AdfError::Malformed("proposer name is not UTF-8"))?
                .to_string();
            let proposer_is_agent = reader.u8()? != 0;
            let commands = serde_json::from_slice(reader.bytes_with_len()?)
                .map_err(|_| AdfError::Malformed("proposal commands do not decode"))?;
            let rationale = std::str::from_utf8(reader.bytes_with_len()?)
                .map_err(|_| AdfError::Malformed("proposal rationale is not UTF-8"))?
                .to_string();
            let preview_digest = reader.digest()?;
            Change::Proposal {
                base,
                proposer_name,
                proposer_is_agent,
                commands,
                rationale,
                preview_digest,
            }
        }
        TAG_PROPOSAL_RESOLUTION => {
            let proposal = OpId {
                counter: reader.u64()?,
                actor: reader.u64()?,
            };
            let outcome = match reader.u8()? {
                0 => ProposalOutcome::Accepted {
                    transaction: reader.option(|r| {
                        Ok(OpId {
                            counter: r.u64()?,
                            actor: r.u64()?,
                        })
                    })?,
                },
                1 => ProposalOutcome::Rejected {
                    reason: std::str::from_utf8(reader.bytes_with_len()?)
                        .map_err(|_| AdfError::Malformed("rejection reason is not UTF-8"))?
                        .to_string(),
                },
                2 => ProposalOutcome::Withdrawn,
                _ => return Err(AdfError::Malformed("unknown proposal outcome")),
            };
            Change::ProposalResolution { proposal, outcome }
        }
        TAG_COMPACTION => {
            let json = miniz_oxide::inflate::decompress_to_vec_with_limit(
                reader.bytes_with_len()?,
                64 * 1024 * 1024,
            )
            .map_err(|_| AdfError::Malformed("invalid or oversized compaction record"))?;
            let record = serde_json::from_slice(&json)
                .map_err(|_| AdfError::Malformed("invalid compaction record"))?;
            Change::Compaction {
                record: Box::new(record),
            }
        }
        TAG_SHEET_STRUCTURE => {
            let json = miniz_oxide::inflate::decompress_to_vec_with_limit(
                reader.bytes_with_len()?,
                64 * 1024 * 1024,
            )
            .map_err(|_| AdfError::Malformed("invalid or oversized sheet operation"))?;
            let (edit, restore): (
                crate::sheet_edit::SheetEdit,
                crate::sheet_edit::SheetRestore,
            ) = serde_json::from_slice(&json)
                .map_err(|_| AdfError::Malformed("invalid sheet operation"))?;
            Change::SheetStructure { edit, restore }
        }
        TAG_SLIDE_STRUCTURE => {
            let json = miniz_oxide::inflate::decompress_to_vec_with_limit(
                reader.bytes_with_len()?,
                64 * 1024 * 1024,
            )
            .map_err(|_| AdfError::Malformed("invalid or oversized slide operation"))?;
            let edit = serde_json::from_slice(&json)
                .map_err(|_| AdfError::Malformed("invalid slide operation"))?;
            Change::SlideStructure { edit }
        }
        TAG_NOTEBOOK_STRUCTURE => {
            let bytes = reader.bytes_with_len()?;
            if bytes.len() > 8192 {
                return Err(AdfError::Malformed("oversized notebook operation"));
            }
            let edit = serde_json::from_slice(bytes)
                .map_err(|_| AdfError::Malformed("invalid notebook operation"))?;
            Change::NotebookStructure { edit }
        }
        TAG_PDF_ANNOTATION => {
            let bytes = reader.bytes_with_len()?;
            if bytes.len() > 32_768 {
                return Err(AdfError::Malformed("oversized PDF annotation operation"));
            }
            let (id, annotation) = serde_json::from_slice(bytes)
                .map_err(|_| AdfError::Malformed("invalid PDF annotation operation"))?;
            Change::PdfAnnotation { id, annotation }
        }
        TAG_COMMENT => {
            let bytes = reader.bytes_with_len()?;
            if bytes.len() > 65_536 {
                return Err(AdfError::Malformed("oversized comment operation"));
            }
            let action = serde_json::from_slice(bytes)
                .map_err(|_| AdfError::Malformed("invalid comment operation"))?;
            Change::Comment { action }
        }
        TAG_STYLE_BASE => Change::StyleBase {
            digest: reader.digest()?,
        },
        TAG_INSERT_ITEM => {
            let parent = OpId {
                counter: reader.u64()?,
                actor: reader.u64()?,
            };
            let left = reader.option(|r| {
                Ok(OpId {
                    counter: r.u64()?,
                    actor: r.u64()?,
                })
            })?;
            let base = reader.option(|r| r.u32())?;
            let block = codec::decode_block_standalone(reader.bytes_with_len()?)?;
            let item = block_item(&block).cloned().ok_or(AdfError::Malformed(
                "a list item operation holds no single item",
            ))?;
            Change::InsertItem {
                parent,
                left,
                item,
                base,
            }
        }
        tag @ (TAG_INSERT_ROW | TAG_INSERT_CELL) => {
            let parent = OpId {
                counter: reader.u64()?,
                actor: reader.u64()?,
            };
            let left = reader.option(|r| {
                Ok(OpId {
                    counter: r.u64()?,
                    actor: r.u64()?,
                })
            })?;
            let base = reader.option(|r| r.u32())?;
            if tag == TAG_INSERT_ROW {
                Change::InsertRow { parent, left, base }
            } else {
                let block = codec::decode_block_standalone(reader.bytes_with_len()?)?;
                let cell = block_cell(&block).cloned().ok_or(AdfError::Malformed(
                    "a table cell operation holds no single cell",
                ))?;
                Change::InsertCell {
                    parent,
                    left,
                    cell,
                    base,
                }
            }
        }
        TAG_SET_STYLE => {
            let sheet = reader.u32()?;
            let scope = read_scope(reader)?;
            let look = match reader.u8()? {
                0 => None,
                1 => Some(super::styles::decode_look(reader)?),
                _ => return Err(AdfError::Malformed("invalid style look presence")),
            };
            let restore = match reader.u8()? {
                0 => None,
                1 => {
                    let count = reader.count()?;
                    let mut entries = Vec::with_capacity(count.min(4096));
                    for _ in 0..count {
                        let first = reader.u32()?;
                        let last = reader.u32()?;
                        entries.push((first, last, super::styles::decode_look(reader)?));
                    }
                    Some(entries)
                }
                _ => return Err(AdfError::Malformed("invalid style restore presence")),
            };
            Change::SetStyle {
                sheet,
                scope,
                look,
                restore,
            }
        }
        _ => return Err(AdfError::Malformed("unknown operation tag")),
    };

    Ok(Op {
        id,
        author,
        timestamp,
        change,
    })
}

/// The parent node of prose section `section`'s blocks.
///
/// Section 0 hangs under [`OpId::ROOT`], as it always has, so a log that only
/// edits the first section is byte-for-byte what earlier versions wrote. Section
/// `n` hangs under `{ counter: 0, actor: n }`. Operation ids are allocated from
/// counter 1, so no operation can take one of these ids.
pub fn section_parent(section: u32) -> OpId {
    OpId {
        counter: 0,
        actor: u64::from(section),
    }
}

/// The section whose blocks hang under `parent`, if `parent` is a section parent.
pub fn section_of_parent(parent: OpId) -> Option<u32> {
    if parent.counter != 0 {
        return None;
    }
    u32::try_from(parent.actor).ok()
}

/// A promoted table row: its node id, and its live cells with theirs.
pub type TableRow = (OpId, Vec<(OpId, Cell)>);

/// What kind of child node a node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildKind {
    ListItem,
    TableRow,
    TableCell,
}

impl ChildKind {
    /// The kind's name, as reports give it.
    pub fn name(self) -> &'static str {
        match self {
            Self::ListItem => "list_item",
            Self::TableRow => "table_row",
            Self::TableCell => "table_cell",
        }
    }
}

/// Where a child node sits; see [`OpLog::child_place`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChildPlace {
    /// The node, its duplicate promotions resolved.
    pub node: OpId,
    pub kind: ChildKind,
    /// The top-level list or table it belongs to.
    pub block: OpId,
    /// Its position among its live siblings: an item's or row's index, a
    /// cell's row. `None` when it or a node above it is deleted.
    pub index: Option<usize>,
    /// A live cell's column.
    pub column: Option<usize>,
    /// Where it was when its block was promoted, as `(index, column)`; `None`
    /// for a child added since.
    pub promoted_at: Option<(usize, Option<usize>)>,
}

/// What [`OpLog::view`] computes once for a materialization.
struct View<'a> {
    /// The greatest replace of each node, keyed by the item a duplicate
    /// promotion names.
    latest: HashMap<OpId, &'a Op>,
    deleted: HashSet<OpId>,
    /// The live items of each promoted list, in order.
    items: HashMap<OpId, Vec<OpId>>,
    aliases: HashMap<OpId, OpId>,
}

fn canonical(aliases: &HashMap<OpId, OpId>, id: OpId) -> OpId {
    aliases.get(&id).copied().unwrap_or(id)
}

/// A list item as block content: a one-item list. Item replaces carry it, and
/// the codec stores items in it.
pub fn item_block(item: ListItem) -> Block {
    Block::List(crate::doc::List {
        ordered: false,
        start: 1,
        items: vec![item],
    })
}

/// A table cell as block content: a table of one row of one cell. Cell
/// replaces carry it, and the codec stores cells in it.
pub fn cell_block(cell: Cell) -> Block {
    row_block(vec![cell])
}

/// A row's cells as block content: a table of that one row.
pub fn row_block(cells: Vec<Cell>) -> Block {
    Block::Table(crate::doc::Table {
        rows: vec![Row { cells }],
        ..crate::doc::Table::default()
    })
}

/// The cell in [`cell_block`] content, or `None` for any other block.
pub fn block_cell(block: &Block) -> Option<&Cell> {
    match block {
        Block::Table(table) if table.rows.len() == 1 && table.rows[0].cells.len() == 1 => {
            table.rows[0].cells.first()
        }
        _ => None,
    }
}

/// The item in [`item_block`] content, or `None` for any other block.
pub fn block_item(block: &Block) -> Option<&ListItem> {
    match block {
        Block::List(list) if list.items.len() == 1 => list.items.first(),
        _ => None,
    }
}

/// RGA order of one parent's inserts, without the tombstoned nodes.
///
/// `inserts` are the parent's inserts as `(id, left anchor)`, oldest id first.
/// Shared by [`OpLog::order`] and [`OpLog::sections_with_ids`], so the two
/// cannot disagree about the order.
fn sequence(inserts: &[(&OpId, Option<OpId>)], deleted: &HashSet<OpId>) -> Vec<OpId> {
    let mut order: Vec<OpId> = Vec::with_capacity(inserts.len());
    for &(id, left) in inserts {
        // Position just after the anchor. An anchor that is not present —
        // a node deleted and garbage-collected, or an op that arrived
        // before the one it references — degrades to the front rather than
        // dropping the insert.
        let mut at = match left {
            None => 0,
            Some(anchor) => order
                .iter()
                .position(|node| *node == anchor)
                .map_or(0, |index| index + 1),
        };
        // Concurrent inserts at the same anchor: higher id goes first, and
        // every replica agrees because ids are totally ordered.
        while at < order.len() && order[at] > *id {
            at += 1;
        }
        order.insert(at, *id);
    }
    order.retain(|node| !deleted.contains(node));
    order
}

/// Build a log that reproduces an existing document, so an imported file can be
/// edited collaboratively from the moment it is opened.
pub fn from_blocks(blocks: &[Block], author: u64, timestamp: u64) -> OpLog {
    from_sections([blocks], author, timestamp)
}

/// Build a log that reproduces every prose section of a document. Section `n`'s
/// blocks are inserted in order under [`section_parent`]`(n)`. Section 0 is
/// seeded first, so for a single section this is exactly [`from_blocks`].
pub fn from_sections<'a>(
    sections: impl IntoIterator<Item = &'a [Block]>,
    author: u64,
    timestamp: u64,
) -> OpLog {
    let mut log = OpLog::new();
    for (section, blocks) in sections.into_iter().enumerate() {
        let parent = section_parent(section as u32);
        let mut left = None;
        for block in blocks {
            left = Some(log.push(
                author,
                timestamp,
                Change::Insert {
                    parent,
                    left,
                    block: block.clone(),
                },
            ));
        }
    }
    log
}

/// Count operations per actor, for a history view.
pub fn edit_counts(log: &OpLog) -> HashMap<u64, usize> {
    let mut counts = HashMap::new();
    for op in log.ops() {
        *counts.entry(op.author).or_insert(0) += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet_edit::{Axis, Structure, StructureLayout};

    #[test]
    fn cached_revision_tracks_local_edits_and_merges() {
        let mut log = from_blocks(&[Block::paragraph("Before")], 1, 0);
        let target = log.ops().next().unwrap().id;
        let before = log.revision_digest();
        let mut replica = log.clone();
        assert_eq!(replica.revision_cache.digest.get(), Some(&before));

        replica.push(
            1,
            1,
            Change::Replace {
                target,
                block: Block::paragraph("After"),
            },
        );
        let edited = replica.revision_digest();
        assert_ne!(edited, before);
        assert_eq!(log.revision_digest(), before);

        log.merge(&replica);
        assert_eq!(log.revision_digest(), edited);
        log.merge(&replica);
        assert_eq!(log.revision_cache.digest.get(), Some(&edited));
        assert_eq!(
            OpLog::parse(&log.encode()).unwrap().revision_digest(),
            edited
        );
    }

    #[test]
    fn cached_revision_tracks_actors_and_skips_review_and_style_markers() {
        let mut log = from_blocks(&[Block::paragraph("Content")], 1, 0);
        let mut actor = Actor {
            id: 1,
            name: "Author".into(),
            is_agent: false,
        };
        log.register_actor(actor.clone());
        let before = log.revision_digest();

        log.register_actor(actor.clone());
        log.push(
            1,
            1,
            Change::ProposalResolution {
                proposal: section_parent(0),
                outcome: ProposalOutcome::Withdrawn,
            },
        );
        log.set_style_base(Some([7; 32]));
        log.set_style_base(None);
        assert_eq!(log.revision_cache.digest.get(), Some(&before));
        assert_eq!(
            log.revision_digest(),
            log.compute_revision_digest(&mut None)
        );

        actor.name = "Renamed author".into();
        log.register_actor(actor);
        let renamed = log.revision_digest();
        assert_ne!(renamed, before);

        let mut another = OpLog::new();
        another.register_actor(Actor {
            id: 2,
            name: "Reviewer".into(),
            is_agent: false,
        });
        log.merge(&another);
        assert_ne!(log.revision_digest(), renamed);
        assert_eq!(
            log.revision_digest(),
            log.compute_revision_digest(&mut None)
        );
    }

    #[test]
    fn revision_prefix_grows_on_append_and_rebuilds_for_a_late_merge() {
        let blocks = vec![Block::paragraph("Original paragraph"); 127];
        let mut log = from_blocks(&blocks, 1, 0);
        let target = log.ops().next().unwrap().id;
        let before = log.revision_digest();
        let prefix = log.revision_cache.prefix().clone().unwrap();
        assert_eq!(prefix.count, 127);

        log.push(
            1,
            1,
            Change::Replace {
                target,
                block: Block::paragraph("Local edit"),
            },
        );
        assert!(Arc::ptr_eq(
            log.revision_cache.prefix().as_ref().unwrap(),
            &prefix,
        ));
        let edited = log.revision_digest();
        assert_ne!(edited, before);
        assert_eq!(edited, log.compute_revision_digest(&mut None));
        assert_eq!(log.revision_cache.prefix().as_ref().unwrap().count, 128);

        let mut replica = OpLog::new();
        replica.apply(Op {
            id: OpId {
                counter: 2,
                actor: 2,
            },
            author: 2,
            timestamp: 2,
            change: Change::Replace {
                target,
                block: Block::paragraph("Earlier remote edit"),
            },
        });
        log.merge(&replica);
        assert!(log.revision_cache.prefix().is_none());
        assert_ne!(log.revision_digest(), edited);
        assert_eq!(
            log.revision_digest(),
            log.compute_revision_digest(&mut None)
        );
    }

    fn structural(layout: Option<StructureLayout>) -> Op {
        Op {
            id: OpId {
                counter: 1,
                actor: 2,
            },
            author: 2,
            timestamp: 3,
            change: Change::Structure {
                sheet: 0,
                edit: Structure {
                    axis: Axis::Row,
                    delete: false,
                    at: 1,
                    count: 1,
                },
                restore: vec![],
                restore_looks: vec![],
                layout,
            },
        }
    }

    /// An operation exactly as a 1.5 writer laid it out: tag 8, no layout.
    #[test]
    fn a_structural_operation_without_a_layout_keeps_the_1_5_bytes() {
        let mut legacy = Writer::new();
        legacy.usize(0); // actors
        legacy.usize(1); // operations
        legacy.u64(1); // id counter
        legacy.u64(2); // id actor
        legacy.u64(2); // author
        legacy.u64(3); // timestamp
        legacy.u8(TAG_STRUCTURE);
        legacy.u32(0); // sheet
        legacy.u8(0); // row axis
        legacy.u8(0); // insert
        legacy.u32(1); // at
        legacy.u32(1); // count
        legacy.usize(0); // restore

        let parsed = OpLog::parse(&legacy.bytes).unwrap();
        let op = parsed.ops().next().unwrap();
        assert!(matches!(&op.change, Change::Structure { layout: None, .. }));

        let mut log = OpLog::new();
        log.apply(structural(None));
        assert_eq!(
            log.encode(),
            legacy.bytes,
            "a current writer emits the 1.5 bytes"
        );
    }

    #[test]
    fn a_set_style_operation_round_trips_and_a_minor_14_reader_refuses_it() {
        use crate::cell_style::{Font, Style, StyleScope};
        let look = Style {
            font: Font {
                bold: true,
                ..Font::default()
            },
            ..Style::default()
        };
        let mut log = OpLog::new();
        log.push(
            1,
            1,
            Change::SetStyle {
                sheet: 0,
                scope: StyleScope::Rows { first: 1, last: 3 },
                look: Some(look.clone()),
                restore: None,
            },
        );
        log.push(
            1,
            2,
            Change::SetStyle {
                sheet: 0,
                scope: StyleScope::Cells {
                    range: crate::sheet::Range {
                        first_row: 0,
                        first_column: 0,
                        last_row: 1,
                        last_column: 1,
                    },
                },
                look: None,
                restore: Some(vec![(0, 0, look)]),
            },
        );
        assert!(log.has_styles());
        assert!(log.carries_looks());
        let bytes = log.encode();
        assert!(bytes.contains(&TAG_SET_STYLE));
        assert_eq!(OpLog::parse(&bytes).unwrap().encode(), bytes);
        let refused = OpLog::parse_upto(&bytes, 17).unwrap_err();
        assert!(
            matches!(refused, AdfError::Malformed("unknown operation tag")),
            "{refused:?}"
        );
    }

    #[test]
    fn a_slide_edit_round_trips_and_a_minor_15_reader_refuses_it() {
        use crate::slides::SlideEdit;
        let mut log = OpLog::new();
        log.push(
            1,
            1,
            Change::SlideStructure {
                edit: SlideEdit::Add {
                    id: 3,
                    at: 1,
                    title: Some("T".into()),
                    notes: "n".into(),
                },
            },
        );
        log.push(
            1,
            2,
            Change::SlideStructure {
                edit: SlideEdit::Move { id: 3, to: 0 },
            },
        );
        assert!(log.has_slide_structure());
        let bytes = log.encode();
        assert!(bytes.contains(&TAG_SLIDE_STRUCTURE));
        assert_eq!(OpLog::parse(&bytes).unwrap().encode(), bytes);
        let refused = OpLog::parse_upto(&bytes, 20).unwrap_err();
        assert!(
            matches!(refused, AdfError::Malformed("unknown operation tag")),
            "{refused:?}"
        );
    }

    #[test]
    fn a_notebook_edit_round_trips_and_a_minor_18_reader_refuses_it() {
        use crate::notebook::NotebookEdit;
        let mut log = OpLog::new();
        log.push(
            1,
            1,
            Change::NotebookStructure {
                edit: NotebookEdit::AddSection {
                    title: "Research".into(),
                    id: Some(2),
                    at: None,
                },
            },
        );
        log.push(
            1,
            2,
            Change::NotebookStructure {
                edit: NotebookEdit::AddPage {
                    section: 2,
                    title: "Field log".into(),
                    tags: vec!["Important".into()],
                    id: Some(3),
                    at: None,
                },
            },
        );
        assert!(log.has_notebook_structure());
        let bytes = log.encode();
        assert!(bytes.contains(&TAG_NOTEBOOK_STRUCTURE));
        assert_eq!(OpLog::parse(&bytes).unwrap().encode(), bytes);
        // A minor 18 reader knows tags up to 21 and refuses tag 22 by name.
        let refused = OpLog::parse_upto(&bytes, 21).unwrap_err();
        assert!(
            matches!(refused, AdfError::Malformed("unknown operation tag")),
            "{refused:?}"
        );
    }

    fn list(items: &[&str]) -> Block {
        Block::List(crate::doc::List {
            ordered: false,
            start: 1,
            items: items
                .iter()
                .map(|text| ListItem {
                    blocks: vec![Block::paragraph(*text)],
                    checked: None,
                })
                .collect(),
        })
    }

    fn promote(log: &mut OpLog, actor: u64, list_id: OpId, items: &[&str]) -> Vec<OpId> {
        let mut left = None;
        let Block::List(content) = list(items) else {
            unreachable!()
        };
        content
            .items
            .into_iter()
            .enumerate()
            .map(|(base, item)| {
                let id = log.push(
                    actor,
                    2,
                    Change::InsertItem {
                        parent: list_id,
                        left,
                        item,
                        base: Some(base as u32),
                    },
                );
                left = Some(id);
                id
            })
            .collect()
    }

    #[test]
    fn a_list_item_round_trips_and_a_minor_21_reader_refuses_it() {
        let mut log = OpLog::new();
        let id = log.push(
            1,
            1,
            Change::Insert {
                parent: OpId::ROOT,
                left: None,
                block: list(&["a", "b"]),
            },
        );
        promote(&mut log, 1, id, &["a", "b"]);
        assert!(log.has_list_items() && log.is_promoted(id));
        let bytes = log.encode();
        assert!(bytes.contains(&TAG_INSERT_ITEM));
        assert_eq!(OpLog::parse(&bytes).unwrap().encode(), bytes);
        // A minor 21 reader knows tags up to 24 and refuses tag 25 by name.
        let refused = OpLog::parse_upto(&bytes, TAG_COMMENT).unwrap_err();
        assert!(
            matches!(refused, AdfError::Malformed("unknown operation tag")),
            "{refused:?}"
        );
    }

    /// Two replicas promote the same list without seeing each other and edit
    /// one item each, one of them through its duplicate of the other's item.
    /// The merge names three items, not six, and keeps both edits, the same in
    /// either order.
    #[test]
    fn duplicate_promotions_name_the_same_items() {
        let mut base = OpLog::new();
        let id = base.push(
            1,
            1,
            Change::Insert {
                parent: OpId::ROOT,
                left: None,
                block: list(&["a", "b", "c"]),
            },
        );
        let edit = |actor: u64, index: usize, text: &str| {
            let mut log = base.clone();
            let items = promote(&mut log, actor, id, &["a", "b", "c"]);
            log.push(
                actor,
                3,
                Change::Replace {
                    target: items[index],
                    block: item_block(ListItem {
                        blocks: vec![Block::paragraph(text)],
                        checked: None,
                    }),
                },
            );
            let item = items[index];
            (log, item)
        };
        let (left, _) = edit(5, 0, "A");
        let (right, right_item) = edit(9, 2, "C");
        let (mut one, mut two) = (left.clone(), right.clone());
        one.merge(&right);
        two.merge(&left);
        let text = |log: &OpLog| {
            let mut out = String::new();
            crate::doc::block_text_into(&log.materialize(OpId::ROOT)[0], &mut out);
            out.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        assert_eq!(text(&one), "A b C");
        assert_eq!(text(&two), text(&one));
        // The right replica's item is a duplicate; it answers for the left's.
        let named = one.canonical_child(right_item);
        assert!(named < right_item);
        assert_eq!(one.list_item(right_item).unwrap().1.blocks.len(), 1);
        // Deleting through the duplicate deletes the item.
        one.push(9, 4, Change::Delete { target: right_item });
        assert_eq!(text(&one), "A b");
    }

    fn table(cells: &[&[&str]]) -> Block {
        Block::Table(crate::doc::Table {
            rows: cells
                .iter()
                .map(|row| Row {
                    cells: row.iter().map(|text| Cell::text(*text)).collect(),
                })
                .collect(),
            ..crate::doc::Table::default()
        })
    }

    /// Promote `cells` as `actor` would, returning each row with its cells.
    fn promote_table(
        log: &mut OpLog,
        actor: u64,
        table: OpId,
        cells: &[&[&str]],
    ) -> Vec<(OpId, Vec<OpId>)> {
        let mut left_row = None;
        cells
            .iter()
            .enumerate()
            .map(|(r, row)| {
                let id = log.push(
                    actor,
                    2,
                    Change::InsertRow {
                        parent: table,
                        left: left_row,
                        base: Some(r as u32),
                    },
                );
                left_row = Some(id);
                let mut left = None;
                let cells = row
                    .iter()
                    .enumerate()
                    .map(|(c, text)| {
                        let cell = log.push(
                            actor,
                            2,
                            Change::InsertCell {
                                parent: id,
                                left,
                                cell: Cell::text(*text),
                                base: Some(c as u32),
                            },
                        );
                        left = Some(cell);
                        cell
                    })
                    .collect();
                (id, cells)
            })
            .collect()
    }

    #[test]
    fn table_rows_and_cells_round_trip_and_a_minor_22_reader_refuses_them() {
        let mut log = OpLog::new();
        let id = log.push(
            1,
            1,
            Change::Insert {
                parent: OpId::ROOT,
                left: None,
                block: table(&[&["a", "b"]]),
            },
        );
        promote_table(&mut log, 1, id, &[&["a", "b"]]);
        assert!(log.has_table_cells() && log.is_promoted(id));
        let bytes = log.encode();
        assert!(bytes.contains(&TAG_INSERT_ROW) && bytes.contains(&TAG_INSERT_CELL));
        assert_eq!(OpLog::parse(&bytes).unwrap().encode(), bytes);
        // A minor 22 reader knows tags up to 25 and refuses tags 26 and 27.
        let refused = OpLog::parse_upto(&bytes, TAG_INSERT_ITEM).unwrap_err();
        assert!(
            matches!(refused, AdfError::Malformed("unknown operation tag")),
            "{refused:?}"
        );
    }

    /// Two replicas promote one table and edit a cell each in the same row, one
    /// through its duplicate row and cell. The merge has two rows of two cells,
    /// not four rows, and both edits.
    #[test]
    fn duplicate_table_promotions_name_the_same_rows_and_cells() {
        let cells: &[&[&str]] = &[&["a", "b"], &["c", "d"]];
        let mut base = OpLog::new();
        let id = base.push(
            1,
            1,
            Change::Insert {
                parent: OpId::ROOT,
                left: None,
                block: table(cells),
            },
        );
        let edit = |actor: u64, column: usize, text: &str| {
            let mut log = base.clone();
            let rows = promote_table(&mut log, actor, id, cells);
            log.push(
                actor,
                3,
                Change::Replace {
                    target: rows[1].1[column],
                    block: cell_block(Cell::text(text)),
                },
            );
            (log, rows)
        };
        let (left, _) = edit(5, 0, "C");
        let (right, right_rows) = edit(9, 1, "D");
        let (mut one, mut two) = (left.clone(), right.clone());
        one.merge(&right);
        two.merge(&left);
        let text = |log: &OpLog| {
            let Block::Table(table) = &log.materialize(OpId::ROOT)[0] else {
                panic!("a table");
            };
            table
                .rows
                .iter()
                .map(|row| {
                    row.cells
                        .iter()
                        .map(|cell| {
                            let mut out = String::new();
                            crate::doc::block_text_into(&cell.blocks[0], &mut out);
                            out.trim().to_string()
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(text(&one), ["a b", "C D"]);
        assert_eq!(text(&two), text(&one));
        // Deleting the right replica's duplicate row deletes the row.
        one.push(
            9,
            4,
            Change::Delete {
                target: right_rows[0].0,
            },
        );
        assert_eq!(text(&one), ["C D"]);
    }

    #[test]
    fn a_layout_round_trips_under_its_own_tag() {
        let layout = StructureLayout {
            runs: None,
            len: 4,
            sizes: vec![2.5, 0.0],
            hidden: vec![(0, 1), (3, 2)],
            frozen: None,
            merges: None,
            style_runs: None,
        };
        let mut log = OpLog::new();
        log.apply(structural(Some(layout.clone())));
        let bytes = log.encode();
        assert!(bytes.contains(&TAG_STRUCTURE_LAYOUT));

        let parsed = OpLog::parse(&bytes).unwrap();
        match &parsed.ops().next().unwrap().change {
            Change::Structure {
                layout: Some(read), ..
            } => assert_eq!(*read, layout),
            other => panic!("layout lost: {other:?}"),
        }
    }

    /// A tag-9 operation exactly as a 1.6 writer laid it out: no frozen count.
    #[test]
    fn a_layout_without_a_frozen_pane_keeps_the_1_6_bytes() {
        let mut legacy = Writer::new();
        legacy.usize(0); // actors
        legacy.usize(1); // operations
        legacy.u64(1); // id counter
        legacy.u64(2); // id actor
        legacy.u64(2); // author
        legacy.u64(3); // timestamp
        legacy.u8(TAG_STRUCTURE_LAYOUT);
        legacy.u32(0); // sheet
        legacy.u8(0); // row axis
        legacy.u8(0); // insert
        legacy.u32(1); // at
        legacy.u32(1); // count
        legacy.usize(0); // restore
        legacy.u32(4); // layout len
        legacy.usize(1); // sizes
        legacy.f64(2.5);
        legacy.usize(1); // hidden
        legacy.u32(0);
        legacy.u32(1);

        let layout = StructureLayout {
            runs: None,
            len: 4,
            sizes: vec![2.5],
            hidden: vec![(0, 1)],
            frozen: None,
            merges: None,
            style_runs: None,
        };
        let mut log = OpLog::new();
        log.apply(structural(Some(layout.clone())));
        assert_eq!(
            log.encode(),
            legacy.bytes,
            "a layout without a frozen pane stays tag 9"
        );

        let parsed = OpLog::parse(&legacy.bytes).unwrap();
        match &parsed.ops().next().unwrap().change {
            Change::Structure {
                layout: Some(read), ..
            } => assert_eq!(*read, layout),
            other => panic!("layout lost: {other:?}"),
        }
    }

    #[test]
    fn a_frozen_count_round_trips_under_its_own_tag() {
        let layout = StructureLayout {
            runs: None,
            len: 4,
            sizes: vec![2.5],
            hidden: vec![(0, 1)],
            frozen: Some(3),
            merges: None,
            style_runs: None,
        };
        let mut log = OpLog::new();
        log.apply(structural(Some(layout.clone())));
        let bytes = log.encode();
        // The frozen count follows the tag-9 bytes and is the last four bytes.
        assert_eq!(&bytes[bytes.len() - 4..], &3u32.to_le_bytes());

        let parsed = OpLog::parse(&bytes).unwrap();
        match &parsed.ops().next().unwrap().change {
            Change::Structure {
                layout: Some(read), ..
            } => assert_eq!(*read, layout),
            other => panic!("frozen count lost: {other:?}"),
        }
    }

    fn merge_op(merge: bool, restore: Vec<(u32, crate::sheet::Cell)>) -> Op {
        Op {
            id: OpId {
                counter: 1,
                actor: 2,
            },
            author: 2,
            timestamp: 3,
            change: Change::MergeCells {
                sheet: 0,
                range: crate::sheet::Range::parse("B2:C3").unwrap(),
                merge,
                restore,
                restore_looks: vec![],
            },
        }
    }

    /// A merge operation round trips under tag 12, with the cells it discarded
    /// and the cells an unmerge gives back.
    #[test]
    fn a_merge_round_trips_under_its_own_tag() {
        let cell = crate::sheet::Cell::new(2, 2, crate::sheet::Value::Number(7.0));
        for (merge, restore) in [
            (true, vec![(0, cell.clone())]),
            (false, vec![(0, cell.clone())]),
            (false, vec![]),
        ] {
            let mut log = OpLog::new();
            log.apply(merge_op(merge, restore.clone()));
            let bytes = log.encode();
            assert!(bytes.contains(&TAG_MERGE_CELLS));
            let parsed = OpLog::parse(&bytes).unwrap();
            match &parsed.ops().next().unwrap().change {
                Change::MergeCells {
                    sheet,
                    range,
                    merge: read_merge,
                    restore: read_restore,
                    ..
                } => {
                    assert_eq!(*sheet, 0);
                    assert_eq!(*read_merge, merge);
                    assert_eq!(range.reference(), "B2:C3");
                    assert_eq!(read_restore.len(), restore.len());
                }
                other => panic!("merge lost: {other:?}"),
            }
        }
    }

    /// A layout with merges round trips under tag 11, with and without a frozen
    /// pane, and a layout without merges keeps tags 9 and 10.
    #[test]
    fn a_layout_with_merges_round_trips_under_tag_eleven() {
        let merges = vec![
            crate::sheet::Range::parse("A1:B2").unwrap(),
            crate::sheet::Range::parse("D4:D9").unwrap(),
        ];
        for frozen in [None, Some(3)] {
            let layout = StructureLayout {
                runs: None,
                len: 4,
                sizes: vec![2.5],
                hidden: vec![(0, 1)],
                frozen,
                merges: Some(merges.clone()),
                style_runs: None,
            };
            let mut log = OpLog::new();
            log.apply(structural(Some(layout.clone())));
            let bytes = log.encode();
            assert!(bytes.contains(&TAG_STRUCTURE_LAYOUT_MERGES));
            let parsed = OpLog::parse(&bytes).unwrap();
            match &parsed.ops().next().unwrap().change {
                Change::Structure {
                    layout: Some(read), ..
                } => assert_eq!(*read, layout),
                other => panic!("merges lost: {other:?}"),
            }
        }
        let plain = StructureLayout {
            runs: None,
            len: 4,
            sizes: vec![2.5],
            hidden: vec![(0, 1)],
            frozen: Some(3),
            merges: None,
            style_runs: None,
        };
        let mut log = OpLog::new();
        log.apply(structural(Some(plain)));
        assert!(log.encode().contains(&TAG_STRUCTURE_LAYOUT_FROZEN));
    }
}

#[cfg(test)]
mod section_index_tests {
    //! The one-pass section index against the per-section reference: the
    //! reference materializes each section by its own RGA pass, as the index
    //! did before it was built once per log.
    use super::*;

    /// Blocks have no `PartialEq`; their serialized form is the comparison.
    fn as_json<T: Serialize>(value: &T) -> serde_json::Value {
        serde_json::to_value(value).expect("serializable")
    }

    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, bound: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % bound
        }
    }

    /// A log of inserts, replaces, deletes and restores over four sections,
    /// with anchors that are sometimes deleted, sometimes absent.
    fn random_log(seed: u64, steps: usize) -> OpLog {
        let mut rng = Lcg(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut log = OpLog::new();
        let mut inserted: Vec<(OpId, u32)> = Vec::new();
        for step in 0..steps {
            let author = 1 + rng.below(3);
            let timestamp = step as u64;
            match rng.below(10) {
                0..=4 => {
                    let section = rng.below(4) as u32;
                    let under: Vec<OpId> = inserted
                        .iter()
                        .filter(|(_, s)| *s == section)
                        .map(|(id, _)| *id)
                        .collect();
                    let left = if under.is_empty() || rng.below(4) == 0 {
                        None
                    } else {
                        Some(under[rng.below(under.len() as u64) as usize])
                    };
                    let block = Block::paragraph(format!("p{step}"));
                    let id = log.push(
                        author,
                        timestamp,
                        Change::Insert {
                            parent: section_parent(section),
                            left,
                            block,
                        },
                    );
                    inserted.push((id, section));
                }
                5..=6 if !inserted.is_empty() => {
                    let target = inserted[rng.below(inserted.len() as u64) as usize].0;
                    log.push(
                        author,
                        timestamp,
                        Change::Replace {
                            target,
                            block: Block::paragraph(format!("r{step}")),
                        },
                    );
                }
                7..=8 if !inserted.is_empty() => {
                    let target = inserted[rng.below(inserted.len() as u64) as usize].0;
                    log.push(author, timestamp, Change::Delete { target });
                }
                _ if !inserted.is_empty() => {
                    let target = inserted[rng.below(inserted.len() as u64) as usize].0;
                    log.push(author, timestamp, Change::Restore { target });
                }
                _ => {}
            }
        }
        log
    }

    /// The per-section reference: RGA order of one parent by its own pass,
    /// tombstones removed at the end, content from the winning operation.
    fn reference_section(log: &OpLog, section: u32) -> Vec<(OpId, Block)> {
        let parent = section_parent(section);
        let winners = log.winning_blocks();
        let deleted = log.deleted();
        let inserts: Vec<(&Op, OpId)> = log
            .ops()
            .filter_map(|op| match &op.change {
                Change::Insert { parent: p, .. } if *p == parent => Some((op, op.id)),
                _ => None,
            })
            .collect();
        let mut order: Vec<OpId> = Vec::new();
        for (op, id) in inserts {
            let Change::Insert { left, .. } = &op.change else {
                unreachable!()
            };
            let mut at = match left {
                None => 0,
                Some(anchor) => order
                    .iter()
                    .position(|node| node == anchor)
                    .map_or(0, |index| index + 1),
            };
            while at < order.len() && order[at] > id {
                at += 1;
            }
            order.insert(at, id);
        }
        order.retain(|node| !deleted.contains(node));
        order
            .into_iter()
            .filter_map(|id| winners.get(&id).map(|block| (id, block.clone())))
            .collect()
    }

    #[test]
    fn the_one_pass_index_matches_the_per_section_reference() {
        for seed in 1..=60u64 {
            let log = random_log(seed, 250);
            let indexed = log.sections_with_ids();

            let mut expected_sections: BTreeSet<u32> = BTreeSet::from([0]);
            for op in log.ops() {
                if let Change::Insert { parent, .. } = op.change
                    && let Some(section) = section_of_parent(parent)
                {
                    expected_sections.insert(section);
                }
            }
            let sections: Vec<u32> = indexed.iter().map(|(section, _)| *section).collect();
            assert_eq!(
                sections,
                expected_sections.into_iter().collect::<Vec<_>>(),
                "seed {seed}: sections"
            );
            for (section, blocks) in &indexed {
                assert_eq!(
                    as_json(blocks),
                    as_json(&reference_section(&log, *section)),
                    "seed {seed}: section {section}"
                );
                assert_eq!(
                    as_json(blocks),
                    as_json(&log.materialize_with_ids(section_parent(*section))),
                    "seed {seed}: section {section} against materialize_with_ids"
                );
            }
        }
    }

    #[test]
    fn the_index_is_identical_after_a_round_trip_through_the_file_format() {
        for seed in [3u64, 17, 42] {
            let log = random_log(seed, 200);
            let reloaded = OpLog::parse(&log.encode()).unwrap();
            assert_eq!(
                as_json(&log.sections_with_ids()),
                as_json(&reloaded.sections_with_ids()),
                "seed {seed}"
            );
        }
    }
}
