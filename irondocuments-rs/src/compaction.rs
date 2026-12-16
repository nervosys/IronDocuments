// SPDX-License-Identifier: AGPL-3.0-or-later
//! History compaction: a long-lived document sheds old history without changing
//! what it says.
//!
//! The log grows with every edit, undo and proposal, and a document that is
//! edited for years carries all of it. Compaction writes a **new** native ADF
//! file in which:
//!
//! - the snapshot is the document's current content (prose sections), or the
//!   workbook as it stood at the cut (workbooks; see below);
//! - transactions older than the last `keep_last` are dropped from history, so
//!   they can no longer be undone or redone;
//! - every review-queue operation (proposals and their resolutions) is kept;
//! - every live node keeps its id, and so does every node a kept transaction
//!   touches, so a citation to a live block verifies after compaction;
//! - a compaction record (tag 16, [`crate::adf::oplog::CompactionRecord`]) keeps
//!   the token of the state compacted away, the cut, the import lineage that
//!   provenance positions resolve through, and the idempotency records of the
//!   dropped keyed transactions.
//!
//! # Retention policy
//!
//! `keep_last` counts transactions, undo and redo entries included. The default
//! is [`DEFAULT_KEEP_LAST`]. A typing unit (an undo unit, see
//! `TRANSACTION_PROTOCOL.md`) is never split: if any member of a unit that a
//! kept transaction belongs to would be dropped, the unit is kept whole. Undo of
//! a dropped transaction is refused with a message that says it was compacted.
//!
//! # Why prose and workbooks differ
//!
//! Prose node ids are the ids of insert operations, and an insert's position is
//! its anchor. So prose keeps an insert for every live node and every anchor
//! those nodes depend on, with the node's current content, under its original id
//! and anchor. Replays of a node's content pick the same winner as before. Replay
//! is a function of the operation set, so the same document comes back.
//!
//! Workbook edits are positional (a row insert moves the cells below it), so a
//! workbook cannot be folded to its current state while kept edits still refer
//! to the cells they moved. Its snapshot is the state at the cut, and every
//! operation at or after the cut is kept. Opening replays those operations onto
//! that snapshot, which is what the uncompacted file did from its original base.
//!
//! # Recovery check
//!
//! [`compact`] never returns bytes it has not checked. [`check`] reopens the
//! compacted bytes and proves equality with the source on: every live block's id
//! and content in every section; the workbook, layout included; search results
//! for words drawn from the document; `verify --node` for every live block; the
//! editor state other than revision and history; the history that survives,
//! which must be exactly the source history at or after the cut; and an undo
//! followed by a redo of the newest kept edit, which must restore the content.
//! A mismatch is an error, and the caller writes nothing.
//!
//! # What is lost
//!
//! - Undo and redo of transactions older than the cut.
//! - Revision tokens issued before the compaction (the token of the state just
//!   before it is refused by name; older tokens get the generic stale refusal).
//! - Intermediate states: a superseded edit's content and its position in history.
//! - Embeddings: the compacted file has a rebuilt term index. Its matrix keeps a
//!   row only for a chunk whose text is exactly the text of a chunk the source
//!   matrix embedded; every other chunk gets a zero row, found by term search
//!   only. The report says how many rows were carried.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};

use serde::Serialize;

use crate::PdfError;
use crate::adf::AdfDoc;
use crate::adf::index::selected_text_matches;
use crate::adf::oplog::{
    Change, CompactionRecord, Lineage, Op, OpLog, RetainedRetry, section_parent,
};
use crate::adf::provenance::Provenance;
use crate::adf::read::replay_workbook;
use crate::adf::write::AdfWriter;
use crate::adf::{AdfError, Profile};
use crate::command::{self, Revision};
use crate::doc::{Block, SemanticDoc, block_text_into};
use crate::editing::{Editor, USER_ACTOR};
use crate::history::{self, Action, Entry, Retry};
use crate::id::NodeId;
use crate::sheet::{Workbook, row_text};

/// The transactions kept when no policy is given.
pub const DEFAULT_KEEP_LAST: usize = 50;

/// The refusal for a revision token that named the state a compaction folded
/// away. A client holding it must read the document again.
pub const COMPACTED_TOKEN_REFUSAL: &str = "the document was compacted: the history before its retained transactions was folded into the snapshot, so this revision token no longer names a state of this file; refresh the document state and retry";

/// How much history to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// The newest transactions kept, undo and redo entries included.
    pub keep_last: usize,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            keep_last: DEFAULT_KEEP_LAST,
        }
    }
}

