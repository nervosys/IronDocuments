// SPDX-License-Identifier: AGPL-3.0-or-later
//! Two copies of a document edited apart under the same actor id mint the same
//! operation ids for different edits. A merge is a set union by operation id,
//! so it used to keep one copy's operation, drop the other's as a "duplicate",
//! and report no conflict. Every surface edits as actor 1 (the person) or 2
//! (the agent), so any two copies edited separately, such as a file edited with
//! the CLI on two machines, could lose work this way.
//!
//! A merge that can see both operations now refuses instead of guessing.

use irondocuments::adf::read::AdfDoc;
use irondocuments::command::EditAuthority;
use irondocuments::editing::{self, Editor};
use irondocuments::sync::{self, SYNC_PROTOCOL_VERSION, SyncDelta};
use serde_json::json;

const PROSE: &[u8] = b"# Plan\n\nFirst paragraph.\n\nSecond paragraph.\n";

/// The saved starting point both copies share.
fn base() -> Vec<u8> {
    Editor::open(PROSE, Some("plan.md"))
        .unwrap()
        .save("plan.adf")
        .unwrap()
}

/// A copy of `from` with block `index` replaced by `text`, edited as `actor`.
fn edited(from: &[u8], actor: u64, index: usize, text: &str) -> Vec<u8> {
    let mut editor = Editor::open(from, Some("plan.adf")).unwrap();
    let state = editor.state();
    let request = editing::request(
        &json!({
            "base_revision": state["revision"],
            "commands": [{
                "command": "replace_block",
                "target": state["blocks"][index][0],
                "block": {"block": "paragraph", "content": [{"inline": "run", "text": text}]}
            }]
        }),
        actor,
        7,
    )
    .unwrap();
    let who = irondocuments::adf::oplog::Actor {
        id: actor,
        name: format!("actor {actor}"),
        is_agent: actor != editing::USER_ACTOR,
    };
    editor
        .execute(
            who,
            EditAuthority {
                actor,
                can_edit: true,
            },
            request,
        )
        .unwrap();
    editor.save("plan.adf").unwrap()
}

fn text_of(bytes: &[u8]) -> String {
    Editor::open(bytes, Some("plan.adf")).unwrap().state()["blocks"].to_string()
}

#[test]
fn copies_edited_apart_under_one_actor_refuse_to_merge() {
    let base = base();
    let left = edited(&base, editing::USER_ACTOR, 1, "Left's edit.");
    let right = edited(&base, editing::USER_ACTOR, 2, "Right's edit.");

    for (ours, theirs) in [(&left, &right), (&right, &left)] {
        let refused = sync::merge_adf(ours, theirs).expect_err("the merge must not drop an edit");
        let because = refused.to_string();
        assert!(
            because.contains("same operation id") && because.contains("actor 1"),
            "{because}"
        );
    }
}

#[test]
fn a_delta_carrying_a_reused_operation_id_is_refused() {
    let base = base();
    let left = edited(&base, editing::USER_ACTOR, 1, "Left's edit.");
    let right = edited(&base, editing::USER_ACTOR, 2, "Right's edit.");
    let log = AdfDoc::open(&right).unwrap().oplog().unwrap();
    let delta = SyncDelta {
        schema: SYNC_PROTOCOL_VERSION,
        doc_id: AdfDoc::open(&right).unwrap().doc_id_hex(),
        actors: Vec::new(),
        ops_encoded: log.encode(),
        op_count: log.len(),
    };
    let refused = sync::apply_delta(&left, &delta).expect_err("the delta must not drop an edit");
    assert!(
        refused.to_string().contains("same operation id"),
        "{refused}"
    );
}

#[test]
fn genuine_copies_and_distinct_actors_still_merge() {
    let base = base();
    let left = edited(&base, editing::USER_ACTOR, 1, "Left's edit.");

    // The same operations on both sides are duplicates, not collisions.
    for (ours, theirs) in [(&left, &left), (&base, &left), (&left, &base)] {
        let (merged, report) = sync::merge_adf(ours, theirs).unwrap();
        assert!(report.conflicts.is_empty(), "{report:?}");
        assert!(text_of(&merged).contains("Left's edit."));
    }

    // Different actors mint different ids: both edits survive.
    let right = edited(&base, editing::AGENT_ACTOR, 2, "Right's edit.");
    let (merged, report) = sync::merge_adf(&left, &right).unwrap();
    assert!(report.conflicts.is_empty(), "{report:?}");
    let now = text_of(&merged);
    assert!(
        now.contains("Left's edit.") && now.contains("Right's edit."),
        "{now}"
    );
}

/// Frontier sync decides what to send from the highest counter each actor has
/// reached on the peer, so an operation that reuses an id below that counter is
/// never sent, and neither side can detect it. Recorded here so the limit is
/// visible; closing it needs a distinct actor id per copy.
#[test]
fn frontier_sync_cannot_see_a_reused_operation_id() {
    let base = base();
    let left = edited(&base, editing::USER_ACTOR, 1, "Left's edit.");
    let right = edited(&base, editing::USER_ACTOR, 2, "Right's edit.");
    let delta = sync::diff_delta(&right, &sync::frontier(&left).unwrap()).unwrap();
    assert_eq!(
        delta.op_count, 0,
        "frontier sync now sends the diverged operation; replace this test with one that it is refused"
    );
}
