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
    command::{Coalesce, Command, Refusal, StagedCells},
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
    /// Optional caller-supplied cause / rationale recorded on the transaction.
    /// Absent for transactions without one so existing wire bytes stay unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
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
    /// Caller-supplied cause / rationale, when provided on the transaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
}

pub fn items(log: &OpLog) -> Vec<Item> {
    let transactions: Vec<_> = log
        .ops()
        .filter_map(|op| match &op.change {
            Change::Transaction { entry } => Some((op, entry)),
            _ => None,
        })
        .collect();
    let mut latest = HashMap::new();
    for (op, entry) in &transactions {
        match entry.action {
            Action::Edit => {}
            Action::Undo { transaction } => {
                latest.insert(transaction, (op.id, false));
            }
            Action::Redo { transaction } => {
                latest.insert(transaction, (op.id, true));
            }
        }
    }
    // An undo or redo targeting any edit in a unit also applies to all of
    // its members. Compare operation ids so the last action in log order wins.
    let mut latest_by_unit = HashMap::new();
    for (op, entry) in &transactions {
        if let (Action::Edit, Some(group), Some(&action)) =
            (&entry.action, &entry.coalesce, latest.get(&op.id))
        {
            let latest = latest_by_unit.entry(group.unit).or_insert(action);
            *latest = (*latest).max(action);
        }
    }
    transactions
        .into_iter()
        .map(|(op, entry)| {
            let unit = entry.coalesce.as_ref().map(|grouping| grouping.unit);
            let latest_action = latest
                .get(&op.id)
                .max(unit.and_then(|unit| latest_by_unit.get(&unit)));
            Item {
                id: op.id,
                actor: op.author,
                timestamp: op.timestamp,
                action: entry.action.clone(),
                operations: entry.operations.clone(),
                active: latest_action.is_none_or(|(_, redo)| *redo),
                unit,
                rationale: entry.rationale.clone(),
            }
        })
        .collect()
}

/// The actor and time of the last write to a cell, or `None` when the log
/// cannot say: the cell is as imported, or rows, columns, merges or sheets
/// changed after the last write, so an address in an older operation may no
/// longer mean this cell.
pub fn cell_author(log: &OpLog, sheet: u32, row: u32, column: u32) -> Option<(u64, u64)> {
    let mut last = None;
    for op in log.ops() {
        match &op.change {
            Change::SetCell { sheet: s, cell, .. }
                if (*s, cell.row, cell.column) == (sheet, row, column) =>
            {
                last = Some((op.author, op.timestamp));
            }
            Change::ClearCell {
                sheet: s,
                row: r,
                column: c,
            } if (*s, *r, *c) == (sheet, row, column) => {
                last = Some((op.author, op.timestamp));
            }
            Change::Structure { sheet: s, .. } | Change::MergeCells { sheet: s, .. }
                if *s == sheet =>
            {
                last = None;
            }
            Change::SheetStructure { edit, .. } if !edit.keeps_addresses() => {
                last = None;
            }
            _ => {}
        }
    }
    last
}

/// [`cell_author`] as every surface returns it: `{"known": false}`, or the
/// author's name, whether it is an agent, and the time of the write.
pub fn cell_author_json(
    log: &OpLog,
    workbook: Option<&crate::sheet::Workbook>,
    sheet: u32,
    row: u32,
    column: u32,
) -> Result<serde_json::Value, String> {
    if workbook.is_none_or(|book| sheet as usize >= book.sheets.len()) {
        return Err("the typed worksheet does not exist".into());
    }
    Ok(match cell_author(log, sheet, row, column) {
        Some((actor, timestamp)) => {
            let known = log.actor(actor);
            serde_json::json!({
                "known": true,
                "author": known.map_or("unknown", |actor| actor.name.as_str()),
                "by_agent": known.is_some_and(|actor| actor.is_agent),
                "timestamp": timestamp,
            })
        }
        None => serde_json::json!({"known": false}),
    })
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
                        && entry
                            .coalesce
                            .as_ref()
                            .is_some_and(|g| g.unit == grouping.unit) =>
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
    /// A slide, by identity.
    Slide(u32),
    Notebook,
    PdfAnnotation(NodeId),
}

