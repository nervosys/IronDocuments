// SPDX-License-Identifier: AGPL-3.0-or-later
//! The staged-change review queue.
//!
//! An actor that may not edit (an agent with `can_edit` false) can still
//! **propose** a transaction. A proposal is validated and previewed against the
//! current revision and then recorded in the log, but nothing is applied. A
//! reviewer with editing authority accepts it, which applies exactly the
//! proposed commands as one ordinary transaction, or rejects it with a reason.
//! The proposer can withdraw it.
//!
//! # Rules
//!
//! - **Proposals change no revision.** The queue operations are excluded from
//!   the revision token (see [`crate::adf::oplog::OpLog::revision_digest`]). A
//!   queue change is detected by the queue's own digest, not by the token.
//! - **Accept never rebases.** A proposal whose base revision is no longer the
//!   current one is `stale`, and accepting it is refused. Its commands can be
//!   previewed against the current revision with [`preview_stored`], and the
//!   proposer then proposes again.
//! - **Nobody resolves their own proposal.** The proposer withdraws; a different
//!   actor with editing authority accepts or rejects.
//! - **Accept records both actors.** The acceptance is a transaction authored by
//!   the reviewer. Its resolution record names the proposal, and the proposal
//!   names the proposer.
//! - **Concurrent resolutions are kept, not hidden.** Two replicas can resolve
//!   one proposal independently. Both resolutions merge. Listing reports the
//!   proposal once, with `conflict` set; an accepted outcome takes precedence
//!   over a rejection or withdrawal, and the first accept by operation id is
//!   reported. Two accepts both apply, and undo is the way back.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::{
    adf::{
        oplog::{Actor, Change, Op, OpLog, ProposalOutcome},
        sha256,
    },
    command::{
        self, ChangeSet, Command, EditAuthority, Preview, Refusal, Revision, SemanticChange,
        Transaction,
    },
    id::NodeId,
    sheet::Workbook,
};

/// Longest rationale or rejection reason accepted, in UTF-8 bytes.
pub const MAX_TEXT_BYTES: usize = 4096;

/// Where a proposal stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Open, and its base is still the current revision.
    Pending,
    /// Open, but the document has moved on. It cannot be accepted as it is.
    Stale,
    Accepted,
    Rejected,
    Withdrawn,
}

/// One proposal as a reviewer sees it.
#[derive(Debug, Clone, Serialize)]
pub struct ProposalView {
    pub id: NodeId,
    pub proposer: u64,
    pub proposer_name: String,
    pub proposer_is_agent: bool,
    pub state: State,
    /// The revision the proposal was previewed against.
    pub base_revision: Option<Revision>,
    pub rationale: String,
    pub commands: Vec<Command>,
    pub timestamp: u64,
    /// The actor whose resolution decided the state.
    pub resolved_by: Option<u64>,
    /// For an accepted proposal, the transaction the acceptance created.
    pub transaction: Option<NodeId>,
    /// For a rejected proposal, why.
    pub reason: Option<String>,
    /// More than one resolution was recorded, because replicas resolved this
    /// proposal independently.
    pub conflict: bool,
}

/// What a successful proposal returns.
#[derive(Debug, Clone, Serialize)]
pub struct ProposalReceipt {
    pub id: NodeId,
    pub base_revision: Option<Revision>,
    pub preview: Preview,
}

/// What a successful acceptance returns.
#[derive(Debug, Clone, Serialize)]
pub struct Acceptance {
    pub proposal: NodeId,
    pub transaction: Option<NodeId>,
    pub changes: ChangeSet,
    /// When only a subset of commands from the proposal was accepted, lists
    /// the zero-based indices that were committed. Omitted on full acceptance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_commands: Option<Vec<usize>>,
}

/// Result of explicitly re-previewing a stale proposal against the current
/// document revision. Read-only: changes nothing and never rebases silently.
#[derive(Debug, Clone, Serialize)]
pub struct RebaseCheck {
    pub proposal: NodeId,
    pub original_base: Option<Revision>,
    pub current_revision: Option<Revision>,
    /// True when no intervening committed operation since `original_base`
    /// touched any target referenced by the proposal's commands.
    pub disjoint: bool,
    /// Intervening transactions (or standalone ops) whose targets overlap
    /// with at least one command in the proposal.
    pub conflicting_transactions: Vec<NodeId>,
    /// Live Before/After preview against the current revision, when the
    /// proposal's commands still validate cleanly against current state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Preview>,
    /// Why re-previewing against the current revision failed, if it could not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
}

