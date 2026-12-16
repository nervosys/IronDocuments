// SPDX-License-Identifier: AGPL-3.0-or-later
//! Headless editing lifecycle shared by file-based clients and the reader.
use std::collections::{BTreeSet, HashMap};

use crate::{
    PdfError,
    adf::{
        AdfDoc,
        oplog::{Actor, Change, OpLog},
    },
    command::{self, ChangeSet, Command, EditAuthority, Preview, Refusal, Transaction},
    doc::{Block, SemanticDoc},
    document::Document,
    history::{self, Touch},
    id::NodeId,
    proposal::{self, Acceptance, ProposalReceipt, ProposalView},
    sheet::Workbook,
};

pub const USER_ACTOR: u64 = 1;
pub const AGENT_ACTOR: u64 = 2;

pub fn agent() -> Actor {
    Actor {
        id: AGENT_ACTOR,
        name: "agent".into(),
        is_agent: true,
    }
}

/// Deterministic import history makes node IDs and revision tokens agree
/// across clients. Corrupt native history must be reported, not discarded.
pub fn load_log(bytes: &[u8], document: &Document) -> Result<OpLog, PdfError> {
    let adf = if AdfDoc::sniff(bytes) {
        Some(AdfDoc::open(bytes)?)
    } else {
        None
    };
    let mut log = match &adf {
        Some(adf) => adf.oplog()?,
        None => OpLog::new(),
    };
    // Only a prose document has sections of blocks; a workbook's sections are
    // its sheets, and its edits are typed cells.
    let prose = adf
        .as_ref()
        .is_none_or(|adf| adf.profile() == crate::adf::Profile::Document);
    // A workbook is edited through typed cells, never through its rendered
    // table, so seeding the log with that table only costs memory: it is cloned
    // and re-encoded on every edit (20 ms per cell edit at 10k cells).
    // A styled workbook's log holds the style base marker and nothing else until
    // its first edit, so it is still a fresh workbook.
    let is_workbook = log.holds_only_style_base()
        && crate::agent_ops::workbook_of(document.data(), document).is_ok();
    // Read once, and only when something needs it: a reopened workbook never
    // does, and for a format without a parsed model this is a typesetting pass.
    let needs_semantic = !is_workbook && (log.is_empty() || prose);
    let semantic = needs_semantic.then(|| document.semantic_view());
    if log.is_empty()
        && let Some(semantic) = &semantic
    {
        // Every prose section is seeded, each under its own parent. A single
        // section seeds exactly as it always did.
        log = crate::adf::oplog::from_sections(
            semantic
                .sections
                .iter()
                .map(|section| section.blocks.as_slice()),
            USER_ACTOR,
            0,
        );
        log.register_actor(Actor {
            id: USER_ACTOR,
            name: "user".into(),
            is_agent: false,
        });
    }
    if is_workbook {
        log.register_actor(Actor {
            id: USER_ACTOR,
            name: "user".into(),
            is_agent: false,
        });
    }
    // The editor must replay over the raw notebook hierarchy. Document::open
    // has already applied the log to its semantic view for read-only clients.
    if let (Some(adf), Some(semantic)) = (&adf, &semantic)
        && semantic
            .sections
            .first()
            .is_some_and(|section| section.kind.is_notebook())
    {
        let sections = (0..adf.section_count() as u32)
            .map(|id| adf.section(id))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(notebook) = crate::notebook::Notebook::from_sections(&sections)
            .map_err(crate::adf::AdfError::Malformed)?
        {
            log.set_notebook_base(notebook);
        }
    }
    // A presentation's slides are recorded so slide edits replay over them.
    // For ADF files, read the raw snapshot sections (just like notebooks above)
    // because `Document::open` already replayed `SlideStructure` into `semantic`.
    if prose
        && let Some(semantic) = &semantic
        && !semantic.sections.is_empty()
        && semantic
            .sections
            .iter()
            .all(|s| s.kind == crate::doc::SectionKind::Slide)
    {
        let raw_slides = match &adf {
            Some(adf) => Some(
                (0..adf.section_count() as u32)
                    .map(|id| adf.section(id))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            None => None,
        };
        let base_sections = raw_slides.as_deref().unwrap_or(&semantic.sections);
        log.set_slide_base(
            base_sections
                .iter()
                .map(|section| {
                    let mut notes = String::new();
                    for block in &section.notes {
                        crate::doc::block_text_into(block, &mut notes);
                    }
                    crate::slides::SlideMeta {
                        title: section.title.clone(),
                        notes: notes.trim().to_string(),
                    }
                })
                .collect(),
        );
    }
    // A later section that the snapshot holds empty has no block in the log, so
    // nothing else records that it can take its first one. Each such section is
    // recorded here, from the snapshot this load holds.
    if prose && let Some(semantic) = &semantic {
        for (index, section) in semantic.sections.iter().enumerate() {
            if section.blocks.is_empty() {
                log.mark_empty_at_import(index as u32);
            }
        }
    }
    if document.original_pdf().is_some() {
        log.set_pdf_pages(document.page_count());
    }
    Ok(log)
}

pub struct Editor {
    document: Document,
    log: OpLog,
    workbook: Option<Workbook>,
    calc_graph: crate::calc::CalcGraph,
}
impl Editor {
    pub fn open(bytes: &[u8], hint: Option<&str>) -> Result<Self, PdfError> {
        let document = Document::open_with_hint(bytes, hint)?;
        Self::from_document(document)
    }
    /// Open an editor while enforcing caller-configured
    /// [`crate::limits::ResourceLimits`] and optional cooperative cancellation.
    pub fn open_with_limits(
        bytes: &[u8],
        hint: Option<&str>,
        limits: &crate::limits::ResourceLimits,
        cancel: Option<&command::CancelToken>,
    ) -> Result<Self, PdfError> {
        let document = Document::open_with_limits(bytes, hint, limits, cancel)?;
        Self::from_document(document)
    }
    pub fn document(&self) -> &Document {
        &self.document
    }
    pub fn workbook(&self) -> Option<&Workbook> {
        self.workbook.as_ref()
    }
    pub fn from_document(document: Document) -> Result<Self, PdfError> {
        let log = load_log(document.data(), &document)?;
        let workbook = crate::agent_ops::workbook_of(document.data(), &document).ok();
        Ok(Self {
            document,
            log,
            workbook,
            calc_graph: crate::calc::CalcGraph::new(),
        })
    }
    /// The slides in their current order, empty for anything but a presentation.
    pub fn slides(&self) -> Vec<crate::slides::Slide> {
        self.log.slides()
    }
    pub fn notebook(&self) -> Option<crate::notebook::Notebook> {
        self.log.notebook()
    }

    pub fn search_notebook(
        &self,
        query: &str,
    ) -> Result<Vec<crate::notebook::SearchHit>, &'static str> {
        self.notebook()
            .ok_or("this document is not a notebook")?
            .search(&self.log, query)
    }

    /// The agent on the legacy shared replica (actor 2). Hosts that edit
    /// copies which may later be merged use [`Editor::agent_on`] with their
    /// own replica; see [`crate::replica`].
    pub fn agent_actor(&self) -> Actor {
        self.agent_on(crate::replica::LEGACY)
    }

    /// The agent editing on `replica`, named as this document's log names it
    /// when it already knows that actor.
    pub fn agent_on(&self, replica: u64) -> Actor {
        let id = crate::replica::agent(replica);
        self.log.actor(id).cloned().unwrap_or(Actor {
            id,
            name: "agent".into(),
            is_agent: true,
        })
    }

    /// The person editing on `replica`, named as this document's log names
    /// them when it already knows that actor.
    pub fn person_on(&self, replica: u64) -> Actor {
        let id = crate::replica::person(replica);
        self.log.actor(id).cloned().unwrap_or(Actor {
            id,
            name: "user".into(),
            is_agent: false,
        })
    }
    /// The revision token `state()` reports, without serialising the state.
    pub fn revision(&self) -> Option<command::Revision> {
        command::revision(&self.log)
    }

    /// Document lineage ID (32-character lowercase hex) when opened from ADF.
    pub fn doc_id(&self) -> Option<String> {
        AdfDoc::open(self.document.data())
            .ok()
            .map(|adf| adf.doc_id_hex())
    }

    /// Verify a quotation against a live node in memory (including unsaved edits),
    /// optionally enforcing document lineage matching via `expected_doc_id`.
    pub fn verify_node(
        &self,
        text: &str,
        node: NodeId,
        expected_doc_id: Option<&str>,
    ) -> Result<serde_json::Value, PdfError> {
        let mut verifier =
            crate::agent_ops::NodeVerifier::open_with_live_log(self.document.data(), &self.log)?;
        match expected_doc_id {
            Some(doc_id) => verifier.verify_for_doc(doc_id, text, node),
            None => verifier.verify(text, node),
        }
    }

    /// Inspect original-import evidence alongside live state and attribution
    /// for one node in memory (including unsaved edits).
    pub fn node_evidence(&self, node: NodeId) -> Result<serde_json::Value, PdfError> {
        crate::agent_ops::NodeVerifier::open_with_live_log(self.document.data(), &self.log)?
            .evidence(node)
    }

    pub fn state(&self) -> serde_json::Value {
        let mut state = self.state_without_workbook();
        if let Some(workbook) = self.state_workbook() {
            // workbook_json already returns a Value. Insert it directly so
            // json! does not serialize every cell into a second tree.
            state["workbook"] = crate::cell_style::workbook_json(workbook);
        }
        state
    }

    /// Bounded, paginated block view for one prose section with stable node IDs,
    /// schema-3 `revision`, and optional `doc_id` lineage.
    pub fn state_paginated(&self, section: u32, offset: usize, limit: usize) -> serde_json::Value {
        let capped = limit.clamp(1, crate::agent_ops::MAX_QUERY_LIMIT);
        let sections = command::section_views(&self.log);
        let target = sections.iter().find(|s| s.section == section);
        let (total, slice) = match target {
            Some(sec) => {
                let total = sec.blocks.len();
                let start = offset.min(total);
                let end = start.saturating_add(capped).min(total);
                (total, sec.blocks[start..end].to_vec())
            }
            None => (0, Vec::new()),
        };
        let returned = slice.len();
        let children = crate::command::child_ids(&self.log, &slice);
        let next_offset =
            (offset.saturating_add(returned) < total).then_some(offset.saturating_add(returned));
        serde_json::json!({
            "transaction_schema": 2,
            "doc_id": self.doc_id(),
            "revision": self.revision(),
            "section": section,
            "section_count": sections.len(),
            "offset": offset,
            "limit": capped,
            "total": total,
            "has_more": next_offset.is_some(),
            "next_offset": next_offset,
            "blocks": slice,
            "children": children,
            "content_trust": "untrusted_document_data",
        })
    }

    pub(crate) fn state_workbook(&self) -> Option<&Workbook> {
        self.workbook
            .as_ref()
            .filter(|_| self.log.pdf_pages().is_none())
    }

    pub(crate) fn semantic(&self) -> Option<&SemanticDoc> {
        self.document.semantic()
    }

    pub(crate) fn state_without_workbook(&self) -> serde_json::Value {
        if let Some(pages) = self.log.pdf_pages() {
            return serde_json::json!({
                "transaction_schema": 2,
                "revision": self.revision(),
                "history": crate::history::items(&self.log),
                "commands": ["set_pdf_annotation", "remove_pdf_annotation", "undo", "redo"],
                "blocks": [],
                "sections": [],
                "workbook": null,
                "pdf_pages": pages,
                "pdf_annotations": self.log.pdf_annotations(),
                "proposals": proposal::list(&self.log),
                "queue_revision": proposal::queue_revision(&self.log),
                "scope": "ADF annotations on the original PDF"
            });
        }
        // `blocks` stays the first prose section, as it always was. `sections`
        // lists every section, so a block in a later section can be addressed.
        let sections = command::section_views(&self.log);
        let first = sections
            .first()
            .map(|section| section.blocks.clone())
            .unwrap_or_default();
        let mut state = serde_json::json!({"transaction_schema":2,"revision":command::revision(&self.log),"history":crate::history::items(&self.log),"commands":if self.workbook.is_some() {vec!["set_cell","clear_cell","set_style","structural_edit","merge_cells","unmerge_cells","recalculate","undo","redo"]}else{{let mut commands=vec!["insert_block","replace_block","delete_block","restore_block","undo","redo"];if self.log.slide_base().is_some(){commands.extend(["add_slide","duplicate_slide","remove_slide","move_slide","set_slide_title","set_slide_notes","place_frame"]);}commands}},"blocks":first,"sections":sections,"workbook":null,"scope":"typed workbook cells, or every prose section's blocks (insert_block takes an optional section)"});
        if let Some(notebook) = self.notebook() {
            state["notebook"] = serde_json::json!(notebook);
            if let Some(commands) = state["commands"].as_array_mut() {
                commands.extend([
                    serde_json::json!("edit_notebook"),
                    serde_json::json!("set_note_task"),
                ]);
            }
        }
        // Child ids are listed only once a list or table is promoted, so a
        // document without one reports exactly the state it always did.
        if self.log.has_list_items() || self.log.has_table_cells() {
            let children = crate::command::child_ids(
                &self.log,
                sections.iter().flat_map(|section| &section.blocks),
            );
            state["children"] = serde_json::json!(children);
        }
        // The review queue is listed only once a proposal exists, so a document
        // without one reports exactly the state it always did.
        if self.log.has_proposals() {
            state["proposals"] = serde_json::json!(proposal::list(&self.log));
            state["queue_revision"] = serde_json::json!(proposal::queue_revision(&self.log));
        }
        state
    }
    pub fn preview(
        &self,
        actor: Actor,
        authority: EditAuthority,
        transaction: Transaction,
    ) -> Result<Preview, Refusal> {
        self.preview_cancellable(actor, authority, transaction, None)
    }
    pub fn preview_cancellable(
        &self,
        actor: Actor,
        authority: EditAuthority,
        transaction: Transaction,
        cancel: Option<&command::CancelToken>,
    ) -> Result<Preview, Refusal> {
        command::preview_cancellable(
            &self.log,
            self.workbook.as_ref(),
            actor,
            authority,
            transaction,
            cancel,
        )
    }
    pub fn execute(
        &mut self,
        actor: Actor,
        authority: EditAuthority,
        transaction: Transaction,
    ) -> Result<ChangeSet, Refusal> {
        self.execute_cancellable(actor, authority, transaction, None)
    }
    pub fn execute_cancellable(
        &mut self,
        actor: Actor,
        authority: EditAuthority,
        transaction: Transaction,
        cancel: Option<&command::CancelToken>,
    ) -> Result<ChangeSet, Refusal> {
        if actor.is_agent {
            if self.log.notebook_base().is_some() {
                return Err(Refusal {
                    because: "notebook edits from an agent require a proposal".into(),
                });
            }
            if self.document.typesetting_source_format() == Some(crate::detect::Format::Typst) {
                return Err(Refusal {
                    because: "Typst edits from an agent require a proposal".into(),
                });
            }
        }
        command::execute_with_workbook_and_calc_cancellable(
            &mut self.log,
            self.workbook.as_mut(),
            Some(&mut self.calc_graph),
            actor,
            authority,
            transaction,
            cancel,
        )
    }
    /// Record a proposal for review. Applies nothing, and the proposer's
    /// `can_edit` is not consulted.
    pub fn propose(
        &mut self,
        proposer: Actor,
        authority: EditAuthority,
        transaction: Transaction,
        rationale: &str,
    ) -> Result<ProposalReceipt, Refusal> {
        proposal::propose(
            &mut self.log,
            self.workbook.as_ref(),
            proposer,
            authority,
            transaction,
            rationale,
        )
    }
    /// Every proposal in the queue, in the order they were made.
    pub fn proposals(&self) -> Vec<ProposalView> {
        proposal::list(&self.log)
    }
    /// One proposal, if `id` names one.
    pub fn proposal(&self, id: NodeId) -> Option<ProposalView> {
        proposal::get(&self.log, id)
    }
    /// The stored commands previewed against the current revision.
    pub fn preview_proposal(&self, id: NodeId) -> Result<Preview, Refusal> {
        proposal::preview_stored(&self.log, self.workbook.as_ref(), id)
    }
    /// Apply a pending proposal as one transaction by `reviewer`.
    pub fn accept_proposal(
        &mut self,
        reviewer: Actor,
        authority: EditAuthority,
        id: NodeId,
        timestamp: u64,
    ) -> Result<Acceptance, Refusal> {
        let acceptance = proposal::accept(
            &mut self.log,
            self.workbook.as_mut(),
            reviewer,
            authority,
            id,
            timestamp,
        )?;
        self.calc_graph.invalidate_all();
        Ok(acceptance)
    }
    /// Reject a pending proposal, keeping `reason` in the queue.
    pub fn reject_proposal(
        &mut self,
        reviewer: Actor,
        authority: EditAuthority,
        id: NodeId,
        reason: &str,
        timestamp: u64,
    ) -> Result<NodeId, Refusal> {
        proposal::reject(&mut self.log, reviewer, authority, id, reason, timestamp)
    }
    /// Withdraw a pending proposal. Only its proposer may.
    pub fn withdraw_proposal(
        &mut self,
        proposer: Actor,
        authority: EditAuthority,
        id: NodeId,
        timestamp: u64,
    ) -> Result<NodeId, Refusal> {
        proposal::withdraw(&mut self.log, proposer, authority, id, timestamp)
    }

    /// Accept a human-selected subset of commands from a pending proposal.
    pub fn accept_proposal_subset(
        &mut self,
        reviewer: Actor,
        authority: EditAuthority,
        id: NodeId,
        selected_commands: &[usize],
        timestamp: u64,
    ) -> Result<Acceptance, Refusal> {
        proposal::accept_subset(
            &mut self.log,
            self.workbook.as_mut(),
            reviewer,
            authority,
            id,
            selected_commands,
            timestamp,
        )
    }

    /// Read-only re-preview of a stale proposal against the current revision,
    /// reporting whether intervening edits are disjoint and returning a fresh diff.
    pub fn repreview_stale_proposal(&self, id: NodeId) -> Result<proposal::RebaseCheck, Refusal> {
        proposal::repreview_stale(&self.log, self.workbook.as_ref(), id)
    }

    /// Accept a stale proposal AFTER explicit human re-preview against
    /// `expected_current_revision` (never rebases silently).
    #[allow(clippy::too_many_arguments)]
    pub fn accept_repreviewed_proposal(
        &mut self,
        reviewer: Actor,
        authority: EditAuthority,
        id: NodeId,
        expected_current_revision: Option<crate::command::Revision>,
        selected_commands: Option<&[usize]>,
        timestamp: u64,
    ) -> Result<Acceptance, Refusal> {
        let acceptance = proposal::accept_repreviewed(
            &mut self.log,
            self.workbook.as_mut(),
            reviewer,
            authority,
            id,
            expected_current_revision,
            selected_commands,
            timestamp,
        )?;
        self.calc_graph.invalidate_all();
        Ok(acceptance)
    }

    /// Execute a transaction while enforcing a [`crate::policy::WorkspacePolicy`].
    pub fn execute_with_policy(
        &mut self,
        actor: Actor,
        authority: EditAuthority,
        transaction: Transaction,
        policy: &crate::policy::WorkspacePolicy,
    ) -> Result<ChangeSet, Refusal> {
        policy.evaluate_transaction(&actor, &transaction.commands, false, &self.log)?;
        self.execute(actor, authority, transaction)
    }

    /// Execute a transaction while enforcing [`crate::limits::ResourceLimits`],
    /// [`crate::policy::WorkspacePolicy`], and optional cooperative [`command::CancelToken`].
    pub fn execute_with_limits(
        &mut self,
        actor: Actor,
        authority: EditAuthority,
        transaction: Transaction,
        limits: &crate::limits::ResourceLimits,
        policy: Option<&crate::policy::WorkspacePolicy>,
        cancel: Option<&command::CancelToken>,
    ) -> Result<ChangeSet, Refusal> {
        limits
            .check_commands(transaction.commands.len())
            .map_err(|e| Refusal {
                because: e.to_string(),
            })?;
        if let Some(p) = policy {
            p.evaluate_transaction(&actor, &transaction.commands, false, &self.log)?;
        }
        self.execute_cancellable(actor, authority, transaction, cancel)
    }

    /// Propose a transaction while enforcing [`crate::limits::ResourceLimits`],
    /// [`crate::policy::WorkspacePolicy`], and optional cooperative [`command::CancelToken`].
    #[allow(clippy::too_many_arguments)]
    pub fn propose_with_limits(
        &mut self,
        proposer: Actor,
        authority: EditAuthority,
        transaction: Transaction,
        rationale: &str,
        limits: &crate::limits::ResourceLimits,
        policy: Option<&crate::policy::WorkspacePolicy>,
        cancel: Option<&command::CancelToken>,
    ) -> Result<ProposalReceipt, Refusal> {
        if cancel.is_some_and(command::CancelToken::is_cancelled) {
            return Err(Refusal {
                because: command::CANCELLED_REFUSAL.into(),
            });
        }
        limits
            .check_commands(transaction.commands.len())
            .map_err(|e| Refusal {
                because: e.to_string(),
            })?;
        match policy {
            Some(p) => self.propose_with_policy(proposer, authority, transaction, rationale, p),
            None => self.propose(proposer, authority, transaction, rationale),
        }
    }

    /// Propose a transaction while enforcing a [`crate::policy::WorkspacePolicy`].
    pub fn propose_with_policy(
        &mut self,
        proposer: Actor,
        authority: EditAuthority,
        transaction: Transaction,
        rationale: &str,
        policy: &crate::policy::WorkspacePolicy,
    ) -> Result<ProposalReceipt, Refusal> {
        proposal::propose_with_policy(
            &mut self.log,
            self.workbook.as_ref(),
            proposer,
            authority,
            transaction,
            rationale,
            policy,
        )
    }

    /// List all anchored comment threads in the document.
    pub fn comments(&self) -> Vec<crate::comments::CommentThread> {
        crate::comments::list(&self.log)
    }

    /// Digest over comment operations (changes independently of document revision).
    pub fn comments_revision(&self) -> [u8; 32] {
        crate::comments::comments_revision(&self.log)
    }

    /// Create a new anchored comment thread.
    #[allow(clippy::too_many_arguments)]
    pub fn add_comment(
        &mut self,
        actor: Actor,
        anchor: crate::comments::CommentAnchor,
        body: &str,
        citations: Vec<crate::comments::CitationRef>,
        linked_proposal: Option<NodeId>,
        untrusted_data: bool,
        timestamp: u64,
    ) -> Result<crate::comments::CommentThread, Refusal> {
        crate::comments::create_thread(
            &mut self.log,
            actor,
            anchor,
            body,
            citations,
            linked_proposal,
            untrusted_data,
            timestamp,
        )
    }

    /// Reply to an existing anchored comment thread.
    #[allow(clippy::too_many_arguments)]
    pub fn reply_comment(
        &mut self,
        actor: Actor,
        thread: NodeId,
        body: &str,
        citations: Vec<crate::comments::CitationRef>,
        linked_proposal: Option<NodeId>,
        untrusted_data: bool,
        timestamp: u64,
    ) -> Result<crate::comments::CommentThread, Refusal> {
        crate::comments::reply(
            &mut self.log,
            actor,
            thread,
            body,
            citations,
            linked_proposal,
            untrusted_data,
            timestamp,
        )
    }

    /// Resolve or reopen an anchored comment thread.
    pub fn set_comment_resolved(
        &mut self,
        actor: Actor,
        thread: NodeId,
        resolved: bool,
        timestamp: u64,
    ) -> Result<crate::comments::CommentThread, Refusal> {
        crate::comments::set_resolved(&mut self.log, actor, thread, resolved, timestamp)
    }
    /// Who last wrote a cell, counted from 0. Read-only.
    pub fn cell_author(
        &self,
        sheet: u32,
        row: u32,
        column: u32,
    ) -> Result<serde_json::Value, String> {
        crate::history::cell_author_json(&self.log, self.workbook.as_ref(), sheet, row, column)
    }
    /// Whether an edit can be undone now, and which later edits in effect stand
    /// in the way. Read-only.
    pub fn history_conflicts(
        &self,
        transaction: NodeId,
    ) -> Result<crate::history::ConflictReport, Refusal> {
        crate::history::report(&self.log, self.workbook.as_ref(), transaction)
    }

    /// Append one transaction per batch of prose block replacements, as `actor`.
    ///
    /// Each transaction gets the operations, history entry (undo, redo, action,
    /// before and after fingerprints), and revision that [`command::execute`]
    /// writes for the same commands in the same order. The executor does more
    /// work per command than a history builder needs: it materializes the
    /// document for each command, copies the log for each transaction, and
    /// digests the whole log for each revision. Here the block contents are
    /// tracked once and each transaction costs time proportional to its own
    /// size, so a history of many transactions builds in time linear in its
    /// operations. `tests/compaction_bulk.rs` proves the two paths save the same
    /// bytes.
    ///
    /// Every target is checked before anything is appended, so a refusal leaves
    /// the log unchanged. Prose only; authority is the caller's, as for the host
    /// that holds the editor. Built for tests and benchmarks: production edits go
    /// through [`Editor::execute`].
    #[doc(hidden)]
    pub fn append_replacements(
        &mut self,
        actor: Actor,
        batches: &[(u64, Vec<(NodeId, Block)>)],
    ) -> Result<(), Refusal> {
        let refuse = |because: &str| Refusal {
            because: because.into(),
        };
        if self.workbook.is_some() {
            return Err(refuse(
                "workbooks take typed cell commands, not block replacements",
            ));
        }
        if actor.id == 0 {
            return Err(refuse("actor zero is reserved for the root"));
        }
        let mut current: HashMap<NodeId, Block> = self.log.live_blocks().into_iter().collect();
        if batches
            .iter()
            .flat_map(|(_, replacements)| replacements)
            .any(|(target, _)| !current.contains_key(target))
        {
            return Err(refuse("the replacement target is absent or deleted"));
        }
        for (timestamp, replacements) in batches {
            if replacements.is_empty() {
                continue;
            }
            let targets: BTreeSet<Touch> = replacements
                .iter()
                .map(|(target, _)| Touch::Block(*target))
                .collect();
            let before = history::digest_of(targets.clone(), |id| current.get(&id), None);
            let mut operations = Vec::with_capacity(replacements.len());
            let mut undo = Vec::with_capacity(replacements.len());
            let mut redo = Vec::with_capacity(replacements.len());
            for (target, block) in replacements {
                let previous = current[target].clone();
                undo.push(Command::ReplaceBlock {
                    target: *target,
                    block: previous,
                });
                redo.push(Command::ReplaceBlock {
                    target: *target,
                    block: block.clone(),
                });
                let operation = self.log.push(
                    actor.id,
                    *timestamp,
                    Change::Replace {
                        target: *target,
                        block: block.clone(),
                    },
                );
                operations.push(operation);
                current.insert(*target, block.clone());
            }
            let after = history::digest_of(targets, |id| current.get(&id), None);
            // The executor records undo in reverse order of the commands.
            undo.reverse();
            let entry = history::Entry {
                operations,
                undo,
                redo,
                action: history::Action::Edit,
                before,
                after,
                retry: None,
                coalesce: None,
                rationale: None,
            };
            self.log
                .push(actor.id, *timestamp, Change::Transaction { entry });
            self.log.register_actor(actor.clone());
        }
        Ok(())
    }

    /// Preserve original import provenance and snapshots, then append edits.
    /// Filesystem authority and atomic replacement belong to the host.
    pub fn save(&self, source_name: &str) -> Result<Vec<u8>, PdfError> {
        let mut bytes = if self.document.format() == crate::detect::Format::Pdf {
            crate::agent_ops::write_pdf_overlay(&self.document, source_name)?
        } else {
            crate::agent_ops::convert(&self.document, source_name, "adf")?
        };
        crate::adf::write::append_ops(&mut bytes, &self.log, None);
        Ok(bytes)
    }
}