fn touch(id: NodeId, change: &Change) -> Option<Touch> {
    match change {
        Change::Insert { .. }
        | Change::InsertItem { .. }
        | Change::InsertRow { .. }
        | Change::InsertCell { .. } => Some(Touch::Block(id)),
        Change::Replace { target, .. } | Change::Delete { target } | Change::Restore { target } => {
            Some(Touch::Block(*target))
        }
        Change::SetCell { sheet, cell, .. } => Some(Touch::Cell(*sheet, cell.row, cell.column)),
        Change::ClearCell { sheet, row, column } => Some(Touch::Cell(*sheet, *row, *column)),
        Change::Structure { sheet, .. } | Change::MergeCells { sheet, .. } => {
            Some(Touch::Sheet(*sheet))
        }
        Change::SetStyle { sheet, .. } => Some(Touch::Sheet(*sheet)),
        Change::SheetStructure { edit, .. } => Some(Touch::Sheet(edit.history_position())),
        Change::NotebookStructure { .. } => Some(Touch::Notebook),
        Change::PdfAnnotation { id, .. } => Some(Touch::PdfAnnotation(*id)),
        Change::SlideStructure { edit } => Some(Touch::Slide(match edit {
            crate::slides::SlideEdit::Add { id, .. }
            | crate::slides::SlideEdit::Remove { id }
            | crate::slides::SlideEdit::Move { id, .. }
            | crate::slides::SlideEdit::SetTitle { id, .. }
            | crate::slides::SlideEdit::SetNotes { id, .. } => *id,
        })),
        Change::Transaction { .. }
        | Change::Proposal { .. }
        | Change::ProposalResolution { .. }
        | Change::Compaction { .. }
        | Change::StyleBase { .. }
        | Change::Comment { .. } => None,
    }
}