fn refuse(because: &str) -> Refusal {
    Refusal {
        because: because.into(),
    }
}

/// `counter:actor`, the form the CLI and MCP take proposal ids in.
pub fn label(id: NodeId) -> String {
    format!("{}:{}", id.counter, id.actor)
}

/// Parse `counter:actor`.
pub fn parse_id(text: &str) -> Option<NodeId> {
    let (counter, actor) = text.split_once(':')?;
    Some(NodeId {
        counter: counter.parse().ok()?,
        actor: actor.parse().ok()?,
    })
}

/// Digest of the modeled changes a preview shows: what each block and cell
/// becomes, and where. Node ids are left out on purpose. A new block's id is
/// allocated from the operation counter, and queue operations advance that
/// counter, so a preview taken after proposing names different ids for the
/// same change. The changes themselves do not move.
fn preview_digest(preview: &Preview) -> [u8; 32] {
    let changes: Vec<serde_json::Value> = preview
        .diff
        .iter()
        .map(|change| match change {
            SemanticChange::PdfAnnotation { id, before, after } => serde_json::json!({
                "kind": "pdf_annotation",
                "id": before.as_ref().map(|_| id),
                "before": before,
                "after": after,
            }),
            SemanticChange::Block {
                section,
                before,
                after,
                before_index,
                after_index,
                ..
            } => serde_json::json!({
                "kind": "block",
                "section": section,
                "before": before,
                "after": after,
                "before_index": before_index,
                "after_index": after_index,
            }),
            SemanticChange::Cell {
                sheet,
                row,
                column,
                before,
                after,
            } => serde_json::json!({
                "kind": "cell",
                "sheet": sheet,
                "row": row,
                "column": column,
                "before": before,
                "after": after,
            }),
            SemanticChange::Style {
                sheet,
                scope,
                look,
                restore,
            } => serde_json::json!({
                "kind": "style",
                "sheet": sheet,
                "scope": scope,
                "look": look,
                "restore": restore,
            }),
        })
        .collect();
    let bytes = serde_json::to_vec(&changes).expect("changes are serializable");
    sha256::sha256(&bytes)
}
type Resolutions = BTreeMap<NodeId, Vec<(NodeId, u64, ProposalOutcome)>>;

fn resolutions(log: &OpLog) -> Resolutions {
    let mut out: Resolutions = BTreeMap::new();
    for op in log.ops() {
        if let Change::ProposalResolution { proposal, outcome } = &op.change {
            out.entry(*proposal)
                .or_default()
                .push((op.id, op.author, outcome.clone()));
        }
    }
    out
}

/// The proposal operation `id` names, if it is one.
fn proposal_op(log: &OpLog, id: NodeId) -> Option<&Op> {
    log.ops()
        .find(|op| op.id == id && matches!(op.change, Change::Proposal { .. }))
}

fn view_of(
    log: &OpLog,
    op: &Op,
    resolved: &Resolutions,
    current: Option<Revision>,
) -> Option<ProposalView> {
    let Change::Proposal {
        base,
        proposer_name,
        proposer_is_agent,
        commands,
        rationale,
        ..
    } = &op.change
    else {
        return None;
    };
    let recorded = resolved.get(&op.id).cloned().unwrap_or_default();
    // An accepted outcome outranks any other; otherwise the first recorded wins.
    let chosen = recorded
        .iter()
        .find(|(_, _, outcome)| matches!(outcome, ProposalOutcome::Accepted { .. }))
        .or_else(|| recorded.first());
    let (state, resolved_by, transaction, reason) = match chosen {
        None if *base == current
            || base.is_some_and(|token| {
                crate::compaction::folds_into_current(log, token, current)
            }) =>
        {
            (State::Pending, None, None, None)
        }
        None => (State::Stale, None, None, None),
        Some((_, by, ProposalOutcome::Accepted { transaction })) => {
            (State::Accepted, Some(*by), *transaction, None)
        }
        Some((_, by, ProposalOutcome::Rejected { reason })) => {
            (State::Rejected, Some(*by), None, Some(reason.clone()))
        }
        Some((_, by, ProposalOutcome::Withdrawn)) => (State::Withdrawn, Some(*by), None, None),
    };
    Some(ProposalView {
        id: op.id,
        proposer: op.author,
        proposer_name: proposer_name.clone(),
        proposer_is_agent: *proposer_is_agent,
        state,
        base_revision: *base,
        rationale: rationale.clone(),
        commands: commands.clone(),
        timestamp: op.timestamp,
        resolved_by,
        transaction,
        reason,
        conflict: recorded.len() > 1,
    })
}

