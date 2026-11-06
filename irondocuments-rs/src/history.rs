// SPDX-License-Identifier: AGPL-3.0-or-later
//! Durable transaction groups and conflict-aware compensating edits.
//!
//! An edit is undone or redone as a whole. An ordinary edit is its own undo
//! unit. A transaction that asked for coalescing (`Transaction::coalesce`) may
//! instead join the unit of the previous edit by the same actor on the same
//! block or cell, when that edit is within the window and nothing else has
//! touched the target since. A unit is undone by naming its latest transaction,
//! and reverts every member in reverse order as one new transaction.
use crate::{
    adf::oplog::{Change, Op, OpLog},
    command::{Coalesce, Command, Refusal},
    doc::Block,
    id::NodeId,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Edits by one actor on one target this close together join one undo unit.
pub const COALESCE_WINDOW_MS: u64 = 1500;

/// The longest window a caller may ask for.
pub const MAX_COALESCE_WINDOW_MS: u64 = 60_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Edit,
    Undo { transaction: NodeId },
    Redo { transaction: NodeId },
}

/// The typing unit an edit belongs to. Written only by a transaction that asked
/// for coalescing, so an ordinary edit has no such field and its bytes do not
/// change. Such an entry is stored under its own operation tag, which a reader
/// without undo units refuses rather than undoing one member of a unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grouping {
    /// The caller's group, for example one editing session on one block.
    pub group: String,
    /// The first content operation of the unit's first transaction. It names
    /// the unit, and it is unique because operation ids are.
    pub unit: NodeId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<Box<Retry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coalesce: Option<Grouping>,
    pub operations: Vec<NodeId>,
    pub undo: Vec<Command>,
    pub redo: Vec<Command>,
    pub action: Action,
    pub before: [u8; 32],
    pub after: [u8; 32],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Retry {
    pub key: String,
    pub fingerprint: [u8; 32],
    pub receipt: crate::command::ChangeSet,
    /// The revision schema of the base token the fingerprint was computed
    /// over. `None` is schema 2, which every record written before schema 3
    /// has, and its absence is what keeps those records' bytes unchanged. A
    /// schema-3 record is `Some(3)` and needs ADF minor 10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_schema: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: NodeId,
    pub actor: u64,
    pub timestamp: u64,
    pub action: Action,
    pub operations: Vec<NodeId>,
    pub active: bool,
    /// The undo unit this edit belongs to, when it was coalesced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<NodeId>,
}

pub fn items(log: &OpLog) -> Vec<Item> {
    log.ops()
        .filter_map(|op| {
            if let Change::Transaction { entry } = &op.change {
                Some(Item {
                    id: op.id,
                    actor: op.author,
                    timestamp: op.timestamp,
                    action: entry.action.clone(),
                    operations: entry.operations.clone(),
                    active: active(log, op.id),
                    unit: entry.coalesce.as_ref().map(|grouping| grouping.unit),
                })
            } else {
                None
            }
        })
        .collect()
}

/// Whether `transaction` is applied. Undo and redo entries toggle the edit they
/// name, and an edit in a typing unit is toggled together with every other
/// member of its unit, because a unit is undone and redone as a whole.
fn active(log: &OpLog, transaction: NodeId) -> bool {
    let members = unit_of(log, transaction)
        .map(|unit| unit_members(log, unit))
        .unwrap_or_default();
    let mut active = true;
    for op in log.ops() {
        if let Change::Transaction { entry } = &op.change {
            let (target, redo) = match entry.action {
                Action::Undo { transaction } => (transaction, false),
                Action::Redo { transaction } => (transaction, true),
                Action::Edit => continue,
            };
            if target == transaction || members.contains(&target) {
                active = redo;
            }
        }
    }
    active
}

/// The unit an edit belongs to, if it was coalesced.
fn unit_of(log: &OpLog, transaction: NodeId) -> Option<NodeId> {
    log.ops().find_map(|op| match &op.change {
        Change::Transaction { entry } if op.id == transaction => {
            entry.coalesce.as_ref().map(|grouping| grouping.unit)
        }
        _ => None,
    })
}

/// The ids of every edit in `unit`, in log order.
fn unit_members(log: &OpLog, unit: NodeId) -> HashSet<NodeId> {
    log.ops()
        .filter_map(|op| match &op.change {
            Change::Transaction { entry }
                if entry.action == Action::Edit
                    && entry.coalesce.as_ref().is_some_and(|g| g.unit == unit) =>
            {
                Some(op.id)
            }
            _ => None,
        })
        .collect()
}

