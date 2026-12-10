// SPDX-License-Identifier: AGPL-3.0-or-later
//! `Command::SetStyle` through the rest of the transaction surface (design stage
//! S4, part 2b, `docs/implementation/CELL_STYLES_DESIGN.md`, section 6.5): the
//! staged-change queue, the proposal digest, idempotency, schema-3 recovery,
//! replica merge, and a seeded random sequence of edits, looks and undo/redo.
//! Every check reads the saved bytes back, so a look that lives only in memory
//! fails here.

use irondocuments::adf::{
    AdfDoc,
    oplog::{Actor, Change, OpLog},
    recover,
};
use irondocuments::cell_style::{Color, Font, Style, StyleEntry, StyleScope};
use irondocuments::command::{ChangeSet, Command, EditAuthority, SemanticChange, Transaction};
use irondocuments::document::Document;
use irondocuments::editing::{self, AGENT_ACTOR, Editor, USER_ACTOR};
use irondocuments::id::NodeId;
use irondocuments::proposal::State;
use irondocuments::sheet::{Cell, Range, Sheet, Value, Workbook};

fn bold() -> Style {
    Style {
        font: Font {
            bold: true,
            ..Font::default()
        },
        ..Style::default()
    }
}

fn italic_red() -> Style {
    Style {
        font: Font {
            italic: true,
            color: Color::Rgb([255, 0, 0]),
            ..Font::default()
        },
        ..Style::default()
    }
}

fn blue() -> Style {
    Style {
        font: Font {
            color: Color::Rgb([0, 0, 255]),
            ..Font::default()
        },
        ..Style::default()
    }
}

/// Sheet `Data`: a title in A1 and numbers down column A, with looks on the
/// title (bold), on row 3 (bold) and on one cell (B5, italic red).
fn styled_book() -> Workbook {
    let mut data = Sheet::new("Data");
    data.set(Cell::new(0, 0, Value::Text("Title".into())));
    for row in 1..6 {
        data.set(Cell::new(row, 0, Value::Number(row as f64)));
    }
    let mut wb = Workbook {
        styles: Default::default(),
        sheets: vec![data],
        defined_names: vec![],
        import_notes: Vec::new(),
        date_1904: false,
    };
    wb.set_cell_style(0, 0, 0, &bold()).unwrap();
    wb.set_row_style(0, 2, 2, &bold()).unwrap();
    wb.set_cell_style(0, 4, 1, &italic_red()).unwrap();
    wb
}

fn open(wb: &Workbook) -> Editor {
    Editor::open(&irondocuments::writer::xlsx(wb).unwrap(), Some("s.xlsx")).unwrap()
}

fn actor(id: u64, is_agent: bool) -> Actor {
    Actor {
        id,
        name: if is_agent { "agent" } else { "user" }.into(),
        is_agent,
    }
}

fn authority(id: u64, can_edit: bool) -> EditAuthority {
    EditAuthority {
        actor: id,
        can_edit,
    }
}

fn cells(first_row: u32, first_column: u32, last_row: u32, last_column: u32) -> StyleScope {
    StyleScope::Cells {
        range: Range {
            first_row,
            first_column,
            last_row,
            last_column,
        },
    }
}

fn set_style(scope: StyleScope, look: Option<Style>) -> Command {
    Command::SetStyle {
        sheet: 0,
        scope,
        look,
        restore: None,
    }
}

/// A transaction against the editor's current revision, as `actor`.
fn request(editor: &Editor, actor: u64, timestamp: u64, commands: Vec<Command>) -> Transaction {
    Transaction {
        idempotency_key: None,
        actor,
        base_revision: serde_json::from_value(editor.state()["revision"].clone()).unwrap(),
        coalesce: None,
        rationale: None,
        timestamp,
        commands,
    }
}

fn attempt(
    editor: &mut Editor,
    actor: u64,
    timestamp: u64,
    commands: Vec<Command>,
) -> Result<ChangeSet, String> {
    let transaction = request(editor, actor, timestamp, commands);
    let who = if actor == AGENT_ACTOR {
        editing::agent()
    } else {
        actor_user(actor)
    };
    editor
        .execute(who, authority(actor, true), transaction)
        .map_err(|refusal| refusal.because)
}

fn actor_user(id: u64) -> Actor {
    actor(id, false)
}

fn run(editor: &mut Editor, commands: Vec<Command>) -> ChangeSet {
    attempt(editor, USER_ACTOR, 1, commands).expect("the edit is accepted")
}