/// Every proposal in the log, in operation order.
pub fn list(log: &OpLog) -> Vec<ProposalView> {
    let resolved = resolutions(log);
    let current = command::revision(log);
    log.ops()
        .filter_map(|op| view_of(log, op, &resolved, current))
        .collect()
}

/// The view of one proposal, if `id` names one.
pub fn get(log: &OpLog, id: NodeId) -> Option<ProposalView> {
    let op = proposal_op(log, id)?;
    view_of(log, op, &resolutions(log), command::revision(log))
}

/// Validate and preview a transaction without recording anything.
///
/// The proposer must be the actor the transaction names. `can_edit` is not
/// consulted: proposing is the one write a proposer-only actor may make.
pub fn propose(
    log: &mut OpLog,
    workbook: Option<&Workbook>,
    proposer: Actor,
    authority: EditAuthority,
    transaction: Transaction,
    rationale: &str,
) -> Result<ProposalReceipt, Refusal> {
    if authority.actor != transaction.actor || proposer.id != transaction.actor || proposer.id == 0
    {
        return Err(refuse(
            "the caller lacks authority to propose for this actor",
        ));
    }
    if transaction.idempotency_key.is_some() {
        return Err(refuse(
            "proposals do not take idempotency keys; withdraw a stale proposal and propose again",
        ));
    }
    if rationale.len() > MAX_TEXT_BYTES {
        return Err(refuse("the rationale is longer than 4096 bytes"));
    }
    if !command::revision_matches(log, transaction.base_revision) {
        return Err(refuse(
            "the document revision changed; refresh before proposing",
        ));
    }
    // Validation is the commit executor's own, run with editing authority so
    // that the same batch that would apply is the one that is checked.
    let preview = command::preview(
        log,
        workbook,
        proposer.clone(),
        EditAuthority {
            actor: proposer.id,
            can_edit: true,
        },
        transaction.clone(),
    )?;
    let base = command::revision(log);
    let id = log.push(
        proposer.id,
        transaction.timestamp,
        Change::Proposal {
            base,
            proposer_name: proposer.name.clone(),
            proposer_is_agent: proposer.is_agent,
            commands: transaction.commands.clone(),
            rationale: rationale.to_owned(),
            preview_digest: preview_digest(&preview),
        },
    );
    Ok(ProposalReceipt {
        id,
        base_revision: base,
        preview,
    })
}

/// Preview a stored proposal's commands against the **current** revision.
///
/// This is the re-preview for a stale proposal. It changes nothing; to act on
/// the result the proposer proposes again.
pub fn preview_stored(
    log: &OpLog,
    workbook: Option<&Workbook>,
    id: NodeId,
) -> Result<Preview, Refusal> {
    let view = get(log, id).ok_or_else(|| refuse("no proposal has that id"))?;
    let proposer = Actor {
        id: view.proposer,
        name: view.proposer_name.clone(),
        is_agent: view.proposer_is_agent,
    };
    let transaction = Transaction {
        idempotency_key: None,
        actor: view.proposer,
        base_revision: command::revision(log),
        coalesce: None,
        rationale: None,
        timestamp: 0,
        commands: view.commands,
    };
    command::preview(
        log,
        workbook,
        proposer,
        EditAuthority {
            actor: view.proposer,
            can_edit: true,
        },
        transaction,
    )
}

fn open_view(log: &OpLog, id: NodeId) -> Result<ProposalView, Refusal> {
    get(log, id).ok_or_else(|| refuse("no proposal has that id"))
}

