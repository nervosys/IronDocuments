// SPDX-License-Identifier: AGPL-3.0-or-later
//! Golden digests of multi-edit histories. Each scenario drives the public
//! `Editor` surface (the same one the reader, CLI and MCP use) through edits,
//! refusals, undo and redo, idempotent retries, proposals and compaction, and
//! writes a transcript of everything observable: every change set, refusal,
//! revision token, history listing, and the saved bytes. The transcript's digest
//! is pinned. Any change to a serialized byte, a node id, a revision token, a
//! history entry or an undo/redo result changes the digest and fails here.
//!
//! The digest was captured before the performance work on the executor, the
//! replay path and the compaction check, so those changes are proven not to
//! alter behaviour. Set `IRON_GOLDEN_DUMP=<path>` to write the transcript out for
//! diffing when it fails.

use irondocuments::{
    adf::{oplog::Actor, sha256::sha256},
    command::{Coalesce, Command, EditAuthority, Revision, Transaction},
    compaction::{self, Policy},
    doc::Block,
    editing::{AGENT_ACTOR, Editor, USER_ACTOR},
    id::NodeId,
    sheet::{Cell, Range, Sheet, Value as CellValue, Workbook},
    sheet_edit::{Axis, Structure},
};
use serde_json::Value;
use std::fmt::Write;

/// SHA-256 of the transcript. Updated after adding optional `rationale`,
/// `invalidated`, and `recalc` fields to `ChangeSet` (verified that stripping
/// those new `Debug` fields reproduces the prior digest
/// `164bcfbef24d325b2204945f4a2228a6b3f66ce6b38f326229b94f8a0dee47ec`, so all
/// saved ADF bytes, revisions, state digests, and history entries are unchanged).
const GOLDEN: &str = "f4c06168aa6820c22454790ee36fdd777141240b0a46cc9611fa93a5c4862e9f";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn user() -> Actor {
    Actor {
        id: USER_ACTOR,
        name: "user".into(),
        is_agent: false,
    }
}

fn agent() -> Actor {
    Actor {
        id: AGENT_ACTOR,
        name: "agent".into(),
        is_agent: true,
    }
}

fn authority(actor: u64) -> EditAuthority {
    EditAuthority {
        actor,
        can_edit: true,
    }
}

fn transaction(
    actor: u64,
    base_revision: Option<Revision>,
    timestamp: u64,
    commands: Vec<Command>,
) -> Transaction {
    Transaction {
        idempotency_key: None,
        actor,
        base_revision,
        timestamp,
        commands,
        coalesce: None,
        rationale: None,
    }
}

/// Runs one edit as `actor` and records its outcome and the resulting token.
fn run(
    out: &mut String,
    editor: &mut Editor,
    label: &str,
    tx: Transaction,
) -> Option<irondocuments::command::ChangeSet> {
    let actor = tx.actor;
    let result = if actor == AGENT_ACTOR {
        editor.execute(agent(), authority(actor), tx)
    } else {
        editor.execute(user(), authority(actor), tx)
    };
    let change = match result {
        Ok(change) => {
            writeln!(out, "{label} ok {change:?}").unwrap();
            Some(change)
        }
        Err(refusal) => {
            writeln!(out, "{label} refused {}", refusal.because).unwrap();
            None
        }
    };
    writeln!(out, "{label} revision {:?}", editor.revision()).unwrap();
    change
}

/// Records the editor's full state (history, revision, blocks, workbook) by digest.
fn state_digest(out: &mut String, label: &str, editor: &Editor) {
    let state = editor.state();
    let text = serde_json::to_string(&state).unwrap();
    writeln!(out, "{label} state {}", hex(&sha256(text.as_bytes()))).unwrap();
}

fn undo(transaction_id: NodeId, base: Option<Revision>, timestamp: u64) -> Transaction {
    transaction(
        USER_ACTOR,
        base,
        timestamp,
        vec![Command::Undo {
            transaction: transaction_id,
        }],
    )
}

fn redo(transaction_id: NodeId, base: Option<Revision>, timestamp: u64) -> Transaction {
    transaction(
        USER_ACTOR,
        base,
        timestamp,
        vec![Command::Redo {
            transaction: transaction_id,
        }],
    )
}