/// What the recovery check proved.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Verification {
    /// Prose sections compared (zero for a workbook).
    pub sections: usize,
    /// Live blocks compared across every section.
    pub live_blocks: usize,
    /// Whether the workbook, including layout, was compared.
    pub workbook_compared: bool,
    /// Sample search queries whose results were compared.
    pub search_queries: usize,
    /// Live blocks whose `verify --node` answer was compared.
    pub provenance_nodes_checked: usize,
    /// `passed`, or `skipped: ...` when no kept edit was in effect to test.
    pub undo_round_trip: String,
}

/// What a compaction did, or would do.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub changed: bool,
    pub profile: &'static str,
    pub keep_last: usize,
    pub transactions_before: usize,
    pub transactions_dropped: usize,
    pub transactions_kept: usize,
    pub operations_before: usize,
    pub operations_after: usize,
    pub operations_dropped: usize,
    /// Idempotency records carried into the compaction record.
    pub idempotency_records_retained: usize,
    pub bytes_before: usize,
    pub bytes_after: usize,
    /// The oldest kept operation, as `counter:actor`.
    pub cut: Option<String>,
    /// The revision token of the state before compaction.
    pub previous_revision: Option<Revision>,
    /// The revision token of the compacted file.
    pub revision: Option<Revision>,
    /// The ADF minor the compacted file is stamped with.
    pub minor: Option<u16>,
    pub notes: Vec<String>,
    /// Present once the recovery check has run.
    pub verification: Option<Verification>,
}

/// Compact `bytes` under `policy`. Returns the compacted file and its report.
///
/// When nothing would be dropped the input is returned unchanged, so compacting
/// twice with the same policy changes nothing. The bytes are returned only after
/// [`check`] has passed.
pub fn compact(bytes: &[u8], policy: Policy) -> Result<(Vec<u8>, Report), PdfError> {
    compact_with(bytes, policy, |_| {})
}

