// SPDX-License-Identifier: AGPL-3.0-or-later
//! Headless editing lifecycle shared by file-based clients and the reader.
use crate::{
    PdfError,
    adf::{
        AdfDoc,
        oplog::{Actor, OpLog},
    },
    command::{self, ChangeSet, EditAuthority, Preview, Refusal, Transaction},
    document::Document,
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
    let mut log = if AdfDoc::sniff(bytes) {
        AdfDoc::open(bytes)?.oplog()?
    } else {
        OpLog::new()
    };
    // A workbook is edited through typed cells, never through its rendered
    // table, so seeding the log with that table only costs memory: it is cloned
    // and re-encoded on every edit (20 ms per cell edit at 10k cells).
    let is_workbook =
        log.is_empty() && crate::agent_ops::workbook_of(document.data(), document).is_ok();
    if log.is_empty() && !is_workbook {
        // Every prose section is seeded, each under its own parent. A single
        // section seeds exactly as it always did.
        let semantic = document.semantic_view();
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
    Ok(log)
}

pub struct Editor {
    document: Document,
    log: OpLog,
    workbook: Option<Workbook>,
}
impl Editor {
    pub fn open(bytes: &[u8], hint: Option<&str>) -> Result<Self, PdfError> {
        let document = Document::open_with_hint(bytes, hint)?;
        Self::from_document(document)
    }
    pub fn from_document(document: Document) -> Result<Self, PdfError> {
        let log = load_log(document.data(), &document)?;
        let workbook = crate::agent_ops::workbook_of(document.data(), &document).ok();
        Ok(Self {
            document,
            log,
            workbook,
        })
    }
    pub fn agent_actor(&self) -> Actor {
        self.log.actor(AGENT_ACTOR).cloned().unwrap_or_else(agent)
    }
    pub fn state(&self) -> serde_json::Value {
        // `blocks` stays the first prose section, as it always was. `sections`
        // lists every section, so a block in a later section can be addressed.
        let sections = command::section_views(&self.log);
        let first = sections
            .first()
            .map(|section| section.blocks.clone())
            .unwrap_or_default();
        serde_json::json!({"transaction_schema":2,"revision":command::revision(&self.log),"history":crate::history::items(&self.log),"commands":if self.workbook.is_some() {vec!["set_cell","clear_cell","structural_edit","merge_cells","unmerge_cells","recalculate","undo","redo"]}else{vec!["insert_block","replace_block","delete_block","restore_block","undo","redo"]},"blocks":first,"sections":sections,"workbook":self.workbook,"scope":"typed workbook cells, or every prose section's blocks (insert_block takes an optional section)"})
    }
    pub fn preview(
        &self,
        actor: Actor,
        authority: EditAuthority,
        transaction: Transaction,
    ) -> Result<Preview, Refusal> {
        command::preview(
            &self.log,
            self.workbook.as_ref(),
            actor,
            authority,
            transaction,
        )
    }
    pub fn execute(
        &mut self,
        actor: Actor,
        authority: EditAuthority,
        transaction: Transaction,
    ) -> Result<ChangeSet, Refusal> {
        command::execute_with_workbook(
            &mut self.log,
            self.workbook.as_mut(),
            actor,
            authority,
            transaction,
        )
    }
    /// Preserve original import provenance and snapshots, then append edits.
    /// Filesystem authority and atomic replacement belong to the host.
    pub fn save(&self, source_name: &str) -> Result<Vec<u8>, PdfError> {
        let mut bytes = crate::agent_ops::convert(&self.document, source_name, "adf")?;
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
    Ok(Transaction {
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