fn grid_bytes() -> Vec<u8> {
    let mut sheet = Sheet::new("Grid");
    for row in 0..40u32 {
        for column in 0..10u32 {
            let value = f64::from((row * 31 + column * 7) % 1000) + 0.5;
            sheet.set(Cell::new(row, column, CellValue::Number(value)));
        }
        if row % 5 == 0 {
            sheet.set(Cell::computed(
                row,
                10,
                format!("SUM(A{0}:J{0})", row + 1),
                CellValue::Number(0.0),
            ));
        }
    }
    let workbook = Workbook {
        styles: Default::default(),
        sheets: vec![sheet],
        defined_names: Vec::new(),
        import_notes: Vec::new(),
        date_1904: false,
    };
    irondocuments::writer::xlsx(&workbook).expect("xlsx")
}

/// A workbook history with every kind of cell edit, undo, redo, refusal and
/// retry, then save, reopen and compaction.
fn workbook_transcript(out: &mut String) {
    let mut editor = Editor::open(&grid_bytes(), Some("grid.xlsx")).unwrap();
    state_digest(out, "wb open", &editor);
    let mut timestamp = 10_u64;
    let mut next = |step: u64| {
        timestamp += step;
        timestamp
    };

    // Scattered upserts: existing cells, new cells in a column past the grid,
    // and new rows past the grid. Some rows are repeated within one transaction.
    let mut commands = Vec::new();
    let mut seed = 0x5EED_u64;
    for i in 0..60u64 {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1442695040888963407);
        let draw = seed >> 33;
        let (row, column) = match i % 3 {
            0 => ((draw % 40) as u32, (draw / 40 % 10) as u32),
            1 => ((draw % 40) as u32, 11),
            _ => (40 + (draw % 12) as u32, (draw / 12 % 10) as u32),
        };
        commands.push(Command::SetCell {
            sheet: 0,
            cell: Cell::new(row, column, CellValue::Number(i as f64 * 1.25)),
        });
    }
    let base = editor.revision();
    let ts = next(10);
    let first = run(
        out,
        &mut editor,
        "t1 scatter",
        transaction(AGENT_ACTOR, base, ts, commands),
    )
    .and_then(|c| c.transaction);
    state_digest(out, "t1", &editor);

    // Recalculate, with a formula over a freshly written cell, and a text cell.
    let base = editor.revision();
    let ts = next(10);
    let second = run(
        out,
        &mut editor,
        "t2 recalc",
        transaction(
            AGENT_ACTOR,
            base,
            ts,
            vec![
                Command::SetCell {
                    sheet: 0,
                    cell: Cell::computed(3, 12, "A4*2+L4", CellValue::Number(0.0)),
                },
                Command::SetCell {
                    sheet: 0,
                    cell: Cell::new(3, 13, CellValue::Text("note".into())),
                },
                Command::Recalculate,
            ],
        ),
    )
    .and_then(|c| c.transaction);
    state_digest(out, "t2", &editor);

    // Structural insert of a row above the grid, then a merge and an unmerge of
    // an empty range.
    let base = editor.revision();
    let ts = next(10);
    let third = run(
        out,
        &mut editor,
        "t3 insert row",
        transaction(
            AGENT_ACTOR,
            base,
            ts,
            vec![Command::StructuralEdit {
                restore_looks: Vec::new(),
                sheet: 0,
                edit: Structure {
                    axis: Axis::Row,
                    delete: false,
                    at: 2,
                    count: 1,
                },
                restore: Vec::new(),
                layout: None,
            }],
        ),
    )
    .and_then(|c| c.transaction);
    let range = Range::parse("D60:E61").unwrap();
    let base = editor.revision();
    let ts = next(10);
    let fourth = run(
        out,
        &mut editor,
        "t4 merge",
        transaction(
            AGENT_ACTOR,
            base,
            ts,
            vec![Command::MergeCells {
                sheet: 0,
                range,
                discard: false,
            }],
        ),
    )
    .and_then(|c| c.transaction);
    state_digest(out, "t4", &editor);
    let base = editor.revision();
    let ts = next(10);
    let fifth = run(
        out,
        &mut editor,
        "t5 unmerge",
        transaction(
            AGENT_ACTOR,
            base,
            ts,
            vec![Command::UnmergeCells {
                restore_looks: Vec::new(),
                sheet: 0,
                range,
                restore: Vec::new(),
            }],
        ),
    )
    .and_then(|c| c.transaction);

    // Clear a cell, then coalesce two writes to one cell into one undo unit.
    let base = editor.revision();
    let ts = next(10);
    let sixth = run(
        out,
        &mut editor,
        "t6 clear",
        transaction(
            USER_ACTOR,
            base,
            ts,
            vec![Command::ClearCell {
                sheet: 0,
                row: 5,
                column: 3,
            }],
        ),
    )
    .and_then(|c| c.transaction);
    let mut typing_unit = None;
    for (label, value, step) in [("t7a typing", 1.0, 10_u64), ("t7b typing", 2.0, 300)] {
        let base = editor.revision();
        let ts = next(step);
        let mut tx = transaction(
            USER_ACTOR,
            base,
            ts,
            vec![Command::SetCell {
                sheet: 0,
                cell: Cell::new(7, 7, CellValue::Number(value)),
            }],
        );
        tx.coalesce = Some(Coalesce {
            group: "cell-7-7".into(),
            window_ms: None,
        });
        typing_unit = run(out, &mut editor, label, tx).and_then(|c| c.transaction);
    }
    writeln!(out, "typing unit {typing_unit:?}").unwrap();

    // A keyed request, then the same request again: a replay, with no new operations.
    let base = editor.revision();
    let ts = next(10);
    let keyed_commands = vec![Command::SetCell {
        sheet: 0,
        cell: Cell::new(8, 8, CellValue::Number(99.0)),
    }];
    let mut keyed = transaction(AGENT_ACTOR, base, ts, keyed_commands.clone());
    keyed.idempotency_key = Some("key-1".into());
    run(out, &mut editor, "t8 keyed", keyed);
    let mut again = transaction(AGENT_ACTOR, base, ts + 1, keyed_commands.clone());
    again.idempotency_key = Some("key-1".into());
    run(out, &mut editor, "t8 replay", again);
    let mut other = transaction(AGENT_ACTOR, base, ts + 2, keyed_commands);
    other.idempotency_key = Some("key-1".into());
    other.commands = vec![Command::SetCell {
        sheet: 0,
        cell: Cell::new(8, 8, CellValue::Number(100.0)),
    }];
    run(out, &mut editor, "t8 conflicting key", other);

    // A stale base revision is refused.
    let stale = transaction(
        AGENT_ACTOR,
        base,
        next(10),
        vec![Command::SetCell {
            sheet: 0,
            cell: Cell::new(1, 1, CellValue::Number(5.0)),
        }],
    );
    run(out, &mut editor, "t9 stale", stale);

    // Undo and redo across the history, including the structural edit, the merge
    // and the typing unit.
    let base = editor.revision();
    let ts = next(10);
    run(
        out,
        &mut editor,
        "u1 undo typing",
        undo(typing_unit.unwrap(), base, ts),
    );
    state_digest(out, "u1", &editor);
    let base = editor.revision();
    let ts = next(10);
    run(
        out,
        &mut editor,
        "u2 undo unmerge",
        undo(fifth.unwrap(), base, ts),
    );
    let base = editor.revision();
    let ts = next(10);
    run(
        out,
        &mut editor,
        "u3 undo merge",
        undo(fourth.unwrap(), base, ts),
    );
    let base = editor.revision();
    let ts = next(10);
    run(
        out,
        &mut editor,
        "u4 redo merge",
        redo(fourth.unwrap(), base, ts),
    );
    let base = editor.revision();
    let ts = next(10);
    run(
        out,
        &mut editor,
        "u5 undo clear",
        undo(sixth.unwrap(), base, ts),
    );
    let base = editor.revision();
    let ts = next(10);
    run(
        out,
        &mut editor,
        "u6 undo structure",
        undo(third.unwrap(), base, ts),
    );
    let base = editor.revision();
    let ts = next(10);
    run(
        out,
        &mut editor,
        "u7 undo recalc",
        undo(second.unwrap(), base, ts),
    );
    let base = editor.revision();
    let ts = next(10);
    run(
        out,
        &mut editor,
        "u8 undo scatter",
        undo(first.unwrap(), base, ts),
    );
    state_digest(out, "u8", &editor);

    // Save, reopen the saved bytes, and compact them.
    let saved = editor.save("grid.xlsx").unwrap();
    writeln!(out, "saved {} {}", saved.len(), hex(&sha256(&saved))).unwrap();
    let reopened = Editor::open(&saved, Some("grid.adf")).unwrap();
    state_digest(out, "reopened", &reopened);
    let (compacted, report) = compaction::compact(&saved, Policy { keep_last: 3 }).unwrap();
    writeln!(
        out,
        "compact changed={} dropped={} kept={} ops {}->{} bytes {}->{} cut={:?} revision={:?} bytes {}",
        report.changed,
        report.transactions_dropped,
        report.transactions_kept,
        report.operations_before,
        report.operations_after,
        report.bytes_before,
        report.bytes_after,
        report.cut,
        report.revision,
        hex(&sha256(&compacted)),
    )
    .unwrap();
    let after = Editor::open(&compacted, Some("grid.adf")).unwrap();
    state_digest(out, "compacted", &after);
}

