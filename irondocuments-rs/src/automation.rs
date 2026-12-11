// SPDX-License-Identifier: AGPL-3.0-or-later
//! Versioned plugin and automation API confined to declared NS-ONTO-001
//! capabilities, [`WorkspacePolicy`](crate::policy::WorkspacePolicy),
//! [`ResourceLimits`](crate::limits::ResourceLimits), and the shared command
//! executor.
//!
//! # Security & Governance Invariants
//! 1. **Version pinning:** Every [`PluginManifest`] and [`AutomationRequest`]
//!    must match [`AUTOMATION_API_VERSION`] (`"1.0"`) and [`AUTOMATION_SCHEMA`]
//!    (`1`). Unknown versions fail closed before touching any document.
//! 2. **NS-ONTO-001 capability confinement:** Every capability listed in a
//!    plugin's `declared_capabilities` must exist in
//!    [`crate::ontology::manifest`]. At invocation time, a plugin may only
//!    invoke capabilities it explicitly declared.
//! 3. **Executor & policy confinement:** Mutations never bypass the shared
//!    executor (`Editor::execute_with_limits` / `propose_with_limits`) and are
//!    subject to `WorkspacePolicy` role/scope/section/sheet/command checks.
//! 4. **Resource & cancellation ceilings:** Every plugin budget is clamped
//!    against the host's [`ResourceLimits`] (`clamp_to`), so a plugin can never
//!    widen its own limits, and cooperative [`CancelToken`] aborts cleanly.
//! 5. **Unconditional macro non-execution:** `AutomationAction::ExecuteMacro`
//!    is refused for every role (including `Reviewer`) and recorded in the
//!    bounded audit ring buffer.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::adf::oplog::Actor;
use crate::agent_ops::{self, QueryOptions, QueryPolicy};
use crate::command::{
    CANCELLED_REFUSAL, CancelToken, Command, EditAuthority, Revision, Transaction,
};
use crate::comments::{CitationRef, CommentAnchor};
use crate::editing::Editor;
use crate::id::NodeId;
use crate::limits::ResourceLimits;
use crate::policy::{Role, WorkspacePolicy};
use crate::writer::{self, ExportOptions};

/// Current semantic API version for the plugin/automation contract.
pub const AUTOMATION_API_VERSION: &str = "1.0";
/// Current wire schema version for [`AutomationRequest`].
pub const AUTOMATION_SCHEMA: u32 = 1;

/// Declarative manifest registered by an automation script or plugin before
/// invoking any document capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    /// Stable plugin identifier (`[a-z0-9._-]`, 1..=64 bytes).
    pub id: String,
    /// Plugin release version string (e.g. `"0.1.0"`).
    pub version: String,
    /// Required host API version; must equal [`AUTOMATION_API_VERSION`].
    pub api_version: String,
    /// Non-zero actor ID attributed in history, proposals, and comments.
    pub actor_id: u64,
    /// Human-readable actor name recorded in operation logs.
    pub actor_name: String,
    /// Workspace governance role assigned to this plugin.
    #[serde(default = "default_plugin_role")]
    pub role: Role,
    /// Exact NS-ONTO-001 capability names this plugin is permitted to invoke.
    pub declared_capabilities: Vec<String>,
    /// Requested per-operation budgets (always clamped to host ceiling).
    #[serde(default)]
    pub limits: ResourceLimits,
}

fn default_plugin_role() -> Role {
    Role::DraftingAgent
}

