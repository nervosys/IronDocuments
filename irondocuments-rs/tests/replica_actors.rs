// SPDX-License-Identifier: AGPL-3.0-or-later
//! The CLI edits as this device's replica (`src/replica.rs`), not as the shared
//! actor ids 1 and 2, so copies edited on two devices merge with both edits.
//! Each test runs the real CLI with `IRONDOC_REPLICA` removed (cargo pins it to
//! the legacy replica for every other test) and a temporary state folder in
//! place of the profile.

use irondocuments::replica;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

/// A temporary folder standing in for one device's local state, removed when
/// the test ends.
struct Dir(PathBuf);

impl std::ops::Deref for Dir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn device(name: &str) -> Dir {
    let dir = std::env::temp_dir().join(format!("irondoc-device-{name}-{}", replica::mint()));
    std::fs::create_dir_all(&dir).unwrap();
    Dir(dir)
}

/// Run the CLI as `device` would, in `work`.
fn cli(device: &Path, work: &Path, args: &[&str]) -> Result<Value, String> {
    let output = Command::new(env!("CARGO_BIN_EXE_irondoc"))
        .env_remove(replica::REPLICA_ENV)
        .env(replica::STATE_DIR_ENV, device)
        .current_dir(work)
        .args(args)
        .output()
        .unwrap();
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(serde_json::from_slice(&output.stdout).unwrap_or(Value::Null))
}

/// The replica `device` has persisted.
fn replica_of(device: &Path) -> u64 {
    replica::parse(&std::fs::read_to_string(device.join("replica")).unwrap()).unwrap()
}

/// Replace block `index` of `source` with `text` on `device`, writing `output`.
fn edit(device: &Path, work: &Path, source: &str, output: &str, index: usize, text: &str) -> Value {
    let state = cli(device, work, &["state", source]).unwrap();
    let request = json!({
        "base_revision": state["revision"],
        "commands": [{
            "command": "replace_block",
            "target": state["blocks"][index][0],
            "block": {"block": "paragraph", "content": [{"inline": "run", "text": text}]}
        }]
    });
    let path = work.join(format!("{output}.json"));
    std::fs::write(&path, request.to_string()).unwrap();
    cli(
        device,
        work,
        &[
            "transaction",
            "--request",
            path.to_str().unwrap(),
            "--output",
            output,
            source,
        ],
    )
    .unwrap()
}

fn shared_work() -> Dir {
    let work = device("work");
    std::fs::write(
        work.join("plan.md"),
        "# Plan\n\nFirst paragraph.\n\nSecond paragraph.\n",
    )
    .unwrap();
    work
}

#[test]
fn a_device_edits_as_its_own_replica_and_keeps_it_across_runs() {
    let (laptop, work) = (device("laptop"), shared_work());
    let first = edit(&laptop, &work, "plan.md", "one.adf", 1, "Edited once.");
    let mine = replica_of(&laptop);
    assert_ne!(mine, replica::LEGACY);
    let actor = first["receipt"]["operations"][0]["actor"].as_u64().unwrap();
    assert_eq!(actor, replica::agent(mine), "{first}");

    let second = edit(&laptop, &work, "one.adf", "two.adf", 2, "Edited twice.");
    assert_eq!(
        second["receipt"]["operations"][0]["actor"].as_u64(),
        Some(replica::agent(mine))
    );
    assert_eq!(
        replica_of(&laptop),
        mine,
        "the replica is kept, not minted per run"
    );
}

#[test]
fn reading_never_creates_the_replica_file() {
    let (fresh, work) = (device("reader"), shared_work());
    cli(&fresh, &work, &["state", "plan.md"]).unwrap();
    cli(&fresh, &work, &["comments", "list", "plan.md"]).ok();
    assert!(!fresh.join("replica").exists());
}

#[test]
fn copies_edited_on_two_devices_merge_with_both_edits() {
    let work = shared_work();
    let base = device("base");
    cli(
        &base,
        &work,
        &["convert", "plan.md", "--to", "adf", "--output", "base.adf"],
    )
    .unwrap();
    let (laptop, phone) = (device("laptop"), device("phone"));
    edit(
        &laptop,
        &work,
        "base.adf",
        "laptop.adf",
        1,
        "Laptop's edit.",
    );
    edit(&phone, &work, "base.adf", "phone.adf", 2, "Phone's edit.");
    assert_ne!(replica_of(&laptop), replica_of(&phone));

    let laptop_copy = std::fs::read(work.join("laptop.adf")).unwrap();
    let phone_copy = std::fs::read(work.join("phone.adf")).unwrap();
    let both = |bytes: &[u8]| {
        let text = irondocuments::editing::Editor::open(bytes, Some("plan.adf"))
            .unwrap()
            .state()["blocks"]
            .to_string();
        text.contains("Laptop's edit.") && text.contains("Phone's edit.")
    };

    let (merged, report) = irondocuments::sync::merge_adf(&laptop_copy, &phone_copy).unwrap();
    assert!(report.conflicts.is_empty(), "{report:?}");
    assert!(both(&merged));

    // Frontier sync, which could not see edits under a shared actor, now
    // sends the phone's edit and applies it.
    let delta = irondocuments::sync::diff_delta(
        &phone_copy,
        &irondocuments::sync::frontier(&laptop_copy).unwrap(),
    )
    .unwrap();
    assert!(delta.op_count > 0);
    let (synced, _) = irondocuments::sync::apply_delta(&laptop_copy, &delta).unwrap();
    assert!(both(&synced));
}

#[test]
fn a_proposal_is_withdrawn_by_the_same_device_in_a_later_run() {
    let (laptop, work) = (device("laptop"), shared_work());
    let state = cli(&laptop, &work, &["state", "plan.md"]).unwrap();
    let request = json!({"base_revision": state["revision"], "commands": [{
        "command": "insert_block", "after": state["blocks"][0][0],
        "block": {"block": "paragraph", "content": [{"inline": "run", "text": "Proposed."}]}}]});
    std::fs::write(work.join("p.json"), request.to_string()).unwrap();
    let proposed = cli(
        &laptop,
        &work,
        &[
            "transaction",
            "--request",
            "p.json",
            "--output",
            "proposed.adf",
            "--propose",
            "plan.md",
        ],
    )
    .unwrap();
    let id = &proposed["proposal"]["id"];
    let id = format!("{}:{}", id["counter"], id["actor"]);
    cli(
        &laptop,
        &work,
        &[
            "proposals",
            "withdraw",
            "proposed.adf",
            &id,
            "--output",
            "withdrawn.adf",
        ],
    )
    .expect("the proposer's own device withdraws it");

    let other = device("other");
    let refused = cli(
        &other,
        &work,
        &[
            "proposals",
            "withdraw",
            "proposed.adf",
            &id,
            "--output",
            "x.adf",
        ],
    );
    assert!(refused.is_err(), "another device is not the proposer");
}

#[test]
fn a_malformed_pinned_replica_is_refused_not_ignored() {
    let work = shared_work();
    let output = Command::new(env!("CARGO_BIN_EXE_irondoc"))
        .env(replica::REPLICA_ENV, "not-a-number")
        .current_dir(&*work)
        .args([
            "comments", "add", "plan.md", "--body", "hi", "--output", "c.adf",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains(replica::REPLICA_ENV));
}
