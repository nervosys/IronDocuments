// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stage 7 Hardening & Capability-Confined Automation API Suite:
//!   1. Configurable `ResourceLimits` (input size, ZIP entry bomb, ZIP
//!      uncompressed bomb, export size ceiling, command batch limit,
//!      malformed/truncated fuzz corpus, and `CancelToken` cancellation)
//!   2. Disk-exhaustion (`StorageFull` / `WriteZero`) atomic save protection
//!      preserving byte-identical committed ADF with zero temp leftovers
//!   3. Versioned (`1.0`) capability-confined Automation API across Library,
//!      CLI (`irondoc automate`), and MCP (`run_automation`) with NS-ONTO-001
//!      manifest confinement, `WorkspacePolicy`, clamped budgets, unconditional
//!      macro non-execution, and bounded audit ring buffer

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcCommand, Stdio};

use irondocuments::adf::oplog::Actor;
use irondocuments::agent_ops::QueryPolicy;
use irondocuments::automation::{
    AUTOMATION_API_VERSION, AUTOMATION_SCHEMA, AutomationAction, AutomationHost, AutomationRequest,
    PluginManifest,
};
use irondocuments::command::{CANCELLED_REFUSAL, CancelToken, Command, EditAuthority, Transaction};
use irondocuments::container::{zip::ZipArchive, zip_write};
use irondocuments::doc::Block;
use irondocuments::document::Document;
use irondocuments::editing::Editor;
use irondocuments::file_io::{stage_atomic, verify_adf};
use irondocuments::limits::ResourceLimits;
use irondocuments::policy::{Role, WorkspacePolicy};
use irondocuments::writer::{self, ExportOptions};
use irondocuments::{PdfError, adf, templates};
use serde_json::{Value, json};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "irondoc-stage7-hardening-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir.canonicalize().expect("canonicalize"))
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct McpClient {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    next_id: u64,
}