/// [`compact`], with a seam that may alter the compacted bytes before the
/// recovery check. Tests use it to prove that a damaged result is refused. It is
/// not for production callers.
#[doc(hidden)]
pub fn compact_with(
    bytes: &[u8],
    policy: Policy,
    tamper: impl FnOnce(&mut Vec<u8>),
) -> Result<(Vec<u8>, Report), PdfError> {
    if !AdfDoc::sniff(bytes) {
        return Err(PdfError::Unsupported(
            "compaction takes a native ADF file; convert the document to ADF first".into(),
        ));
    }
    let adf = AdfDoc::open(bytes)?;
    if adf.pdf_source()?.is_some() {
        return Err(PdfError::Unsupported(
            "compaction does not yet support PDF annotation overlays".into(),
        ));
    }
    let profile = adf.profile();
    let profile_name = match profile {
        Profile::Document => "document",
        Profile::Spreadsheet => "spreadsheet",
        Profile::Other(_) => {
            return Err(PdfError::Unsupported(
                "this ADF file holds a profile this build does not compact".into(),
            ));
        }
    };
    let log = adf.oplog()?;
    let previous = command::revision(&log);
    let mut report = Report {
        changed: false,
        profile: profile_name,
        keep_last: policy.keep_last,
        transactions_before: 0,
        transactions_dropped: 0,
        transactions_kept: 0,
        operations_before: log.len(),
        operations_after: log.len(),
        operations_dropped: 0,
        idempotency_records_retained: 0,
        bytes_before: bytes.len(),
        bytes_after: bytes.len(),
        cut: None,
        previous_revision: previous,
        revision: previous,
        minor: None,
        notes: Vec::new(),
        verification: None,
    };

    let by_id: HashMap<NodeId, &Op> = log.ops().map(|op| (op.id, op)).collect();
    let transactions: Vec<(NodeId, &Entry)> = log
        .ops()
        .filter_map(|op| match &op.change {
            Change::Transaction { entry } => Some((op.id, entry)),
            _ => None,
        })
        .collect();
    report.transactions_before = transactions.len();
    if transactions.len() <= policy.keep_last {
        report.transactions_kept = transactions.len();
        report.notes.push(format!(
            "nothing to compact: the history holds {} transactions, at most --keep-last {}",
            transactions.len(),
            policy.keep_last
        ));
        return Ok((bytes.to_vec(), report));
    }

    // The first kept transaction, then widened so no typing unit is split.
    let mut first_kept = transactions.len() - policy.keep_last;
    loop {
        let units: HashSet<NodeId> = transactions[first_kept..]
            .iter()
            .filter_map(|(_, entry)| entry.coalesce.as_ref().map(|group| group.unit))
            .collect();
        match transactions[..first_kept].iter().position(|(_, entry)| {
            entry
                .coalesce
                .as_ref()
                .is_some_and(|g| units.contains(&g.unit))
        }) {
            Some(index) => first_kept = index,
            None => break,
        }
    }
    let kept_transactions: HashSet<NodeId> = transactions[first_kept..]
        .iter()
        .map(|(id, _)| *id)
        .collect();
    report.transactions_kept = kept_transactions.len();
    report.transactions_dropped = first_kept;
    if first_kept == 0 {
        report
            .notes
            .push("nothing to compact: every transaction is kept by its typing unit".into());
        return Ok((bytes.to_vec(), report));
    }

    // The cut: the oldest operation a kept transaction owns. Nothing older is
    // needed by a kept transaction.
    let cut = if kept_transactions.is_empty() {
        NodeId {
            counter: log.next_counter(),
            actor: 0,
        }
    } else {
        transactions[first_kept..]
            .iter()
            .flat_map(|(id, entry)| entry.operations.iter().copied().chain(std::iter::once(*id)))
            .min()
            .expect("a kept transaction has an id")
    };
    report.cut = Some(format!("{}:{}", cut.counter, cut.actor));

    // Idempotency records of the dropped keyed transactions.
    let retries: Vec<RetainedRetry> = transactions[..first_kept]
        .iter()
        .filter_map(|(id, entry)| {
            let retry: &Retry = entry.retry.as_deref()?;
            Some(RetainedRetry {
                transaction: *id,
                author: by_id.get(id).map_or(0, |op| op.author),
                retry: retry.clone(),
            })
        })
        .collect();
    report.idempotency_records_retained = retries.len();

    if log
        .ops()
        .any(|op| matches!(op.change, Change::NotebookStructure { .. }))
    {
        return Err(PdfError::Unsupported(
            "compacting a notebook with section or page edits would change its stable identities"
                .into(),
        ));
    }
    let keep = kept_operations(&log, &by_id, cut, &kept_transactions, profile);
    let winning = if profile == Profile::Document {
        log.winning_blocks()
    } else {
        HashMap::new()
    };
    let mut kept = OpLog::new();
    for actor in log.actors() {
        kept.register_actor(actor.clone());
    }
    for op in log.ops() {
        if !keep.contains(&op.id) {
            continue;
        }
        let mut op = op.clone();
        // A surviving insert carries the node's current content, so the
        // replay's winner is the content the document has now.
        if let Change::Insert { parent, left, .. } = op.change
            && profile == Profile::Document
            && let Some(block) = winning.get(&op.id).cloned()
        {
            op.change = Change::Insert {
                parent,
                left,
                block,
            };
        }
        kept.apply(op);
    }
    report.operations_after = kept.len();
    report.operations_dropped = log.len() - kept.len();

    let record = CompactionRecord {
        previous,
        previous_legacy: previous.map(|_| crate::adf::sha256::sha256(&log.encode_without_queue())),
        cut,
        dropped_transactions: first_kept as u64,
        dropped_operations: report.operations_dropped as u64,
        source_sha256: crate::adf::sha256::sha256(bytes),
        lineage: lineage_of(&adf, &log)?,
        retries,
        folded_deleted: {
            let mut folded: Vec<NodeId> = log
                .deleted()
                .into_iter()
                .filter(|id| !keep.contains(id))
                .collect();
            folded.sort();
            folded
        },
    };
    let record_id = NodeId {
        counter: log.next_counter(),
        actor: USER_ACTOR,
    };
    kept.apply(Op {
        id: record_id,
        author: USER_ACTOR,
        timestamp: 0,
        change: Change::Compaction {
            record: Box::new(record),
        },
    });
    let mut out = build(&adf, kept.clone(), profile, cut, &log, None)?;
    if adf.embeddings().is_some() {
        match carried_embeddings(&adf, &out)? {
            Some((dim, rows, carried)) => {
                let total = rows.len();
                out = build(&adf, kept, profile, cut, &log, Some((dim, rows)))?;
                report.notes.push(format!(
                    "embeddings carried for {carried} of {total} retrieval chunks whose text is unchanged; the others have a zero row and are found by term search only"
                ));
            }
            None => report.notes.push(
                "embeddings are not carried: no chunk of the compacted file has the text of one the matrix embedded"
                    .into(),
            ),
        }
    }
    tamper(&mut out);
    let verification = check(bytes, &out)?;

    let compacted = AdfDoc::open(&out)?;
    report.changed = true;
    report.bytes_after = out.len();
    report.revision = command::revision(&compacted.oplog()?);
    report.minor = Some(compacted.header().version_minor);
    report.verification = Some(verification);
    Ok((out, report))
}

