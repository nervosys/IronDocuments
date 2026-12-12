// SPDX-License-Identifier: AGPL-3.0-or-later
//! Multi-agent scoped governance (`WorkspacePolicy`, NS-ONTO-001).
//!
//! Enforces explicit, inspectable capability boundaries inside the transaction
//! and proposal executor (never solely in UI buttons) so CLI, MCP, Desktop,
//! Web, and Expo Go uphold identical security invariants:
//!
//! | Role | Read | Comment | Template | Propose | Accept/Reject | Direct Commit |
//! |---|---|---|---|---|---|---|
//! | `viewer` | yes | optional | no | no | no | no |
//! | `reviewer` | yes | yes | yes | yes | yes | yes |
//! | `research_agent` | yes | yes | yes | no | no | no |
//! | `drafting_agent` | yes | yes | yes | scoped | no | no |
//! | `formatting_agent` | yes | yes | no | style/recalc/struct | no | no |

use serde::{Deserialize, Serialize};

use crate::{
    adf::oplog::{Actor, Change, OpLog, section_of_parent},
    command::{Command, Refusal},
    id::NodeId,
};

/// Wire schema version for [`WorkspacePolicy`].
pub const POLICY_SCHEMA_VERSION: u32 = 1;

/// Built-in collaboration roles declared in NS-ONTO-001.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Viewer,
    Reviewer,
    ResearchAgent,
    DraftingAgent,
    FormattingAgent,
    Custom,
}

impl Role {
    /// Canonical capability matrix for each built-in role.
    pub fn default_scope(self) -> PolicyScope {
        match self {
            Self::Viewer => PolicyScope {
                can_read: true,
                can_comment: false,
                can_create_from_template: false,
                can_propose: false,
                can_accept_proposals: false,
                can_direct_commit: false,
                allow_hidden_queries: false,
                allow_external_links: false,
                allow_macro_inspection: false,
                allowed_sections: None,
                allowed_sheets: None,
                allowed_commands: None,
            },
            Self::Reviewer => PolicyScope {
                can_read: true,
                can_comment: true,
                can_create_from_template: true,
                can_propose: true,
                can_accept_proposals: true,
                can_direct_commit: true,
                allow_hidden_queries: true,
                allow_external_links: true,
                allow_macro_inspection: true,
                allowed_sections: None,
                allowed_sheets: None,
                allowed_commands: None,
            },
            Self::ResearchAgent => PolicyScope {
                can_read: true,
                can_comment: true,
                can_create_from_template: true,
                can_propose: false,
                can_accept_proposals: false,
                can_direct_commit: false,
                allow_hidden_queries: true,
                allow_external_links: false,
                allow_macro_inspection: true,
                allowed_sections: None,
                allowed_sheets: None,
                allowed_commands: Some(Vec::new()),
            },
            Self::DraftingAgent => PolicyScope {
                can_read: true,
                can_comment: true,
                can_create_from_template: true,
                can_propose: true,
                can_accept_proposals: false,
                can_direct_commit: false,
                allow_hidden_queries: false,
                allow_external_links: false,
                allow_macro_inspection: false,
                allowed_sections: None,
                allowed_sheets: None,
                allowed_commands: None,
            },
            Self::FormattingAgent => PolicyScope {
                can_read: true,
                can_comment: true,
                can_create_from_template: false,
                can_propose: true,
                can_accept_proposals: false,
                can_direct_commit: false,
                allow_hidden_queries: false,
                allow_external_links: false,
                allow_macro_inspection: false,
                allowed_sections: None,
                allowed_sheets: None,
                allowed_commands: Some(vec![
                    "set_style".into(),
                    "recalculate".into(),
                    "structural_edit".into(),
                    "resize".into(),
                    "set_block_style".into(),
                    "edit_inline_run".into(),
                ]),
            },
            Self::Custom => PolicyScope::default(),
        }
    }
}

/// Scoped permissions assigned to an actor or role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyScope {
    #[serde(default = "default_true")]
    pub can_read: bool,
    #[serde(default)]
    pub can_comment: bool,
    #[serde(default)]
    pub can_create_from_template: bool,
    #[serde(default)]
    pub can_propose: bool,
    #[serde(default)]
    pub can_accept_proposals: bool,
    #[serde(default)]
    pub can_direct_commit: bool,
    /// Whether the actor may invoke `hidden` or `forensic` query policies to
    /// inspect concealed text, hidden workbook rows/sheets, and injection scans.
    #[serde(default)]
    pub allow_hidden_queries: bool,
    /// Explicit capability flag authorizing inspection or external follow-up of
    /// document hyperlinks and external references. Links are never auto-fetched.
    #[serde(default)]
    pub allow_external_links: bool,
    /// Explicit capability flag authorizing static inspection of embedded VBA
    /// or script containers. Imported macros NEVER execute regardless of role.
    #[serde(default)]
    pub allow_macro_inspection: bool,
    /// When `Some`, prose edits are restricted to these zero-based section indices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_sections: Option<Vec<u32>>,
    /// When `Some`, workbook edits are restricted to these zero-based sheet indices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_sheets: Option<Vec<u32>>,
    /// When `Some`, only these snake_case command names may be proposed or committed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_commands: Option<Vec<String>>,
}

