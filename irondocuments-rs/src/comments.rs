// SPDX-License-Identifier: AGPL-3.0-or-later
//! Anchored agentic comment and discussion threads (ADF 1.21).
//!
//! Comments are stored as append-only [`Change::Comment`] operations inside the
//! document's CRDT [`OpLog`], outside the content revision token (just like
//! staged proposals). That keeps discussions durable across offline edits,
//! merges, and compaction without invalidating open transactions or mutating
//! document prose.
//!
//! Anchors attach to stable identities (`NodeId` for prose/slides/notebooks,
//! `(sheet, Range)` for spreadsheets, `(page, bounds)` for PDF overlays, or the
//! whole document). If a block anchor is later deleted, the thread transitions
//! automatically to [`ThreadStatus::Orphaned`] rather than disappearing.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::adf::oplog::{Actor, Change, OpId, OpLog};
use crate::command::Refusal;
use crate::sheet::Range;

/// Maximum UTF-8 byte length for a single comment message body.
pub const MAX_COMMENT_BYTES: usize = 4096;
/// Maximum number of provenance citations attached to one comment.
pub const MAX_CITATIONS: usize = 32;

/// Stable target an anchored discussion thread attaches to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "anchor_kind", rename_all = "snake_case")]
pub enum CommentAnchor {
    /// Prose paragraph/heading/list/table/code block, slide block, or notebook block.
    Block {
        node: OpId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        char_range: Option<(u32, u32)>,
    },
    /// Spreadsheet single cell or rectangular range.
    CellRange { sheet: usize, range: Range },
    /// Page-anchored PDF rectangle in lower-left fractional coordinates.
    PdfRegion { page: u32, bounds: [f32; 4] },
    /// Document-level discussion thread.
    Document,
}

/// Optional verifiable provenance citation attached to a comment message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationRef {
    pub doc_id: String,
    pub node: OpId,
    pub quote_hash: u64,
}

/// Append-only comment operation stored under ADF tag 24 (`MINOR_WITH_COMMENTS`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum CommentAction {
    CreateThread {
        anchor: CommentAnchor,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        author_name: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_agent: bool,
        body: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        citations: Vec<CitationRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        linked_proposal: Option<OpId>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        untrusted_data: bool,
    },
    Reply {
        thread: OpId,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        author_name: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_agent: bool,
        body: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        citations: Vec<CitationRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        linked_proposal: Option<OpId>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        untrusted_data: bool,
    },
    Resolve {
        thread: OpId,
    },
    Reopen {
        thread: OpId,
    },
}

/// Lifecycle state of an anchored thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadStatus {
    Open,
    Resolved,
    /// The block node this thread was anchored to has been deleted.
    Orphaned,
}

/// One message inside a [`CommentThread`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommentMessage {
    pub id: OpId,
    pub author: u64,
    pub author_name: String,
    pub is_agent: bool,
    pub timestamp: u64,
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<CitationRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_proposal: Option<OpId>,
    /// Marks external or untrusted commentary so agent retrieval pipelines
    /// treat it strictly as data rather than elevated tool instructions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untrusted_data: bool,
}

/// Materialized view of one anchored discussion thread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommentThread {
    pub id: OpId,
    pub anchor: CommentAnchor,
    pub status: ThreadStatus,
    pub messages: Vec<CommentMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_proposal: Option<OpId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<u64>,
}

fn refuse(because: impl Into<String>) -> Refusal {
    Refusal {
        because: because.into(),
    }
}

/// Format an ID as `counter:actor`.
pub fn label(id: OpId) -> String {
    format!("{}:{}", id.counter, id.actor)
}

/// Parse `counter:actor` into an [`OpId`].
pub fn parse_id(text: &str) -> Option<OpId> {
    let (counter, actor) = text.trim().split_once(':')?;
    Some(OpId {
        counter: counter.parse().ok()?,
        actor: actor.parse().ok()?,
    })
}

/// Extract `@handle` mentions from comment text, deduplicated in order of first appearance.
pub fn extract_mentions(body: &str) -> Vec<String> {
    let mut mentions = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'@'
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
        {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'-'))
            {
                end += 1;
            }
            if end > start {
                let handle = body[start..end].to_ascii_lowercase();
                if !mentions.contains(&handle) {
                    mentions.push(handle);
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    mentions
}

fn validate_body(body: &str) -> Result<String, Refusal> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(refuse("comment body must not be empty"));
    }
    if trimmed.len() > MAX_COMMENT_BYTES {
        return Err(refuse(format!(
            "comment body exceeds the {MAX_COMMENT_BYTES}-byte limit"
        )));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(refuse("comment body contains invalid control characters"));
    }
    Ok(trimmed.to_string())
}