impl McpClient {
    fn spawn(root: &Path) -> Self {
        let exe = env!("CARGO_BIN_EXE_irondoc");
        let mut child = ProcCommand::new(exe)
            .arg("mcp")
            .env("APDF_MCP_ROOTS", root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn irondoc mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut client = Self {
            child,
            stdin,
            stdout,
            next_id: 1,
        };
        let init = client.call_raw("initialize", json!({ "protocolVersion": "2025-06-18" }));
        assert!(init.get("result").is_some(), "initialize failed: {init}");
        client
    }

    fn call_raw(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        writeln!(self.stdin, "{req}").expect("write mcp");
        self.stdin.flush().expect("flush mcp");
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("read mcp");
        serde_json::from_str(&line).expect("parse mcp json")
    }

    fn call_tool_json(&mut self, name: &str, args: Value) -> Value {
        let resp = self.call_raw("tools/call", json!({ "name": name, "arguments": args }));
        assert!(
            resp["result"].get("isError") != Some(&json!(true)),
            "MCP tool {name} returned error: {resp}"
        );
        let text = resp["result"]["content"][0]["text"]
            .as_str()
            .expect("tool text");
        serde_json::from_str(text).expect("tool json")
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn configurable_resource_limits_block_oversized_inputs_zip_bombs_malformed_bytes_and_cancellations()
{
    // 1. Input byte ceiling
    let tiny_limits = ResourceLimits {
        max_input_bytes: 32,
        ..ResourceLimits::default()
    };
    let big_md = b"# Heading\n\nThis document is intentionally longer than thirty-two bytes.\n";
    let err = Document::open_with_limits(big_md, Some("big.md"), &tiny_limits, None).unwrap_err();
    assert!(
        matches!(err, PdfError::ResourceLimit(_)),
        "expected ResourceLimit for oversized input, got {err:?}"
    );

    // 2. ZIP entry-count bomb defense
    let many_entries: Vec<(String, Vec<u8>)> = (0..25)
        .map(|i| (format!("part_{i}.txt"), b"hello".to_vec()))
        .collect();
    let many_zip = zip_write::write(&many_entries).unwrap();
    let entry_limit = ResourceLimits {
        max_zip_entries: 10,
        ..ResourceLimits::default()
    };
    let err = ZipArchive::open_with_limits(&many_zip, &entry_limit)
        .err()
        .expect("expected ZIP entry limit error");
    assert!(
        matches!(err, PdfError::ResourceLimit(_)),
        "expected ResourceLimit for ZIP entry bomb, got {err:?}"
    );
    let err =
        Document::open_with_limits(&many_zip, Some("bomb.docx"), &entry_limit, None).unwrap_err();
    assert!(
        matches!(err, PdfError::ResourceLimit(_)),
        "Document::open_with_limits must reject ZIP entry bomb before parsing: {err:?}"
    );

    // 3. ZIP uncompressed size bomb defense (highly compressible zeroes)
    let bomb_zip =
        zip_write::write(&[("word/document.xml".into(), vec![b'A'; 32 * 1024])]).unwrap();
    let uncomp_limit = ResourceLimits {
        max_zip_uncompressed_bytes: 4096,
        max_zip_entry_bytes: 4096,
        ..ResourceLimits::default()
    };
    let err =
        Document::open_with_limits(&bomb_zip, Some("bomb.docx"), &uncomp_limit, None).unwrap_err();
    assert!(
        matches!(err, PdfError::ResourceLimit(_)),
        "expected ResourceLimit for ZIP uncompressed bomb, got {err:?}"
    );

    // 4. Malformed / truncated container fuzzing never panics
    let malformed_samples: &[(&str, &[u8])] = &[
        ("trunc.pdf", b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog"),
        ("trunc.docx", b"PK\x03\x04\x14\x00\x00\x00\x08\x00corrupt"),
        ("trunc.adf", b"ADF1\x00\x00\x00\x01\xff\xff"),
        ("trunc.xls", b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1truncated"),
        ("empty.pdf", b""),
    ];
    let strict = ResourceLimits::strict();
    for (name, bytes) in malformed_samples {
        let res = Document::open_with_limits(bytes, Some(name), &strict, None);
        assert!(
            res.is_err(),
            "malformed sample {name} should return Err rather than succeeding"
        );
    }

    // 5. Cooperative cancellation on open, export, and transaction execution
    let cancel = CancelToken::new();
    cancel.cancel();
    let open_cancel =
        Document::open_with_limits(b"# Hi\n", Some("hi.md"), &strict, Some(&cancel)).unwrap_err();
    assert!(open_cancel.to_string().contains(CANCELLED_REFUSAL));

    let inst = templates::instantiate("exec_brief", &BTreeMap::new()).unwrap();
    let doc = Document::open(&inst.bytes).unwrap();
    let sem = doc.semantic_view();
    let exp_cancel = writer::export_with_options(
        Some(&sem),
        None,
        "pdf",
        ExportOptions {
            cancel: Some(&cancel),
            ..ExportOptions::default()
        },
    )
    .unwrap_err();
    assert!(exp_cancel.to_string().contains(CANCELLED_REFUSAL));

    // 6. Export byte ceiling
    let tiny_export = ResourceLimits {
        max_export_bytes: 64,
        ..ResourceLimits::default()
    };
    let exp_limit = writer::export_with_options(
        Some(&sem),
        None,
        "pdf",
        ExportOptions {
            limits: Some(&tiny_export),
            ..ExportOptions::default()
        },
    )
    .unwrap_err();
    assert!(
        matches!(exp_limit, PdfError::ResourceLimit(_)),
        "expected ResourceLimit on oversized export, got {exp_limit:?}"
    );

    // 7. Per-transaction command count budget
    let mut editor = Editor::open(&inst.bytes, Some("brief.adf")).unwrap();
    let rev_before = editor.revision();
    let cmd_limit = ResourceLimits {
        max_commands_per_tx: 1,
        ..ResourceLimits::default()
    };
    let tx_err = editor
        .execute_with_limits(
            Actor {
                id: 1,
                name: "User".into(),
                is_agent: false,
            },
            EditAuthority {
                actor: 1,
                can_edit: true,
            },
            Transaction {
                idempotency_key: None,
                actor: 1,
                base_revision: rev_before,
                coalesce: None,
                rationale: None,
                timestamp: 10,
                commands: vec![
                    Command::InsertBlock {
                        after: None,
                        section: Some(0),
                        block: Block::paragraph("First"),
                    },
                    Command::InsertBlock {
                        after: None,
                        section: Some(0),
                        block: Block::paragraph("Second"),
                    },
                ],
            },
            &cmd_limit,
            None,
            None,
        )
        .unwrap_err();
    assert!(tx_err.because.contains("exceeding configured limit 1"));
    assert_eq!(
        editor.revision(),
        rev_before,
        "refused batch must leave revision unchanged"
    );
}

#[test]
fn disk_exhaustion_during_verified_adf_save_preserves_original_with_zero_temp_leftovers() {
    let dir = TempDir::new("disk-full");
    let target = dir.path().join("committed.adf");
    let original = templates::instantiate("exec_brief", &BTreeMap::new())
        .unwrap()
        .bytes;
    std::fs::write(&target, &original).unwrap();

    // Build a newer valid ADF payload that fails mid-write with StorageFull or WriteZero.
    let mut ed = Editor::open(&original, Some("committed.adf")).unwrap();
    let rev = ed.revision();
    ed.execute(
        Actor {
            id: 1,
            name: "User".into(),
            is_agent: false,
        },
        EditAuthority {
            actor: 1,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 1,
            base_revision: rev,
            coalesce: None,
            rationale: Some("Disk exhaustion test".into()),
            timestamp: 100,
            commands: vec![Command::InsertBlock {
                after: None,
                section: Some(0),
                block: Block::paragraph("Replacement that hits ENOSPC."),
            }],
        },
    )
    .unwrap();
    let replacement = ed.save("committed.adf").unwrap();

    for (kind, cut) in [
        (io::ErrorKind::StorageFull, 0usize),
        (io::ErrorKind::StorageFull, replacement.len() / 2),
        (
            io::ErrorKind::StorageFull,
            replacement.len().saturating_sub(1),
        ),
        (io::ErrorKind::WriteZero, replacement.len() / 3),
    ] {
        let res = stage_atomic(
            &target,
            &replacement,
            &|file, bytes| {
                if cut > 0 {
                    file.write_all(&bytes[..cut])?;
                }
                Err(io::Error::new(kind, "simulated disk exhaustion"))
            },
            Some(&verify_adf),
            false,
        );
        assert!(res.is_err(), "simulated {kind:?} at offset {cut} must fail");
        assert_eq!(
            std::fs::read(&target).unwrap(),
            original,
            "original committed ADF must stay byte-identical after {kind:?}"
        );
        adf::verify(&std::fs::read(&target).unwrap()).unwrap();

        let leftover_entries: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            leftover_entries,
            vec!["committed.adf".to_string()],
            "no temporary staging files may remain after {kind:?}"
        );
    }
}

#[test]
fn versioned_automation_api_confines_plugins_to_declared_capabilities_policy_and_executor() {
    let dir = TempDir::new("automation");
    let inst = templates::instantiate("exec_brief", &BTreeMap::new()).unwrap();
    let adf_path = dir.path().join("brief.adf");
    std::fs::write(&adf_path, &inst.bytes).unwrap();

    let host_limits = ResourceLimits {
        max_commands_per_tx: 2,
        max_query_results: 2,
        max_audit_entries: 4,
        ..ResourceLimits::strict()
    };
    let mut host = AutomationHost::new(WorkspacePolicy::standard(), host_limits);

    // 1. Reject incompatible API version
    let bad_ver = PluginManifest {
        id: "bad-ver".into(),
        version: "0.1.0".into(),
        api_version: "2.0".into(),
        actor_id: 50,
        actor_name: "BadVer".into(),
        role: Role::DraftingAgent,
        declared_capabilities: vec!["document.edit_state".into()],
        limits: ResourceLimits::default(),
    };
    assert!(
        host.register_plugin(bad_ver)
            .unwrap_err()
            .contains("unsupported automation api_version")
    );

    // 2. Reject undeclared NS-ONTO-001 capability
    let bad_cap = PluginManifest {
        id: "evil-plugin".into(),
        version: "0.1.0".into(),
        api_version: AUTOMATION_API_VERSION.into(),
        actor_id: 51,
        actor_name: "Evil".into(),
        role: Role::DraftingAgent,
        declared_capabilities: vec!["evil.shell_exec".into()],
        limits: ResourceLimits::default(),
    };
    assert!(
        host.register_plugin(bad_cap)
            .unwrap_err()
            .contains("undeclared NS-ONTO-001 capability")
    );

    // 3. Reject declaring macro execution
    let bad_macro = PluginManifest {
        id: "macro-plugin".into(),
        version: "0.1.0".into(),
        api_version: AUTOMATION_API_VERSION.into(),
        actor_id: 52,
        actor_name: "MacroBot".into(),
        role: Role::Reviewer,
        declared_capabilities: vec!["execute_macro".into()],
        limits: ResourceLimits::default(),
    };
    assert!(
        host.register_plugin(bad_macro)
            .unwrap_err()
            .contains("never execute")
    );

    // 4. Register legitimate drafting plugin requesting overly wide limits -> host clamps them!
    let drafting_manifest = PluginManifest {
        id: "drafting-assistant".into(),
        version: "1.2.0".into(),
        api_version: AUTOMATION_API_VERSION.into(),
        actor_id: 60,
        actor_name: "Drafting Assistant".into(),
        role: Role::DraftingAgent,
        declared_capabilities: vec![
            "document.edit_state".into(),
            "document.search".into(),
            "document.proposal_create".into(),
            "document.convert".into(),
        ],
        limits: ResourceLimits {
            max_commands_per_tx: 999_999,
            max_query_results: 999_999,
            ..ResourceLimits::default()
        },
    };
    host.register_plugin(drafting_manifest.clone()).unwrap();

    // Register a Reviewer plugin to verify even Reviewer cannot execute macros.
    let reviewer_manifest = PluginManifest {
        id: "reviewer-bot".into(),
        version: "1.0.0".into(),
        api_version: AUTOMATION_API_VERSION.into(),
        actor_id: 61,
        actor_name: "Reviewer".into(),
        role: Role::Reviewer,
        declared_capabilities: vec!["document.edit_state".into()],
        limits: ResourceLimits::strict(),
    };
    host.register_plugin(reviewer_manifest).unwrap();

    let mut editor = Editor::open(&inst.bytes, Some("brief.adf")).unwrap();
    let rev0 = editor.revision();

    // Allowed: bounded InspectState (clamped to host max_query_results = 2!)
    let state_resp = host.invoke(
        &mut editor,
        &AutomationRequest {
            schema: AUTOMATION_SCHEMA,
            api_version: AUTOMATION_API_VERSION.into(),
            plugin_id: "drafting-assistant".into(),
            action: AutomationAction::InspectState {
                section: 0,
                offset: 0,
                limit: Some(50),
            },
            timestamp: 1001,
        },
        None,
    );
    assert!(state_resp.allowed, "InspectState refused: {state_resp:?}");
    assert_eq!(state_resp.result.as_ref().unwrap()["limit"], json!(2));

    // Allowed: ProposeTransaction within clamped max_commands_per_tx = 2
    let prop_resp = host.invoke(
        &mut editor,
        &AutomationRequest {
            schema: AUTOMATION_SCHEMA,
            api_version: AUTOMATION_API_VERSION.into(),
            plugin_id: "drafting-assistant".into(),
            action: AutomationAction::ProposeTransaction {
                base_revision: rev0,
                commands: vec![Command::InsertBlock {
                    after: None,
                    section: Some(0),
                    block: Block::paragraph("Plugin-staged executive update."),
                }],
                rationale: "Automated summary addition".into(),
            },
            timestamp: 1002,
        },
        None,
    );
    assert!(
        prop_resp.allowed && prop_resp.mutated,
        "proposal failed: {prop_resp:?}"
    );
    assert_eq!(editor.proposals().len(), 1);
    assert_eq!(
        editor.revision(),
        rev0,
        "proposal must not mutate content revision"
    );

    // Refused (Gate A): undeclared ExecuteTransaction
    let exec_resp = host.invoke(
        &mut editor,
        &AutomationRequest {
            schema: AUTOMATION_SCHEMA,
            api_version: AUTOMATION_API_VERSION.into(),
            plugin_id: "drafting-assistant".into(),
            action: AutomationAction::ExecuteTransaction {
                base_revision: rev0,
                commands: vec![Command::InsertBlock {
                    after: None,
                    section: Some(0),
                    block: Block::paragraph("Unauthorized direct write"),
                }],
                rationale: None,
                idempotency_key: None,
            },
            timestamp: 1003,
        },
        None,
    );
    assert!(!exec_resp.allowed && !exec_resp.mutated);
    assert!(
        exec_resp
            .refusal
            .as_deref()
            .unwrap_or("")
            .contains("did not declare")
    );

    // Refused (Gate B): DraftingAgent cannot run Hidden query policy
    let hidden_resp = host.invoke(
        &mut editor,
        &AutomationRequest {
            schema: AUTOMATION_SCHEMA,
            api_version: AUTOMATION_API_VERSION.into(),
            plugin_id: "drafting-assistant".into(),
            action: AutomationAction::Search {
                query: "secret".into(),
                policy: QueryPolicy::Hidden,
                offset: 0,
                limit: Some(5),
                expected_revision: None,
                expected_doc_id: None,
            },
            timestamp: 1004,
        },
        None,
    );
    assert!(!hidden_resp.allowed);
    assert!(
        hidden_resp
            .refusal
            .as_deref()
            .unwrap_or("")
            .contains("cannot run hidden")
    );

    // Refused (Gate C): Exceeds host-clamped max_commands_per_tx = 2
    let big_tx_resp = host.invoke(
        &mut editor,
        &AutomationRequest {
            schema: AUTOMATION_SCHEMA,
            api_version: AUTOMATION_API_VERSION.into(),
            plugin_id: "drafting-assistant".into(),
            action: AutomationAction::ProposeTransaction {
                base_revision: rev0,
                commands: vec![
                    Command::InsertBlock {
                        after: None,
                        section: Some(0),
                        block: Block::paragraph("1"),
                    },
                    Command::InsertBlock {
                        after: None,
                        section: Some(0),
                        block: Block::paragraph("2"),
                    },
                    Command::InsertBlock {
                        after: None,
                        section: Some(0),
                        block: Block::paragraph("3"),
                    },
                ],
                rationale: "Too many commands".into(),
            },
            timestamp: 1005,
        },
        None,
    );
    assert!(!big_tx_resp.allowed);
    assert!(
        big_tx_resp
            .refusal
            .as_deref()
            .unwrap_or("")
            .contains("exceeding configured limit 2")
    );

    // Refused unconditionally: ExecuteMacro even for Reviewer role!
    let macro_resp = host.invoke(
        &mut editor,
        &AutomationRequest {
            schema: AUTOMATION_SCHEMA,
            api_version: AUTOMATION_API_VERSION.into(),
            plugin_id: "reviewer-bot".into(),
            action: AutomationAction::ExecuteMacro {
                name: "AutoOpen".into(),
            },
            timestamp: 1006,
        },
        None,
    );
    assert!(!macro_resp.allowed);
    assert!(
        macro_resp
            .refusal
            .as_deref()
            .unwrap_or("")
            .contains("never execute")
    );

    // Bounded audit ring buffer capped at 4 entries across 6 calls (sequences 3..=6)!
    let audit = host.audit_log();
    assert_eq!(audit.len(), 4, "audit ring buffer must stay bounded at 4");
    assert_eq!(audit.first().unwrap().sequence, 3);
    assert_eq!(audit.last().unwrap().sequence, 6);

    // 5. CLI `irondoc automate` & MCP `run_automation` parity staging a proposal into ADF
    let manifest_file = dir.path().join("plugin.json");
    let request_file = dir.path().join("request.json");
    let cli_out = dir.path().join("cli_automated.adf");
    let mcp_out = dir.path().join("mcp_automated.adf");

    let req_obj = AutomationRequest {
        schema: AUTOMATION_SCHEMA,
        api_version: AUTOMATION_API_VERSION.into(),
        plugin_id: "drafting-assistant".into(),
        action: AutomationAction::ProposeTransaction {
            base_revision: rev0,
            commands: vec![Command::InsertBlock {
                after: None,
                section: Some(0),
                block: Block::paragraph("Staged via versioned Automation API."),
            }],
            rationale: "Cross-surface automation check".into(),
        },
        timestamp: 2000,
    };
    std::fs::write(
        &manifest_file,
        serde_json::to_vec_pretty(&drafting_manifest).unwrap(),
    )
    .unwrap();
    std::fs::write(&request_file, serde_json::to_vec_pretty(&req_obj).unwrap()).unwrap();

    let exe = env!("CARGO_BIN_EXE_irondoc");
    let cli = ProcCommand::new(exe)
        .args([
            "automate",
            adf_path.to_str().unwrap(),
            "--manifest",
            manifest_file.to_str().unwrap(),
            "--request",
            request_file.to_str().unwrap(),
            "--output",
            cli_out.to_str().unwrap(),
        ])
        .output()
        .expect("run irondoc automate");
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let cli_json: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(cli_json["response"]["allowed"], json!(true));
    assert_eq!(cli_json["response"]["mutated"], json!(true));
    let cli_ed =
        Editor::open(&std::fs::read(&cli_out).unwrap(), Some("cli_automated.adf")).unwrap();
    assert_eq!(cli_ed.proposals().len(), 1);

    let mut mcp = McpClient::spawn(dir.path());
    let mcp_res = mcp.call_tool_json(
        "run_automation",
        json!({
            "path": adf_path.to_str().unwrap(),
            "manifest": drafting_manifest,
            "request": req_obj,
            "output": mcp_out.to_str().unwrap(),
        }),
    );
    assert_eq!(mcp_res["response"]["allowed"], json!(true));
    assert_eq!(mcp_res["response"]["mutated"], json!(true));
    let mcp_ed =
        Editor::open(&std::fs::read(&mcp_out).unwrap(), Some("mcp_automated.adf")).unwrap();
    assert_eq!(mcp_ed.proposals().len(), 1);
}
