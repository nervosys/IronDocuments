// SPDX-License-Identifier: AGPL-3.0-or-later
//! Versioned `adf-sync/v1` frontier delta synchronization and deterministic
//! multi-replica ADF merge.
//!
//! Because native ADF stores every edit as an immutable, globally identified
//! operation (`OpId { counter, actor }`) inside an append-only CRDT [`OpLog`],
//! merging two replicas of the same document lineage (`doc_id`) is a
//! commutative, associative, idempotent set union of operations and actors.
//!
//! Concurrent edits to disjoint blocks, cells, proposals, or comments merge
//! cleanly. Concurrent edits to the same target resolve deterministically by
//! Lamport order (`(counter, actor)`) and are surfaced explicitly in
//! [`MergeReport::conflicts`] so reviewers can inspect or restore overridden
//! work rather than experiencing silent loss.
//!
//! The union is only lossless while operation ids are unique across replicas.
//! They are not guaranteed to be: every surface edits as the person (actor 1)
//! or the agent (actor 2), so two copies edited apart mint the same ids for
//! different edits. [`merge_adf`] and [`apply_delta`] compare every id both
//! sides hold and refuse the merge when one names different operations,
//! because a union would keep one side's edit and drop the other's with no
//! conflict to report. [`diff_delta`] cannot detect it: it sends only counters
//! above the peer's frontier, so a reused id below it is never sent. A distinct
//! actor id per replica would close that; see `tests/merge_reused_op_ids.rs`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::PdfError;
use crate::adf::AdfDoc;
use crate::adf::oplog::{Actor, Change, Op, OpId, OpLog};
use crate::command::{self, Revision};
use crate::sheet::a1;

/// Wire schema version for `adf-sync/v1` frontier and delta payloads.
pub const SYNC_PROTOCOL_VERSION: u32 = 1;

/// Compact replica summary exchanged during a `HELLO` handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncFrontier {
    pub schema: u32,
    pub doc_id: String,
    /// Highest operation counter observed per actor ID.
    pub vector_clock: BTreeMap<u64, u64>,
    pub op_count: usize,
    pub revision: Option<Revision>,
    pub queue_revision: [u8; 32],
}

/// Serializable actor record carried in a sync delta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireActor {
    pub id: u64,
    pub name: String,
    pub is_agent: bool,
}

impl From<&Actor> for WireActor {
    fn from(actor: &Actor) -> Self {
        Self {
            id: actor.id,
            name: actor.name.clone(),
            is_agent: actor.is_agent,
        }
    }
}

impl From<&WireActor> for Actor {
    fn from(actor: &WireActor) -> Self {
        Self {
            id: actor.id,
            name: actor.name.clone(),
            is_agent: actor.is_agent,
        }
    }
}

/// Binary delta carrying operations and actor records missing from a peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncDelta {
    pub schema: u32,
    pub doc_id: String,
    pub actors: Vec<WireActor>,
    /// Canonical ADF op-log segment produced by [`OpLog::encode`].
    pub ops_encoded: Vec<u8>,
    pub op_count: usize,
}

/// Target family and conflict rule of a concurrent multi-replica edit conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    Block,
    DeleteVsEdit,
    Style,
    Formula,
    Asset,
    ShapeMove,
    Cell,
    PdfAnnotation,
    Proposal,
}

/// Explicit record of two concurrent edits from distinct replicas targeting the
/// same object, naming both the deterministic winner and the overridden op with
/// full actor/agent attribution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeConflict {
    pub kind: ConflictKind,
    pub target: String,
    pub winner: OpId,
    pub overridden: OpId,
    pub winner_actor: u64,
    #[serde(default)]
    pub winner_name: String,
    #[serde(default)]
    pub winner_is_agent: bool,
    pub overridden_actor: u64,
    #[serde(default)]
    pub overridden_name: String,
    #[serde(default)]
    pub overridden_is_agent: bool,
    #[serde(default)]
    pub rule: String,
    pub summary: String,
}

/// Structured outcome of applying a sync delta or merging two ADF archives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeReport {
    pub doc_id: String,
    pub ops_before: usize,
    pub ops_added: usize,
    pub ops_duplicate: usize,
    pub ops_after: usize,
    pub actors_added: usize,
    pub conflicts: Vec<MergeConflict>,
    pub revision: Option<Revision>,
    pub queue_revision: [u8; 32],
}