fn command_touch(command: &Command) -> Option<Touch> {
    match command {
        Command::EditNotebook { .. } => Some(Touch::Notebook),
        Command::SetPdfAnnotation { id: Some(id), .. } | Command::RemovePdfAnnotation { id } => {
            Some(Touch::PdfAnnotation(*id))
        }
        Command::ReplaceBlock { target, .. }
        | Command::SetNoteTask { target, .. }
        | Command::PlaceFrame { target, .. }
        | Command::EditTableCell { target, .. }
        | Command::InsertTableRow { target, .. }
        | Command::DeleteTableRow { target, .. }
        | Command::EditListItem { target, .. }
        | Command::InsertListItem { target, .. }
        | Command::DeleteListItem { target, .. }
        | Command::EditNestedBlock { target, .. }
        | Command::EditInlineRun { target, .. }
        | Command::SetBlockStyle { target, .. }
        | Command::SetTableAttributes { target, .. }
        | Command::DeleteBlock { target }
        | Command::RestoreBlock { target } => Some(Touch::Block(*target)),
        Command::SetCell { sheet, cell } => Some(Touch::Cell(*sheet, cell.row, cell.column)),
        // A style change touches a range of cells or whole lines: the sheet is the
        // conservative key, so a conflict is reported for any later cell edit on it.
        Command::SetStyle { sheet, .. } => Some(Touch::Sheet(*sheet)),
        Command::ClearCell { sheet, row, column } => Some(Touch::Cell(*sheet, *row, *column)),
        Command::StructuralEdit { sheet, .. }
        | Command::MergeCells { sheet, .. }
        | Command::UnmergeCells { sheet, .. }
        | Command::RemoveSheet { sheet, .. }
        | Command::RenameSheet { sheet, .. }
        | Command::SetSheetHidden { sheet, .. }
        | Command::Resize { sheet, .. } => Some(Touch::Sheet(*sheet)),
        Command::AddSheet { index, .. } => Some(Touch::Sheet(index.unwrap_or(0))),
        Command::MoveSheet { sheet, to } => Some(Touch::Sheet(*sheet.min(to))),
        Command::RemoveSlide { id }
        | Command::DuplicateSlide { id }
        | Command::MoveSlide { id, .. }
        | Command::SetSlideTitle { id, .. }
        | Command::SetSlideNotes { id, .. } => Some(Touch::Slide(*id)),
        Command::AddSlide { id: Some(id), .. } => Some(Touch::Slide(*id)),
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
        (Touch::Slide(a), Touch::Slide(b)) => a == b,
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
        // stands or does not. Order is the edit's own id, so a redo of an older
        // edit is not a later one.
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
        edits
            .first()
            .map_or(entry.before, |(_, first)| first.before)
    };
    // An overlapping later edit that stands is a conflict even when the state of
    // this edit's touches still matches: an undo that restores that state moves
    // what the later edit left, and the later edit could then not be undone.
    let conflicts = later_conflicts(log, &operations, target);
    if !conflicts.is_empty() || fingerprint(log, workbook, &operations, log) != expected {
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
    fingerprint_with_pending_cells(log, workbook, operations, reference, None)
}

/// Fingerprint a workbook whose cell writes are still staged by address.
pub(crate) fn fingerprint_with_pending_cells(
    log: &OpLog,
    workbook: Option<&crate::sheet::Workbook>,
    operations: &[NodeId],
    reference: &OpLog,
    pending_cells: Option<&StagedCells>,
) -> [u8; 32] {
    // A set, not `contains` on a slice: a transaction of N cell edits would
    // otherwise cost N x log length.
    let wanted: std::collections::HashSet<NodeId> = operations.iter().copied().collect();
    let keys: std::collections::BTreeSet<Touch> = reference
        .ops()
        .filter(|op| wanted.contains(&op.id))
        .filter_map(|op| touch(op.id, &op.change))
        .collect();
    let mut blocks = log.live_blocks();
    // A list item, table row or cell is fingerprinted by its content (a row by
    // its live cells), or by its absence when it or what holds it is deleted.
    for key in &keys {
        let Touch::Block(id) = key else { continue };
        if !reference.is_child(*id) {
            continue;
        }
        let content = match log.child_block(*id) {
            Some((block, content)) => (log.child_is_live(*id)
                && blocks.iter().any(|(node, _)| *node == block))
            .then_some(content),
            // Before the transaction that promoted its block, a promoted child
            // was already there, holding what its promotion insert holds.
            None => reference
                .promoted_child_block(*id)
                .filter(|(block, _)| blocks.iter().any(|(node, _)| node == block))
                .map(|(_, content)| content),
        };
        if let Some(content) = content {
            blocks.push((*id, content));
        }
    }
    // A slide edit is fingerprinted by the whole slide list, because a move or
    // a removal shifts every position. Nothing else changes for a log without
    // one, so its digest keeps its bytes.
    let touches_slides = keys.iter().any(|key| matches!(key, Touch::Slide(_)));
    let touches_notebook = keys.contains(&Touch::Notebook);
    let pdf_annotations: Vec<_> = keys
        .iter()
        .filter_map(|key| match key {
            Touch::PdfAnnotation(id) => Some((*id, log.pdf_annotation(*id).flatten())),
            _ => None,
        })
        .collect();
    let rest: std::collections::BTreeSet<Touch> = keys
        .into_iter()
        .filter(|key| {
            !matches!(
                key,
                Touch::Slide(_) | Touch::Notebook | Touch::PdfAnnotation(_)
            )
        })
        .collect();
    let base = digest_with_pending_cells(
        rest,
        |id| {
            blocks
                .iter()
                .find(|(node, _)| *node == id)
                .map(|(_, block)| block)
        },
        workbook,
        pending_cells,
    );
    if !touches_slides && !touches_notebook && pdf_annotations.is_empty() {
        return base;
    }
    let mut out = base.to_vec();
    if touches_slides {
        write_json(&mut out, &to_value(&log.slides()));
    }
    if touches_notebook {
        write_json(&mut out, &to_value(&log.notebook()));
    }
    if !pdf_annotations.is_empty() {
        write_json(&mut out, &to_value(&pdf_annotations));
    }
    crate::adf::sha256::sha256(&out)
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
    digest_with_pending_cells(keys, block_of, workbook, None)
}

fn digest_with_pending_cells<'a>(
    keys: std::collections::BTreeSet<Touch>,
    block_of: impl Fn(NodeId) -> Option<&'a Block>,
    workbook: Option<&crate::sheet::Workbook>,
    pending_cells: Option<&StagedCells>,
) -> [u8; 32] {
    // The digest is SHA-256 over the JSON array of `[key, value]` pairs, the
    // bytes `serde_json` writes for those pairs. They are written straight into
    // one buffer. Building a `Value` for the whole workbook, once per sheet key,
    // cost about a second per digest at 1M cells, and a structural undo or redo
    // takes three digests.
    let mut out = Vec::new();
    let mut canonical: Option<Vec<u8>> = None;
    out.push(b'[');
    for (index, key) in keys.into_iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        out.push(b'[');
        // Keys and blocks go through `Value`, whose objects list their keys in
        // sorted order; the derives list them in declaration order.
        write_json(&mut out, &to_value(&key));
        out.push(b',');
        match key {
            Touch::Block(id) => write_json(&mut out, &to_value(&block_of(id))),
            // Conservative: any later edit anywhere in the workbook blocks the
            // undo of a structural edit, because positions have shifted.
            Touch::Sheet(_) => {
                debug_assert!(pending_cells.is_none());
                out.extend_from_slice(
                    canonical.get_or_insert_with(|| canonical_workbook_json(workbook)),
                );
            }
            // Fingerprinted by `fingerprint`, which removes these keys first.
            Touch::Slide(_) | Touch::Notebook | Touch::PdfAnnotation(_) => {
                out.extend_from_slice(b"null")
            }
            Touch::Cell(sheet, row, column) => {
                let cell = workbook.and_then(|book| match pending_cells {
                    Some(cells) => cells.cell(book, sheet, row, column),
                    None => book
                        .sheets
                        .get(sheet as usize)
                        .and_then(|sheet| sheet.cell(row, column)),
                });
                write_json(&mut out, &to_value(&cell));
            }
        }
        out.push(b']');
    }
    out.push(b']');
    crate::adf::sha256::sha256(&out)
}