/// Accept a pending proposal: apply its commands as one transaction by
/// `reviewer`, and record the acceptance.
///
/// Refused when the proposal is stale, already resolved, or when its preview no
/// longer matches the one recorded at proposal time. Nothing is applied on a
/// refusal.
pub fn accept(
    log: &mut OpLog,
    workbook: Option<&mut Workbook>,
    reviewer: Actor,
    authority: EditAuthority,
    id: NodeId,
    timestamp: u64,
) -> Result<Acceptance, Refusal> {
    let view = open_view(log, id)?;
    check_reviewer(&reviewer, authority, &view)?;
    if reviewer.is_agent && log.pdf_pages().is_some() {
        return Err(refuse(
            "a PDF annotation proposal requires a human reviewer",
        ));
    }
    match view.state {
        State::Pending => {}
        State::Stale => {
            return Err(refuse(&format!(
                "proposal {} is stale: the document moved on since it was previewed. Preview it against the current revision, then propose again, or withdraw it",
                label(id)
            )));
        }
        other => {
            return Err(refuse(&format!(
                "proposal {} is already {}",
                label(id),
                match other {
                    State::Accepted => "accepted",
                    State::Rejected => "rejected",
                    _ => "withdrawn",
                }
            )));
        }
    }
    let recorded = preview_digest(&preview_as_proposed(log, workbook.as_deref(), id)?);
    let expected = match proposal_op(log, id).map(|op| &op.change) {
        Some(Change::Proposal { preview_digest, .. }) => *preview_digest,
        _ => return Err(refuse("no proposal has that id")),
    };
    if recorded != expected {
        return Err(refuse(&format!(
            "proposal {} no longer previews the changes it was made with; withdraw it and propose again",
            label(id)
        )));
    }
    let transaction = Transaction {
        idempotency_key: None,
        actor: reviewer.id,
        base_revision: view.base_revision,
        coalesce: None,
        rationale: None,
        timestamp,
        commands: view.commands,
    };
    let mut staged = command::stage(
        log,
        workbook.as_deref(),
        reviewer.clone(),
        authority,
        transaction,
    )?;
    let transaction = staged.receipt.transaction;
    staged.log.push(
        reviewer.id,
        timestamp,
        Change::ProposalResolution {
            proposal: id,
            outcome: ProposalOutcome::Accepted { transaction },
        },
    );
    let changes = staged.commit(log, workbook);
    Ok(Acceptance {
        proposal: id,
        transaction,
        changes,
        accepted_commands: None,
    })
}

/// Apply a human-selected subset of commands from a pending proposal in one
/// atomic reviewer-attributed transaction. Refuses stale proposals, invalid
/// indices, or empty selections.
pub fn accept_subset(
    log: &mut OpLog,
    workbook: Option<&mut Workbook>,
    reviewer: Actor,
    authority: EditAuthority,
    id: NodeId,
    selected_commands: &[usize],
    timestamp: u64,
) -> Result<Acceptance, Refusal> {
    let view = open_view(log, id)?;
    check_reviewer(&reviewer, authority, &view)?;
    match view.state {
        State::Pending => {}
        State::Stale => {
            return Err(refuse(&format!(
                "proposal {} is stale: the document changed after it was proposed; preview and propose again",
                label(id)
            )));
        }
        other => {
            return Err(refuse(&format!(
                "proposal {} is already {}",
                label(id),
                match other {
                    State::Accepted => "accepted",
                    State::Rejected => "rejected",
                    _ => "withdrawn",
                }
            )));
        }
    }
    if selected_commands.is_empty() {
        return Err(refuse(
            "selective acceptance requires at least one command index",
        ));
    }
    let mut indices = std::collections::BTreeSet::new();
    for &idx in selected_commands {
        if idx >= view.commands.len() {
            return Err(refuse(&format!(
                "command index {idx} is out of bounds for proposal {} ({} command(s))",
                label(id),
                view.commands.len()
            )));
        }
        indices.insert(idx);
    }
    if indices.len() == view.commands.len() {
        return accept(log, workbook, reviewer, authority, id, timestamp);
    }

    let recorded = preview_digest(&preview_as_proposed(log, workbook.as_deref(), id)?);
    let expected = match proposal_op(log, id).map(|op| &op.change) {
        Some(Change::Proposal { preview_digest, .. }) => *preview_digest,
        _ => return Err(refuse("no proposal has that id")),
    };
    if recorded != expected {
        return Err(refuse(&format!(
            "proposal {} no longer previews the changes it was made with; withdraw it and propose again",
            label(id)
        )));
    }

    let chosen_indices: Vec<usize> = indices.into_iter().collect();
    let chosen: Vec<Command> = chosen_indices
        .iter()
        .map(|&idx| view.commands[idx].clone())
        .collect();
    let rationale = Some(format!(
        "Selective acceptance of proposal {} ({}/{} commands)",
        label(id),
        chosen.len(),
        view.commands.len()
    ));

    let transaction = Transaction {
        idempotency_key: None,
        actor: reviewer.id,
        base_revision: view.base_revision,
        coalesce: None,
        rationale,
        timestamp,
        commands: chosen,
    };
    let mut staged = command::stage(
        log,
        workbook.as_deref(),
        reviewer.clone(),
        authority,
        transaction,
    )?;
    let transaction = staged.receipt.transaction;
    staged.log.push(
        reviewer.id,
        timestamp,
        Change::ProposalResolution {
            proposal: id,
            outcome: ProposalOutcome::Accepted { transaction },
        },
    );
    let changes = staged.commit(log, workbook);
    Ok(Acceptance {
        proposal: id,
        transaction,
        changes,
        accepted_commands: Some(chosen_indices),
    })
}