/// The edits an undo or redo of `target` reverts or reapplies, in log order: the
/// target alone, or every member of its unit.
fn members<'a>(log: &'a OpLog, target: &'a Op, entry: &'a Entry) -> Vec<(&'a Op, &'a Entry)> {
    match &entry.coalesce {
        None => vec![(target, entry)],
        Some(grouping) => log
            .ops()
            .filter_map(|op| match &op.change {
                Change::Transaction { entry }
                    if entry.action == Action::Edit
                        && entry.coalesce.as_ref().is_some_and(|g| g.unit == grouping.unit) =>
                {
                    Some((op, entry))
                }
                _ => None,
            })
            .collect(),
    }
}

/// A part of the document an edit can change. Two edits conflict when their
/// touches overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub enum Touch {
    Block(NodeId),
    Cell(u32, u32, u32),
    /// A structural edit moves cells and rewrites formulas on every sheet.
    Sheet(u32),
}

fn touch(id: NodeId, change: &Change) -> Option<Touch> {
    match change {
        Change::Insert { .. } => Some(Touch::Block(id)),
        Change::Replace { target, .. } | Change::Delete { target } | Change::Restore { target } => {
            Some(Touch::Block(*target))
        }
        Change::SetCell { sheet, cell } => Some(Touch::Cell(*sheet, cell.row, cell.column)),
        Change::ClearCell { sheet, row, column } => Some(Touch::Cell(*sheet, *row, *column)),
        Change::Structure { sheet, .. } | Change::MergeCells { sheet, .. } => {
            Some(Touch::Sheet(*sheet))
        }
        Change::Transaction { .. }
        | Change::Proposal { .. }
        | Change::ProposalResolution { .. }
        | Change::Compaction { .. } => None,
    }
}

fn command_touch(command: &Command) -> Option<Touch> {
    match command {
        Command::ReplaceBlock { target, .. }
        | Command::DeleteBlock { target }
        | Command::RestoreBlock { target } => Some(Touch::Block(*target)),
        Command::SetCell { sheet, cell } => Some(Touch::Cell(*sheet, cell.row, cell.column)),
        Command::ClearCell { sheet, row, column } => Some(Touch::Cell(*sheet, *row, *column)),
        Command::StructuralEdit { sheet, .. }
        | Command::MergeCells { sheet, .. }
        | Command::UnmergeCells { sheet, .. } => Some(Touch::Sheet(*sheet)),
        _ => None,
    }
}

/// Whether a later edit touching `later` changes what an edit touching
/// `subject` depends on. The workbook fingerprint covers every sheet for a
/// structural touch, and a structural edit can move any cell.
fn overlaps(subject: Touch, later: Touch) -> bool {
    match (subject, later) {
        (Touch::Block(a), Touch::Block(b)) => a == b,
        (Touch::Cell(s, r, c), Touch::Cell(t, r2, c2)) => (s, r, c) == (t, r2, c2),
        (Touch::Cell(..), Touch::Sheet(_)) => true,
        (Touch::Sheet(_), Touch::Cell(..) | Touch::Sheet(_)) => true,
        _ => false,
    }
}

/// A later edit that changed something an undo or redo would touch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Conflict {
    pub transaction: NodeId,
    /// The later edit's touches that overlap the target's.
    pub targets: Vec<Touch>,
}

/// Whether one edit can be undone now, and which later edits stand in the way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConflictReport {
    pub transaction: NodeId,
    pub undoable: bool,
    /// Why the undo is refused, when it is.
    pub reason: Option<String>,
    /// Later edits still in effect that touch the same blocks or cells. Undone
    /// edits and their compensations are not listed: they no longer change
    /// anything.
    pub conflicts: Vec<Conflict>,
}

/// The later edits still in effect that overlap what `subject_ops` touched.
/// Only edits after `after` are considered.
fn later_conflicts(log: &OpLog, subject_ops: &[NodeId], after: NodeId) -> Vec<Conflict> {
    let touches: HashMap<NodeId, Touch> = log
        .ops()
        .filter_map(|op| touch(op.id, &op.change).map(|t| (op.id, t)))
        .collect();
    let subject: BTreeSet<Touch> = subject_ops
        .iter()
        .filter_map(|id| touches.get(id).copied())
        .collect();
    let mut conflicts = Vec::new();
    for op in log.ops() {
        if op.id <= after {
            continue;
        }
        let Change::Transaction { entry } = &op.change else {
            continue;
        };
        // Only an edit still in effect can conflict. An undo or redo is a
        // compensation: it reverts or reapplies an edit, and that edit is what
        // stands or does not.
        if entry.action != Action::Edit || !active(log, op.id) {
            continue;
        }
        let mut targets: BTreeSet<Touch> = BTreeSet::new();
        for id in &entry.operations {
            if let Some(later) = touches.get(id)
                && subject.iter().any(|s| overlaps(*s, *later))
            {
                targets.insert(*later);
            }
        }
        if !targets.is_empty() {
            conflicts.push(Conflict {
                transaction: op.id,
                targets: targets.into_iter().collect(),
            });
        }
    }
    conflicts
}

