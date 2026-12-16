// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stage 7 Multi-Replica Conflict Rules Suite:
//! Verifies deterministic, symmetric conflict classification and full actor/agent
//! attribution preservation for:
//!   1. Delete vs Edit (`ConflictKind::DeleteVsEdit`) + recoverability via RestoreBlock
//!   2. Style conflicts (`ConflictKind::Style`) — both prose `SetBlockStyle` and
//!      overlapping workbook `SetStyle` scopes
//!   3. Formula conflicts (`ConflictKind::Formula`) — formula vs formula & formula vs clear
//!   4. Asset conflicts (`ConflictKind::Asset`) — concurrent figure/image edits
//!   5. Shape Move conflicts (`ConflictKind::ShapeMove`) — concurrent `PlaceFrame`
//!      moves on a slide frame and concurrent `SetSlideTitle` edits

use std::collections::BTreeMap;

use irondocuments::adf;
use irondocuments::adf::oplog::Actor;
use irondocuments::cell_style::{Color, Fill, Style, StyleScope};
use irondocuments::command::{Command, EditAuthority, Transaction};
use irondocuments::doc::{Align, Asset, Block, Frame, ImageRef, Section, SectionKind, SemanticDoc};
use irondocuments::editing::Editor;
use irondocuments::id::NodeId;
use irondocuments::sheet::{Cell, Range, Value};
use irondocuments::sync::{self, ConflictKind};
use irondocuments::templates;

fn human(id: u64, name: &str) -> Actor {
    Actor {
        id,
        name: name.into(),
        is_agent: false,
    }
}

fn agent(id: u64, name: &str) -> Actor {
    Actor {
        id,
        name: name.into(),
        is_agent: true,
    }
}

fn blocks_of(ed: &Editor) -> Vec<(NodeId, Block)> {
    ed.state()["sections"][0]["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let arr = p.as_array().unwrap();
            (
                serde_json::from_value(arr[0].clone()).unwrap(),
                serde_json::from_value(arr[1].clone()).unwrap(),
            )
        })
        .collect()
}

fn run_tx(ed: &mut Editor, who: Actor, timestamp: u64, commands: Vec<Command>) {
    let rev = ed.revision();
    ed.execute(
        who.clone(),
        EditAuthority {
            actor: who.id,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: who.id,
            base_revision: rev,
            coalesce: None,
            rationale: None,
            timestamp,
            commands,
        },
    )
    .expect("transaction must succeed");
}

