// SPDX-License-Identifier: AGPL-3.0-or-later
//! The staged-change review queue: propose, review, persist, merge, recover.
//!
//! Every rule here is checked through the same `Editor` surface the CLI, MCP
//! and reader use, except the replica test, which works on logs directly
//! because that is where replicas meet.

use irondocuments::{
    adf::{
        AdfDoc,
        oplog::{Actor, OpLog},
        recover,
    },
    command::{Command, EditAuthority, Transaction},
    doc::Block,
    editing::{self, AGENT_ACTOR, Editor, USER_ACTOR},
    id::NodeId,
    proposal::{self, ProposalReceipt, State},
};
use serde_json::{Value, json};

fn agent(id: u64) -> Actor {
    Actor {
        id,
        name: "agent".into(),
        is_agent: true,
    }
}

fn user(id: u64) -> Actor {
    Actor {
        id,
        name: "user".into(),
        is_agent: false,
    }
}

/// Authority for an actor. Agents propose with `can_edit` false; a reviewer has
/// it.
fn authority(actor: u64, can_edit: bool) -> EditAuthority {
    EditAuthority { actor, can_edit }
}

fn insert_request(state: &Value, actor: u64, text: &str) -> Transaction {
    let value = json!({
        "base_revision": state["revision"],
        "commands": [{"command": "insert_block", "after": null, "block": Block::paragraph(text)}]
    });
    editing::request(&value, actor, 10).unwrap()
}

/// An agent proposes inserting `text` at the top of the document.
fn propose_insert(
    editor: &mut Editor,
    actor: u64,
    text: &str,
    rationale: &str,
) -> Result<ProposalReceipt, irondocuments::command::Refusal> {
    let request = insert_request(&editor.state(), actor, text);
    editor.propose(agent(actor), authority(actor, false), request, rationale)
}

fn fresh() -> Editor {
    Editor::open(b"Original.\n", Some("report.md")).unwrap()
}

fn blocks_of(state: &Value) -> Value {
    state["blocks"].clone()
}

#[test]
fn a_proposal_is_listed_then_accepted_with_exactly_the_previewed_change() {
    let mut editor = fresh();
    let before = editor.state();

    let receipt = propose_insert(&mut editor, AGENT_ACTOR, "Proposed.", "Adds a summary.").unwrap();

    let queued = editor.state();
    assert_eq!(
        queued["revision"], before["revision"],
        "proposing moves no revision"
    );
    assert_eq!(
        blocks_of(&queued),
        blocks_of(&before),
        "proposing changes no content"
    );
    assert_ne!(
        queued["queue_revision"],
        Value::Null,
        "the queue reports its own digest"
    );
    assert!(!queued["history"].to_string().contains("Proposed."));

    let listed = editor.proposals();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, receipt.id);
    assert_eq!(listed[0].state, State::Pending);
    assert_eq!(listed[0].proposer, AGENT_ACTOR);
    assert!(listed[0].proposer_is_agent);
    assert_eq!(listed[0].rationale, "Adds a summary.");

    let previewed = editor.preview_proposal(receipt.id).unwrap();
    let acceptance = editor
        .accept_proposal(
            user(USER_ACTOR),
            authority(USER_ACTOR, true),
            receipt.id,
            20,
        )
        .unwrap();

    // The accepted content is the previewed content. Node ids name the actor
    // that staged them, so only the block values are compared.
    let applied: Vec<Value> = editor.state()["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| pair[1].clone())
        .collect();
    let previewed_blocks: Vec<Value> = serde_json::to_value(&previewed.blocks)
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| pair[1].clone())
        .collect();
    assert_eq!(applied, previewed_blocks);
    assert!(
        applied
            .iter()
            .any(|block| block.to_string().contains("Proposed."))
    );

    // Both actors are recorded: the reviewer authored the transaction, and the
    // proposal names its proposer.
    let view = editor.proposal(receipt.id).unwrap();
    assert_eq!(view.state, State::Accepted);
    assert_eq!(view.proposer, AGENT_ACTOR);
    assert_eq!(view.resolved_by, Some(USER_ACTOR));
    assert_eq!(view.transaction, acceptance.transaction);
    let after = editor.state();
    assert_ne!(
        after["revision"], before["revision"],
        "acceptance is a real transaction"
    );
    let entry = after["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| Some(item["id"].clone()) == acceptance.transaction.map(|id| json!(id)))
        .expect("the acceptance is in history");
    assert_eq!(entry["actor"], json!(USER_ACTOR));

    // Undo works like any transaction, and leaves the queue entry alone.
    let undo = json!({
        "base_revision": after["revision"],
        "commands": [{"command": "undo", "transaction": acceptance.transaction}]
    });
    let request = editing::request(&undo, USER_ACTOR, 30).unwrap();
    editor
        .execute(user(USER_ACTOR), authority(USER_ACTOR, true), request)
        .unwrap();
    assert_eq!(blocks_of(&editor.state()), blocks_of(&before));
    assert_eq!(editor.proposal(receipt.id).unwrap().state, State::Accepted);
}