/// Target bucket used to test whether intervening committed edits since a
/// proposal's original base overlap with the proposal's commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RebaseTarget {
    Block(NodeId),
    Cell(u32, u32, u32),
    Sheet(u32),
    PdfAnnotation(NodeId),
    Slide(u32),
    Notebook,
}

impl RebaseTarget {
    fn overlaps(self, other: Self) -> bool {
        match (self, other) {
            (Self::Block(a), Self::Block(b)) => a == b,
            (Self::Cell(s1, r1, c1), Self::Cell(s2, r2, c2)) => s1 == s2 && r1 == r2 && c1 == c2,
            (Self::Cell(s1, _, _), Self::Sheet(s2))
            | (Self::Sheet(s1), Self::Cell(s2, _, _))
            | (Self::Sheet(s1), Self::Sheet(s2)) => s1 == s2,
            (Self::PdfAnnotation(a), Self::PdfAnnotation(b)) => a == b,
            (Self::Slide(a), Self::Slide(b)) => a == b,
            (Self::Notebook, Self::Notebook) => true,
            _ => false,
        }
    }
}

fn command_rebase_target(command: &Command) -> Option<RebaseTarget> {
    match command {
        Command::InsertBlock {
            after: Some(id), ..
        } => Some(RebaseTarget::Block(*id)),
        Command::ReplaceBlock { target, .. }
        | Command::DeleteBlock { target }
        | Command::RestoreBlock { target }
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
        | Command::SetTableAttributes { target, .. } => Some(RebaseTarget::Block(*target)),
        Command::SetCell { sheet, cell } => Some(RebaseTarget::Cell(*sheet, cell.row, cell.column)),
        Command::ClearCell { sheet, row, column } => {
            Some(RebaseTarget::Cell(*sheet, *row, *column))
        }
        Command::SetStyle { sheet, .. }
        | Command::StructuralEdit { sheet, .. }
        | Command::MergeCells { sheet, .. }
        | Command::UnmergeCells { sheet, .. }
        | Command::RemoveSheet { sheet, .. }
        | Command::RenameSheet { sheet, .. }
        | Command::MoveSheet { sheet, .. }
        | Command::SetSheetHidden { sheet, .. }
        | Command::Resize { sheet, .. } => Some(RebaseTarget::Sheet(*sheet)),
        Command::AddSheet { index, .. } => Some(RebaseTarget::Sheet(index.unwrap_or(0))),
        Command::SetPdfAnnotation { id: Some(id), .. } | Command::RemovePdfAnnotation { id } => {
            Some(RebaseTarget::PdfAnnotation(*id))
        }
        Command::RemoveSlide { id }
        | Command::DuplicateSlide { id }
        | Command::MoveSlide { id, .. }
        | Command::SetSlideTitle { id, .. }
        | Command::SetSlideNotes { id, .. } => Some(RebaseTarget::Slide(*id)),
        Command::EditNotebook { .. } => Some(RebaseTarget::Notebook),
        _ => None,
    }
}