fn describe(conflicts: &[Conflict]) -> String {
    let names: Vec<String> = conflicts
        .iter()
        .map(|c| format!("{}:{}", c.transaction.counter, c.transaction.actor))
        .collect();
    format!(
        "later edits changed the same block or cell (transaction {}); undo/redo would overwrite subsequent work",
        names.join(", ")
    )
}

/// Undo/redo are standalone commands; expansion goes through normal staging.
pub fn expand(
    log: &OpLog,
    workbook: Option<&crate::sheet::Workbook>,
    commands: &[Command],
) -> Result<(Vec<Command>, Action), Refusal> {
    let refuse = |because: &str| Refusal {
        because: because.into(),
    };
    if !commands
        .iter()
        .any(|c| matches!(c, Command::Undo { .. } | Command::Redo { .. }))
    {
        return Ok((commands.to_vec(), Action::Edit));
    }
    if commands.len() != 1 {
        return Err(refuse(
            "undo or redo must be the only command in a transaction",
        ));
    }
    let (target, undo) = match commands[0] {
        Command::Undo { transaction } => (transaction, true),
        Command::Redo { transaction } => (transaction, false),
        _ => unreachable!(),
    };
    let marker = log
        .ops()
        .find(|op| op.id == target)
        .ok_or_else(|| refuse(&missing_transaction(log, target)))?;
    let Change::Transaction { entry } = &marker.change else {
        return Err(refuse("the target is not a recorded transaction"));
    };
    if entry.action != Action::Edit {
        return Err(refuse("undo/redo must name the original edit transaction"));
    }
    if active(log, target) != undo {
        return Err(refuse(if undo {
            "the transaction is already undone"
        } else {
            "the transaction is not undone"
        }));
    }
    let edits = members(log, marker, entry);
    if edits.last().is_some_and(|(op, _)| op.id != target) {
        let (latest, _) = edits.last().expect("checked above");
        return Err(refuse(&format!(
            "transaction {}:{} is part of a typing unit; undo or redo its latest transaction {}:{}, which reverts the whole unit",
            target.counter, target.actor, latest.id.counter, latest.id.actor
        )));
    }
    let mut operations = Vec::new();
    for (edit, edit_entry) in &edits {
        if edit_entry.operations.len() != edit_entry.undo.len()
            || edit_entry.operations.len() != edit_entry.redo.len()
            || edit_entry.operations.is_empty()
        {
            return Err(refuse("the transaction has invalid inverse history"));
        }
        let mut touched = HashSet::new();
        for id in &edit_entry.operations {
            let operation = log
                .ops()
                .find(|op| op.id == *id)
                .ok_or_else(|| refuse("transaction history references a missing operation"))?;
            if operation.id >= edit.id || operation.author != edit.author {
                return Err(refuse(
                    "transaction operation ownership or ordering is invalid",
                ));
            }
            touched.insert(
                touch(operation.id, &operation.change)
                    .ok_or_else(|| refuse("transaction history contains a non-edit operation"))?,
            );
            operations.push(*id);
        }
        if edit_entry
            .undo
            .iter()
            .chain(&edit_entry.redo)
            .any(|c| command_touch(c).is_none_or(|t| !touched.contains(&t)))
        {
            return Err(refuse(
                "inverse history changes content outside the original transaction",
            ));
        }
    }
    let expected = if undo {
        entry.after
    } else {
        edits.first().map_or(entry.before, |(_, first)| first.before)
    };
    if fingerprint(log, workbook, &operations, log) != expected {
        let conflicts = later_conflicts(log, &operations, target);
        return Err(refuse(&if conflicts.is_empty() {
            "later edits changed the same block or cell; undo/redo would overwrite subsequent work"
                .to_string()
        } else {
            describe(&conflicts)
        }));
    }
    let compensation: Vec<Command> = if undo {
        edits
            .iter()
            .rev()
            .flat_map(|(_, edit)| edit.undo.iter().cloned())
            .collect()
    } else {
        edits
            .iter()
            .flat_map(|(_, edit)| edit.redo.iter().cloned())
            .collect()
    };
    Ok((
        compensation,
        if undo {
            Action::Undo {
                transaction: target,
            }
        } else {
            Action::Redo {
                transaction: target,
            }
        },
    ))
}