/// The saved bytes of the editor, reopened as a workbook.
fn reopened(editor: &Editor) -> Workbook {
    let saved = editor.save("s.adf").unwrap();
    let document = Document::open_with_hint(&saved, Some("s.adf")).unwrap();
    irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap()
}

/// Every address the tests look at, by value.
fn snapshot(wb: &Workbook) -> String {
    let mut out = String::new();
    for row in 0..8 {
        for column in 0..4 {
            let value = wb.sheets[0]
                .cell(row, column)
                .map(|cell| format!("{:?}", cell.value));
            out.push_str(&format!(
                "{row},{column}: {value:?} {:?}\n",
                wb.effective_style(0, row, column)
            ));
        }
    }
    out.push_str(&format!(
        "rows {:?} columns {:?}",
        wb.sheets[0].row_styles, wb.sheets[0].column_styles
    ));
    out
}

/// The digest a proposal stored when it was made, read from the saved log.
fn stored_digest(editor: &Editor, id: NodeId) -> [u8; 32] {
    let saved = editor.save("s.adf").unwrap();
    let log = AdfDoc::open(&saved).unwrap().oplog().unwrap();
    let op = log
        .ops()
        .find(|op| op.id == id)
        .expect("the proposal is in the log");
    match &op.change {
        Change::Proposal { preview_digest, .. } => *preview_digest,
        other => panic!("not a proposal: {other:?}"),
    }
}

// ---- the review queue -------------------------------------------------------

#[test]
fn a_style_proposal_is_previewed_then_accepted_rejected_or_withdrawn() {
    let mut editor = open(&styled_book());
    let quiet = snapshot(&reopened(&editor));
    let quiet_revision = editor.state()["revision"].clone();

    // An agent that may not edit proposes bold for A1:B2.
    let bold_request = request(
        &editor,
        AGENT_ACTOR,
        5,
        vec![set_style(cells(0, 0, 1, 1), Some(bold()))],
    );
    let accepted_id = editor
        .propose(
            editing::agent(),
            authority(AGENT_ACTOR, false),
            bold_request,
            "Bold the header block.",
        )
        .expect("the proposal is recorded")
        .id;

    // Nothing is applied and the revision token does not move.
    assert_eq!(snapshot(&reopened(&editor)), quiet);
    assert_eq!(editor.state()["revision"], quiet_revision);
    let view = editor.proposal(accepted_id).unwrap();
    assert_eq!(view.state, State::Pending);
    assert_eq!(view.commands.len(), 1);

    // The preview shows the style change, by value, though it has no cell entries.
    let preview = editor.preview_proposal(accepted_id).unwrap();
    assert!(
        preview.diff.iter().any(|change| matches!(
            change,
            SemanticChange::Style {
                sheet: 0,
                look: Some(_),
                ..
            }
        )),
        "{:?}",
        preview.diff
    );

    // Accepting applies exactly that change, as one transaction by the reviewer.
    let acceptance = editor
        .accept_proposal(
            actor_user(USER_ACTOR),
            authority(USER_ACTOR, true),
            accepted_id,
            6,
        )
        .expect("a reviewer accepts");
    let after_accept = snapshot(&reopened(&editor));
    assert_ne!(after_accept, quiet);
    let wb = reopened(&editor);
    assert_eq!(wb.effective_style(0, 0, 0), Some(bold()));
    assert_eq!(
        wb.effective_style(0, 1, 1),
        Some(bold()),
        "B2 is created as a style-only cell"
    );
    let view = editor.proposal(accepted_id).unwrap();
    assert_eq!(view.state, State::Accepted);
    assert_eq!(view.transaction, acceptance.transaction);

    // The acceptance is an ordinary transaction: its undo is exact.
    run(
        &mut editor,
        vec![Command::Undo {
            transaction: acceptance.transaction.unwrap(),
        }],
    );
    assert_eq!(snapshot(&reopened(&editor)), quiet);

    // A rejection keeps its reason and applies nothing.
    let italic_request = request(
        &editor,
        AGENT_ACTOR,
        7,
        vec![set_style(
            StyleScope::Rows { first: 1, last: 3 },
            Some(italic_red()),
        )],
    );
    let rejected_id = editor
        .propose(
            editing::agent(),
            authority(AGENT_ACTOR, false),
            italic_request,
            "",
        )
        .unwrap()
        .id;
    let before_reject = snapshot(&reopened(&editor));
    editor
        .reject_proposal(
            actor_user(USER_ACTOR),
            authority(USER_ACTOR, true),
            rejected_id,
            "Too broad.",
            8,
        )
        .unwrap();
    assert_eq!(snapshot(&reopened(&editor)), before_reject);
    let view = editor.proposal(rejected_id).unwrap();
    assert_eq!(view.state, State::Rejected);
    assert_eq!(view.reason.as_deref(), Some("Too broad."));
    assert!(
        editor
            .accept_proposal(
                actor_user(USER_ACTOR),
                authority(USER_ACTOR, true),
                rejected_id,
                10
            )
            .unwrap_err()
            .because
            .contains("already rejected")
    );

    // Only the proposer withdraws, and a withdrawn look cannot be accepted.
    let column_request = request(
        &editor,
        AGENT_ACTOR,
        11,
        vec![set_style(
            StyleScope::Columns { first: 1, last: 2 },
            Some(blue()),
        )],
    );
    let withdrawn_id = editor
        .propose(
            editing::agent(),
            authority(AGENT_ACTOR, false),
            column_request,
            "",
        )
        .unwrap()
        .id;
    let not_theirs = editor
        .withdraw_proposal(
            actor_user(USER_ACTOR),
            authority(USER_ACTOR, true),
            withdrawn_id,
            12,
        )
        .unwrap_err();
    assert!(
        not_theirs.because.contains("proposer"),
        "{}",
        not_theirs.because
    );
    editor
        .withdraw_proposal(
            editing::agent(),
            authority(AGENT_ACTOR, false),
            withdrawn_id,
            13,
        )
        .unwrap();
    assert_eq!(
        editor.proposal(withdrawn_id).unwrap().state,
        State::Withdrawn
    );
    let refused = editor
        .accept_proposal(
            actor_user(USER_ACTOR),
            authority(USER_ACTOR, true),
            withdrawn_id,
            14,
        )
        .unwrap_err();
    assert!(refused.because.contains("withdrawn"), "{}", refused.because);
    assert_eq!(
        snapshot(&reopened(&editor)),
        before_reject,
        "nothing from the queue applied"
    );
}