fn default_true() -> bool {
    true
}

impl Default for PolicyScope {
    fn default() -> Self {
        Role::Viewer.default_scope()
    }
}

/// Explicit policy binding for one actor ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorPolicy {
    pub actor_id: u64,
    pub role: Role,
    pub scope: PolicyScope,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
}

/// Declarative governance policy for a collaborative IronDocuments workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspacePolicy {
    pub schema: u32,
    pub default_human_role: Role,
    pub default_agent_role: Role,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actors: Vec<ActorPolicy>,
}

/// Structured audit verdict returned by [`WorkspacePolicy::evaluate_action`] or
/// [`WorkspacePolicy::evaluate_command`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyDecision {
    pub allowed: bool,
    pub actor_id: u64,
    pub role: Role,
    pub action: String,
    pub reason: String,
}

impl Default for WorkspacePolicy {
    fn default() -> Self {
        Self::standard()
    }
}

impl WorkspacePolicy {
    /// Standard human-reviewer + drafting-agent policy (agents propose, humans approve).
    pub fn standard() -> Self {
        Self {
            schema: POLICY_SCHEMA_VERSION,
            default_human_role: Role::Reviewer,
            default_agent_role: Role::DraftingAgent,
            actors: Vec::new(),
        }
    }

    /// Read/comment-only default for agents; only explicitly listed agents may propose.
    pub fn strict_review() -> Self {
        Self {
            schema: POLICY_SCHEMA_VERSION,
            default_human_role: Role::Reviewer,
            default_agent_role: Role::ResearchAgent,
            actors: Vec::new(),
        }
    }

    /// Assign an explicit role and scope to an actor ID, replacing any prior entry.
    pub fn set_actor(&mut self, actor_id: u64, role: Role, scope: PolicyScope, label: &str) {
        self.actors.retain(|a| a.actor_id != actor_id);
        self.actors.push(ActorPolicy {
            actor_id,
            role,
            scope,
            label: label.to_owned(),
        });
    }

    /// Convenience builder: grant one drafting agent proposal access limited to
    /// `allowed_sections` and/or `allowed_sheets`.
    pub fn with_scoped_drafting_agent(
        mut self,
        actor_id: u64,
        label: &str,
        allowed_sections: Option<Vec<u32>>,
        allowed_sheets: Option<Vec<u32>>,
    ) -> Self {
        let mut scope = Role::DraftingAgent.default_scope();
        scope.allowed_sections = allowed_sections;
        scope.allowed_sheets = allowed_sheets;
        self.set_actor(actor_id, Role::DraftingAgent, scope, label);
        self
    }

    /// Resolve effective `(role, scope)` for `actor`.
    pub fn effective(&self, actor: &Actor) -> (Role, PolicyScope) {
        if let Some(entry) = self.actors.iter().find(|a| a.actor_id == actor.id) {
            return (entry.role, entry.scope.clone());
        }
        let role = if actor.is_agent {
            self.default_agent_role
        } else {
            self.default_human_role
        };
        (role, role.default_scope())
    }