fn require_adf(bytes: &[u8]) -> Result<AdfDoc<'_>, PdfError> {
    if !AdfDoc::sniff(bytes) {
        return Err(PdfError::Unsupported(
            "sync and merge require native ADF documents; convert to ADF first".into(),
        ));
    }
    Ok(AdfDoc::open(bytes)?)
}

fn vector_clock(log: &OpLog) -> BTreeMap<u64, u64> {
    let mut clock = BTreeMap::new();
    for op in log.ops() {
        let entry = clock.entry(op.id.actor).or_insert(0);
        if op.id.counter > *entry {
            *entry = op.id.counter;
        }
    }
    clock
}

/// Compute the `adf-sync/v1` frontier for a native ADF document.
pub fn frontier(bytes: &[u8]) -> Result<SyncFrontier, PdfError> {
    let adf = require_adf(bytes)?;
    let log = adf.oplog()?;
    Ok(SyncFrontier {
        schema: SYNC_PROTOCOL_VERSION,
        doc_id: adf.doc_id_hex(),
        vector_clock: vector_clock(&log),
        op_count: log.len(),
        revision: command::revision(&log),
        queue_revision: log.queue_digest(),
    })
}

/// Build an `adf-sync/v1` delta containing every operation in `source_bytes`
/// whose `(actor, counter)` exceeds `remote.vector_clock`.
pub fn diff_delta(source_bytes: &[u8], remote: &SyncFrontier) -> Result<SyncDelta, PdfError> {
    if remote.schema != SYNC_PROTOCOL_VERSION {
        return Err(PdfError::Unsupported(format!(
            "unsupported adf-sync schema {}; expected {SYNC_PROTOCOL_VERSION}",
            remote.schema
        )));
    }
    let adf = require_adf(source_bytes)?;
    let doc_id = adf.doc_id_hex();
    if doc_id != remote.doc_id {
        return Err(PdfError::Unsupported(format!(
            "cannot sync unrelated documents (doc_id mismatch: local {doc_id} vs remote {})",
            remote.doc_id
        )));
    }
    let log = adf.oplog()?;
    let mut delta_log = OpLog::new();
    let mut referenced_actors = BTreeSet::new();

    for op in log.ops() {
        let seen = remote.vector_clock.get(&op.id.actor).copied().unwrap_or(0);
        if op.id.counter > seen
            || (op.id.counter == 0 && !remote.vector_clock.contains_key(&op.id.actor))
        {
            delta_log.apply(op.clone());
            referenced_actors.insert(op.author);
            referenced_actors.insert(op.id.actor);
        }
    }

    let mut actors = Vec::new();
    for actor in log.actors() {
        if referenced_actors.contains(&actor.id) || !delta_log.is_empty() {
            delta_log.register_actor(actor.clone());
            actors.push(WireActor::from(actor));
        }
    }

    let ops_encoded = if delta_log.is_empty() {
        Vec::new()
    } else {
        delta_log.encode()
    };

    Ok(SyncDelta {
        schema: SYNC_PROTOCOL_VERSION,
        doc_id,
        actors,
        ops_encoded,
        op_count: delta_log.len(),
    })
}

/// Build a delta containing strictly every operation in `theirs` absent from
/// `ours` by exact `OpId` set difference (handles out-of-order concurrent histories).
/// Refuse to merge `theirs` into `ours` when one operation id names different
/// edits on the two sides. That happens when two copies are edited apart under
/// the same actor id (every surface edits as the person or the agent, so any
/// two copies edited separately can). A merge is a union by operation id, so
/// it would keep one side's edit and drop the other's as a duplicate, with no
/// conflict to show for it; refusing is the only answer that loses nothing.
fn refuse_reused_ids(ours: &OpLog, theirs: &OpLog) -> Result<(), PdfError> {
    let mine: std::collections::HashMap<OpId, &crate::adf::oplog::Op> =
        ours.ops().map(|op| (op.id, op)).collect();
    let reused: Vec<OpId> = theirs
        .ops()
        .filter(|op| {
            mine.get(&op.id)
                .is_some_and(|existing| !existing.same_as(op))
        })
        .map(|op| op.id)
        .collect();
    let Some(first) = reused.first() else {
        return Ok(());
    };
    let actors: BTreeSet<u64> = reused.iter().map(|id| id.actor).collect();
    let actors = actors
        .iter()
        .map(|actor| format!("actor {actor}"))
        .collect::<Vec<_>>()
        .join(", ");
    Err(PdfError::Unsupported(format!(
        "cannot merge: the same operation id names different edits in the two copies \
         ({} operation(s) by {actors}, the first {}:{}). Both copies were edited under \
         the same actor id after they diverged, so a merge would keep one copy's edits \
         and silently drop the other's. Nothing was merged; re-apply one copy's changes \
         to the other instead.",
        reused.len(),
        first.counter,
        first.actor
    )))
}