#[test]
fn a_reviewer_who_proposed_cannot_accept_their_own_style_change() {
    let mut editor = open(&styled_book());
    let request = request(
        &editor,
        AGENT_ACTOR,
        3,
        vec![set_style(cells(0, 0, 0, 0), Some(bold()))],
    );
    let id = editor
        .propose(editing::agent(), authority(AGENT_ACTOR, true), request, "")
        .unwrap()
        .id;
    let refused = editor
        .accept_proposal(editing::agent(), authority(AGENT_ACTOR, true), id, 4)
        .unwrap_err();
    assert!(refused.because.contains("proposer"), "{}", refused.because);
}

#[test]
fn a_stale_style_proposal_is_refused_and_never_rebased() {
    let mut editor = open(&styled_book());
    let id = editor
        .propose(
            editing::agent(),
            authority(AGENT_ACTOR, false),
            request(
                &editor,
                AGENT_ACTOR,
                3,
                vec![set_style(cells(0, 0, 0, 0), Some(bold()))],
            ),
            "",
        )
        .unwrap()
        .id;
    // A reviewer edits another cell, so the document moves on.
    run(
        &mut editor,
        vec![Command::SetCell {
            sheet: 0,
            cell: Cell::new(7, 2, Value::Number(1.0)),
        }],
    );
    assert_eq!(editor.proposal(id).unwrap().state, State::Stale);
    let refused = editor
        .accept_proposal(actor_user(USER_ACTOR), authority(USER_ACTOR, true), id, 4)
        .unwrap_err();
    assert!(refused.because.contains("stale"), "{}", refused.because);
    // B1 is empty and outside the styled row, so it still shows the default.
    assert_eq!(
        reopened(&editor).effective_style(0, 0, 1),
        Some(Style::default())
    );
}

// ---- the proposal digest ----------------------------------------------------