/// The operations a compaction keeps.
///
/// Prose: every insert of a live node, of a node a kept operation names, or of an
/// anchor one of those depends on; the last delete or restore of each such node;
/// and every operation at or after the cut. Workbook: every operation at or after
/// the cut. Both: every review-queue operation, every earlier compaction record,
/// and every kept transaction.
fn kept_operations(
    log: &OpLog,
    by_id: &HashMap<NodeId, &Op>,
    cut: NodeId,
    kept_transactions: &HashSet<NodeId>,
    profile: Profile,
) -> HashSet<NodeId> {
    let mut nodes: BTreeSet<NodeId> = BTreeSet::new();
    if profile == Profile::Document {
        for op in log.ops().filter(|op| op.id >= cut) {
            match &op.change {
                Change::Insert { .. } => {
                    nodes.insert(op.id);
                }
                Change::Replace { target, .. }
                | Change::Delete { target }
                | Change::Restore { target } => {
                    nodes.insert(*target);
                }
                _ => {}
            }
        }
        for (_, live) in log.sections_with_ids() {
            nodes.extend(live.into_iter().map(|(id, _)| id));
        }
        let mut work: Vec<NodeId> = nodes.iter().copied().collect();
        while let Some(node) = work.pop() {
            if let Some(op) = by_id.get(&node)
                && let Change::Insert {
                    left: Some(anchor), ..
                } = &op.change
                && nodes.insert(*anchor)
            {
                work.push(*anchor);
            }
        }
    }

    // The last delete or restore of each node, whatever its age: it decides
    // whether the node is live.
    let mut last_state: HashMap<NodeId, NodeId> = HashMap::new();
    for op in log.ops() {
        if let Change::Delete { target } | Change::Restore { target } = &op.change {
            last_state.insert(*target, op.id);
        }
    }

    // List items and table rows and cells are kept whole, whatever their age:
    // a child's insert, and every replace, delete and restore of it. Its insert is what names it, and folding
    // its content would change the bytes that let two replicas' promotions of the
    // same list name the same items.
    let items: HashSet<NodeId> = log
        .ops()
        .filter(|op| log.is_child(op.id))
        .map(|op| op.id)
        .collect();
    let mut keep = HashSet::new();
    for op in log.ops() {
        let kept_here = match &op.change {
            Change::Insert { .. } => nodes.contains(&op.id),
            Change::InsertItem { .. } | Change::InsertRow { .. } | Change::InsertCell { .. } => true,
            Change::Replace { target, .. } | Change::Delete { target } | Change::Restore { target }
                if items.contains(target) =>
            {
                true
            }
            Change::Delete { target } | Change::Restore { target } => {
                op.id >= cut
                    || (nodes.contains(target) && last_state.get(target) == Some(&op.id))
            }
            Change::Transaction { .. } => kept_transactions.contains(&op.id),
            Change::Proposal { .. }
            | Change::ProposalResolution { .. }
            | Change::Comment { .. }
            | Change::Compaction { .. }
            // The style base marker names the styles chunks of the file it sits
            // in. It is kept whatever its age, and `build` rewrites it from the
            // folded styles, so a compacted styled file still opens.
            | Change::StyleBase { .. } => true,
            _ => op.id >= cut,
        };
        if kept_here {
            keep.insert(op.id);
        }
    }
    keep
}

/// The import lineage a compaction records. The first compaction derives it from
/// the source's first `count` inserts per section, where `count` is the import
/// snapshot's block count. Later compactions carry the first record's lineage.
fn lineage_of(adf: &AdfDoc<'_>, log: &OpLog) -> Result<Vec<Lineage>, PdfError> {
    if let Some(first) = log.compactions().next() {
        return Ok(first.lineage.clone());
    }
    if adf.profile() != Profile::Document {
        return Ok(Vec::new());
    }
    let mut lineage = Vec::new();
    for section in 0..adf.section_count() as u32 {
        let count = adf.section(section)?.blocks.len();
        let parent = section_parent(section);
        let nodes: Vec<NodeId> = log
            .ops()
            .filter_map(|op| match &op.change {
                Change::Insert { parent: under, .. } if *under == parent => Some(op.id),
                _ => None,
            })
            .take(count)
            .collect();
        lineage.push(Lineage { section, nodes });
    }
    Ok(lineage)
}