fn exact_missing_delta(doc_id: &str, ours: &OpLog, theirs: &OpLog) -> SyncDelta {
    let mut delta_log = OpLog::new();
    let existing: BTreeSet<OpId> = ours.ops().map(|op| op.id).collect();
    for op in theirs.ops() {
        if !existing.contains(&op.id) {
            delta_log.apply(op.clone());
        }
    }
    let mut actors = Vec::new();
    for actor in theirs.actors() {
        if ours.actor(actor.id).is_none() || !delta_log.is_empty() {
            delta_log.register_actor(actor.clone());
            actors.push(WireActor::from(actor));
        }
    }
    let ops_encoded = if delta_log.is_empty() {
        Vec::new()
    } else {
        delta_log.encode()
    };
    SyncDelta {
        schema: SYNC_PROTOCOL_VERSION,
        doc_id: doc_id.to_string(),
        actors,
        ops_encoded,
        op_count: delta_log.len(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum TargetKey {
    Block(OpId),
    Cell(u32, u32, u32),
    Slide(u32),
    PdfAnnotation(OpId),
    Proposal(OpId),
}

/// What an operation edits, for pairing concurrent edits. `aliases` maps a
/// duplicate promotion of a list item to the item, so two replicas' edits of one
/// item pair up whichever promotion each made.
fn target_key(
    op: &Op,
    aliases: &HashMap<OpId, OpId>,
    (items, rows, cells): (&BTreeSet<OpId>, &BTreeSet<OpId>, &BTreeSet<OpId>),
) -> Option<(TargetKey, ConflictKind, String)> {
    match &op.change {
        Change::Replace { target, .. } | Change::Delete { target } | Change::Restore { target } => {
            let target = aliases.get(target).copied().unwrap_or(*target);
            let noun = if items.contains(&target) {
                "list item"
            } else if rows.contains(&target) {
                "table row"
            } else if cells.contains(&target) {
                "table cell"
            } else {
                "block"
            };
            Some((
                TargetKey::Block(target),
                ConflictKind::Block,
                format!("{noun} {}:{}", target.counter, target.actor),
            ))
        }
        Change::SetCell { sheet, cell, .. } => Some((
            TargetKey::Cell(*sheet, cell.row, cell.column),
            ConflictKind::Cell,
            format!("sheet {} cell {}", sheet, a1(cell.row, cell.column)),
        )),
        Change::ClearCell { sheet, row, column } => Some((
            TargetKey::Cell(*sheet, *row, *column),
            ConflictKind::Cell,
            format!("sheet {} cell {}", sheet, a1(*row, *column)),
        )),
        Change::SlideStructure { edit } => {
            use crate::slides::SlideEdit;
            let id = match edit {
                SlideEdit::Add { id, .. }
                | SlideEdit::Remove { id }
                | SlideEdit::Move { id, .. }
                | SlideEdit::SetTitle { id, .. }
                | SlideEdit::SetNotes { id, .. } => *id,
            };
            Some((
                TargetKey::Slide(id),
                ConflictKind::ShapeMove,
                format!("slide {id}"),
            ))
        }
        Change::PdfAnnotation { id, .. } => Some((
            TargetKey::PdfAnnotation(*id),
            ConflictKind::PdfAnnotation,
            format!("pdf annotation {}:{}", id.counter, id.actor),
        )),
        Change::ProposalResolution { proposal, .. } => Some((
            TargetKey::Proposal(*proposal),
            ConflictKind::Proposal,
            format!("proposal {}:{}", proposal.counter, proposal.actor),
        )),
        _ => None,
    }
}

fn block_has_asset(block: &crate::doc::Block) -> bool {
    use crate::doc::{Block, Inline};
    match block {
        Block::Figure { .. } => true,
        Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
            content.iter().any(|i| matches!(i, Inline::Image(_)))
        }
        Block::Quote { blocks } => blocks.iter().any(block_has_asset),
        Block::Frame(frame) => frame.blocks.iter().any(block_has_asset),
        Block::List(list) => list
            .items
            .iter()
            .any(|item| item.blocks.iter().any(block_has_asset)),
        Block::Table(table) => table.rows.iter().any(|row| {
            row.cells
                .iter()
                .any(|c| c.blocks.iter().any(block_has_asset))
        }),
        Block::Code { .. } | Block::Divider | Block::PageBreak => false,
    }
}

fn block_plain_text(block: &crate::doc::Block) -> String {
    let mut out = String::new();
    crate::doc::block_text_into(block, &mut out);
    out
}

fn classify_pair(
    base_kind: ConflictKind,
    a: &Op,
    b: &Op,
    asset_nodes: &BTreeSet<OpId>,
    frame_nodes: &BTreeSet<OpId>,
) -> (ConflictKind, &'static str) {
    match (&a.change, &b.change) {
        // Delete vs Edit/Restore on a prose/asset/frame block
        (Change::Delete { .. }, Change::Replace { .. } | Change::Restore { .. })
        | (Change::Replace { .. } | Change::Restore { .. }, Change::Delete { .. }) => (
            ConflictKind::DeleteVsEdit,
            "delete-vs-edit resolved by deterministic Lamport order (deleted block remains recoverable via restore_block)",
        ),
        // Two replacements on the same block
        (
            Change::Replace {
                target,
                block: block_a,
            },
            Change::Replace { block: block_b, .. },
        ) => {
            if matches!(block_a, crate::doc::Block::Frame(_))
                || matches!(block_b, crate::doc::Block::Frame(_))
                || frame_nodes.contains(target)
            {
                (
                    ConflictKind::ShapeMove,
                    "shape-move conflict resolved by deterministic Lamport order; both movers' attribution preserved",
                )
            } else if block_has_asset(block_a)
                || block_has_asset(block_b)
                || asset_nodes.contains(target)
            {
                (
                    ConflictKind::Asset,
                    "asset conflict resolved by deterministic Lamport order; binary assets remain preserved in ADF",
                )
            } else if block_plain_text(block_a) == block_plain_text(block_b) {
                (
                    ConflictKind::Style,
                    "prose style conflict resolved by deterministic Lamport order; identical text content preserved",
                )
            } else {
                (
                    ConflictKind::Block,
                    "concurrent block edit resolved by deterministic Lamport order",
                )
            }
        }
        // Cell formula conflicts (formula vs formula, formula vs literal, formula vs clear)
        (Change::SetCell { cell: ca, .. }, Change::SetCell { cell: cb, .. })
            if ca.formula.is_some() || cb.formula.is_some() =>
        {
            (
                ConflictKind::Formula,
                "formula conflict resolved by deterministic Lamport order; recalculate workbook after merge",
            )
        }
        (Change::SetCell { cell, .. }, Change::ClearCell { .. })
        | (Change::ClearCell { .. }, Change::SetCell { cell, .. })
            if cell.formula.is_some() =>
        {
            (
                ConflictKind::Formula,
                "formula-vs-clear conflict resolved by deterministic Lamport order; recalculate workbook after merge",
            )
        }
        // Slide remove vs edit / move
        (Change::SlideStructure { edit: ea }, Change::SlideStructure { edit: eb }) => {
            use crate::slides::SlideEdit;
            let del =
                matches!(ea, SlideEdit::Remove { .. }) != matches!(eb, SlideEdit::Remove { .. });
            if del {
                (
                    ConflictKind::DeleteVsEdit,
                    "slide delete-vs-edit conflict resolved by deterministic Lamport order",
                )
            } else {
                (
                    ConflictKind::ShapeMove,
                    "concurrent slide layout/metadata edit resolved by deterministic Lamport order",
                )
            }
        }
        _ => (
            base_kind,
            "concurrent edit resolved by deterministic Lamport order",
        ),
    }
}

fn scopes_overlap(a: &crate::cell_style::StyleScope, b: &crate::cell_style::StyleScope) -> bool {
    use crate::cell_style::StyleScope;
    match (a, b) {
        (StyleScope::Cells { range: ra }, StyleScope::Cells { range: rb }) => {
            ra.first_row <= rb.last_row
                && rb.first_row <= ra.last_row
                && ra.first_column <= rb.last_column
                && rb.first_column <= ra.last_column
        }
        (
            StyleScope::Rows {
                first: fa,
                last: la,
            },
            StyleScope::Rows {
                first: fb,
                last: lb,
            },
        ) => fa <= lb && fb <= la,
        (
            StyleScope::Columns {
                first: fa,
                last: la,
            },
            StyleScope::Columns {
                first: fb,
                last: lb,
            },
        ) => fa <= lb && fb <= la,
        (StyleScope::Cells { range }, StyleScope::Rows { first, last })
        | (StyleScope::Rows { first, last }, StyleScope::Cells { range }) => {
            range.first_row <= *last && *first <= range.last_row
        }
        (StyleScope::Cells { range }, StyleScope::Columns { first, last })
        | (StyleScope::Columns { first, last }, StyleScope::Cells { range }) => {
            range.first_column <= *last && *first <= range.last_column
        }
        // Whole rows always intersect whole columns on the same worksheet.
        (StyleScope::Rows { .. }, StyleScope::Columns { .. })
        | (StyleScope::Columns { .. }, StyleScope::Rows { .. }) => true,
    }
}

fn describe_scope(sheet: u32, scope: &crate::cell_style::StyleScope) -> String {
    use crate::cell_style::StyleScope;
    match scope {
        StyleScope::Cells { range } => format!(
            "sheet {sheet} style {}:{}",
            a1(range.first_row, range.first_column),
            a1(range.last_row, range.last_column)
        ),
        StyleScope::Rows { first, last } => {
            format!("sheet {sheet} style rows {}..={}", first + 1, last + 1)
        }
        StyleScope::Columns { first, last } => {
            format!("sheet {sheet} style cols {}..={}", first + 1, last + 1)
        }
    }
}

fn actor_info(actor_id: u64, ours: &OpLog, incoming: &OpLog) -> (String, bool) {
    if let Some(a) = ours.actor(actor_id).or_else(|| incoming.actor(actor_id)) {
        (a.name.clone(), a.is_agent)
    } else {
        (format!("actor:{actor_id}"), false)
    }
}

/// Detect concurrent operations between `ours_only` and `theirs_only` that
/// modified the same target object (or overlapping style scopes) and resolve
/// deterministically by `OpId` while preserving full actor attribution.
/// Replacements of a whole list or table, from one side, that the merged
/// document overrides because the block is promoted there: a promoted block's
/// items, rows and cells are its child nodes, and the children its own content
/// carries are ignored. Only a build from before list and table nodes writes
/// such a replacement with children that differ from what the block was
/// promoted from (later builds change children as child edits, and a change to
/// only the numbering or caption carries the children unchanged), so each one
/// that does is a lost edit to report, not to drop quietly.
fn whole_replacements_overridden(
    both: &OpLog,
    ours: &OpLog,
    incoming: &OpLog,
) -> Vec<MergeConflict> {
    use crate::doc::Block;
    let ours_ids: BTreeSet<OpId> = ours.ops().map(|op| op.id).collect();
    let incoming_ids: BTreeSet<OpId> = incoming.ops().map(|op| op.id).collect();
    let divergent = ours
        .ops()
        .filter(|op| !incoming_ids.contains(&op.id))
        .chain(incoming.ops().filter(|op| !ours_ids.contains(&op.id)));
    let mut conflicts = Vec::new();
    for op in divergent {
        let Change::Replace { target, block } = &op.change else {
            continue;
        };
        let children = match block {
            Block::List(list) if !list.items.is_empty() => serde_json::to_value(&list.items),
            Block::Table(table) if !table.rows.is_empty() => serde_json::to_value(&table.rows),
            _ => continue,
        };
        let Some((promotion, base)) = both.promotion_base(*target) else {
            continue;
        };
        let promoted = match &base {
            Block::List(list) => serde_json::to_value(&list.items),
            Block::Table(table) => serde_json::to_value(&table.rows),
            _ => continue,
        };
        if children.ok() == promoted.ok() {
            continue;
        }
        let noun = if matches!(block, Block::List(_)) {
            "list"
        } else {
            "table"
        };
        let promoter = both
            .ops()
            .find(|o| o.id == promotion)
            .map_or(0, |o| o.author);
        let (winner_name, winner_is_agent) = actor_info(promoter, ours, incoming);
        let (overridden_name, overridden_is_agent) = actor_info(op.author, ours, incoming);
        let label = format!("{noun} {}:{}", target.counter, target.actor);
        let rule = format!(
            "the {noun} is edited by its items, rows and cells, so a replacement of the whole {noun} made without them (by an older version) does not apply; re-apply its changes"
        );
        conflicts.push(MergeConflict {
            kind: ConflictKind::Block,
            summary: format!(
                "Whole-{noun} edit on {label}: op {}:{} ({overridden_name}, actor {}) is overridden by the {noun}'s child nodes, promoted by op {}:{} ({winner_name}) — {rule}",
                op.id.counter, op.id.actor, op.author, promotion.counter, promotion.actor
            ),
            target: label,
            winner: promotion,
            overridden: op.id,
            winner_actor: promoter,
            winner_name,
            winner_is_agent,
            overridden_actor: op.author,
            overridden_name,
            overridden_is_agent,
            rule,
        });
    }
    conflicts
}

fn detect_conflicts(ours: &OpLog, incoming: &OpLog) -> Vec<MergeConflict> {
    let incoming_ids: BTreeSet<OpId> = incoming.ops().map(|op| op.id).collect();
    let ours_ids: BTreeSet<OpId> = ours.ops().map(|op| op.id).collect();

    // Index original asset/frame nodes across both logs so Delete vs Asset or
    // Delete vs Frame edits classify accurately.
    let mut asset_nodes: BTreeSet<OpId> = BTreeSet::new();
    let mut frame_nodes: BTreeSet<OpId> = BTreeSet::new();
    let mut items: BTreeSet<OpId> = BTreeSet::new();
    let mut rows: BTreeSet<OpId> = BTreeSet::new();
    let mut cells: BTreeSet<OpId> = BTreeSet::new();
    let both = (ours.has_list_items()
        || incoming.has_list_items()
        || ours.has_table_cells()
        || incoming.has_table_cells())
    .then(|| {
        let mut both = ours.clone();
        both.merge(incoming);
        both
    });
    let aliases = both.as_ref().map_or_else(HashMap::new, OpLog::item_aliases);
    for op in ours.ops().chain(incoming.ops()) {
        match &op.change {
            Change::InsertItem { item, .. } => {
                items.insert(op.id);
                if item.blocks.iter().any(block_has_asset) {
                    asset_nodes.insert(op.id);
                }
            }
            Change::InsertRow { .. } => {
                rows.insert(op.id);
            }
            Change::InsertCell { cell, .. } => {
                cells.insert(op.id);
                if cell.blocks.iter().any(block_has_asset) {
                    asset_nodes.insert(op.id);
                }
            }
            Change::Insert { block, .. } => {
                if block_has_asset(block) {
                    asset_nodes.insert(op.id);
                }
                if matches!(block, crate::doc::Block::Frame(_)) {
                    frame_nodes.insert(op.id);
                }
            }
            Change::Replace { target, block } => {
                if block_has_asset(block) {
                    asset_nodes.insert(*target);
                }
                if matches!(block, crate::doc::Block::Frame(_)) {
                    frame_nodes.insert(*target);
                }
            }
            _ => {}
        }
    }

    // Keep the latest op per target on each divergent branch (ops unique to each side).
    let mut ours_latest: BTreeMap<TargetKey, (&Op, ConflictKind, String)> = BTreeMap::new();
    let mut ours_styles: Vec<(&Op, u32, &crate::cell_style::StyleScope)> = Vec::new();
    for op in ours.ops() {
        if incoming_ids.contains(&op.id) {
            continue;
        }
        if let Change::SetStyle { sheet, scope, .. } = &op.change {
            ours_styles.push((op, *sheet, scope));
        }
        if let Some((key, kind, label)) = target_key(op, &aliases, (&items, &rows, &cells)) {
            match ours_latest.get(&key) {
                Some((prev, _, _)) if prev.id >= op.id => {}
                _ => {
                    ours_latest.insert(key, (op, kind, label));
                }
            }
        }
    }

    let mut incoming_latest: BTreeMap<TargetKey, (&Op, ConflictKind, String)> = BTreeMap::new();
    let mut incoming_styles: Vec<(&Op, u32, &crate::cell_style::StyleScope)> = Vec::new();
    for op in incoming.ops() {
        if ours_ids.contains(&op.id) {
            continue;
        }
        if let Change::SetStyle { sheet, scope, .. } = &op.change {
            incoming_styles.push((op, *sheet, scope));
        }
        if let Some((key, kind, label)) = target_key(op, &aliases, (&items, &rows, &cells)) {
            match incoming_latest.get(&key) {
                Some((prev, _, _)) if prev.id >= op.id => {}
                _ => {
                    incoming_latest.insert(key, (op, kind, label));
                }
            }
        }
    }

    let mut conflicts = Vec::new();
    if let Some(both) = &both {
        conflicts.extend(whole_replacements_overridden(both, ours, incoming));
    }
    for (key, (a, base_kind, label)) in ours_latest {
        let Some((b, _, _)) = incoming_latest.get(&key) else {
            continue;
        };
        if a.id == b.id {
            continue;
        }
        let (winner, overridden) = if a.id > b.id { (a, *b) } else { (*b, a) };
        let (kind, rule) = classify_pair(base_kind, a, b, &asset_nodes, &frame_nodes);
        let (winner_name, winner_is_agent) = actor_info(winner.author, ours, incoming);
        let (overridden_name, overridden_is_agent) = actor_info(overridden.author, ours, incoming);
        let summary = format!(
            "Concurrent {kind:?} edit on {label}: op {}:{} ({winner_name}, actor {}) won over {}:{} ({overridden_name}, actor {}) — {rule}",
            winner.id.counter,
            winner.id.actor,
            winner.author,
            overridden.id.counter,
            overridden.id.actor,
            overridden.author
        );
        conflicts.push(MergeConflict {
            kind,
            target: label,
            winner: winner.id,
            overridden: overridden.id,
            winner_actor: winner.author,
            winner_name,
            winner_is_agent,
            overridden_actor: overridden.author,
            overridden_name,
            overridden_is_agent,
            rule: rule.to_string(),
            summary,
        });
    }

    // Detect overlapping concurrent workbook style scopes (`Change::SetStyle`),
    // keeping canonical ordering independent of merge direction.
    let mut style_pairs: BTreeSet<(OpId, OpId)> = BTreeSet::new();
    for (op_a, sheet_a, scope_a) in &ours_styles {
        for (op_b, sheet_b, scope_b) in &incoming_styles {
            if sheet_a != sheet_b || op_a.id == op_b.id || !scopes_overlap(scope_a, scope_b) {
                continue;
            }
            let (winner, overridden, win_scope) = if op_a.id > op_b.id {
                (*op_a, *op_b, *scope_a)
            } else {
                (*op_b, *op_a, *scope_b)
            };
            if !style_pairs.insert((winner.id, overridden.id)) {
                continue;
            }
            let label = describe_scope(*sheet_a, win_scope);
            let rule = "cell-style scope overlap resolved by deterministic Lamport order";
            let (winner_name, winner_is_agent) = actor_info(winner.author, ours, incoming);
            let (overridden_name, overridden_is_agent) =
                actor_info(overridden.author, ours, incoming);
            let summary = format!(
                "Concurrent Style edit on {label}: op {}:{} ({winner_name}, actor {}) won over {}:{} ({overridden_name}, actor {}) — {rule}",
                winner.id.counter,
                winner.id.actor,
                winner.author,
                overridden.id.counter,
                overridden.id.actor,
                overridden.author
            );
            conflicts.push(MergeConflict {
                kind: ConflictKind::Style,
                target: label,
                winner: winner.id,
                overridden: overridden.id,
                winner_actor: winner.author,
                winner_name,
                winner_is_agent,
                overridden_actor: overridden.author,
                overridden_name,
                overridden_is_agent,
                rule: rule.to_string(),
                summary,
            });
        }
    }

    conflicts.sort_by(|a, b| {
        a.target
            .cmp(&b.target)
            .then_with(|| a.winner.cmp(&b.winner))
            .then_with(|| a.overridden.cmp(&b.overridden))
    });
    conflicts
}

/// Apply an `adf-sync/v1` delta into `target_bytes`, returning verified merged
/// native ADF bytes and a deterministic [`MergeReport`].
pub fn apply_delta(
    target_bytes: &[u8],
    delta: &SyncDelta,
) -> Result<(Vec<u8>, MergeReport), PdfError> {
    if delta.schema != SYNC_PROTOCOL_VERSION {
        return Err(PdfError::Unsupported(format!(
            "unsupported adf-sync schema {}; expected {SYNC_PROTOCOL_VERSION}",
            delta.schema
        )));
    }
    let adf = require_adf(target_bytes)?;
    let doc_id = adf.doc_id_hex();
    if doc_id != delta.doc_id {
        return Err(PdfError::Unsupported(format!(
            "cannot apply delta from unrelated document (doc_id mismatch: target {doc_id} vs delta {})",
            delta.doc_id
        )));
    }

    let mut log = adf.oplog()?;
    let ops_before = log.len();
    let incoming_log = if delta.ops_encoded.is_empty() {
        OpLog::new()
    } else {
        OpLog::parse(&delta.ops_encoded)?
    };

    refuse_reused_ids(&log, &incoming_log)?;
    let conflicts = detect_conflicts(&log, &incoming_log);

    let mut ops_added = 0usize;
    let mut ops_duplicate = 0usize;
    let mut existing: BTreeSet<OpId> = log.ops().map(|op| op.id).collect();
    for op in incoming_log.ops() {
        if existing.insert(op.id) {
            log.apply(op.clone());
            ops_added += 1;
        } else {
            ops_duplicate += 1;
        }
    }

    let mut actors_added = 0usize;
    for actor in incoming_log.actors() {
        if log.actor(actor.id).is_none() {
            log.register_actor(actor.clone());
            actors_added += 1;
        }
    }
    for wire_actor in &delta.actors {
        if log.actor(wire_actor.id).is_none() {
            log.register_actor(Actor::from(wire_actor));
            actors_added += 1;
        }
    }

    let mut out = target_bytes.to_vec();
    if ops_added > 0 || actors_added > 0 {
        crate::adf::write::append_ops(&mut out, &log, None);
        crate::adf::verify(&out)?;
    }

    let report = MergeReport {
        doc_id,
        ops_before,
        ops_added,
        ops_duplicate,
        ops_after: log.len(),
        actors_added,
        conflicts,
        revision: command::revision(&log),
        queue_revision: log.queue_digest(),
    };
    Ok((out, report))
}

/// Deterministically merge two native ADF replicas sharing the same `doc_id`
/// lineage. Commutative, associative, and idempotent.
pub fn merge_adf(
    ours_bytes: &[u8],
    theirs_bytes: &[u8],
) -> Result<(Vec<u8>, MergeReport), PdfError> {
    let ours_adf = require_adf(ours_bytes)?;
    let theirs_adf = require_adf(theirs_bytes)?;
    let ours_id = ours_adf.doc_id_hex();
    let theirs_id = theirs_adf.doc_id_hex();
    if ours_id != theirs_id {
        return Err(PdfError::Unsupported(format!(
            "cannot merge unrelated documents (doc_id mismatch: {ours_id} vs {theirs_id})"
        )));
    }
    if ours_adf.profile() != theirs_adf.profile() {
        return Err(PdfError::Unsupported(
            "cannot merge documents with mismatched ADF profiles".into(),
        ));
    }

    let ours_log = ours_adf.oplog()?;
    let theirs_log = theirs_adf.oplog()?;
    // Checked here as well as in `apply_delta`: the delta below leaves out every
    // id `ours` already holds, so a reused id would never reach it.
    refuse_reused_ids(&ours_log, &theirs_log)?;
    let delta = exact_missing_delta(&ours_id, &ours_log, &theirs_log);

    // Count duplicate ops against the full remote log for accurate telemetry.
    let remote_total = theirs_log.len();
    let (merged, mut report) = apply_delta(ours_bytes, &delta)?;
    report.ops_duplicate = remote_total.saturating_sub(report.ops_added);
    // Also detect conflicts against the full remote log, not just the filtered delta,
    // so symmetric merges report identical conflicts regardless of operand order.
    report.conflicts = detect_conflicts(&ours_log, &theirs_log);

    Ok((merged, report))
}