/// An edit to a list item touches its list, and one to a table row or cell its
/// table: proposal commands address them by position, so any such edit can
/// move what they name.
fn op_rebase_target(log: &OpLog, op: &Op) -> Option<RebaseTarget> {
    match &op.change {
        Change::Insert { left, .. } => left.map(RebaseTarget::Block),
        Change::InsertItem { parent, .. }
        | Change::InsertRow { parent, .. }
        | Change::InsertCell { parent, .. } => Some(RebaseTarget::Block(log.owning_block(*parent))),
        Change::Replace { target, .. } | Change::Delete { target } | Change::Restore { target } => {
            Some(RebaseTarget::Block(log.owning_block(*target)))
        }
        Change::SetCell { sheet, cell, .. } => {
            Some(RebaseTarget::Cell(*sheet, cell.row, cell.column))
        }
        Change::ClearCell { sheet, row, column } => Some(RebaseTarget::Cell(*sheet, *row, *column)),
        Change::Structure { sheet, .. }
        | Change::MergeCells { sheet, .. }
        | Change::SetStyle { sheet, .. } => Some(RebaseTarget::Sheet(*sheet)),
        Change::SheetStructure { edit, .. } => Some(RebaseTarget::Sheet(edit.history_position())),
        Change::NotebookStructure { .. } => Some(RebaseTarget::Notebook),
        Change::PdfAnnotation { id, .. } => Some(RebaseTarget::PdfAnnotation(*id)),
        Change::SlideStructure { edit } => Some(RebaseTarget::Slide(match edit {
            crate::slides::SlideEdit::Add { id, .. }
            | crate::slides::SlideEdit::Remove { id }
            | crate::slides::SlideEdit::Move { id, .. }
            | crate::slides::SlideEdit::SetTitle { id, .. }
            | crate::slides::SlideEdit::SetNotes { id, .. } => *id,
        })),
        _ => None,
    }
}

fn intervening_conflicts(
    log: &OpLog,
    original_base: Option<Revision>,
    commands: &[Command],
) -> Vec<NodeId> {
    let wanted: Vec<RebaseTarget> = commands.iter().filter_map(command_rebase_target).collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    let mut tx_for_op: BTreeMap<NodeId, NodeId> = BTreeMap::new();
    for op in log.ops() {
        if let Change::Transaction { entry } = &op.change {
            for &member in &entry.operations {
                tx_for_op.insert(member, op.id);
            }
        }
    }
    let mut past_base = original_base.is_none();
    let base_head = original_base.map(|rev| rev.head);
    let mut conflicts = Vec::new();
    for op in log.ops() {
        if !past_base {
            if Some(op.id) == base_head {
                past_base = true;
            }
            continue;
        }
        if op.change.is_outside_revision() {
            continue;
        }
        let Some(touched) = op_rebase_target(log, op) else {
            continue;
        };
        if wanted.iter().any(|w| w.overlaps(touched)) {
            let group = tx_for_op.get(&op.id).copied().unwrap_or(op.id);
            if !conflicts.contains(&group) {
                conflicts.push(group);
            }
        }
    }
    conflicts
}

/// Explicitly re-preview an open (typically stale) proposal against the
/// **current** document revision, reporting whether intervening edits touched
/// disjoint targets and returning a fresh Before/After diff without mutating
/// the document.
pub fn repreview_stale(
    log: &OpLog,
    workbook: Option<&Workbook>,
    id: NodeId,
) -> Result<RebaseCheck, Refusal> {
    let view = open_view(log, id)?;
    match view.state {
        State::Pending | State::Stale => {}
        other => {
            return Err(refuse(&format!(
                "proposal {} is already {}",
                label(id),
                match other {
                    State::Accepted => "accepted",
                    State::Rejected => "rejected",
                    _ => "withdrawn",
                }
            )));
        }
    }
    let current = command::revision(log);
    let conflicts = if view.state == State::Stale {
        intervening_conflicts(log, view.base_revision, &view.commands)
    } else {
        Vec::new()
    };
    let (preview, refusal) = match preview_stored(log, workbook, id) {
        Ok(preview) => (Some(preview), None),
        Err(err) => (None, Some(err.because)),
    };
    Ok(RebaseCheck {
        proposal: id,
        original_base: view.base_revision,
        current_revision: current,
        disjoint: conflicts.is_empty(),
        conflicting_transactions: conflicts,
        preview,
        refusal,
    })
}

