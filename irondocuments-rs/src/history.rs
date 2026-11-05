// SPDX-License-Identifier: AGPL-3.0-or-later
//! Durable transaction groups and conflict-aware compensating edits.
use crate::{
    adf::oplog::{Change, OpLog},
    command::{Command, Refusal},
    id::NodeId,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Edit,
    Undo { transaction: NodeId },
    Redo { transaction: NodeId },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<Box<Retry>>,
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
                })
            } else {
                None
            }
        })
        .collect()
}
fn active(log: &OpLog, transaction: NodeId) -> bool {
    let mut active = true;
    for op in log.ops() {
        if let Change::Transaction { entry } = &op.change {
            match entry.action {
                Action::Undo {
                    transaction: target,
                } if target == transaction => active = false,
                Action::Redo {
                    transaction: target,
                } if target == transaction => active = true,
                _ => {}
            }
        }
    }
    active
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
enum Touch {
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
        | Change::ProposalResolution { .. } => None,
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
        .ok_or_else(|| refuse("the transaction does not exist"))?;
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
    if entry.operations.len() != entry.undo.len()
        || entry.operations.len() != entry.redo.len()
        || entry.operations.is_empty()
    {
        return Err(refuse("the transaction has invalid inverse history"));
    }
    let mut touched = HashSet::new();
    for id in &entry.operations {
        let operation = log
            .ops()
            .find(|op| op.id == *id)
            .ok_or_else(|| refuse("transaction history references a missing operation"))?;
        if operation.id >= target || operation.author != marker.author {
            return Err(refuse(
                "transaction operation ownership or ordering is invalid",
            ));
        }
        touched.insert(
            touch(operation.id, &operation.change)
                .ok_or_else(|| refuse("transaction history contains a non-edit operation"))?,
        );
    }
    if entry
        .undo
        .iter()
        .chain(&entry.redo)
        .any(|c| command_touch(c).is_none_or(|t| !touched.contains(&t)))
    {
        return Err(refuse(
            "inverse history changes content outside the original transaction",
        ));
    }
    if fingerprint(log, workbook, &entry.operations, log)
        != if undo { entry.after } else { entry.before }
    {
        return Err(refuse(
            "later edits changed the same block or cell; undo/redo would overwrite subsequent work",
        ));
    }
    Ok((
        if undo {
            entry.undo.clone()
        } else {
            entry.redo.clone()
        },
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
    let state: Vec<serde_json::Value> = keys
        .into_iter()
        .map(|key| match key {
            Touch::Block(id) => serde_json::json!([
                key,
                blocks
                    .iter()
                    .find(|(node, _)| *node == id)
                    .map(|(_, block)| block)
            ]),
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