/// Why a transaction id names no history entry: it was dropped by a compaction,
/// or it never existed.
fn missing_transaction(log: &OpLog, transaction: NodeId) -> String {
    match crate::compaction::compacted_message(log, transaction) {
        Some(message) => message,
        None => "the transaction does not exist".into(),
    }
}

/// The conflict report for an edit: whether its undo is accepted now, and the
/// later edits in effect that touch the same blocks or cells.
pub fn report(
    log: &OpLog,
    workbook: Option<&crate::sheet::Workbook>,
    transaction: NodeId,
) -> Result<ConflictReport, Refusal> {
    let marker = log
        .ops()
        .find(|op| op.id == transaction)
        .ok_or_else(|| Refusal {
            because: missing_transaction(log, transaction),
        })?;
    let Change::Transaction { entry } = &marker.change else {
        return Err(Refusal {
            because: "the target is not a recorded transaction".into(),
        });
    };
    if entry.action != Action::Edit {
        return Err(Refusal {
            because: "undo and redo entries are not edits; name the original edit transaction"
                .into(),
        });
    }
    let (undoable, reason) = match expand(log, workbook, &[Command::Undo { transaction }]) {
        Ok(_) => (true, None),
        Err(refusal) => (false, Some(refusal.because)),
    };
    let edits = members(log, marker, entry);
    let operations: Vec<NodeId> = edits
        .iter()
        .flat_map(|(_, edit)| edit.operations.iter().copied())
        .collect();
    let last = edits.last().map_or(transaction, |(op, _)| op.id);
    Ok(ConflictReport {
        transaction,
        undoable,
        reason,
        conflicts: later_conflicts(log, &operations, last),
    })
}

/// What a coalescing request resolves to: its group, and the unit it joins if
/// it joins one. Without a joined unit, the edit starts a new unit.
pub(crate) struct Plan {
    pub(crate) group: String,
    pub(crate) joins: Option<NodeId>,
}

/// Decide whether an edit joins an undo unit. Returns `None` when the request
/// did not ask for coalescing. Joining needs the same actor and group, the same
/// single target, an active last edit on that target within the window, and no
/// transaction by anyone else on that target since.
pub(crate) fn plan_coalescing(
    log: &OpLog,
    actor: u64,
    timestamp: u64,
    request: Option<&Coalesce>,
    commands: &[Command],
    action: &Action,
) -> Result<Option<Plan>, Refusal> {
    let refuse = |because: &str| Refusal {
        because: because.into(),
    };
    let Some(request) = request else {
        return Ok(None);
    };
    if request.group.is_empty()
        || request.group.len() > 256
        || request.group.chars().any(char::is_control)
    {
        return Err(refuse(
            "coalesce.group must contain 1–256 UTF-8 bytes without control characters",
        ));
    }
    let window = request.window_ms.unwrap_or(COALESCE_WINDOW_MS);
    if window == 0 || window > MAX_COALESCE_WINDOW_MS {
        return Err(refuse("coalesce.window_ms must be between 1 and 60000"));
    }
    if *action != Action::Edit {
        return Err(refuse("coalesce applies to edits, not to undo or redo"));
    }
    let key = single_target(commands).ok_or_else(|| {
        refuse("coalesce applies only to replace_block, set_cell or clear_cell edits of one block or one cell")
    })?;
    // The last content operation on this target, and the transaction holding it.
    // Operations are scanned newest first; the entry that follows an operation in
    // log order is the one that owns it.
    let mut owner: Option<(&Op, &Entry)> = None;
    let mut last: Option<(&Op, &Entry)> = None;
    for op in log.ops().rev() {
        match &op.change {
            Change::Transaction { entry } => owner = Some((op, entry)),
            change => {
                if touch(op.id, change) == Some(key) {
                    if let Some((holder, entry)) = owner
                        && entry.operations.contains(&op.id)
                    {
                        last = Some((holder, entry));
                    }
                    break;
                }
            }
        }
    }
    let unit = last.and_then(|(holder, entry)| {
        let grouping = entry.coalesce.as_ref()?;
        let joins = grouping.group == request.group
            && entry.action == Action::Edit
            && holder.author == actor
            && timestamp >= holder.timestamp
            && timestamp - holder.timestamp <= window
            && active(log, holder.id);
        joins.then_some(grouping.unit)
    });
    Ok(Some(Plan {
        group: request.group.clone(),
        joins: unit,
    }))
}