/// Explicitly accept a stale proposal AFTER a human reviewer re-previewed it
/// against `expected_current_revision`. Never rebases silently: refuses unless
/// `expected_current_revision` matches the live document revision exactly.
#[allow(clippy::too_many_arguments)]
pub fn accept_repreviewed(
    log: &mut OpLog,
    workbook: Option<&mut Workbook>,
    reviewer: Actor,
    authority: EditAuthority,
    id: NodeId,
    expected_current_revision: Option<Revision>,
    selected_commands: Option<&[usize]>,
    timestamp: u64,
) -> Result<Acceptance, Refusal> {
    let view = open_view(log, id)?;
    check_reviewer(&reviewer, authority, &view)?;
    match view.state {
        State::Stale => {}
        State::Pending => {
            return match selected_commands {
                Some(indices) => {
                    accept_subset(log, workbook, reviewer, authority, id, indices, timestamp)
                }
                None => accept(log, workbook, reviewer, authority, id, timestamp),
            };
        }
        other => {
            return Err(refuse(&format!(
                "proposal {} is already {}",
                label(id),
                match other {
                    State::Accepted => "accepted",
                    State::Rejected => "rejected",
                    _ => "withdrawn",
                }
            )));
        }
    }
    if !command::revision_matches(log, expected_current_revision) {
        return Err(refuse(
            "the document revision changed after re-preview; re-preview again before accepting",
        ));
    }

    let (chosen, chosen_indices) = match selected_commands {
        None => (view.commands.clone(), None),
        Some(raw) => {
            if raw.is_empty() {
                return Err(refuse(
                    "selective acceptance requires at least one command index",
                ));
            }
            let mut set = std::collections::BTreeSet::new();
            for &idx in raw {
                if idx >= view.commands.len() {
                    return Err(refuse(&format!(
                        "command index {idx} is out of bounds for proposal {} ({} command(s))",
                        label(id),
                        view.commands.len()
                    )));
                }
                set.insert(idx);
            }
            let indices: Vec<usize> = set.into_iter().collect();
            let cmds: Vec<Command> = indices.iter().map(|&i| view.commands[i].clone()).collect();
            let subset_marker = if indices.len() == view.commands.len() {
                None
            } else {
                Some(indices)
            };
            (cmds, subset_marker)
        }
    };

    let rationale = Some(format!(
        "Human-rebased acceptance of stale proposal {}{}",
        label(id),
        chosen_indices.as_ref().map_or(String::new(), |idx| format!(
            " ({}/{} commands)",
            idx.len(),
            view.commands.len()
        ))
    ));
    let transaction = Transaction {
        idempotency_key: None,
        actor: reviewer.id,
        base_revision: expected_current_revision,
        coalesce: None,
        rationale,
        timestamp,
        commands: chosen,
    };
    let mut staged = command::stage(
        log,
        workbook.as_deref(),
        reviewer.clone(),
        authority,
        transaction,
    )?;
    let transaction = staged.receipt.transaction;
    staged.log.push(
        reviewer.id,
        timestamp,
        Change::ProposalResolution {
            proposal: id,
            outcome: ProposalOutcome::Accepted { transaction },
        },
    );
    let changes = staged.commit(log, workbook);
    Ok(Acceptance {
        proposal: id,
        transaction,
        changes,
        accepted_commands: chosen_indices,
    })
}