#[test]
fn conflict_rules_classify_delete_style_formula_asset_and_shape_move_with_full_attribution() {
    // --- 1. Delete vs Edit + Prose Style conflicts -------------------------
    let base_brief = templates::instantiate("exec_brief", &BTreeMap::new())
        .unwrap()
        .bytes;
    let base_ed = Editor::open(&base_brief, None).unwrap();
    let paras: Vec<_> = blocks_of(&base_ed)
        .into_iter()
        .filter(|(_, b)| matches!(b, Block::Paragraph { .. }))
        .collect();
    let del_target = paras[0].0;
    let style_target = paras[1].0;

    let alice = human(10, "Alice Reviewer");
    let bot = agent(20, "DraftingBot");

    let mut ed_a = Editor::open(&base_brief, None).unwrap();
    run_tx(
        &mut ed_a,
        alice.clone(),
        1000,
        vec![
            Command::DeleteBlock { target: del_target },
            Command::SetBlockStyle {
                target: style_target,
                align: Some(Align::Center),
                indent: None,
                heading_level: None,
                ordered: None,
                start: None,
            },
        ],
    );
    let bytes_a = ed_a.save("brief.adf").unwrap();

    let mut ed_b = Editor::open(&base_brief, None).unwrap();
    run_tx(
        &mut ed_b,
        bot.clone(),
        1001,
        vec![
            Command::ReplaceBlock {
                target: del_target,
                block: Block::paragraph("Agent updated executive summary."),
            },
            Command::SetBlockStyle {
                target: style_target,
                align: Some(Align::Right),
                indent: None,
                heading_level: None,
                ordered: None,
                start: None,
            },
        ],
    );
    let bytes_b = ed_b.save("brief.adf").unwrap();

    let (merged_ab, rep_ab) = sync::merge_adf(&bytes_a, &bytes_b).unwrap();
    let (merged_ba, rep_ba) = sync::merge_adf(&bytes_b, &bytes_a).unwrap();
    adf::verify(&merged_ab).unwrap();
    adf::verify(&merged_ba).unwrap();
    assert_eq!(rep_ab.revision, rep_ba.revision);
    assert_eq!(
        rep_ab.conflicts, rep_ba.conflicts,
        "conflicts must be commutative"
    );

    // Verify that the tombstoned block from DeleteVsEdit can be explicitly restored
    // with the edited content intact.
    let mut restored_ed = Editor::open(&merged_ab, None).unwrap();
    run_tx(
        &mut restored_ed,
        alice.clone(),
        1050,
        vec![Command::RestoreBlock { target: del_target }],
    );
    assert!(
        blocks_of(&restored_ed)
            .iter()
            .any(|(id, b)| *id == del_target
                && format!("{b:?}").contains("Agent updated executive summary.")),
        "RestoreBlock must recover the edited text after DeleteVsEdit"
    );

    let del_conflict = rep_ab
        .conflicts
        .iter()
        .find(|c| c.kind == ConflictKind::DeleteVsEdit)
        .expect("DeleteVsEdit conflict must be classified");
    assert_eq!(del_conflict.winner_actor, 20);
    assert_eq!(del_conflict.winner_name, "DraftingBot");
    assert!(del_conflict.winner_is_agent);
    assert_eq!(del_conflict.overridden_actor, 10);
    assert_eq!(del_conflict.overridden_name, "Alice Reviewer");
    assert!(!del_conflict.overridden_is_agent);
    assert!(del_conflict.rule.contains("delete-vs-edit"));

    let prose_style_conflict = rep_ab
        .conflicts
        .iter()
        .find(|c| c.kind == ConflictKind::Style)
        .expect("Prose Style conflict must be classified");
    assert_eq!(prose_style_conflict.winner_name, "DraftingBot");
    assert_eq!(prose_style_conflict.overridden_name, "Alice Reviewer");
    assert!(prose_style_conflict.rule.contains("style"));

    // --- 2. Formula conflict + Overlapping Workbook StyleScope conflict ----
    let base_wb = templates::instantiate("budget_model", &BTreeMap::new())
        .unwrap()
        .bytes;

    let mut wb_a = Editor::open(&base_wb, None).unwrap();
    let mut formula_a = Cell::new(10, 1, Value::Number(0.0));
    formula_a.formula = Some("SUM(B5:B9)".into());
    let style_a = Style {
        fill: Fill {
            pattern: 1,
            fg: Color::Rgb([220, 232, 251]),
            bg: Color::Auto,
        },
        ..Style::default()
    };
    run_tx(
        &mut wb_a,
        human(30, "Carol Finance"),
        2000,
        vec![
            Command::SetCell {
                sheet: 0,
                cell: formula_a,
            },
            Command::SetStyle {
                sheet: 0,
                scope: StyleScope::Cells {
                    range: Range::parse("A1:C4").unwrap(),
                },
                look: Some(style_a),
                restore: None,
            },
        ],
    );
    let wb_bytes_a = wb_a.save("budget.adf").unwrap();

    let mut wb_b = Editor::open(&base_wb, None).unwrap();
    let mut formula_b = Cell::new(10, 1, Value::Number(0.0));
    formula_b.formula = Some("SUM(B5:B9)*1.05".into());
    let style_b = Style {
        fill: Fill {
            pattern: 1,
            fg: Color::Rgb([255, 250, 235]),
            bg: Color::Auto,
        },
        ..Style::default()
    };
    run_tx(
        &mut wb_b,
        agent(40, "FinanceAgent"),
        2001,
        vec![
            Command::SetCell {
                sheet: 0,
                cell: formula_b,
            },
            Command::SetStyle {
                sheet: 0,
                scope: StyleScope::Rows { first: 2, last: 3 },
                look: Some(style_b),
                restore: None,
            },
        ],
    );
    let wb_bytes_b = wb_b.save("budget.adf").unwrap();

    let (_, wb_rep_ab) = sync::merge_adf(&wb_bytes_a, &wb_bytes_b).unwrap();
    let (_, wb_rep_ba) = sync::merge_adf(&wb_bytes_b, &wb_bytes_a).unwrap();
    assert_eq!(wb_rep_ab.conflicts, wb_rep_ba.conflicts);

    let formula_conflict = wb_rep_ab
        .conflicts
        .iter()
        .find(|c| c.kind == ConflictKind::Formula)
        .expect("Formula conflict must be classified");
    assert_eq!(formula_conflict.winner_name, "FinanceAgent");
    assert!(formula_conflict.winner_is_agent);
    assert_eq!(formula_conflict.overridden_name, "Carol Finance");
    assert!(!formula_conflict.overridden_is_agent);
    assert!(formula_conflict.rule.contains("formula"));

    let cell_style_conflict = wb_rep_ab
        .conflicts
        .iter()
        .find(|c| c.kind == ConflictKind::Style)
        .expect("Overlapping workbook StyleScope conflict must be classified");
    assert_eq!(cell_style_conflict.winner_name, "FinanceAgent");
    assert_eq!(cell_style_conflict.overridden_name, "Carol Finance");
    assert!(cell_style_conflict.rule.contains("style"));

    // --- 3. Asset conflict (`Block::Figure`) -------------------------------
    let asset_doc = SemanticDoc {
        title: Some("Asset Doc".into()),
        sections: vec![Section {
            kind: SectionKind::Flow,
            blocks: vec![Block::Figure {
                image: ImageRef {
                    asset_id: "logo".into(),
                    alt: Some("Original logo".into()),
                    width: Some(120.0),
                    height: Some(60.0),
                },
                caption: Some("Initial caption".into()),
            }],
            ..Section::default()
        }],
        assets: vec![Asset {
            id: "logo".into(),
            media_type: "image/png".into(),
            bytes: vec![0x89, b'P', b'N', b'G'],
            width: 120,
            height: 60,
        }],
        ..SemanticDoc::default()
    };
    let asset_adf = adf::AdfWriter::new().write(&asset_doc, "adf");
    let fig_id = blocks_of(&Editor::open(&asset_adf, None).unwrap())[0].0;

    let mut as_a = Editor::open(&asset_adf, None).unwrap();
    run_tx(
        &mut as_a,
        human(50, "Dana Design"),
        3000,
        vec![Command::ReplaceBlock {
            target: fig_id,
            block: Block::Figure {
                image: ImageRef {
                    asset_id: "logo".into(),
                    alt: Some("Updated brand logo".into()),
                    width: Some(150.0),
                    height: Some(75.0),
                },
                caption: Some("Figure 1: Brand mark (Dana)".into()),
            },
        }],
    );
    let as_bytes_a = as_a.save("asset.adf").unwrap();

    let mut as_b = Editor::open(&asset_adf, None).unwrap();
    run_tx(
        &mut as_b,
        agent(60, "MediaAgent"),
        3001,
        vec![Command::ReplaceBlock {
            target: fig_id,
            block: Block::Figure {
                image: ImageRef {
                    asset_id: "logo".into(),
                    alt: Some("High-contrast logo".into()),
                    width: Some(160.0),
                    height: Some(80.0),
                },
                caption: Some("Figure 1: Accessible mark (Agent)".into()),
            },
        }],
    );
    let as_bytes_b = as_b.save("asset.adf").unwrap();

    let (_, as_rep_ab) = sync::merge_adf(&as_bytes_a, &as_bytes_b).unwrap();
    let (_, as_rep_ba) = sync::merge_adf(&as_bytes_b, &as_bytes_a).unwrap();
    assert_eq!(as_rep_ab.conflicts, as_rep_ba.conflicts);
    let asset_conflict = as_rep_ab
        .conflicts
        .iter()
        .find(|c| c.kind == ConflictKind::Asset)
        .expect("Asset conflict must be classified");
    assert_eq!(asset_conflict.winner_name, "MediaAgent");
    assert_eq!(asset_conflict.overridden_name, "Dana Design");
    assert!(asset_conflict.rule.contains("asset"));

    // --- 4. Shape Move conflict (`PlaceFrame` + `SetSlideTitle`) -----------
    let base_deck = templates::instantiate("pitch_deck", &BTreeMap::new())
        .unwrap()
        .bytes;
    let mut seed_deck = Editor::open(&base_deck, None).unwrap();
    run_tx(
        &mut seed_deck,
        human(1, "Seed"),
        3900,
        vec![Command::InsertBlock {
            after: None,
            section: Some(0),
            block: Block::Frame(Frame {
                x: 40.0,
                y: 80.0,
                width: 220.0,
                height: 90.0,
                z: 1,
                blocks: vec![Block::paragraph("Draggable KPI box")],
            }),
        }],
    );
    let seeded_deck_bytes = seed_deck.save("deck.adf").unwrap();
    let frame_id = blocks_of(&Editor::open(&seeded_deck_bytes, None).unwrap())
        .into_iter()
        .find(|(_, b)| matches!(b, Block::Frame(_)))
        .expect("seeded deck has a Frame block")
        .0;

    let mut dk_a = Editor::open(&seeded_deck_bytes, None).unwrap();
    run_tx(
        &mut dk_a,
        human(70, "Eve Slides"),
        4000,
        vec![
            Command::PlaceFrame {
                target: frame_id,
                x: 120.0,
                y: 140.0,
                width: 240.0,
                height: 96.0,
                z: Some(2),
            },
            Command::SetSlideTitle {
                id: 0,
                title: Some("Deck Title by Eve".into()),
            },
        ],
    );
    let dk_bytes_a = dk_a.save("deck.adf").unwrap();

    let mut dk_b = Editor::open(&seeded_deck_bytes, None).unwrap();
    run_tx(
        &mut dk_b,
        agent(80, "LayoutAgent"),
        4001,
        vec![
            Command::PlaceFrame {
                target: frame_id,
                x: 200.0,
                y: 160.0,
                width: 260.0,
                height: 100.0,
                z: Some(3),
            },
            Command::SetSlideTitle {
                id: 0,
                title: Some("Deck Title by LayoutAgent".into()),
            },
        ],
    );
    let dk_bytes_b = dk_b.save("deck.adf").unwrap();

    let (_, dk_rep_ab) = sync::merge_adf(&dk_bytes_a, &dk_bytes_b).unwrap();
    let (_, dk_rep_ba) = sync::merge_adf(&dk_bytes_b, &dk_bytes_a).unwrap();
    assert_eq!(dk_rep_ab.conflicts, dk_rep_ba.conflicts);

    let shape_conflicts: Vec<_> = dk_rep_ab
        .conflicts
        .iter()
        .filter(|c| c.kind == ConflictKind::ShapeMove)
        .collect();
    assert_eq!(
        shape_conflicts.len(),
        2,
        "expected both frame PlaceFrame and slide title ShapeMove conflicts, got: {shape_conflicts:?}"
    );
    for c in &shape_conflicts {
        assert_eq!(c.winner_name, "LayoutAgent");
        assert!(c.winner_is_agent);
        assert_eq!(c.overridden_name, "Eve Slides");
        assert!(!c.overridden_is_agent);
    }
}