/// Write the compacted file: the snapshot, the provenance table with its sources
/// re-interned, the document identity, and the kept log.
fn build(
    adf: &AdfDoc<'_>,
    kept: OpLog,
    profile: Profile,
    cut: NodeId,
    source_log: &OpLog,
    embeddings: Option<(usize, Vec<Vec<f32>>)>,
) -> Result<Vec<u8>, PdfError> {
    let meta = adf.meta()?;
    let heap = adf.strings()?;
    let mut writer = AdfWriter::new()
        .with_doc_id(adf.header().doc_id)
        .with_oplog(kept.clone());
    if let Some((dim, rows)) = embeddings {
        writer = writer.with_embeddings(dim, rows);
    }
    for row in adf.provenance().iter() {
        let mut row: Provenance = row;
        if !row.is_authored() {
            let text = heap
                .get(row.source)
                .ok_or(AdfError::Malformed("provenance names a missing source"))?;
            row.source = writer.intern_source(text);
        }
        writer.add_provenance(row);
    }

    let bytes = match profile {
        Profile::Spreadsheet => {
            let mut prefix = OpLog::new();
            for op in source_log.ops().filter(|op| op.id < cut) {
                prefix.apply(op.clone());
            }
            let state = replay_workbook(adf.base_workbook()?, &prefix)?;
            let metadata = SemanticDoc {
                title: meta.title,
                author: meta.author,
                subject: meta.subject,
                creator: meta.creator,
                created: meta.created,
                modified: meta.modified,
                ..SemanticDoc::default()
            };
            writer.write_workbook(&state, &metadata, &meta.source_format)
        }
        _ => {
            let mut semantic = adf.to_semantic()?;
            let live: HashMap<u32, Vec<Block>> = kept
                .sections_with_ids()
                .into_iter()
                .map(|(section, blocks)| (section, blocks.into_iter().map(|(_, b)| b).collect()))
                .collect();
            for (index, section) in semantic.sections.iter_mut().enumerate() {
                section.blocks = live.get(&(index as u32)).cloned().unwrap_or_default();
            }
            writer.write(&semantic, &meta.source_format)
        }
    };
    Ok(bytes)
}

/// An embedding matrix for a compacted file: `(dim, rows, carried)`, where
/// `carried` counts the rows copied from the source rather than zeroed.
type CarriedMatrix = (usize, Vec<Vec<f32>>, usize);

/// The embedding rows a compacted file can keep.
///
/// The matrix has one row per retrieval chunk, and compaction rebuilds the
/// chunks from the current content, so rows cannot be copied by position: an
/// insert above a chunk would hand its vector to other text. A row is carried
/// only when a new chunk's text is exactly the text of an old chunk, because
/// then the vector still describes it. Every other chunk gets a zero row, which
/// never wins a similarity search. `None` when nothing matches.
fn carried_embeddings(
    source: &AdfDoc<'_>,
    rebuilt: &[u8],
) -> Result<Option<CarriedMatrix>, PdfError> {
    let Some(matrix) = source.embeddings() else {
        return Ok(None);
    };
    let old_heap = source.strings()?;
    let mut by_text: HashMap<&str, usize> = HashMap::new();
    for (index, chunk) in source.retrieval_chunks()?.iter().enumerate() {
        if let Some(text) = old_heap.get(chunk.text) {
            by_text.entry(text).or_insert(index);
        }
    }
    let new = AdfDoc::open(rebuilt)?;
    let new_heap = new.strings()?;
    let mut carried = 0;
    let rows: Vec<Vec<f32>> = new
        .retrieval_chunks()?
        .iter()
        .map(|chunk| {
            let row = new_heap
                .get(chunk.text)
                .and_then(|text| by_text.get(text))
                .and_then(|index| matrix.row(*index));
            match row {
                Some(values) => {
                    carried += 1;
                    values.collect()
                }
                None => vec![0.0; matrix.dim()],
            }
        })
        .collect();
    Ok((carried > 0).then_some((matrix.dim(), rows, carried)))
}