    /// Evaluate a high-level action (`read`, `verify`, `comment`, `create_from_template`,
    /// `propose_transaction`, `accept_proposal`, `reject_proposal`, `execute_transaction`).
    pub fn evaluate_action(&self, actor: &Actor, action: &str) -> PolicyDecision {
        let (role, scope) = self.effective(actor);
        let (allowed, reason) = match action {
            "read" | "search" | "verify" | "get_blocks" | "get_workbook" | "list_comments"
            | "list_proposals" | "preview_export" | "list_templates" => (
                scope.can_read,
                if scope.can_read {
                    "read access granted by workspace policy".into()
                } else {
                    format!("role {role:?} denies read access")
                },
            ),
            "comment" | "add_comment" | "reply_comment" | "resolve_comment" | "reopen_comment" => (
                scope.can_comment,
                if scope.can_comment {
                    "comment access granted by workspace policy".into()
                } else {
                    format!("role {role:?} does not permit commenting")
                },
            ),
            "create_from_template" => (
                scope.can_create_from_template,
                if scope.can_create_from_template {
                    "template instantiation granted by workspace policy".into()
                } else {
                    format!("role {role:?} does not permit creating documents from templates")
                },
            ),
            "propose_transaction" | "set_style" => (
                scope.can_propose,
                if scope.can_propose {
                    "proposal staging granted by workspace policy".into()
                } else {
                    format!("role {role:?} is not permitted to propose document edits")
                },
            ),
            "accept_proposal" | "reject_proposal" => (
                scope.can_accept_proposals,
                if scope.can_accept_proposals {
                    "proposal review decision granted by workspace policy".into()
                } else {
                    format!("role {role:?} cannot accept or reject proposals")
                },
            ),
            "execute_transaction" | "insert_block" | "replace_block" | "delete_block" => (
                scope.can_direct_commit,
                if scope.can_direct_commit {
                    "direct commit granted by workspace policy".into()
                } else {
                    format!(
                        "role {role:?} cannot directly commit edits; submit a proposal for human review"
                    )
                },
            ),
            "query_hidden" | "query_forensic" => (
                scope.can_read && scope.allow_hidden_queries,
                if scope.can_read && scope.allow_hidden_queries {
                    "hidden/forensic query policy granted; returned text remains untrusted document content".into()
                } else {
                    format!(
                        "role {role:?} cannot run hidden or forensic queries; use visible query policy"
                    )
                },
            ),
            "inspect_macros" | "macros" => (
                scope.can_read && scope.allow_macro_inspection,
                if scope.can_read && scope.allow_macro_inspection {
                    "static macro inspection granted; imported VBA and document scripts never execute".into()
                } else {
                    format!(
                        "role {role:?} does not hold the explicit macro-inspection capability"
                    )
                },
            ),
            "inspect_links" | "links" | "external_links" => (
                scope.can_read && scope.allow_external_links,
                if scope.can_read && scope.allow_external_links {
                    "external-link capability granted; links are reported statically and never auto-fetched".into()
                } else {
                    format!(
                        "role {role:?} does not hold the explicit external-links capability"
                    )
                },
            ),
            "execute_macro" | "run_vba" | "execute_vba" => (
                false,
                "imported VBA and document macros never execute in IronDocuments; static inspection only"
                    .into(),
            ),
            other => (
                false,
                format!("unknown governed action '{other}'; denied by default"),
            ),
        };
        PolicyDecision {
            allowed,
            actor_id: actor.id,
            role,
            action: action.to_owned(),
            reason,
        }
    }

    /// Evaluate whether `actor` may include `command` in a proposal (`is_proposal = true`)
    /// or direct commit (`is_proposal = false`) against the current `log`.
    pub fn evaluate_command(
        &self,
        actor: &Actor,
        command: &Command,
        is_proposal: bool,
        log: &OpLog,
    ) -> PolicyDecision {
        let (role, scope) = self.effective(actor);
        let cmd_name = command_name(command);

        if is_proposal && !scope.can_propose {
            return PolicyDecision {
                allowed: false,
                actor_id: actor.id,
                role,
                action: cmd_name.into(),
                reason: format!("role {role:?} is not permitted to propose edits"),
            };
        }
        if !is_proposal && !scope.can_direct_commit {
            return PolicyDecision {
                allowed: false,
                actor_id: actor.id,
                role,
                action: cmd_name.into(),
                reason: format!(
                    "role {role:?} is not permitted to directly commit '{cmd_name}'; use propose_transaction"
                ),
            };
        }
        if let Some(allowed_cmds) = &scope.allowed_commands
            && !allowed_cmds.iter().any(|c| c == cmd_name)
        {
            return PolicyDecision {
                allowed: false,
                actor_id: actor.id,
                role,
                action: cmd_name.into(),
                reason: format!("role {role:?} does not allow command '{cmd_name}'"),
            };
        }
        if let Some(allowed_sections) = &scope.allowed_sections
            && let Some(section) = command_prose_section(command, log)
            && !allowed_sections.contains(&section)
        {
            return PolicyDecision {
                allowed: false,
                actor_id: actor.id,
                role,
                action: cmd_name.into(),
                reason: format!(
                    "actor {} ({role:?}) is scoped out of prose section {section} (allowed: {allowed_sections:?})",
                    actor.id
                ),
            };
        }
        if let Some(allowed_sheets) = &scope.allowed_sheets
            && let Some(sheet) = command_sheet(command)
            && !allowed_sheets.contains(&sheet)
        {
            return PolicyDecision {
                allowed: false,
                actor_id: actor.id,
                role,
                action: cmd_name.into(),
                reason: format!(
                    "actor {} ({role:?}) is scoped out of worksheet {sheet} (allowed: {allowed_sheets:?})",
                    actor.id
                ),
            };
        }
        PolicyDecision {
            allowed: true,
            actor_id: actor.id,
            role,
            action: cmd_name.into(),
            reason: "permitted by workspace policy".into(),
        }
    }