/// Propose a transaction while enforcing a [`crate::policy::WorkspacePolicy`].
pub fn propose_with_policy(
    log: &mut OpLog,
    workbook: Option<&Workbook>,
    proposer: Actor,
    authority: EditAuthority,
    transaction: Transaction,
    rationale: &str,
    policy: &crate::policy::WorkspacePolicy,
) -> Result<ProposalReceipt, Refusal> {
    policy.evaluate_transaction(&proposer, &transaction.commands, true, log)?;
    propose(log, workbook, proposer, authority, transaction, rationale)
}

/// Preview a stored proposal against its own base, as its proposer. The
/// recorded digest was taken this way, so this is what acceptance checks.
fn preview_as_proposed(
    log: &OpLog,
    workbook: Option<&Workbook>,
    id: NodeId,
) -> Result<Preview, Refusal> {
    let view = open_view(log, id)?;
    let proposer = Actor {
        id: view.proposer,
        name: view.proposer_name.clone(),
        is_agent: view.proposer_is_agent,
    };
    let transaction = Transaction {
        idempotency_key: None,
        actor: view.proposer,
        base_revision: view.base_revision,
        coalesce: None,
        rationale: None,
        timestamp: 0,
        commands: view.commands,
    };
    command::preview(
        log,
        workbook,
        proposer,
        EditAuthority {
            actor: view.proposer,
            can_edit: true,
        },
        transaction,
    )
}

fn check_reviewer(
    reviewer: &Actor,
    authority: EditAuthority,
    view: &ProposalView,
) -> Result<(), Refusal> {
    if authority.actor != reviewer.id {
        return Err(refuse(
            "the caller lacks authority to resolve this proposal",
        ));
    }
    if !authority.can_edit {
        return Err(refuse(
            "accepting or rejecting a proposal needs editing authority; the proposer may only withdraw it",
        ));
    }
    if reviewer.id == view.proposer {
        return Err(refuse(
            "a proposal cannot be accepted or rejected by its proposer; withdraw it instead",
        ));
    }
    Ok(())
}

fn record(
    log: &mut OpLog,
    actor: u64,
    id: NodeId,
    timestamp: u64,
    outcome: ProposalOutcome,
) -> NodeId {
    log.push(
        actor,
        timestamp,
        Change::ProposalResolution {
            proposal: id,
            outcome,
        },
    )
}

/// Reject a proposal that is still open, keeping `reason` in the log.
pub fn reject(
    log: &mut OpLog,
    reviewer: Actor,
    authority: EditAuthority,
    id: NodeId,
    reason: &str,
    timestamp: u64,
) -> Result<NodeId, Refusal> {
    let view = open_view(log, id)?;
    check_reviewer(&reviewer, authority, &view)?;
    require_open(&view, id)?;
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(refuse(
            "a rejection needs a reason, so the proposer can see why",
        ));
    }
    if reason.len() > MAX_TEXT_BYTES {
        return Err(refuse("the reason is longer than 4096 bytes"));
    }
    Ok(record(
        log,
        reviewer.id,
        id,
        timestamp,
        ProposalOutcome::Rejected {
            reason: reason.to_owned(),
        },
    ))
}

/// Withdraw an open proposal. Only its proposer may do so.
pub fn withdraw(
    log: &mut OpLog,
    proposer: Actor,
    authority: EditAuthority,
    id: NodeId,
    timestamp: u64,
) -> Result<NodeId, Refusal> {
    let view = open_view(log, id)?;
    if authority.actor != proposer.id || proposer.id != view.proposer {
        return Err(refuse("only the proposer can withdraw a proposal"));
    }
    require_open(&view, id)?;
    Ok(record(
        log,
        proposer.id,
        id,
        timestamp,
        ProposalOutcome::Withdrawn,
    ))
}

fn require_open(view: &ProposalView, id: NodeId) -> Result<(), Refusal> {
    match view.state {
        State::Pending | State::Stale => Ok(()),
        other => Err(refuse(&format!(
            "proposal {} is already {}",
            label(id),
            match other {
                State::Accepted => "accepted",
                State::Rejected => "rejected",
                _ => "withdrawn",
            }
        ))),
    }
}

/// A digest of the review queue alone, so a client can tell that the queue
/// changed while the revision token did not. See [`OpLog::queue_digest`].
pub fn queue_revision(log: &OpLog) -> [u8; 32] {
    log.queue_digest()
}