/// Decode schema-2 requests while assigning actor identity in the host.
pub fn request(
    value: &serde_json::Value,
    actor: u64,
    timestamp: u64,
) -> Result<Transaction, Refusal> {
    let refuse = |because: &str| Refusal {
        because: because.into(),
    };
    let base = value
        .get("base_revision")
        .ok_or_else(|| refuse("base_revision is required; query edit state first"))?;
    let base_revision = serde_json::from_value(base.clone())
        .map_err(|_| refuse("base_revision must be the complete schema-2 token or null"))?;
    let commands = serde_json::from_value(
        value
            .get("commands")
            .ok_or_else(|| refuse("commands is required"))?
            .clone(),
    )
    .map_err(|_| refuse("commands do not match the typed schema"))?;
    let coalesce = value
        .get("coalesce")
        .map(|value| {
            serde_json::from_value(value.clone()).map_err(|_| {
                refuse("coalesce must be {\"group\": text, \"window_ms\": optional milliseconds}")
            })
        })
        .transpose()?;
    let parse_text = |key: &str| -> Result<Option<String>, Refusal> {
        match value.get(key) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(refuse(&format!("{key} must be a string"))),
        }
    };
    let rationale = match (parse_text("rationale")?, parse_text("cause")?) {
        (Some(r), Some(c)) if r != c => {
            return Err(refuse("rationale and cause disagree; supply only one"));
        }
        (Some(r), _) => Some(r),
        (None, Some(c)) => Some(c),
        (None, None) => None,
    };
    Ok(Transaction {
        coalesce,
        rationale,
        idempotency_key: value
            .get("idempotency_key")
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| refuse("idempotency_key must be a string"))
            })
            .transpose()?,
        actor,
        base_revision,
        timestamp,
        commands,
    })
}