#[test]
fn proposals_that_differ_only_in_look_or_scope_get_different_digests() {
    let mut editor = open(&styled_book());
    let cases = vec![
        set_style(cells(0, 0, 1, 1), Some(bold())),
        set_style(cells(0, 0, 1, 1), Some(italic_red())),
        set_style(cells(0, 0, 1, 1), None),
        set_style(cells(0, 0, 1, 1), Some(bold())),
        set_style(StyleScope::Rows { first: 0, last: 1 }, Some(bold())),
        set_style(StyleScope::Columns { first: 0, last: 1 }, Some(bold())),
        set_style(cells(0, 0, 0, 0), Some(bold())),
        Command::SetStyle {
            sheet: 0,
            scope: cells(0, 0, 1, 1),
            look: None,
            restore: Some(Vec::<StyleEntry>::new()),
        },
    ];
    let mut digests = Vec::new();
    for (index, command) in cases.into_iter().enumerate() {
        let transaction = request(&editor, AGENT_ACTOR, 3, vec![command]);
        let id = match editor.propose(
            editing::agent(),
            authority(AGENT_ACTOR, false),
            transaction,
            "",
        ) {
            Ok(receipt) => receipt.id,
            Err(refusal) => panic!("case {index} refused: {}", refusal.because),
        };
        digests.push(stored_digest(&editor, id));
    }
    // Case 3 repeats case 0 exactly, so it must match it; every other case differs.
    assert_eq!(
        digests[0], digests[3],
        "the same change gives the same digest"
    );
    for i in 0..digests.len() {
        for j in (i + 1)..digests.len() {
            if (i, j) == (0, 3) {
                continue;
            }
            assert_ne!(digests[i], digests[j], "cases {i} and {j} must differ");
        }
    }
}

#[test]
fn a_look_change_proposal_is_refused_at_accept_when_its_digest_no_longer_matches() {
    // The digest is checked at accept, so a proposal whose recorded digest was
    // taken over a different preview cannot apply. Such a log is built by
    // editing the stored digest: the file stays readable, and accept refuses.
    let mut editor = open(&styled_book());
    let base = editor.save("s.adf").unwrap();
    let id = editor
        .propose(
            editing::agent(),
            authority(AGENT_ACTOR, false),
            request(
                &editor,
                AGENT_ACTOR,
                3,
                vec![set_style(cells(0, 0, 0, 0), Some(bold()))],
            ),
            "",
        )
        .unwrap()
        .id;
    // The proposal is the only copy of its operation in the tampered file, so
    // the altered digest is the one a reader applies.
    let log: OpLog = AdfDoc::open(&editor.save("s.adf").unwrap())
        .unwrap()
        .oplog()
        .unwrap();
    let mut rebuilt = OpLog::new();
    let mut changed = false;
    for mut op in log.ops().cloned() {
        if op.id == id
            && let Change::Proposal { preview_digest, .. } = &mut op.change
        {
            preview_digest[0] ^= 0xff;
            changed = true;
        }
        rebuilt.apply(op);
    }
    assert!(changed);
    let mut bytes = base;
    irondocuments::adf::write::append_ops(&mut bytes, &rebuilt, None);
    let mut tampered = Editor::open(&bytes, None).unwrap();
    let refused = tampered
        .accept_proposal(actor_user(USER_ACTOR), authority(USER_ACTOR, true), id, 4)
        .unwrap_err();
    assert!(
        refused.because.contains("no longer previews"),
        "{}",
        refused.because
    );
    assert_eq!(
        reopened(&tampered).effective_style(0, 0, 1),
        Some(Style::default())
    );
}

// ---- idempotency --------------------------------------------------------------

#[test]
fn an_idempotency_key_replays_a_style_change_without_applying_it_twice() {
    let mut editor = open(&styled_book());
    let base = request(
        &editor,
        USER_ACTOR,
        2,
        vec![set_style(cells(0, 0, 1, 1), Some(italic_red()))],
    );
    let keyed = Transaction {
        idempotency_key: Some("style-once".into()),
        ..base
    };
    let first = editor
        .execute(
            actor_user(USER_ACTOR),
            authority(USER_ACTOR, true),
            keyed.clone(),
        )
        .unwrap();
    assert!(!first.replayed);
    let applied = snapshot(&reopened(&editor));
    let revision = editor.state()["revision"].clone();
    let history_len = editor.state()["history"].as_array().map_or(0, Vec::len);

    // The same request again, on the same base: recognized, not applied.
    let again = editor
        .execute(
            actor_user(USER_ACTOR),
            authority(USER_ACTOR, true),
            keyed.clone(),
        )
        .unwrap();
    assert!(again.replayed);
    assert_eq!(again.transaction, first.transaction);
    assert_eq!(snapshot(&reopened(&editor)), applied);
    assert_eq!(editor.state()["revision"], revision);
    assert_eq!(
        editor.state()["history"].as_array().map_or(0, Vec::len),
        history_len
    );

    // After a save and reopen the record still holds, and one undo reverts it.
    let saved = editor.save("s.adf").unwrap();
    let mut reopened_editor = Editor::open(&saved, Some("s.adf")).unwrap();
    let after_reopen = reopened_editor
        .execute(
            actor_user(USER_ACTOR),
            authority(USER_ACTOR, true),
            keyed.clone(),
        )
        .unwrap();
    assert!(after_reopen.replayed, "the record survives save and reopen");
    assert_eq!(snapshot(&reopened(&reopened_editor)), applied);
    run(
        &mut reopened_editor,
        vec![Command::Undo {
            transaction: first.transaction.unwrap(),
        }],
    );
    assert_eq!(
        snapshot(&reopened(&reopened_editor)),
        snapshot(&styled_book_reopened())
    );

    // The same key with a different look is refused, not applied.
    let different = Transaction {
        commands: vec![set_style(cells(0, 0, 1, 1), Some(bold()))],
        ..keyed
    };
    assert!(
        editor
            .execute(
                actor_user(USER_ACTOR),
                authority(USER_ACTOR, true),
                different
            )
            .is_err()
    );
}

