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

use std::collections::{BTreeMap, BTreeSet};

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

/// Target family of a concurrent multi-replica edit conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    Block,
    Cell,
    PdfAnnotation,
    Proposal,
}

/// Explicit record of two concurrent edits from distinct replicas targeting the
/// same object, naming both the deterministic winner and the overridden op.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeConflict {
    pub kind: ConflictKind,
    pub target: String,
    pub winner: OpId,
    pub overridden: OpId,
    pub winner_actor: u64,
    pub overridden_actor: u64,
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
    PdfAnnotation(OpId),
    Proposal(OpId),
}

fn target_key(op: &Op) -> Option<(TargetKey, ConflictKind, String)> {
    match &op.change {
        Change::Replace { target, .. } | Change::Delete { target } | Change::Restore { target } => {
            Some((
                TargetKey::Block(*target),
                ConflictKind::Block,
                format!("block {}:{}", target.counter, target.actor),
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

/// Detect concurrent operations between `ours_only` and `theirs_only` that
/// modified the same target object and resolve deterministically by `OpId`.
fn detect_conflicts(ours: &OpLog, incoming: &OpLog) -> Vec<MergeConflict> {
    let incoming_ids: BTreeSet<OpId> = incoming.ops().map(|op| op.id).collect();
    let ours_ids: BTreeSet<OpId> = ours.ops().map(|op| op.id).collect();

    // Keep the latest op per target on each divergent branch (ops unique to each side).
    let mut ours_latest: BTreeMap<TargetKey, (&Op, ConflictKind, String)> = BTreeMap::new();
    for op in ours.ops() {
        if incoming_ids.contains(&op.id) {
            continue;
        }
        if let Some((key, kind, label)) = target_key(op) {
            match ours_latest.get(&key) {
                Some((prev, _, _)) if prev.id >= op.id => {}
                _ => {
                    ours_latest.insert(key, (op, kind, label));
                }
            }
        }
    }

    let mut incoming_latest: BTreeMap<TargetKey, (&Op, ConflictKind, String)> = BTreeMap::new();
    for op in incoming.ops() {
        if ours_ids.contains(&op.id) {
            continue;
        }
        if let Some((key, kind, label)) = target_key(op) {
            match incoming_latest.get(&key) {
                Some((prev, _, _)) if prev.id >= op.id => {}
                _ => {
                    incoming_latest.insert(key, (op, kind, label));
                }
            }
        }
    }

    let mut conflicts = Vec::new();
    for (key, (a, kind, label)) in ours_latest {
        let Some((b, _, _)) = incoming_latest.get(&key) else {
            continue;
        };
        if a.id == b.id {
            continue;
        }
        let (winner, overridden) = if a.id > b.id { (a, *b) } else { (*b, a) };
        let summary = format!(
            "Concurrent edit on {label}: op {}:{} (actor {}) won over {}:{} (actor {}) by deterministic Lamport order",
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
            overridden_actor: overridden.author,
            summary,
        });
    }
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