/// The recovery check. Reopens `compacted` and proves it says what `source`
/// says, as listed in the module documentation. Errors name the first mismatch.
pub fn check(source: &[u8], compacted: &[u8]) -> Result<Verification, PdfError> {
    let fail = |what: String| {
        PdfError::Malformed(format!(
            "compaction recovery check failed: {what}; nothing was written"
        ))
    };
    crate::adf::verify(compacted)
        .map_err(|error| fail(format!("the compacted file does not verify ({error})")))?;

    let before = AdfDoc::open(source)?;
    let after = AdfDoc::open(compacted)?;
    if before.profile() != after.profile() {
        return Err(fail("the profile changed".into()));
    }
    let log_before = before.oplog()?;
    let log_after = after.oplog()?;

    // Live blocks, id and content, in every section.
    let mut live_blocks = 0;
    let sections_before = log_before.sections_with_ids();
    let sections_after: HashMap<u32, Vec<(NodeId, Block)>> =
        log_after.sections_with_ids().into_iter().collect();
    let mut sections = 0;
    for (section, blocks) in &sections_before {
        let other = sections_after.get(section).cloned().unwrap_or_default();
        let a = serde_json::to_string(blocks).map_err(|e| fail(e.to_string()))?;
        let b = serde_json::to_string(&other).map_err(|e| fail(e.to_string()))?;
        if a != b {
            return Err(fail(format!(
                "section {section} differs in its live blocks"
            )));
        }
        live_blocks += blocks.len();
        sections += 1;
    }
    for (section, blocks) in &sections_after {
        if !blocks.is_empty() && !sections_before.iter().any(|(s, _)| s == section) {
            return Err(fail(format!("section {section} gained blocks")));
        }
    }

    // Reopen both sides through the editor. Its workbook and semantic view
    // also supply the content and search checks.
    let editor_before = Editor::open(source, None)?;
    let mut editor_after = Editor::open(compacted, None)?;
    let workbook_compared = before.profile() == Profile::Spreadsheet;
    let workbook_before = editor_before.state_workbook();
    let workbook_after = editor_after.state_workbook();
    if workbook_compared {
        let (Some(book_before), Some(book_after)) = (workbook_before, workbook_after) else {
            // The editor treats workbook decoding as optional. Report the
            // underlying decode error when this check requires a workbook.
            before.workbook()?;
            after.workbook()?;
            return Err(fail("the workbook is missing from editor state".into()));
        };
        // Equal typed workbooks need no JSON trees. Use the serialized view
        // on a mismatch (for example, when both workbooks hold NaN).
        if book_before != book_after {
            let a = serde_json::to_value(book_before).map_err(|e| fail(e.to_string()))?;
            let b = serde_json::to_value(book_after).map_err(|e| fail(e.to_string()))?;
            if a != b {
                return Err(fail(
                    "the workbook differs, layout or merges included".into(),
                ));
            }
        }
        // The JSON form leaves styles out, so they are compared by digest: the
        // table, every sheet's runs and every cell's look.
        if crate::adf::styles::workbook_digest(book_before)
            != crate::adf::styles::workbook_digest(book_after)
        {
            return Err(fail("the cell styles differ".into()));
        }
    }

    // Search, for words drawn from the document itself.
    let semantic = match editor_before.semantic() {
        Some(semantic) => Cow::Borrowed(semantic),
        None => Cow::Owned(before.to_semantic()?),
    };
    let mut queries: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    'words: for section in &semantic.sections {
        for block in &section.blocks {
            let mut text = String::new();
            block_text_into(block, &mut text);
            for word in text.split(|c: char| !c.is_alphanumeric()) {
                let word = word.to_lowercase();
                if word.chars().count() >= 4 && seen.insert(word.clone()) {
                    queries.push(word);
                    if queries.len() == 8 {
                        break 'words;
                    }
                }
            }
        }
    }
    if !queries.is_empty() {
        let hits_before = search_texts(&before, workbook_before, Some(&semantic), &queries)?;
        let hits_after = search_texts(&after, workbook_after, editor_after.semantic(), &queries)?;
        for ((query, before), after) in queries.iter().zip(hits_before).zip(hits_after) {
            if before != after {
                return Err(fail(format!("search for {query:?} differs")));
            }
        }
    }

    // verify --node for every live prose block.
    let mut provenance_nodes_checked = 0;
    if !workbook_compared {
        // Each side is opened and verified once; its answers are those of
        // `verify_node`, which opens the file for every block.
        let mut verify_before = crate::agent_ops::NodeVerifier::open(source)?;
        let mut verify_after = crate::agent_ops::NodeVerifier::open(compacted)?;
        for (_, blocks) in &sections_before {
            for (id, block) in blocks {
                let mut text = String::new();
                block_text_into(block, &mut text);
                let text = text.trim();
                let a = verify_before.verify(text, *id)?;
                let b = verify_after.verify(text, *id)?;
                if a != b {
                    return Err(fail(format!(
                        "verify --node for {}:{} differs: {a} against {b}",
                        id.counter, id.actor
                    )));
                }
                provenance_nodes_checked += 1;
            }
        }
    }

    // Editor state other than revision and history, and the surviving history.
    let state_before = editor_before.state_without_workbook();
    let state_after = editor_after.state_without_workbook();
    let mut differing = differing_keys(&state_before, &state_after);
    if !same_editor_workbook(&editor_before, &editor_after) {
        differing.push("workbook".into());
    }
    if !differing.is_empty() {
        return Err(fail(format!(
            "the editor state differs apart from revision and history ({differing:?})"
        )));
    }
    let cut = log_after.compaction_cut();
    let expected_history: Vec<_> = history::items(&log_before)
        .into_iter()
        .filter(|item| cut.is_none_or(|cut| item.id >= cut))
        .collect();
    let surviving_history = history::items(&log_after);
    if serde_json::to_value(&expected_history).ok() != serde_json::to_value(&surviving_history).ok()
    {
        return Err(fail(
            "the surviving history is not the source history at or after the cut".into(),
        ));
    }

    // Undo, then redo, the newest kept edit in effect.
    let undo_round_trip = match surviving_history
        .into_iter()
        .filter(|item| item.action == Action::Edit && item.active)
        .max_by_key(|item| item.id)
    {
        None => "skipped: no kept edit is in effect".to_string(),
        Some(item) => {
            let transaction =
                serde_json::json!({"counter": item.id.counter, "actor": item.id.actor});
            let undo = serde_json::json!({
                "base_revision": state_after["revision"],
                "commands": [{"command": "undo", "transaction": transaction}]
            });
            run_history(&mut editor_after, &undo, "undo")?;
            let redo = serde_json::json!({
                "base_revision": editor_after.revision(),
                "commands": [{"command": "redo", "transaction": transaction}]
            });
            run_history(&mut editor_after, &redo, "redo")?;
            let redone = editor_after.state_without_workbook();
            if state_after["blocks"] != redone["blocks"]
                || state_after["sections"] != redone["sections"]
                || !same_editor_workbook(&editor_before, &editor_after)
            {
                return Err(fail(
                    "undo then redo of the newest kept edit changed the content".into(),
                ));
            }
            "passed".to_string()
        }
    };

    Ok(Verification {
        sections,
        live_blocks,
        workbook_compared,
        search_queries: queries.len(),
        provenance_nodes_checked,
        undo_round_trip,
    })
}