fn styled_book_reopened() -> Workbook {
    reopened(&open(&styled_book()))
}

// ---- schema-3 revision and recovery -------------------------------------------

#[test]
fn a_style_change_has_a_schema_three_revision_and_survives_a_truncated_log() {
    let mut editor = open(&styled_book());
    let before_bytes = editor.save("s.adf").unwrap();
    let before = snapshot(&reopened(&editor));
    let before_revision = editor.state()["revision"].clone();

    run(
        &mut editor,
        vec![set_style(cells(0, 0, 1, 1), Some(bold()))],
    );
    let revision = editor.state()["revision"].clone();
    assert_ne!(revision, before_revision);
    assert_eq!(revision["schema"], 3, "{revision}");

    let full = editor.save("s.adf").unwrap();
    let intact = recover::recover(&full).unwrap();
    assert_eq!(intact.report.outcome, recover::Outcome::Intact);
    let recovered = Editor::open(&intact.bytes, None).unwrap();
    assert_eq!(
        recovered.state()["revision"],
        revision,
        "the token is the same after reopen"
    );
    assert_eq!(
        snapshot(&reopened(&recovered)),
        snapshot(&reopened(&editor))
    );

    // Every cut between the two saves recovers to a file that opens and holds
    // either the state before the change or the state with it. Recovery keeps
    // each operation that decodes whole, in file order, so a cut between the style
    // operation and its transaction record keeps the look without its history
    // entry; that is the recovery contract for every operation, not a style rule.
    let applied = snapshot(&reopened(&editor));
    assert!(full.len() > before_bytes.len());
    let mut seen_before = false;
    let mut seen_applied = false;
    for cut in before_bytes.len()..full.len() {
        let damaged = recover::recover(&full[..cut]).unwrap();
        let salvaged = Editor::open(&damaged.bytes, None).unwrap();
        let state = snapshot(&reopened(&salvaged));
        if state == before {
            seen_before = true;
        } else {
            assert_eq!(state, applied, "cut {cut} recovers to neither state");
            seen_applied = true;
        }
    }
    assert!(
        seen_before && seen_applied,
        "the cuts cover both sides of the change"
    );
}

// ---- replica merge ----------------------------------------------------------

/// Two replicas start from the same bytes, each makes its own style change as its
/// own user, and the two logs merge in either order.
fn merged_bytes(base: &[u8], a: &Editor, b: &Editor) -> (Vec<u8>, Vec<u8>) {
    let log_of = |editor: &Editor| {
        let saved = editor.save("s.adf").unwrap();
        AdfDoc::open(&saved).unwrap().oplog().unwrap()
    };
    let (la, lb) = (log_of(a), log_of(b));
    let mut ab = la.clone();
    ab.merge(&lb);
    let mut ba = lb.clone();
    ba.merge(&la);
    let write = |log: &OpLog| {
        let mut bytes = base.to_vec();
        irondocuments::adf::write::append_ops(&mut bytes, log, None);
        bytes
    };
    (write(&ab), write(&ba))
}