#[test]
fn a_rejection_keeps_its_reason_and_leaves_content_unchanged() {
    let mut editor = fresh();
    let receipt = propose_insert(&mut editor, AGENT_ACTOR, "Rejected text.", "Maybe.").unwrap();
    let before = editor.state();

    // A proposer cannot reject its own proposal, even with editing authority.
    let own = editor.reject_proposal(
        agent(AGENT_ACTOR),
        authority(AGENT_ACTOR, true),
        receipt.id,
        "no",
        20,
    );
    assert!(own.unwrap_err().because.contains("proposer"));
    // A reason is required.
    let blank = editor.reject_proposal(
        user(USER_ACTOR),
        authority(USER_ACTOR, true),
        receipt.id,
        "   ",
        20,
    );
    assert!(blank.is_err());

    editor
        .reject_proposal(
            user(USER_ACTOR),
            authority(USER_ACTOR, true),
            receipt.id,
            "Duplicates the abstract.",
            30,
        )
        .unwrap();

    let view = editor.proposal(receipt.id).unwrap();
    assert_eq!(view.state, State::Rejected);
    assert_eq!(view.reason.as_deref(), Some("Duplicates the abstract."));
    assert_eq!(view.resolved_by, Some(USER_ACTOR));
    let after = editor.state();
    assert_eq!(blocks_of(&after), blocks_of(&before));
    assert_eq!(after["revision"], before["revision"]);

    // A resolved proposal cannot be resolved again.
    let again = editor.accept_proposal(
        user(USER_ACTOR),
        authority(USER_ACTOR, true),
        receipt.id,
        40,
    );
    assert!(again.unwrap_err().because.contains("already rejected"));
}

#[test]
fn only_the_proposer_withdraws_and_a_withdrawn_proposal_cannot_be_accepted() {
    let mut editor = fresh();
    let receipt = propose_insert(&mut editor, AGENT_ACTOR, "Withdrawn.", "Oops.").unwrap();

    let by_reviewer = editor.withdraw_proposal(
        user(USER_ACTOR),
        authority(USER_ACTOR, true),
        receipt.id,
        20,
    );
    assert!(
        by_reviewer
            .unwrap_err()
            .because
            .contains("only the proposer")
    );

    editor
        .withdraw_proposal(
            agent(AGENT_ACTOR),
            authority(AGENT_ACTOR, false),
            receipt.id,
            21,
        )
        .unwrap();
    assert_eq!(editor.proposal(receipt.id).unwrap().state, State::Withdrawn);

    let accept = editor.accept_proposal(
        user(USER_ACTOR),
        authority(USER_ACTOR, true),
        receipt.id,
        22,
    );
    assert!(accept.unwrap_err().because.contains("already withdrawn"));
}