fn write_json<T: serde::Serialize + ?Sized>(out: &mut Vec<u8>, value: &T) {
    serde_json::to_writer(out, value).expect("modeled state serializes");
}

fn to_value<T: serde::Serialize + ?Sized>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).expect("modeled state serializes")
}

/// A JSON object written with its keys in the order `serde_json` lists them
/// (sorted, because it builds objects as maps). Callers add keys in that order.
struct SortedObject<'a> {
    out: &'a mut Vec<u8>,
    any: bool,
}

impl<'a> SortedObject<'a> {
    fn open(out: &'a mut Vec<u8>) -> Self {
        out.push(b'{');
        SortedObject { out, any: false }
    }

    fn key(&mut self, name: &str) {
        if self.any {
            self.out.push(b',');
        }
        self.any = true;
        write_json(self.out, name);
        self.out.push(b':');
    }

    fn field<T: serde::Serialize + ?Sized>(&mut self, name: &str, value: &T) {
        self.key(name);
        write_json(self.out, value);
    }

    fn close(self) {
        self.out.push(b'}');
    }
}

/// The workbook as the JSON `serde_json` writes for it, with each sheet's merges
/// in a fixed order. The order a merge is recorded in is not content: an unmerge
/// and its undo append the merge again, so the list can return in a different
/// order, and a redo of the unmerge would then be refused as if later work had
/// changed the sheet. `null` for no workbook.
fn canonical_workbook_json(workbook: Option<&crate::sheet::Workbook>) -> Vec<u8> {
    let mut out = Vec::new();
    let Some(book) = workbook else {
        out.extend_from_slice(b"null");
        return out;
    };
    let mut object = SortedObject::open(&mut out);
    if book.date_1904 {
        object.field("date_1904", &true);
    }
    if !book.defined_names.is_empty() {
        object.field("defined_names", &book.defined_names);
    }
    if !book.sheets.is_empty() {
        object.key("sheets");
        object.out.push(b'[');
        for (index, sheet) in book.sheets.iter().enumerate() {
            if index > 0 {
                object.out.push(b',');
            }
            write_sheet(object.out, sheet, &book.styles);
        }
        object.out.push(b']');
    }
    object.close();
    out
}