/// The one target every command edits, if they all edit the same block or cell.
fn single_target(commands: &[Command]) -> Option<Touch> {
    let mut key = None;
    for command in commands {
        let touch = match command {
            Command::ReplaceBlock { target, .. } => Touch::Block(*target),
            Command::SetCell { sheet, cell } => Touch::Cell(*sheet, cell.row, cell.column),
            Command::ClearCell { sheet, row, column } => Touch::Cell(*sheet, *row, *column),
            _ => return None,
        };
        if key.is_some_and(|k| k != touch) {
            return None;
        }
        key = Some(touch);
    }
    key
}

/// Compare the complete modeled values of touched nodes/cells, including
/// hidden runs, formulas, formats and cached values. Unrelated edits do not
/// block undo; consecutive undo/redo remains possible after restoring state.
pub fn fingerprint(
    log: &OpLog,
    workbook: Option<&crate::sheet::Workbook>,
    operations: &[NodeId],
    reference: &OpLog,
) -> [u8; 32] {
    // A set, not `contains` on a slice: a transaction of N cell edits would
    // otherwise cost N x log length.
    let wanted: std::collections::HashSet<NodeId> = operations.iter().copied().collect();
    let keys: std::collections::BTreeSet<Touch> = reference
        .ops()
        .filter(|op| wanted.contains(&op.id))
        .filter_map(|op| touch(op.id, &op.change))
        .collect();
    let blocks = log.live_blocks();
    digest_of(keys, |id| blocks.iter().find(|(node, _)| *node == id).map(|(_, block)| block), workbook)
}

/// The digest of the modeled state of `keys`: each touched block's content under
/// `block_of`, and each touched cell or sheet of `workbook`. [`fingerprint`] is
/// this over a log's own blocks; a bulk builder that tracks block content
/// itself uses it for the same bytes without rescanning the log.
pub(crate) fn digest_of<'a>(
    keys: std::collections::BTreeSet<Touch>,
    block_of: impl Fn(NodeId) -> Option<&'a Block>,
    workbook: Option<&crate::sheet::Workbook>,
) -> [u8; 32] {
    let state: Vec<serde_json::Value> = keys
        .into_iter()
        .map(|key| match key {
            Touch::Block(id) => serde_json::json!([key, block_of(id)]),
            // Conservative: any later edit anywhere in the workbook blocks the
            // undo of a structural edit, because positions have shifted.
            Touch::Sheet(_) => serde_json::json!([key, canonical_workbook(workbook)]),
            Touch::Cell(sheet, row, column) => serde_json::json!([
                key,
                workbook
                    .and_then(|book| book.sheets.get(sheet as usize))
                    .and_then(|sheet| sheet.cell(row, column))
            ]),
        })
        .collect();
    crate::adf::sha256::sha256(&serde_json::to_vec(&state).expect("modeled state serializes"))
}

/// The workbook as JSON, with each sheet's merges in a fixed order. The order a
/// merge is recorded in is not content: an unmerge and its undo append the merge
/// again, so the list can return in a different order, and a redo of the unmerge
/// would then be refused as if later work had changed the sheet.
fn canonical_workbook(workbook: Option<&crate::sheet::Workbook>) -> serde_json::Value {
    let mut value = serde_json::to_value(workbook).unwrap_or(serde_json::Value::Null);
    if let Some(sheets) = value.get_mut("sheets").and_then(|s| s.as_array_mut()) {
        for sheet in sheets {
            if let Some(merges) = sheet.get_mut("merges").and_then(|m| m.as_array_mut()) {
                merges.sort_by_key(|merge| merge.to_string());
            }
        }
    }
    value
}

pub fn next(log: &OpLog, redo: bool) -> Option<NodeId> {
    if !redo {
        return items(log)
            .into_iter()
            .rev()
            .find(|item| item.action == Action::Edit && item.active)
            .map(|item| item.id);
    }
    log.ops().rev().find_map(|op| {
        if let Change::Transaction { entry } = &op.change {
            if let Action::Undo { transaction } = entry.action
                && !active(log, transaction)
            {
                return Some(transaction);
            }
            None
        } else {
            None
        }
    })
}