#[test]
fn acceptance_after_the_document_moved_on_is_refused_as_stale_and_never_rebased() {
    let mut editor = fresh();
    let receipt = propose_insert(&mut editor, AGENT_ACTOR, "Proposed.", "Summary.").unwrap();

    // A person edits the document underneath the proposal.
    let other = json!({
        "base_revision": editor.state()["revision"],
        "commands": [{"command": "insert_block", "after": null, "block": Block::paragraph("Other.")}]
    });
    let request = editing::request(&other, USER_ACTOR, 15).unwrap();
    editor
        .execute(user(USER_ACTOR), authority(USER_ACTOR, true), request)
        .unwrap();

    assert_eq!(editor.proposal(receipt.id).unwrap().state, State::Stale);
    let before = editor.state();
    let refused = editor.accept_proposal(
        user(USER_ACTOR),
        authority(USER_ACTOR, true),
        receipt.id,
        20,
    );
    let because = refused.unwrap_err().because;
    assert!(because.contains("stale"), "{because}");
    assert_eq!(
        editor.state(),
        before,
        "a refused acceptance changes nothing"
    );

    // Re-previewing shows the commands against the current revision, read-only.
    let rebased_preview = editor.preview_proposal(receipt.id).unwrap();
    assert!(!rebased_preview.diff.is_empty());
    assert_eq!(editor.state(), before, "previewing changes nothing");

    // The proposer proposes again against the current revision, and the old
    // proposal is withdrawn.
    let fresh_receipt = propose_insert(&mut editor, AGENT_ACTOR, "Proposed.", "Summary.").unwrap();
    assert_eq!(
        editor.proposal(fresh_receipt.id).unwrap().state,
        State::Pending
    );
    editor
        .withdraw_proposal(
            agent(AGENT_ACTOR),
            authority(AGENT_ACTOR, false),
            receipt.id,
            21,
        )
        .unwrap();
    editor
        .accept_proposal(
            user(USER_ACTOR),
            authority(USER_ACTOR, true),
            fresh_receipt.id,
            22,
        )
        .unwrap();
    assert!(editor.state()["blocks"].to_string().contains("Proposed."));
}

#[test]
fn proposals_survive_save_and_reopen_and_stay_reviewable() {
    let mut editor = fresh();
    let receipt = propose_insert(&mut editor, AGENT_ACTOR, "Persisted.", "Keep me.").unwrap();
    let bytes = editor.save("report.md").unwrap();

    assert_eq!(
        AdfDoc::open(&bytes).unwrap().header().version_minor,
        irondocuments::adf::MINOR_WITH_PROPOSALS,
        "a file holding proposals is stamped with the queue's minor"
    );

    let mut reopened = Editor::open(&bytes, None).unwrap();
    let listed = reopened.proposals();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, receipt.id);
    assert_eq!(listed[0].state, State::Pending);
    assert_eq!(listed[0].rationale, "Keep me.");
    assert_eq!(
        serde_json::to_value(&listed[0].commands).unwrap(),
        serde_json::to_value(&editor.proposals()[0].commands).unwrap()
    );

    reopened
        .accept_proposal(
            user(USER_ACTOR),
            authority(USER_ACTOR, true),
            receipt.id,
            30,
        )
        .unwrap();
    let again = reopened.save("report.md").unwrap();
    let final_editor = Editor::open(&again, None).unwrap();
    assert_eq!(
        final_editor.proposal(receipt.id).unwrap().state,
        State::Accepted
    );
    assert!(
        final_editor.state()["blocks"]
            .to_string()
            .contains("Persisted.")
    );
}

#[test]
fn a_document_without_proposals_keeps_its_bytes_and_its_minor() {
    let editor = fresh();
    let bytes = editor.save("report.md").unwrap();
    assert_eq!(
        AdfDoc::open(&bytes).unwrap().header().version_minor,
        irondocuments::adf::MINOR_WITHOUT_SECTIONS,
        "no queue operations, so the file keeps the minor it always had"
    );
    let state = editor.state();
    assert!(state.get("proposals").is_none());
    assert!(state.get("queue_revision").is_none());
    // Saving the same state twice is deterministic, so the bytes can be pinned.
    assert_eq!(bytes, fresh().save("report.md").unwrap());
}

#[test]
fn an_unauthorised_caller_cannot_propose_accept_or_reject() {
    let mut editor = fresh();

    // A proposal is made for the actor the transaction names, and no other.
    let request = insert_request(&editor.state(), AGENT_ACTOR, "X.");
    let for_someone_else = editor.propose(
        agent(AGENT_ACTOR),
        authority(USER_ACTOR, false),
        request,
        "",
    );
    assert!(
        for_someone_else
            .unwrap_err()
            .because
            .contains("lacks authority")
    );

    // A stale base is refused at proposal time too.
    let stale = json!({
        "base_revision": null,
        "commands": [{"command": "insert_block", "after": null, "block": Block::paragraph("Y.")}]
    });
    let stale = editing::request(&stale, AGENT_ACTOR, 1).unwrap();
    let refused = editor.propose(agent(AGENT_ACTOR), authority(AGENT_ACTOR, false), stale, "");
    assert!(refused.unwrap_err().because.contains("revision changed"));

    let receipt = propose_insert(&mut editor, AGENT_ACTOR, "Guarded.", "Guard.").unwrap();

    // An agent without editing authority cannot accept, even though it is
    // not the proposer.
    let accept = editor.accept_proposal(agent(3), authority(3, false), receipt.id, 20);
    assert!(accept.unwrap_err().because.contains("editing authority"));
    // A caller acting under someone else's authority is refused outright.
    let spoof = editor.accept_proposal(user(USER_ACTOR), authority(3, true), receipt.id, 21);
    assert!(spoof.unwrap_err().because.contains("lacks authority"));
    // Nothing was applied.
    assert_eq!(editor.proposal(receipt.id).unwrap().state, State::Pending);
    assert!(!editor.state()["blocks"].to_string().contains("Guarded."));
}