/// A prose history: inserts, replaces, deletes, restores, typing units, undo and
/// redo, proposals (propose, accept, reject), a bulk append, save, and compaction.
fn prose_transcript(out: &mut String) {
    let markdown: String = (0..30)
        .map(|i| format!("Paragraph {i} of the golden report.\n\n"))
        .collect();
    let mut editor = Editor::open(markdown.as_bytes(), Some("golden.md")).unwrap();
    let ids: Vec<NodeId> = editor.state()["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| serde_json::from_value(pair[0].clone()).unwrap())
        .collect();
    state_digest(out, "p open", &editor);

    let base = editor.revision();
    let inserted = run(
        out,
        &mut editor,
        "p1 insert",
        transaction(
            USER_ACTOR,
            base,
            100,
            vec![Command::InsertBlock {
                after: Some(ids[3]),
                block: Block::paragraph("Inserted after three."),
                section: None,
            }],
        ),
    )
    .and_then(|c| c.operations.first().copied());
    let base = editor.revision();
    run(
        out,
        &mut editor,
        "p2 replace",
        transaction(
            AGENT_ACTOR,
            base,
            200,
            vec![
                Command::ReplaceBlock {
                    target: ids[5],
                    block: Block::paragraph("Replaced five."),
                },
                Command::ReplaceBlock {
                    target: ids[6],
                    block: Block::paragraph("Replaced six."),
                },
            ],
        ),
    );
    state_digest(out, "p2", &editor);
    let base = editor.revision();
    let deleted = run(
        out,
        &mut editor,
        "p3 delete",
        transaction(
            USER_ACTOR,
            base,
            300,
            vec![Command::DeleteBlock { target: ids[8] }],
        ),
    )
    .and_then(|c| c.transaction);
    let base = editor.revision();
    let typed = run(out, &mut editor, "p4 typing", {
        let mut tx = transaction(
            USER_ACTOR,
            base,
            400,
            vec![Command::ReplaceBlock {
                target: ids[10],
                block: Block::paragraph("Typing one."),
            }],
        );
        tx.coalesce = Some(Coalesce {
            group: "block-10".into(),
            window_ms: Some(5_000),
        });
        tx
    })
    .and_then(|c| c.transaction);
    let base = editor.revision();
    run(out, &mut editor, "p5 typing", {
        let mut tx = transaction(
            USER_ACTOR,
            base,
            900,
            vec![Command::ReplaceBlock {
                target: ids[10],
                block: Block::paragraph("Typing two."),
            }],
        );
        tx.coalesce = Some(Coalesce {
            group: "block-10".into(),
            window_ms: Some(5_000),
        });
        tx
    });
    state_digest(out, "p5", &editor);

    // Proposals: queued, rejected, then one accepted as an ordinary edit.
    let base = editor.revision();
    let proposal_one = editor.propose(
        agent(),
        authority(AGENT_ACTOR),
        transaction(
            AGENT_ACTOR,
            base,
            500,
            vec![Command::ReplaceBlock {
                target: ids[12],
                block: Block::paragraph("Proposed twelve."),
            }],
        ),
        "tighten the wording",
    );
    let proposal_one = match proposal_one {
        Ok(receipt) => {
            writeln!(out, "p6 propose {:?}", receipt.id).unwrap();
            Some(receipt.id)
        }
        Err(refusal) => {
            writeln!(out, "p6 propose refused {}", refusal.because).unwrap();
            None
        }
    };
    writeln!(out, "p6 revision {:?}", editor.revision()).unwrap();
    let base = editor.revision();
    let proposal_two = editor
        .propose(
            agent(),
            authority(AGENT_ACTOR),
            transaction(
                AGENT_ACTOR,
                base,
                510,
                vec![Command::DeleteBlock { target: ids[14] }],
            ),
            "remove a repeat",
        )
        .ok()
        .map(|receipt| receipt.id);
    if let Some(id) = proposal_two {
        let rejected = editor.reject_proposal(user(), authority(USER_ACTOR), id, "not needed", 520);
        writeln!(out, "p7 reject {rejected:?}").unwrap();
    }
    if let Some(id) = proposal_one {
        let accepted = editor.accept_proposal(user(), authority(USER_ACTOR), id, 530);
        match accepted {
            Ok(acceptance) => writeln!(out, "p8 accept {:?}", acceptance.changes).unwrap(),
            Err(refusal) => writeln!(out, "p8 accept refused {}", refusal.because).unwrap(),
        }
    }
    state_digest(out, "p8", &editor);
    writeln!(out, "p8 queue {:?}", editor.proposals()).unwrap();

    // Undo the typing unit, its delete, the insert; redo the insert.
    let base = editor.revision();
    if let Some(id) = typed {
        run(out, &mut editor, "p9 undo typing", undo(id, base, 600));
    }
    let base = editor.revision();
    if let Some(id) = deleted {
        run(out, &mut editor, "p10 undo delete", undo(id, base, 610));
    }
    let base = editor.revision();
    let inserted_tx = editor.state()["history"]
        .as_array()
        .and_then(|items| {
            items.iter().find(|item| {
                item["operations"][0] == serde_json::to_value(inserted).unwrap_or(Value::Null)
            })
        })
        .and_then(|item| serde_json::from_value::<NodeId>(item["id"].clone()).ok());
    if let Some(id) = inserted_tx {
        run(out, &mut editor, "p11 undo insert", undo(id, base, 620));
        let base = editor.revision();
        run(out, &mut editor, "p12 redo insert", redo(id, base, 630));
    }
    state_digest(out, "p12", &editor);

    // A bulk append of replacements through the builder the benchmarks use.
    let bulk: Vec<(u64, Vec<(NodeId, Block)>)> = (0..6u64)
        .map(|batch| {
            let replacements = (0..5u64)
                .map(|slot| {
                    let index = ((batch * 7 + slot * 3) as usize) % 25;
                    (ids[index], Block::paragraph(format!("Bulk {batch}.{slot}")))
                })
                .collect();
            (1_000 + batch * 10, replacements)
        })
        .collect();
    editor.append_replacements(agent(), &bulk).unwrap();
    state_digest(out, "p13 bulk", &editor);

    let saved = editor.save("golden.md").unwrap();
    writeln!(out, "saved {} {}", saved.len(), hex(&sha256(&saved))).unwrap();
    let reopened = Editor::open(&saved, Some("golden.adf")).unwrap();
    state_digest(out, "reopened", &reopened);
    let (compacted, report) = compaction::compact(&saved, Policy { keep_last: 4 }).unwrap();
    writeln!(
        out,
        "compact changed={} dropped={} kept={} ops {}->{} bytes {}->{} revision={:?} bytes {}",
        report.changed,
        report.transactions_dropped,
        report.transactions_kept,
        report.operations_before,
        report.operations_after,
        report.bytes_before,
        report.bytes_after,
        report.revision,
        hex(&sha256(&compacted)),
    )
    .unwrap();
    let after = Editor::open(&compacted, Some("golden.adf")).unwrap();
    state_digest(out, "compacted", &after);
}

fn transcript() -> String {
    let mut out = String::new();
    workbook_transcript(&mut out);
    prose_transcript(&mut out);
    out
}

#[test]
fn multi_edit_histories_match_the_pinned_golden_digest() {
    let text = transcript();
    if let Ok(path) = std::env::var("IRON_GOLDEN_DUMP") {
        std::fs::write(path, &text).unwrap();
    }
    let digest = hex(&sha256(text.as_bytes()));
    assert_eq!(
        digest,
        GOLDEN,
        "the transcript changed; actual digest {digest} ({} bytes of transcript)",
        text.len()
    );
}