/// The ids of the style operations in a log, with their scope and look.
fn style_ops(bytes: &[u8]) -> Vec<(NodeId, StyleScope, Option<Style>)> {
    let log = AdfDoc::open(bytes).unwrap().oplog().unwrap();
    log.ops()
        .filter_map(|op| match &op.change {
            Change::SetStyle { scope, look, .. } => Some((op.id, scope.clone(), look.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn two_replicas_style_the_same_cells_and_converge_last_writer_wins_per_cell() {
    let base = open(&styled_book()).save("s.adf").unwrap();
    let mut a = Editor::open(&base, Some("s.adf")).unwrap();
    let mut b = Editor::open(&base, Some("s.adf")).unwrap();
    // A styles A1:B2 bold; B styles B2:C3 italic. They overlap at B2.
    attempt(
        &mut a,
        USER_ACTOR,
        2,
        vec![set_style(cells(0, 0, 1, 1), Some(bold()))],
    )
    .unwrap();
    attempt(
        &mut b,
        3,
        2,
        vec![set_style(cells(1, 1, 2, 2), Some(italic_red()))],
    )
    .unwrap();

    let (ab, ba) = merged_bytes(&base, &a, &b);
    assert_eq!(ab, ba, "both merge orders write the same bytes");
    let merged_ab = reopened(&Editor::open(&ab, None).unwrap());
    let merged_ba = reopened(&Editor::open(&ba, None).unwrap());
    assert_eq!(snapshot(&merged_ab), snapshot(&merged_ba));

    // The later operation (by counter, then actor) wins each overlapping cell.
    let ops = style_ops(&ab);
    assert_eq!(ops.len(), 2);
    let winner = ops.iter().max_by_key(|(id, _, _)| *id).unwrap().clone();
    let loser = ops.iter().min_by_key(|(id, _, _)| *id).unwrap().clone();
    let look_at = |row: u32, column: u32| -> Option<Style> {
        let covers = |scope: &StyleScope| match scope {
            StyleScope::Cells { range } => range.contains(row, column),
            _ => false,
        };
        if covers(&winner.1) {
            return winner.2.clone();
        }
        if covers(&loser.1) {
            return loser.2.clone();
        }
        merged_ab.effective_style(0, row, column)
    };
    for row in 0..4 {
        for column in 0..4 {
            assert_eq!(
                merged_ab.effective_style(0, row, column),
                look_at(row, column),
                "cell {row},{column}"
            );
        }
    }
    assert_eq!(
        merged_ab.effective_style(0, 1, 1),
        winner.2,
        "B2 is the overlap"
    );
}

#[test]
fn two_replicas_style_overlapping_rows_and_converge_per_run() {
    let base = open(&styled_book()).save("s.adf").unwrap();
    let mut a = Editor::open(&base, Some("s.adf")).unwrap();
    let mut b = Editor::open(&base, Some("s.adf")).unwrap();
    attempt(
        &mut a,
        USER_ACTOR,
        2,
        vec![set_style(
            StyleScope::Rows { first: 1, last: 3 },
            Some(bold()),
        )],
    )
    .unwrap();
    attempt(
        &mut b,
        3,
        2,
        vec![set_style(
            StyleScope::Rows { first: 2, last: 4 },
            Some(italic_red()),
        )],
    )
    .unwrap();

    let (ab, ba) = merged_bytes(&base, &a, &b);
    assert_eq!(ab, ba);
    let merged = reopened(&Editor::open(&ab, None).unwrap());
    let base_wb = reopened(&Editor::open(&base, None).unwrap());
    let ops = style_ops(&ab);
    let winner = ops.iter().max_by_key(|(id, _, _)| *id).unwrap().clone();
    let loser = ops.iter().min_by_key(|(id, _, _)| *id).unwrap().clone();

    // Column C has no cells, so each row shows its run's look. Rows covered by
    // both runs take the later one's look; uncovered rows keep the base look.
    let covering = |scope: &StyleScope, row: u32| match scope {
        StyleScope::Rows { first, last } => *first <= row && row <= *last,
        _ => false,
    };
    for row in 0..6 {
        let expected = if covering(&winner.1, row) {
            winner.2.clone()
        } else if covering(&loser.1, row) {
            loser.2.clone()
        } else {
            base_wb.effective_style(0, row, 2)
        };
        assert_eq!(merged.effective_style(0, row, 2), expected, "row {row}");
    }
}

// ---- a seeded random sequence ---------------------------------------------------

/// A small deterministic generator, so a failing seed can be replayed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

fn random_scope(rng: &mut Rng) -> StyleScope {
    match rng.below(3) {
        0 => {
            let row = rng.below(6) as u32;
            let column = rng.below(3) as u32;
            cells(
                row,
                column,
                row + rng.below(3) as u32,
                column + rng.below(2) as u32,
            )
        }
        1 => {
            let first = rng.below(6) as u32;
            StyleScope::Rows {
                first,
                last: first + rng.below(2) as u32,
            }
        }
        _ => {
            let first = rng.below(3) as u32;
            StyleScope::Columns {
                first,
                last: first + rng.below(2) as u32,
            }
        }
    }
}

fn random_look(rng: &mut Rng) -> Option<Style> {
    match rng.below(4) {
        0 => None,
        1 => Some(bold()),
        2 => Some(italic_red()),
        _ => Some(blue()),
    }
}

#[test]
fn a_seeded_random_sequence_of_edits_looks_and_undo_redo_reopens_identically() {
    for seed in [
        0x9e37_79b9_7f4a_7c15_u64,
        0x2545_f491_4f6c_dd1d,
        0xdead_beef_cafe_f00d,
    ] {
        random_sequence(seed, true);
    }
}

/// Edits and looks without redo: every undo has no later edit to stand in its way,
/// so undoing everything must complete and return the start.
#[test]
fn a_seeded_random_sequence_without_redo_undoes_to_the_start() {
    for seed in [
        0x1234_5678_9abc_def1_u64,
        0x0fed_cba9_8765_4321,
        0x5555_aaaa_3333_cccc,
    ] {
        random_sequence(seed, false);
    }
}

fn random_sequence(seed: u64, allow_redo: bool) {
    let mut rng = Rng(seed);
    let start = open(&styled_book());
    let start_snapshot = snapshot(&reopened(&start));
    let mut editor = start;
    let mut applied: Vec<NodeId> = Vec::new();
    let mut undone: Vec<NodeId> = Vec::new();
    for step in 0..60u64 {
        let timestamp = 10 + step;
        // The in-memory workbook is compared per step: a reopen per step is slow and
        // the bytes are checked at the end.
        let before = editor.state()["workbook"].clone();
        let choice = rng.below(10);
        let commands = match choice {
            0..=2 => vec![Command::SetCell {
                sheet: 0,
                cell: Cell::new(
                    rng.below(6) as u32,
                    rng.below(3) as u32,
                    if rng.below(2) == 0 {
                        Value::Number(step as f64)
                    } else {
                        Value::Text(format!("t{step}"))
                    },
                ),
            }],
            3 => vec![Command::ClearCell {
                sheet: 0,
                row: rng.below(6) as u32,
                column: rng.below(3) as u32,
            }],
            4..=6 => vec![set_style(random_scope(&mut rng), random_look(&mut rng))],
            7 | 8 => {
                // 7 undoes a random applied edit; 8 redoes a random undone one.
                if choice == 8 && !allow_redo {
                    continue;
                }
                let (pool, undo) = if choice == 7 {
                    (&applied, true)
                } else {
                    (&undone, false)
                };
                if pool.is_empty() {
                    continue;
                }
                let transaction = pool[rng.below(pool.len() as u64) as usize];
                if undo {
                    vec![Command::Undo { transaction }]
                } else {
                    vec![Command::Redo { transaction }]
                }
            }
            _ => continue,
        };
        match attempt(&mut editor, USER_ACTOR, timestamp, commands.clone()) {
            Ok(change) => match &commands[0] {
                Command::Undo { transaction } => {
                    applied.retain(|id| id != transaction);
                    undone.push(*transaction);
                }
                Command::Redo { transaction } => {
                    undone.retain(|id| id != transaction);
                    applied.push(*transaction);
                }
                _ => {
                    if let Some(transaction) = change.transaction {
                        applied.push(transaction);
                    }
                }
            },
            Err(_) => {
                // A refused edit changes nothing, and its refusal is not an error here.
                assert_eq!(
                    editor.state()["workbook"],
                    before,
                    "seed {seed:#x} step {step}: a refusal changed the document"
                );
            }
        }
    }

    // The live document and its reopened bytes agree, token and looks.
    let saved = editor.save("s.adf").unwrap();
    let reopened_editor = Editor::open(&saved, Some("s.adf")).unwrap();
    assert_eq!(
        snapshot(&reopened(&reopened_editor)),
        snapshot(&reopened(&editor)),
        "seed {seed:#x}: reopen changed the looks"
    );
    assert_eq!(
        reopened_editor.state()["revision"],
        editor.state()["revision"],
        "seed {seed:#x}: reopen changed the revision"
    );
    // Reopening again is a fixed point.
    let twice = Editor::open(&reopened_editor.save("s.adf").unwrap(), Some("s.adf")).unwrap();
    assert_eq!(snapshot(&reopened(&twice)), snapshot(&reopened(&editor)));

    // Undoing every applied edit, newest first, returns the start. Redo
    // reorders the applied set, so the newest is found by id each time: an
    // older edit is refused while a newer one still stands, by design.
    while let Some(transaction) = applied.iter().copied().max() {
        match attempt(
            &mut editor,
            USER_ACTOR,
            1000,
            vec![Command::Undo { transaction }],
        ) {
            Ok(_) => applied.retain(|id| *id != transaction),
            Err(why) => {
                // With redo in the sequence, a refusal names the edit that
                // stands in the way: a redo of an older edit can stand after
                // a sheet-wide style change, which then cannot be undone
                // until that redo is. Without redo, no refusal is allowed.
                assert!(
                    allow_redo,
                    "seed {seed:#x}: undo refused without redo: {why}"
                );
                assert!(
                    why.contains("transaction") || why.contains("later edits"),
                    "seed {seed:#x}: undo refused without a reason: {why}"
                );
                break;
            }
        }
    }
    if applied.is_empty() {
        assert_eq!(
            snapshot(&reopened(&editor)),
            start_snapshot,
            "seed {seed:#x}: undoing everything returns the start"
        );
    } else {
        assert!(allow_redo, "seed {seed:#x}: undo-all left edits applied");
    }
}

// ---- undo and redo guards -----------------------------------------------------

/// `counter:actor`, the form a refusal names a transaction in.
fn named(id: NodeId) -> String {
    format!("{}:{}", id.counter, id.actor)
}

#[test]
fn an_undo_that_would_overwrite_a_later_look_is_refused_and_names_the_later_edit() {
    let mut editor = open(&styled_book());
    let range = cells(0, 0, 1, 1);
    let first = run(&mut editor, vec![set_style(range.clone(), Some(blue()))])
        .transaction
        .unwrap();
    let later = run(&mut editor, vec![set_style(range, Some(italic_red()))])
        .transaction
        .unwrap();
    let before = snapshot(&reopened(&editor));

    // Undoing the blue change would put back the base look over the later one.
    let refused = attempt(
        &mut editor,
        USER_ACTOR,
        3,
        vec![Command::Undo { transaction: first }],
    )
    .unwrap_err();
    assert!(refused.contains(&named(later)), "{refused}");
    assert_eq!(
        snapshot(&reopened(&editor)),
        before,
        "a refusal changes nothing"
    );
    assert_eq!(
        reopened(&editor).effective_style(0, 0, 0),
        Some(italic_red())
    );
}

#[test]
fn an_undo_under_a_later_overlapping_edit_is_refused_even_when_the_state_still_matches() {
    let mut editor = open(&styled_book());
    // The second clear changes nothing, since A1 is already empty, but it is still an
    // edit on A1. Undoing the first clear would move the state the second one left.
    let first = run(
        &mut editor,
        vec![Command::ClearCell {
            sheet: 0,
            row: 0,
            column: 0,
        }],
    )
    .transaction
    .unwrap();
    let second = run(
        &mut editor,
        vec![Command::ClearCell {
            sheet: 0,
            row: 0,
            column: 0,
        }],
    )
    .transaction
    .unwrap();
    let refused = attempt(
        &mut editor,
        USER_ACTOR,
        3,
        vec![Command::Undo { transaction: first }],
    )
    .unwrap_err();
    assert!(refused.contains(&named(second)), "{refused}");

    // Undoing the later clear first, then the earlier one, is the order that works.
    run(
        &mut editor,
        vec![Command::Undo {
            transaction: second,
        }],
    );
    run(&mut editor, vec![Command::Undo { transaction: first }]);
    assert_eq!(
        reopened(&editor).sheets[0].cell(0, 0).unwrap().value,
        Value::Text("Title".into())
    );
}

#[test]
fn a_redo_of_an_older_edit_is_refused_while_a_later_overlapping_edit_stands() {
    let mut editor = open(&styled_book());
    let edit = run(
        &mut editor,
        vec![Command::SetCell {
            sheet: 0,
            cell: Cell::new(5, 0, Value::Number(9.0)),
        }],
    )
    .transaction
    .unwrap();
    run(&mut editor, vec![Command::Undo { transaction: edit }]);
    let later = run(
        &mut editor,
        vec![set_style(cells(5, 0, 5, 0), Some(blue()))],
    )
    .transaction
    .unwrap();
    let before = snapshot(&reopened(&editor));

    let refused = attempt(
        &mut editor,
        USER_ACTOR,
        4,
        vec![Command::Redo { transaction: edit }],
    )
    .unwrap_err();
    assert!(refused.contains(&named(later)), "{refused}");
    assert_eq!(
        snapshot(&reopened(&editor)),
        before,
        "a refusal changes nothing"
    );
}