/// Read the current index, or reconstruct its answers for stale content.
fn search_texts<'a>(
    doc: &'a AdfDoc<'_>,
    workbook: Option<&Workbook>,
    semantic: Option<&SemanticDoc>,
    queries: &[String],
) -> Result<Vec<Vec<Cow<'a, str>>>, AdfError> {
    if doc.index_matches_content()? {
        return Ok(doc
            .stored_search_texts(queries)?
            .into_iter()
            .map(|hits| hits.into_iter().map(Cow::Borrowed).collect())
            .collect());
    }
    if let Some(workbook) = workbook {
        // The ADF writer indexes the text of every used row. Only postings for
        // these queries can affect the comparison.
        let texts = workbook
            .sheets
            .iter()
            .flat_map(|sheet| sheet.rows().map(|(_, cells)| row_text(cells)));
        return Ok(selected_text_matches(texts, queries)
            .into_iter()
            .map(|hits| hits.into_iter().map(Cow::Owned).collect())
            .collect());
    }

    let semantic = match semantic {
        Some(semantic) => Cow::Borrowed(semantic),
        None => Cow::Owned(doc.to_semantic()?),
    };
    let rebuilt = doc.rebuilt_index_file(&semantic, None);
    Ok(AdfDoc::open(&rebuilt)?
        .stored_search_texts(queries)?
        .into_iter()
        .map(|hits| {
            hits.into_iter()
                .map(|text| Cow::Owned(text.to_owned()))
                .collect()
        })
        .collect())
}

/// The keys, other than revision and history, whose values differ between two
/// editor states. The workbook is checked separately.
fn differing_keys(before: &serde_json::Value, after: &serde_json::Value) -> Vec<String> {
    let skipped = |key: &str| key == "revision" || key == "history";
    let (Some(a), Some(b)) = (before.as_object(), after.as_object()) else {
        return vec!["(the state is not an object)".into()];
    };
    let keys: BTreeSet<&String> = a
        .keys()
        .chain(b.keys())
        .filter(|key| !skipped(key))
        .collect();
    keys.into_iter()
        .filter(|key| a.get(*key) != b.get(*key))
        .cloned()
        .collect()
}