#[test]
fn recovery_keeps_proposals_it_can_prove_and_reports_one_cut_in_the_queue() {
    let mut editor = fresh();
    let before_queue = editor.save("report.md").unwrap();
    propose_insert(&mut editor, AGENT_ACTOR, "Recovered.", "Keep.").unwrap();
    let full = editor.save("report.md").unwrap();

    // An intact file recovers to itself, proposal included.
    let intact = recover::recover(&full).unwrap();
    assert_eq!(intact.report.outcome, recover::Outcome::Intact);
    assert_eq!(
        Editor::open(&intact.bytes, None).unwrap().proposals().len(),
        1
    );

    // A file cut inside the queue operation loses that operation and nothing before it.
    let cut = before_queue.len() + (full.len() - before_queue.len()) / 2;
    let damaged = recover::recover(&full[..cut]).unwrap();
    assert_eq!(damaged.report.outcome, recover::Outcome::LogTruncated);
    let salvaged = Editor::open(&damaged.bytes, None).unwrap();
    assert!(salvaged.proposals().is_empty());
    assert_eq!(
        salvaged.state()["blocks"],
        Editor::open(&before_queue, None).unwrap().state()["blocks"]
    );
}

/// Two replicas that begin from the same file, each with its own actors, make
/// proposals and reviews concurrently, and then merge.
#[test]
fn two_replicas_propose_and_resolve_concurrently_and_converge() {
    let base = fresh().save("report.md").unwrap();
    let base_log: OpLog = AdfDoc::open(&base).unwrap().oplog().unwrap();

    let mut replica_a = base_log.clone();
    let mut replica_b = base_log.clone();

    // Each replica's proposer and reviewer are distinct actors, as they would
    // be in two sessions. Operation ids are unique per actor and counter.
    let a_proposal = proposal_on(&mut replica_a, 2, "From A.");
    let b_proposal = proposal_on(&mut replica_b, 3, "From B.");

    // Replica A accepts its proposal and replica B rejects its own, each by a
    // different reviewer, so the two resolutions touch different proposals.
    proposal::accept(
        &mut replica_a,
        None,
        user(USER_ACTOR),
        authority(USER_ACTOR, true),
        a_proposal,
        20,
    )
    .unwrap();
    proposal::reject(
        &mut replica_b,
        user(4),
        authority(4, true),
        b_proposal,
        "Not needed.",
        21,
    )
    .unwrap();

    let mut ab = replica_a.clone();
    ab.merge(&replica_b);
    let mut ba = replica_b.clone();
    ba.merge(&replica_a);

    assert_eq!(
        serde_json::to_value(proposal::list(&ab)).unwrap(),
        serde_json::to_value(proposal::list(&ba)).unwrap(),
        "both merge orders give the same queue"
    );
    assert_eq!(
        irondocuments::command::revision(&ab),
        irondocuments::command::revision(&ba)
    );
    let listed = proposal::list(&ab);
    assert_eq!(listed.len(), 2, "both proposals are present after merging");
    let a_view = listed.iter().find(|view| view.id == a_proposal).unwrap();
    let b_view = listed.iter().find(|view| view.id == b_proposal).unwrap();
    assert_eq!(a_view.state, State::Accepted);
    assert_eq!(b_view.state, State::Rejected);
    assert_eq!(b_view.reason.as_deref(), Some("Not needed."));

    // The accepted content survives the merge, and the merged file reopens with
    // the same queue.
    let merged_bytes = {
        let mut bytes = base.clone();
        irondocuments::adf::write::append_ops(&mut bytes, &ab, None);
        bytes
    };
    let reopened = Editor::open(&merged_bytes, None).unwrap();
    assert_eq!(
        serde_json::to_value(reopened.proposals()).unwrap(),
        serde_json::to_value(proposal::list(&ab)).unwrap()
    );
    assert!(reopened.state()["blocks"].to_string().contains("From A."));
}