/// Typed, capability-confined actions a registered plugin may request.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AutomationAction {
    /// Read bounded, paginated block state (`document.edit_state`).
    InspectState {
        #[serde(default)]
        section: u32,
        #[serde(default)]
        offset: usize,
        #[serde(default)]
        limit: Option<usize>,
    },
    /// Search under an explicit visibility policy (`document.search`).
    Search {
        query: String,
        #[serde(default)]
        policy: QueryPolicy,
        #[serde(default)]
        offset: usize,
        #[serde(default)]
        limit: Option<usize>,
        #[serde(default)]
        expected_revision: Option<Revision>,
        #[serde(default)]
        expected_doc_id: Option<String>,
    },
    /// Verify a quotation by stable [`NodeId`] (`document.verify`).
    VerifyCitation {
        text: String,
        node: NodeId,
        #[serde(default)]
        doc_id: Option<String>,
        #[serde(default)]
        expected_revision: Option<Revision>,
    },
    /// Statically inspect embedded VBA / script containers (`document.inspect_macros`).
    InspectMacros,
    /// Statically enumerate hyperlinks and external references (`document.inspect_links`).
    InspectLinks,
    /// Read-only transaction preview (`document.transaction_preview`).
    PreviewTransaction {
        base_revision: Option<Revision>,
        commands: Vec<Command>,
    },
    /// Stage a validated proposal in the review queue (`document.proposal_create`).
    ProposeTransaction {
        base_revision: Option<Revision>,
        commands: Vec<Command>,
        #[serde(default)]
        rationale: String,
    },
    /// Directly execute a transaction (`document.transaction_apply`).
    ExecuteTransaction {
        base_revision: Option<Revision>,
        commands: Vec<Command>,
        #[serde(default)]
        rationale: Option<String>,
        #[serde(default)]
        idempotency_key: Option<String>,
    },
    /// Append an anchored comment thread outside content revision (`document.comments_add`).
    AddComment {
        #[serde(default = "default_doc_anchor")]
        anchor: CommentAnchor,
        body: String,
        #[serde(default)]
        citations: Vec<CitationRef>,
        #[serde(default)]
        linked_proposal: Option<NodeId>,
    },
    /// Run a budgeted exchange export (`document.convert`).
    Export {
        to: String,
        #[serde(default)]
        sheet: Option<usize>,
    },
    /// Query a read-only `WorkspacePolicy` verdict (`document.policy_evaluate`).
    EvaluatePolicy { target_action: String },
    /// Explicitly modeled macro execution attempt — unconditionally refused.
    ExecuteMacro { name: String },
}

fn default_doc_anchor() -> CommentAnchor {
    CommentAnchor::Document
}

impl AutomationAction {
    /// Exact NS-ONTO-001 capability name required for this action.
    pub fn required_capability(&self) -> &'static str {
        match self {
            Self::InspectState { .. } => "document.edit_state",
            Self::Search { .. } => "document.search",
            Self::VerifyCitation { .. } => "document.verify",
            Self::InspectMacros => "document.inspect_macros",
            Self::InspectLinks => "document.inspect_links",
            Self::PreviewTransaction { .. } => "document.transaction_preview",
            Self::ProposeTransaction { .. } => "document.proposal_create",
            Self::ExecuteTransaction { .. } => "document.transaction_apply",
            Self::AddComment { .. } => "document.comments_add",
            Self::Export { .. } => "document.convert",
            Self::EvaluatePolicy { .. } => "document.policy_evaluate",
            Self::ExecuteMacro { .. } => "execute_macro",
        }
    }

    /// Corresponding [`WorkspacePolicy::evaluate_action`] action name.
    pub fn policy_action(&self) -> &'static str {
        match self {
            Self::InspectState { .. } => "get_blocks",
            Self::Search { policy, .. } => match policy {
                QueryPolicy::Visible => "search",
                QueryPolicy::Hidden => "query_hidden",
                QueryPolicy::Forensic => "query_forensic",
            },
            Self::VerifyCitation { .. } => "verify",
            Self::InspectMacros => "inspect_macros",
            Self::InspectLinks => "inspect_links",
            Self::PreviewTransaction { .. } => "read",
            Self::ProposeTransaction { .. } => "propose_transaction",
            Self::ExecuteTransaction { .. } => "execute_transaction",
            Self::AddComment { .. } => "add_comment",
            Self::Export { .. } => "preview_export",
            Self::EvaluatePolicy { .. } => "read",
            Self::ExecuteMacro { .. } => "execute_macro",
        }
    }

    /// Whether executing this action can mutate the open document's log.
    pub fn mutates_document(&self) -> bool {
        matches!(
            self,
            Self::ProposeTransaction { .. }
                | Self::ExecuteTransaction { .. }
                | Self::AddComment { .. }
        )
    }
}