/// The workbook part of editor state, including resolved cell and run styles.
/// Typed equality avoids rendering every cell to JSON on the common path.
fn same_editor_workbook(before: &Editor, after: &Editor) -> bool {
    match (before.state_workbook(), after.state_workbook()) {
        (Some(before), Some(after)) => {
            before == after
                || crate::cell_style::workbook_json(before)
                    == crate::cell_style::workbook_json(after)
        }
        (None, None) => true,
        _ => false,
    }
}

/// Apply a history command to `editor` as the user, refusing with its reason.
fn run_history(editor: &mut Editor, value: &serde_json::Value, what: &str) -> Result<(), PdfError> {
    let request = crate::editing::request(value, USER_ACTOR, 0)
        .map_err(|refusal| PdfError::Malformed(format!("{what} request: {}", refusal.because)))?;
    let authority = command::EditAuthority {
        actor: USER_ACTOR,
        can_edit: true,
    };
    let user = crate::adf::oplog::Actor {
        id: USER_ACTOR,
        name: "user".into(),
        is_agent: false,
    };
    editor
        .execute(user, authority, request)
        .map(|_| ())
        .map_err(|refusal| {
            PdfError::Malformed(format!(
                "compaction recovery check: {what} of the newest kept edit was refused: {}",
                refusal.because
            ))
        })
}

/// The compaction record's import lineage for `section`, when the log has been
/// compacted. Provenance positions resolve through it. `None` for a log that was
/// never compacted, which resolves through its inserts as it always has.
pub fn lineage_for(log: &OpLog, section: u32) -> Option<Vec<NodeId>> {
    let first = log.compactions().next()?;
    Some(
        first
            .lineage
            .iter()
            .find(|lineage| lineage.section == section)
            .map(|lineage| lineage.nodes.clone())
            .unwrap_or_default(),
    )
}

/// The idempotency records of dropped keyed transactions that match `key` for
/// `actor`, each with the transaction it named.
pub fn retained_retries<'a>(
    log: &'a OpLog,
    actor: u64,
    key: &'a str,
) -> impl Iterator<Item = (NodeId, &'a Retry)> + 'a {
    log.compactions().flat_map(move |record| {
        record
            .retries
            .iter()
            .filter(move |kept| kept.author == actor && kept.retry.key == key)
            .map(|kept| (kept.transaction, &kept.retry))
    })
}

/// The refusal for a transaction id that names no history entry because a
/// compaction dropped it. `None` when the id is not below the compaction cut.
pub fn compacted_message(log: &OpLog, transaction: NodeId) -> Option<String> {
    let cut = log.compaction_cut()?;
    (transaction < cut).then(|| {
        format!(
            "transaction {}:{} was compacted: its history was folded into the snapshot and dropped, so it can no longer be undone or redone; refresh the document state",
            transaction.counter, transaction.actor
        )
    })
}

/// Whether `token` is exactly the revision a compaction folded away.
pub fn token_was_compacted(log: &OpLog, token: Revision) -> bool {
    log.compactions().any(|record| match record.previous {
        Some(previous) if previous.head == token.head => match token.schema {
            command::REVISION_SCHEMA => previous.fingerprint == token.fingerprint,
            command::LEGACY_REVISION_SCHEMA => record.previous_legacy == Some(token.fingerprint),
            _ => false,
        },
        _ => false,
    })
}

/// Whether a proposal made against `base` still previews the current content.
///
/// A compaction changes the revision but no content. A proposal made at the
/// state a compaction folded is therefore still pending while no content has been
/// committed since, however many compactions came after it. Any later commit makes the proposal stale, as it
/// would have been without the compaction.
pub fn folds_into_current(log: &OpLog, base: Revision, current: Option<Revision>) -> bool {
    if current.is_none() || base.schema != command::REVISION_SCHEMA {
        return false;
    }
    // The last compaction that folded `base`. Every content operation after it
    // must be another compaction: no edit has reached the content since.
    let mut folded_at = None;
    for op in log.ops() {
        if let Change::Compaction { record } = &op.change
            && record
                .previous
                .is_some_and(|p| p.head == base.head && p.fingerprint == base.fingerprint)
        {
            folded_at = Some(op.id);
        }
    }
    let Some(folded_at) = folded_at else {
        return false;
    };
    log.ops()
        .filter(|op| op.id > folded_at && !op.change.is_queue())
        .all(|op| matches!(op.change, Change::Compaction { .. }))
}