    /// Enforce policy across every command in a transaction or proposal batch.
    pub fn evaluate_transaction(
        &self,
        actor: &Actor,
        commands: &[Command],
        is_proposal: bool,
        log: &OpLog,
    ) -> Result<(), Refusal> {
        for command in commands {
            let decision = self.evaluate_command(actor, command, is_proposal, log);
            if !decision.allowed {
                return Err(Refusal {
                    because: format!("policy refusal: {}", decision.reason),
                });
            }
        }
        Ok(())
    }
}

/// Canonical snake_case command name matching serde's `#[serde(tag = "command")]`.
pub fn command_name(command: &Command) -> &'static str {
    match command {
        Command::SetPdfAnnotation { .. } => "set_pdf_annotation",
        Command::RemovePdfAnnotation { .. } => "remove_pdf_annotation",
        Command::EditNotebook { .. } => "edit_notebook",
        Command::SetNoteTask { .. } => "set_note_task",
        Command::InsertBlock { .. } => "insert_block",
        Command::ReplaceBlock { .. } => "replace_block",
        Command::DeleteBlock { .. } => "delete_block",
        Command::PlaceFrame { .. } => "place_frame",
        Command::EditTableCell { .. } => "edit_table_cell",
        Command::InsertTableRow { .. } => "insert_table_row",
        Command::DeleteTableRow { .. } => "delete_table_row",
        Command::EditListItem { .. } => "edit_list_item",
        Command::InsertListItem { .. } => "insert_list_item",
        Command::DeleteListItem { .. } => "delete_list_item",
        Command::EditNestedBlock { .. } => "edit_nested_block",
        Command::EditInlineRun { .. } => "edit_inline_run",
        Command::SetBlockStyle { .. } => "set_block_style",
        Command::SetTableAttributes { .. } => "set_table_attributes",
        Command::SetCell { .. } => "set_cell",
        Command::Recalculate => "recalculate",
        Command::RestoreBlock { .. } => "restore_block",
        Command::ClearCell { .. } => "clear_cell",
        Command::SetStyle { .. } => "set_style",
        Command::StructuralEdit { .. } => "structural_edit",
        Command::MergeCells { .. } => "merge_cells",
        Command::UnmergeCells { .. } => "unmerge_cells",
        Command::AddSheet { .. } => "add_sheet",
        Command::RemoveSheet { .. } => "remove_sheet",
        Command::RenameSheet { .. } => "rename_sheet",
        Command::MoveSheet { .. } => "move_sheet",
        Command::SetSheetHidden { .. } => "set_sheet_hidden",
        Command::Resize { .. } => "resize",
        Command::AddSlide { .. } => "add_slide",
        Command::RemoveSlide { .. } => "remove_slide",
        Command::DuplicateSlide { .. } => "duplicate_slide",
        Command::MoveSlide { .. } => "move_slide",
        Command::SetSlideTitle { .. } => "set_slide_title",
        Command::SetSlideNotes { .. } => "set_slide_notes",
        Command::Undo { .. } => "undo",
        Command::Redo { .. } => "redo",
    }
}

fn block_section(log: &OpLog, id: NodeId) -> Option<u32> {
    for op in log.ops() {
        if op.id == id
            && let Change::Insert { parent, .. } = &op.change
        {
            return Some(section_of_parent(*parent).unwrap_or(0));
        }
    }
    None
}

/// Resolve the zero-based prose section affected by `command`, if applicable.
pub fn command_prose_section(command: &Command, log: &OpLog) -> Option<u32> {
    match command {
        Command::InsertBlock { after, section, .. } => {
            if let Some(anchor) = after {
                block_section(log, *anchor).or(*section).or(Some(0))
            } else {
                Some(section.unwrap_or(0))
            }
        }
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
        | Command::SetTableAttributes { target, .. } => block_section(log, *target),
        _ => None,
    }
}

/// Resolve the zero-based worksheet index affected by `command`, if applicable.
pub fn command_sheet(command: &Command) -> Option<u32> {
    match command {
        Command::SetCell { sheet, .. }
        | Command::ClearCell { sheet, .. }
        | Command::SetStyle { sheet, .. }
        | Command::StructuralEdit { sheet, .. }
        | Command::MergeCells { sheet, .. }
        | Command::UnmergeCells { sheet, .. }
        | Command::RemoveSheet { sheet, .. }
        | Command::RenameSheet { sheet, .. }
        | Command::MoveSheet { sheet, .. }
        | Command::SetSheetHidden { sheet, .. }
        | Command::Resize { sheet, .. } => Some(*sheet),
        Command::AddSheet { index, .. } => *index,
        _ => None,
    }
}