/// One sheet, with the keys `serde_json` writes for it. Each field is written
/// only when the model skips it at its default, as the derive does.
fn write_sheet(
    out: &mut Vec<u8>,
    sheet: &crate::sheet::Sheet,
    styles: &crate::cell_style::StyleTable,
) {
    let mut object = SortedObject::open(out);
    if !sheet.cells.is_empty() {
        object.key("cells");
        object.out.push(b'[');
        for (index, cell) in sheet.cells.iter().enumerate() {
            if index > 0 {
                object.out.push(b',');
            }
            write_cell(object.out, cell, styles);
        }
        object.out.push(b']');
    }
    // Looks are part of the state a style change edits, so they are digested by
    // value. An index into the table would move when the table grows, and an
    // undo that leaves a look behind would then read as unchanged. Unstyled
    // sheets write exactly what they always wrote, and a sheet whose runs are all
    // the default writes nothing either.
    let column_looks = runs_by_value(&sheet.column_styles, styles);
    if !column_looks.is_empty() {
        object.field("column_looks", &column_looks);
    }
    if !sheet.column_widths.is_empty() {
        object.field("column_widths", &sheet.column_widths);
    }
    if let Some(frozen) = &sheet.frozen {
        object.field("frozen", frozen);
    }
    if sheet.hidden {
        object.field("hidden", &true);
    }
    if !sheet.hidden_columns.is_empty() {
        object.field("hidden_columns", &sheet.hidden_columns);
    }
    if !sheet.hidden_rows.is_empty() {
        object.field("hidden_rows", &sheet.hidden_rows);
    }
    if !sheet.merges.is_empty() {
        // The merges are written in their canonical order: sorted by their JSON
        // text, which is what the sort has always compared.
        let mut merges: Vec<(String, serde_json::Value)> = sheet
            .merges
            .iter()
            .map(|merge| {
                let value = serde_json::to_value(merge).expect("a range serializes");
                (value.to_string(), value)
            })
            .collect();
        merges.sort_by(|a, b| a.0.cmp(&b.0));
        let merges: Vec<serde_json::Value> = merges.into_iter().map(|(_, value)| value).collect();
        object.field("merges", &merges);
    }
    object.field("name", &sheet.name);
    if !sheet.row_heights.is_empty() {
        object.field("row_heights", &sheet.row_heights);
    }
    let row_looks = runs_by_value(&sheet.row_styles, styles);
    if !row_looks.is_empty() {
        object.field("row_looks", &row_looks);
    }
    object.close();
}

/// One cell, with its keys in sorted order and its skipped optional fields left out.
fn write_cell(
    out: &mut Vec<u8>,
    cell: &crate::sheet::Cell,
    styles: &crate::cell_style::StyleTable,
) {
    let mut object = SortedObject::open(out);
    object.field("column", &cell.column);
    if let Some(formula) = &cell.formula {
        object.field("formula", formula);
    }
    if let Some(href) = &cell.href {
        object.field("href", href);
    }
    // A cell with the default look is written as one with no look, as a run is.
    let default = crate::cell_style::Style::default();
    if cell.style != 0
        && let Some(look) = styles.style(cell.style).filter(|look| *look != default)
    {
        object.field("look", &look);
    }
    if let Some(number_format) = &cell.number_format {
        object.field("number_format", number_format);
    }
    object.field("row", &cell.row);
    object.field("value", &cell.value);
    object.close();
}