/// Versioned request envelope sent to [`AutomationHost::invoke`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationRequest {
    #[serde(default = "default_schema")]
    pub schema: u32,
    #[serde(default = "default_api_version")]
    pub api_version: String,
    pub plugin_id: String,
    pub action: AutomationAction,
    #[serde(default)]
    pub timestamp: u64,
}

fn default_schema() -> u32 {
    AUTOMATION_SCHEMA
}

fn default_api_version() -> String {
    AUTOMATION_API_VERSION.to_owned()
}

/// Structured response returned by [`AutomationHost::invoke`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationResponse {
    pub api_version: String,
    pub plugin_id: String,
    pub capability: String,
    pub allowed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
    pub mutated: bool,
    pub audit_sequence: u64,
}

/// Bounded audit record appended for every allowed or refused automation call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationAuditEntry {
    pub sequence: u64,
    pub timestamp: u64,
    pub plugin_id: String,
    pub actor_id: u64,
    pub capability: String,
    pub allowed: bool,
    pub detail: String,
}

/// Capability-confined automation host that validates plugin manifests against
/// NS-ONTO-001, enforces `WorkspacePolicy` and `ResourceLimits`, routes every
/// mutation through `Editor`, and retains a bounded audit log.
#[derive(Debug, Clone)]
pub struct AutomationHost {
    policy: WorkspacePolicy,
    host_limits: ResourceLimits,
    plugins: BTreeMap<String, PluginManifest>,
    audit: VecDeque<AutomationAuditEntry>,
    next_audit_seq: u64,
}

impl AutomationHost {
    /// Create a new host with the given workspace governance policy and ceiling
    /// [`ResourceLimits`].
    pub fn new(policy: WorkspacePolicy, host_limits: ResourceLimits) -> Self {
        Self {
            policy,
            host_limits,
            plugins: BTreeMap::new(),
            audit: VecDeque::new(),
            next_audit_seq: 1,
        }
    }

    /// Standard host using [`WorkspacePolicy::standard`] and [`ResourceLimits::strict`].
    pub fn standard() -> Self {
        Self::new(WorkspacePolicy::standard(), ResourceLimits::strict())
    }

    /// Host ceiling limits applied to all registered plugins.
    pub fn host_limits(&self) -> &ResourceLimits {
        &self.host_limits
    }

    /// Inspect the bounded audit log in chronological order.
    pub fn audit_log(&self) -> Vec<AutomationAuditEntry> {
        self.audit.iter().cloned().collect()
    }

    /// List registered plugin manifests.
    pub fn plugins(&self) -> Vec<&PluginManifest> {
        self.plugins.values().collect()
    }