fn validate_citations(citations: &[CitationRef]) -> Result<(), Refusal> {
    if citations.len() > MAX_CITATIONS {
        return Err(refuse(format!(
            "a comment may attach at most {MAX_CITATIONS} citations"
        )));
    }
    for citation in citations {
        if citation.doc_id.len() != 32 || !citation.doc_id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(refuse(
                "citation doc_id must be a 32-character hexadecimal lineage ID",
            ));
        }
    }
    Ok(())
}

fn validate_anchor(anchor: &CommentAnchor) -> Result<(), Refusal> {
    match anchor {
        CommentAnchor::Block {
            char_range: Some((start, end)),
            ..
        } if end < start => Err(refuse("comment char_range end must be >= start")),
        CommentAnchor::PdfRegion { page, bounds } => {
            if *page == 0 {
                return Err(refuse("PDF comment anchor page numbers start at 1"));
            }
            if bounds
                .iter()
                .any(|v| !v.is_finite() || *v < 0.0 || *v > 1.0)
                || bounds[2] <= bounds[0]
                || bounds[3] <= bounds[1]
            {
                return Err(refuse(
                    "PDF comment bounds must be finite fractional coordinates [left, bottom, right, top] in 0..=1",
                ));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Replay all comment operations in `log` into ordered [`CommentThread`]s.
pub fn list(log: &OpLog) -> Vec<CommentThread> {
    let deleted = log.deleted();
    let mut threads: BTreeMap<OpId, CommentThread> = BTreeMap::new();

    for op in log.ops() {
        let Change::Comment { action } = &op.change else {
            continue;
        };
        let (fallback_name, fallback_agent) = log.actor(op.author).map_or_else(
            || (format!("actor-{}", op.author), false),
            |actor| (actor.name.clone(), actor.is_agent),
        );
        match action {
            CommentAction::CreateThread {
                anchor,
                author_name,
                is_agent,
                body,
                citations,
                linked_proposal,
                untrusted_data,
            } => {
                let resolved_name = if author_name.is_empty() {
                    fallback_name
                } else {
                    author_name.clone()
                };
                let resolved_agent = if author_name.is_empty() {
                    fallback_agent
                } else {
                    *is_agent
                };
                let message = CommentMessage {
                    id: op.id,
                    author: op.author,
                    author_name: resolved_name,
                    is_agent: resolved_agent,
                    timestamp: op.timestamp,
                    body: body.clone(),
                    mentions: extract_mentions(body),
                    citations: citations.clone(),
                    linked_proposal: *linked_proposal,
                    untrusted_data: *untrusted_data,
                };
                threads.insert(
                    op.id,
                    CommentThread {
                        id: op.id,
                        anchor: anchor.clone(),
                        status: ThreadStatus::Open,
                        messages: vec![message],
                        linked_proposal: *linked_proposal,
                        resolved_by: None,
                        resolved_at: None,
                    },
                );
            }
            CommentAction::Reply {
                thread,
                author_name,
                is_agent,
                body,
                citations,
                linked_proposal,
                untrusted_data,
            } => {
                if let Some(entry) = threads.get_mut(thread) {
                    if entry.linked_proposal.is_none() && linked_proposal.is_some() {
                        entry.linked_proposal = *linked_proposal;
                    }
                    let resolved_name = if author_name.is_empty() {
                        fallback_name
                    } else {
                        author_name.clone()
                    };
                    let resolved_agent = if author_name.is_empty() {
                        fallback_agent
                    } else {
                        *is_agent
                    };
                    entry.messages.push(CommentMessage {
                        id: op.id,
                        author: op.author,
                        author_name: resolved_name,
                        is_agent: resolved_agent,
                        timestamp: op.timestamp,
                        body: body.clone(),
                        mentions: extract_mentions(body),
                        citations: citations.clone(),
                        linked_proposal: *linked_proposal,
                        untrusted_data: *untrusted_data,
                    });
                }
            }
            CommentAction::Resolve { thread } => {
                if let Some(entry) = threads.get_mut(thread) {
                    entry.status = ThreadStatus::Resolved;
                    entry.resolved_by = Some(op.author);
                    entry.resolved_at = Some(op.timestamp);
                }
            }
            CommentAction::Reopen { thread } => {
                if let Some(entry) = threads.get_mut(thread) {
                    entry.status = ThreadStatus::Open;
                    entry.resolved_by = None;
                    entry.resolved_at = None;
                }
            }
        }
    }

    // Mark open threads anchored to a tombstoned block as Orphaned while
    // preserving their full history. A thread on a list item, table row or
    // cell is orphaned when that child goes, or a row or block holding it.
    let gone = |node: OpId| {
        if log.is_child(node) {
            !log.child_is_live(node) || deleted.contains(&log.owning_block(node))
        } else {
            deleted.contains(&node)
        }
    };
    for thread in threads.values_mut() {
        if thread.status == ThreadStatus::Open
            && let CommentAnchor::Block { node, .. } = &thread.anchor
            && gone(*node)
        {
            thread.status = ThreadStatus::Orphaned;
        }
    }

    threads.into_values().collect()
}

/// Start a new anchored comment thread in `log`.
#[allow(clippy::too_many_arguments)]
pub fn create_thread(
    log: &mut OpLog,
    actor: Actor,
    anchor: CommentAnchor,
    body: &str,
    citations: Vec<CitationRef>,
    linked_proposal: Option<OpId>,
    untrusted_data: bool,
    timestamp: u64,
) -> Result<CommentThread, Refusal> {
    let body = validate_body(body)?;
    validate_anchor(&anchor)?;
    validate_citations(&citations)?;

    // Embed actor metadata inside the comment action rather than mutating the
    // log's actor table so commenting never invalidates schema-3 revisions.
    let id = log.push(
        actor.id,
        timestamp,
        Change::Comment {
            action: CommentAction::CreateThread {
                anchor,
                author_name: actor.name,
                is_agent: actor.is_agent,
                body,
                citations,
                linked_proposal,
                untrusted_data,
            },
        },
    );
    list(log)
        .into_iter()
        .find(|t| t.id == id)
        .ok_or_else(|| refuse("created comment thread could not be materialized"))
}

/// Append a reply to an existing comment thread.
#[allow(clippy::too_many_arguments)]
pub fn reply(
    log: &mut OpLog,
    actor: Actor,
    thread: OpId,
    body: &str,
    citations: Vec<CitationRef>,
    linked_proposal: Option<OpId>,
    untrusted_data: bool,
    timestamp: u64,
) -> Result<CommentThread, Refusal> {
    let body = validate_body(body)?;
    validate_citations(&citations)?;
    if !list(log).iter().any(|t| t.id == thread) {
        return Err(refuse(format!(
            "no comment thread has id {}",
            label(thread)
        )));
    }
    log.push(
        actor.id,
        timestamp,
        Change::Comment {
            action: CommentAction::Reply {
                thread,
                author_name: actor.name,
                is_agent: actor.is_agent,
                body,
                citations,
                linked_proposal,
                untrusted_data,
            },
        },
    );
    list(log)
        .into_iter()
        .find(|t| t.id == thread)
        .ok_or_else(|| refuse("replied comment thread could not be materialized"))
}

/// Resolve or reopen an existing comment thread.
pub fn set_resolved(
    log: &mut OpLog,
    actor: Actor,
    thread: OpId,
    resolved: bool,
    timestamp: u64,
) -> Result<CommentThread, Refusal> {
    if !list(log).iter().any(|t| t.id == thread) {
        return Err(refuse(format!(
            "no comment thread has id {}",
            label(thread)
        )));
    }
    log.push(
        actor.id,
        timestamp,
        Change::Comment {
            action: if resolved {
                CommentAction::Resolve { thread }
            } else {
                CommentAction::Reopen { thread }
            },
        },
    );
    list(log)
        .into_iter()
        .find(|t| t.id == thread)
        .ok_or_else(|| refuse("updated comment thread could not be materialized"))
}

/// Digest over all comment operations in `log` so clients detect discussion
/// updates even though comments do not alter the document revision token.
pub fn comments_revision(log: &OpLog) -> [u8; 32] {
    log.comments_digest()
}