/// Style runs by position and value, as `(first, last, look)`. A run is a
/// representation: a change that splits a run and an undo that restores its look
/// can leave two runs where one stood, with the same look on every line. So the
/// runs are sorted, the default look is dropped (a line with no run has it), and
/// adjacent runs with the same look are merged.
fn runs_by_value(
    runs: &[crate::cell_style::StyleRun],
    styles: &crate::cell_style::StyleTable,
) -> Vec<(u32, u32, crate::cell_style::Style)> {
    let mut looks: Vec<(u32, u32, crate::cell_style::Style)> = runs
        .iter()
        .filter_map(|run| Some((run.first, run.last, styles.style(run.xf)?)))
        .filter(|(_, _, look)| *look != crate::cell_style::Style::default())
        .collect();
    looks.sort_by_key(|(first, _, _)| *first);
    let mut merged: Vec<(u32, u32, crate::cell_style::Style)> = Vec::with_capacity(looks.len());
    for (first, last, look) in looks {
        match merged.last_mut() {
            Some((_, end, previous)) if *end + 1 >= first && *previous == look => {
                *end = (*end).max(last);
            }
            _ => merged.push((first, last, look)),
        }
    }
    merged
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

#[cfg(test)]
mod item_tests {
    use super::*;

    #[test]
    fn history_uses_the_latest_action_across_typing_unit_members() {
        let mut log = OpLog::new();
        let group = Grouping {
            group: "typing".into(),
            unit: NodeId {
                counter: 1,
                actor: 1,
            },
        };
        let mut push = |action, coalesce| {
            log.push(
                1,
                0,
                Change::Transaction {
                    entry: Entry {
                        retry: None,
                        coalesce,
                        rationale: None,
                        operations: Vec::new(),
                        undo: Vec::new(),
                        redo: Vec::new(),
                        action,
                        before: [0; 32],
                        after: [0; 32],
                    },
                },
            )
        };
        let first = push(Action::Edit, Some(group.clone()));
        let second = push(Action::Edit, Some(group));
        let standalone = push(Action::Edit, None);
        push(Action::Undo { transaction: first }, None);
        push(
            Action::Redo {
                transaction: second,
            },
            None,
        );
        push(
            Action::Undo {
                transaction: standalone,
            },
            None,
        );

        let items = items(&log);
        assert!(items[0].active && items[1].active);
        assert!(!items[2].active);
        assert!(
            items
                .iter()
                .all(|item| item.active == active(&log, item.id))
        );
    }
}

#[cfg(test)]
mod digest_tests {
    use super::*;
    use crate::sheet::{Cell, CellError, DefinedName, Range, Sheet, Value as CellValue, Workbook};
    use std::collections::HashMap;

    /// The digest as it was computed before the streaming writer: a `Value`
    /// for each pair, and the sheet's canonical form built as a `Value` too.
    fn reference_canonical(workbook: Option<&Workbook>) -> serde_json::Value {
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

    fn reference_digest<'a>(
        keys: BTreeSet<Touch>,
        block_of: impl Fn(NodeId) -> Option<&'a Block>,
        workbook: Option<&Workbook>,
    ) -> [u8; 32] {
        let state: Vec<serde_json::Value> = keys
            .into_iter()
            .map(|key| match key {
                Touch::Block(id) => serde_json::json!([key, block_of(id)]),
                Touch::Sheet(_) => serde_json::json!([key, reference_canonical(workbook)]),
                Touch::Slide(_) | Touch::Notebook | Touch::PdfAnnotation(_) => {
                    serde_json::json!([key, null])
                }
                Touch::Cell(sheet, row, column) => serde_json::json!([
                    key,
                    workbook
                        .and_then(|book| book.sheets.get(sheet as usize))
                        .and_then(|sheet| sheet.cell(row, column))
                ]),
            })
            .collect();
        crate::adf::sha256::sha256(&serde_json::to_vec(&state).unwrap())
    }

    /// A workbook that uses every field the canonical form can see, with the
    /// fields in an order that is not sorted and merges that are not sorted.
    fn varied_workbook() -> Workbook {
        let mut busy = Sheet::new("Q1 \"quoted\"\n\u{1F600}");
        busy.cells = vec![
            Cell::new(0, 0, CellValue::Number(1.5)),
            Cell::new(0, 2, CellValue::Text("a\"b\\c\u{e9}".into())),
            Cell::new(1, 0, CellValue::Bool(true)),
            Cell::new(1, 1, CellValue::Error(CellError::Div0)),
            Cell::new(1, 2, CellValue::Empty),
            Cell::new(2, 0, CellValue::Number(f64::NAN)),
            Cell::new(2, 1, CellValue::Number(f64::INFINITY)),
            Cell {
                formula: Some("SUM(A1:A2)*2".into()),
                number_format: Some("yyyy-mm-dd".into()),
                href: Some("https://example.test/x?y=1&z=2".into()),
                ..Cell::computed(3, 3, "A1", CellValue::Number(0.1 + 0.2))
            },
        ]
        .into();
        busy.merges = vec![
            Range {
                first_row: 5,
                first_column: 1,
                last_row: 6,
                last_column: 2,
            },
            Range {
                first_row: 0,
                first_column: 0,
                last_row: 1,
                last_column: 0,
            },
            Range {
                first_row: 0,
                first_column: 0,
                last_row: 0,
                last_column: 1,
            },
        ];
        busy.column_widths = vec![8.43, 12.0, f64::NAN];
        busy.row_heights = vec![15.0, 0.0, 30.5];
        busy.frozen = Some((1, 2));
        busy.hidden = true;
        busy.hidden_rows = vec![3, 1];
        busy.hidden_columns = vec![2];
        let plain = Sheet::new("");
        let mut second = Sheet::new("Plain");
        second.cells = vec![Cell::new(0, 0, CellValue::Number(2.0))].into();
        Workbook {
            styles: Default::default(),
            sheets: vec![busy, plain, second],
            defined_names: vec![
                DefinedName {
                    name: "Tax_Rate".into(),
                    refers_to: "Rates!$B$2".into(),
                    sheet: Some(0),
                },
                DefinedName {
                    name: "Total".into(),
                    refers_to: "Q1!$A$1:$A$9".into(),
                    sheet: None,
                },
            ],
            import_notes: Vec::new(),
            date_1904: false,
        }
    }

    #[test]
    fn canonical_digest_matches_the_value_built_digest() {
        let mut blocks = HashMap::new();
        let present = NodeId {
            counter: 7,
            actor: 1,
        };
        blocks.insert(present, Block::paragraph("kept \"text\""));
        let absent = NodeId {
            counter: 8,
            actor: 1,
        };
        let book = varied_workbook();
        let keys: BTreeSet<Touch> = [
            Touch::Sheet(0),
            Touch::Sheet(2),
            Touch::Cell(0, 0, 0),
            Touch::Cell(0, 1, 2),
            Touch::Cell(0, 5, 5),
            Touch::Cell(9, 0, 0),
            Touch::Cell(2, 0, 0),
            Touch::Block(present),
            Touch::Block(absent),
        ]
        .into_iter()
        .collect();
        let block_of = |id: NodeId| blocks.get(&id);
        for workbook in [Some(&book), None] {
            assert_eq!(
                digest_of(keys.clone(), block_of, workbook),
                reference_digest(keys.clone(), block_of, workbook),
                "workbook {}",
                workbook.is_some()
            );
        }
        let empty: BTreeSet<Touch> = BTreeSet::new();
        assert_eq!(
            digest_of(empty.clone(), block_of, Some(&book)),
            reference_digest(empty, block_of, Some(&book)),
        );
    }

    #[test]
    fn canonical_workbook_bytes_are_the_value_bytes() {
        let book = varied_workbook();
        let expected = serde_json::to_vec(&reference_canonical(Some(&book))).unwrap();
        assert_eq!(canonical_workbook_json(Some(&book)), expected);
        let empty = Workbook::default();
        assert_eq!(
            canonical_workbook_json(Some(&empty)),
            serde_json::to_vec(&reference_canonical(Some(&empty))).unwrap()
        );
        assert_eq!(canonical_workbook_json(None), b"null".to_vec());
    }
}