    /// Validate and register a [`PluginManifest`].
    ///
    /// Rejects incompatible `api_version`, invalid IDs, actor ID `0`, forbidden
    /// macro execution claims, or any capability absent from
    /// [`crate::ontology::manifest`].
    pub fn register_plugin(&mut self, mut manifest: PluginManifest) -> Result<(), String> {
        if manifest.api_version != AUTOMATION_API_VERSION {
            return Err(format!(
                "unsupported automation api_version '{}'; this host supports '{}'",
                manifest.api_version, AUTOMATION_API_VERSION
            ));
        }
        if manifest.id.is_empty()
            || manifest.id.len() > 64
            || !manifest.id.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
            })
        {
            return Err(
                "plugin id must be 1..=64 ASCII lowercase alphanumeric, '.', '_', or '-' characters"
                    .into(),
            );
        }
        if manifest.actor_id == 0 {
            return Err("plugin actor_id 0 is reserved for the root".into());
        }
        if manifest.actor_name.trim().is_empty() {
            return Err("plugin actor_name must not be blank".into());
        }
        if manifest.declared_capabilities.is_empty() {
            return Err("plugin must declare at least one NS-ONTO-001 capability".into());
        }

        let valid_caps: BTreeSet<&str> = crate::ontology::manifest()
            .capabilities
            .iter()
            .map(|c| c.name)
            .collect();
        for cap in &manifest.declared_capabilities {
            if matches!(cap.as_str(), "execute_macro" | "run_vba" | "execute_vba") {
                return Err(
                    "imported VBA and document macros never execute in IronDocuments; cannot declare execution capability"
                        .into(),
                );
            }
            if !valid_caps.contains(cap.as_str()) {
                return Err(format!(
                    "undeclared NS-ONTO-001 capability '{cap}'; plugins may only request capabilities declared in irondocuments::ontology::manifest()"
                ));
            }
        }

        // Clamp plugin budgets to the host's ceiling so a manifest can never escalate limits.
        manifest.limits = manifest.limits.clamp_to(&self.host_limits);

        // Bind the plugin actor's role in the host's WorkspacePolicy if not already configured.
        if !self
            .policy
            .actors
            .iter()
            .any(|a| a.actor_id == manifest.actor_id)
        {
            self.policy.set_actor(
                manifest.actor_id,
                manifest.role,
                manifest.role.default_scope(),
                &manifest.id,
            );
        }

        self.plugins.insert(manifest.id.clone(), manifest);
        Ok(())
    }

    fn record_audit(
        &mut self,
        timestamp: u64,
        plugin_id: &str,
        actor_id: u64,
        capability: &str,
        allowed: bool,
        detail: impl Into<String>,
    ) -> u64 {
        let seq = self.next_audit_seq;
        self.next_audit_seq += 1;
        let cap = self.host_limits.max_audit_entries.max(1);
        while self.audit.len() >= cap {
            self.audit.pop_front();
        }
        self.audit.push_back(AutomationAuditEntry {
            sequence: seq,
            timestamp,
            plugin_id: plugin_id.to_owned(),
            actor_id,
            capability: capability.to_owned(),
            allowed,
            detail: detail.into(),
        });
        seq
    }

    fn refuse(
        &mut self,
        req: &AutomationRequest,
        actor_id: u64,
        capability: &str,
        reason: impl Into<String>,
    ) -> AutomationResponse {
        let reason_str = reason.into();
        let seq = self.record_audit(
            req.timestamp,
            &req.plugin_id,
            actor_id,
            capability,
            false,
            &reason_str,
        );
        AutomationResponse {
            api_version: AUTOMATION_API_VERSION.to_owned(),
            plugin_id: req.plugin_id.clone(),
            capability: capability.to_owned(),
            allowed: false,
            result: None,
            refusal: Some(reason_str),
            mutated: false,
            audit_sequence: seq,
        }
    }

    /// Invoke one capability-confined [`AutomationRequest`] against an open [`Editor`].
    pub fn invoke(
        &mut self,
        editor: &mut Editor,
        req: &AutomationRequest,
        cancel: Option<&CancelToken>,
    ) -> AutomationResponse {
        let capability = req.action.required_capability();

        // 0. Schema & version pinning
        if req.schema != AUTOMATION_SCHEMA {
            return self.refuse(
                req,
                0,
                capability,
                format!(
                    "unsupported automation schema {}; expected {}",
                    req.schema, AUTOMATION_SCHEMA
                ),
            );
        }
        if req.api_version != AUTOMATION_API_VERSION {
            return self.refuse(
                req,
                0,
                capability,
                format!(
                    "unsupported automation api_version '{}'; expected '{}'",
                    req.api_version, AUTOMATION_API_VERSION
                ),
            );
        }

        // 1. Registered plugin lookup
        let Some(plugin) = self.plugins.get(&req.plugin_id).cloned() else {
            return self.refuse(
                req,
                0,
                capability,
                format!("unknown or unregistered plugin '{}'", req.plugin_id),
            );
        };

        let actor = Actor {
            id: plugin.actor_id,
            name: plugin.actor_name.clone(),
            is_agent: !matches!(plugin.role, Role::Viewer | Role::Reviewer),
        };

        // 2. Cooperative cancellation check
        if cancel.is_some_and(CancelToken::is_cancelled) {
            return self.refuse(req, actor.id, capability, CANCELLED_REFUSAL);
        }

        // 3. Unconditional macro execution refusal
        if let AutomationAction::ExecuteMacro { name } = &req.action {
            return self.refuse(
                req,
                actor.id,
                capability,
                format!(
                    "imported VBA and document macros never execute in IronDocuments (refused macro '{name}')"
                ),
            );
        }

        // 4. Gate A — Manifest capability confinement
        if !plugin.declared_capabilities.iter().any(|c| c == capability) {
            return self.refuse(
                req,
                actor.id,
                capability,
                format!(
                    "plugin '{}' did not declare NS-ONTO-001 capability '{}'",
                    plugin.id, capability
                ),
            );
        }

        // 5. Gate B — WorkspacePolicy governance check
        let policy_action = req.action.policy_action();
        let decision = self.policy.evaluate_action(&actor, policy_action);
        if !decision.allowed {
            return self.refuse(req, actor.id, capability, decision.reason);
        }

        let limits = plugin.limits.clamp_to(&self.host_limits);

        // 6. Gate C — Dispatch strictly through shared executor & budgeted read APIs
        let exec_result: Result<(Value, bool), String> = match &req.action {
            AutomationAction::InspectState {
                section,
                offset,
                limit,
            } => {
                let capped = limit
                    .unwrap_or(limits.max_query_results)
                    .clamp(1, limits.max_query_results.max(1));
                Ok((editor.state_paginated(*section, *offset, capped), false))
            }
            AutomationAction::Search {
                query,
                policy,
                offset,
                limit,
                expected_revision,
                expected_doc_id,
            } => {
                let capped = limit
                    .unwrap_or(limits.max_query_results)
                    .clamp(1, limits.max_query_results.max(1));
                let opts = QueryOptions {
                    policy: *policy,
                    offset: *offset,
                    limit: Some(capped),
                    expected_revision: *expected_revision,
                    expected_doc_id: expected_doc_id.clone(),
                };
                agent_ops::search_with_options(
                    editor.document().data(),
                    editor.document(),
                    query,
                    &opts,
                )
                .map(|v| (v, false))
                .map_err(|e| e.to_string())
            }
            AutomationAction::VerifyCitation {
                text,
                node,
                doc_id,
                expected_revision,
            } => agent_ops::verify_with_options(
                editor.document().data(),
                text,
                *node,
                doc_id.as_deref(),
                expected_revision.as_ref(),
            )
            .map(|v| (v, false))
            .map_err(|e| e.to_string()),
            AutomationAction::InspectMacros => {
                agent_ops::inspect_macros(editor.document().data(), editor.document())
                    .map(|v| (v, false))
                    .map_err(|e| e.to_string())
            }
            AutomationAction::InspectLinks => {
                agent_ops::inspect_links(editor.document().data(), editor.document())
                    .map(|v| (v, false))
                    .map_err(|e| e.to_string())
            }
            AutomationAction::PreviewTransaction {
                base_revision,
                commands,
            } => {
                if let Err(e) = limits.check_commands(commands.len()) {
                    Err(e.to_string())
                } else {
                    let tx = Transaction {
                        idempotency_key: None,
                        actor: actor.id,
                        base_revision: *base_revision,
                        coalesce: None,
                        rationale: None,
                        timestamp: req.timestamp,
                        commands: commands.clone(),
                    };
                    editor
                        .preview_cancellable(
                            actor.clone(),
                            EditAuthority {
                                actor: actor.id,
                                can_edit: true,
                            },
                            tx,
                            cancel,
                        )
                        .map(|p| (json!({ "preview": p }), false))
                        .map_err(|r| r.because)
                }
            }
            AutomationAction::ProposeTransaction {
                base_revision,
                commands,
                rationale,
            } => {
                let tx = Transaction {
                    idempotency_key: None,
                    actor: actor.id,
                    base_revision: *base_revision,
                    coalesce: None,
                    rationale: (!rationale.is_empty()).then(|| rationale.clone()),
                    timestamp: req.timestamp,
                    commands: commands.clone(),
                };
                editor
                    .propose_with_limits(
                        actor.clone(),
                        EditAuthority {
                            actor: actor.id,
                            can_edit: false,
                        },
                        tx,
                        rationale,
                        &limits,
                        Some(&self.policy),
                        cancel,
                    )
                    .map(|receipt| (json!({ "proposal": receipt }), true))
                    .map_err(|r| r.because)
            }
            AutomationAction::ExecuteTransaction {
                base_revision,
                commands,
                rationale,
                idempotency_key,
            } => {
                let tx = Transaction {
                    idempotency_key: idempotency_key.clone(),
                    actor: actor.id,
                    base_revision: *base_revision,
                    coalesce: None,
                    rationale: rationale.clone(),
                    timestamp: req.timestamp,
                    commands: commands.clone(),
                };
                editor
                    .execute_with_limits(
                        actor.clone(),
                        EditAuthority {
                            actor: actor.id,
                            can_edit: true,
                        },
                        tx,
                        &limits,
                        Some(&self.policy),
                        cancel,
                    )
                    .map(|receipt| (json!({ "receipt": receipt }), true))
                    .map_err(|r| r.because)
            }
            AutomationAction::AddComment {
                anchor,
                body,
                citations,
                linked_proposal,
            } => editor
                .add_comment(
                    actor.clone(),
                    anchor.clone(),
                    body,
                    citations.clone(),
                    *linked_proposal,
                    actor.is_agent,
                    req.timestamp,
                )
                .map(|thread| {
                    (
                        json!({
                            "thread": thread,
                            "comments_revision": editor.comments_revision(),
                        }),
                        true,
                    )
                })
                .map_err(|r| r.because),
            AutomationAction::Export { to, sheet } => {
                let semantic = editor.document().semantic_view();
                let opts = ExportOptions {
                    sheet_index: *sheet,
                    has_pdf_annotations: editor.document().original_pdf().is_some(),
                    cancel,
                    limits: Some(&limits),
                    on_progress: None,
                };
                writer::export_with_options(Some(&semantic), editor.workbook(), to, opts)
                    .map(|res| {
                        (
                            json!({
                                "format": res.format,
                                "mime_type": res.mime_type,
                                "extension": res.extension,
                                "byte_count": res.bytes.len(),
                                "preview": res.preview,
                            }),
                            false,
                        )
                    })
                    .map_err(|e| e.to_string())
            }
            AutomationAction::EvaluatePolicy { target_action } => {
                let d = self.policy.evaluate_action(&actor, target_action);
                Ok((json!({ "decision": d }), false))
            }
            AutomationAction::ExecuteMacro { .. } => unreachable!("handled unconditionally above"),
        };

        match exec_result {
            Ok((val, mutated)) => {
                let seq = self.record_audit(
                    req.timestamp,
                    &plugin.id,
                    actor.id,
                    capability,
                    true,
                    if mutated { "committed" } else { "completed" },
                );
                AutomationResponse {
                    api_version: AUTOMATION_API_VERSION.to_owned(),
                    plugin_id: plugin.id,
                    capability: capability.to_owned(),
                    allowed: true,
                    result: Some(val),
                    refusal: None,
                    mutated,
                    audit_sequence: seq,
                }
            }
            Err(why) => self.refuse(req, actor.id, capability, why),
        }
    }
}