#[test]
fn a_proposal_resolved_differently_on_two_replicas_is_reported_as_a_conflict() {
    let base = fresh().save("report.md").unwrap();
    let base_log: OpLog = AdfDoc::open(&base).unwrap().oplog().unwrap();
    let mut replica_a = base_log.clone();
    let mut replica_b = base_log.clone();
    let shared = proposal_on(&mut replica_a, 2, "Contested.");
    replica_b.merge(&replica_a);

    proposal::accept(
        &mut replica_a,
        None,
        user(USER_ACTOR),
        authority(USER_ACTOR, true),
        shared,
        20,
    )
    .unwrap();
    proposal::reject(
        &mut replica_b,
        user(4),
        authority(4, true),
        shared,
        "No.",
        20,
    )
    .unwrap();

    let mut merged = replica_a.clone();
    merged.merge(&replica_b);
    let view = proposal::get(&merged, shared).unwrap();
    assert!(view.conflict, "two resolutions were recorded");
    assert_eq!(
        view.state,
        State::Accepted,
        "an acceptance outranks a rejection"
    );
}

/// Propose an insert on `replica` as `actor`, returning the proposal id.
fn proposal_on(replica: &mut OpLog, actor: u64, text: &str) -> NodeId {
    let revision = irondocuments::command::revision(replica);
    let request = Transaction {
        idempotency_key: None,
        actor,
        base_revision: revision,
        coalesce: None,
        rationale: None,
        timestamp: 10,
        commands: vec![Command::InsertBlock {
            after: None,
            block: Block::paragraph(text),
            section: None,
        }],
    };
    proposal::propose(
        replica,
        None,
        agent(actor),
        authority(actor, false),
        request,
        "",
    )
    .unwrap()
    .id
}

#[test]
fn the_command_line_proposes_lists_accepts_and_refuses_the_same_way() {
    let dir = std::env::temp_dir().join(format!("irondocs-proposals-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("report.md");
    std::fs::write(&source, b"Original.\n").unwrap();
    let exe = env!("CARGO_BIN_EXE_irondoc");
    let run = |args: &[&str]| {
        let output = std::process::Command::new(exe).args(args).output().unwrap();
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).to_string()
                + &String::from_utf8_lossy(&output.stderr),
        )
    };
    let path = |name: &str| dir.join(name).to_string_lossy().to_string();

    let (ok, state) = run(&["state", source.to_str().unwrap()]);
    assert!(ok, "{state}");
    let state: Value = serde_json::from_str(&state).unwrap();
    let request = dir.join("request.json");
    std::fs::write(
        &request,
        json!({
            "base_revision": state["revision"],
            "commands": [{"command": "insert_block", "after": null, "block": Block::paragraph("CLI proposed.")}]
        })
        .to_string(),
    )
    .unwrap();

    let proposed = path("proposed.adf");
    let (ok, out) = run(&[
        "transaction",
        source.to_str().unwrap(),
        "--request",
        request.to_str().unwrap(),
        "--propose",
        "--rationale",
        "From the shell.",
        "--output",
        &proposed,
    ]);
    assert!(ok, "{out}");
    let receipt: Value = serde_json::from_str(&out).unwrap();
    let id = format!(
        "{}:{}",
        receipt["proposal"]["id"]["counter"], receipt["proposal"]["id"]["actor"]
    );

    let (ok, out) = run(&["proposals", "list", &proposed]);
    assert!(ok, "{out}");
    let listed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(listed["proposals"][0]["state"], "pending");
    assert_eq!(listed["proposals"][0]["rationale"], "From the shell.");

    let accepted = path("accepted.adf");
    let (ok, out) = run(&["proposals", "accept", &proposed, &id, "--output", &accepted]);
    assert!(ok, "{out}");
    let (ok, out) = run(&["proposals", "list", &accepted]);
    assert!(ok, "{out}");
    let listed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(listed["proposals"][0]["state"], "accepted");
    assert!(listed.to_string().contains("CLI proposed."), "{listed}");

    // Accepting again is refused, and writes nothing.
    let again = path("again.adf");
    let (ok, out) = run(&["proposals", "accept", &accepted, &id, "--output", &again]);
    assert!(!ok, "{out}");
    assert!(!std::path::Path::new(&again).exists());

    let _ = std::fs::remove_dir_all(&dir);
}
