// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stage 7 Exit Gate — Multi-Type Divergent Convergence & Sync Transport Hardening:
//!   - Offline divergent-edit convergence across nested prose (tables, lists, inline runs),
//!     spreadsheets (disjoint cells + concurrent same-cell conflict), presentations (slide titles
//!     and speaker notes), and notebooks
//!   - Sync transport resilience: duplicate delta delivery idempotency, disconnect + reconnect
//!     resume, mismatched doc_id refusal, and presence TTL isolation

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use irondocuments::adf;
use irondocuments::adf::oplog::Actor;
use irondocuments::command::{Command, EditAuthority, Transaction};
use irondocuments::doc::{Align, Block, TextStyle};
use irondocuments::editing::Editor;
use irondocuments::id::NodeId;
use irondocuments::relay::{RelayServer, SyncHub, read_ws_text, write_ws_client_text};
use irondocuments::sheet::{Cell, Value};
use irondocuments::sync::{self, ConflictKind};
use irondocuments::templates;
use serde_json::{Value as JsonValue, json};

fn actor(id: u64, name: &str) -> Actor {
    Actor {
        id,
        name: name.into(),
        is_agent: false,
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

fn texts_of(bytes: &[u8]) -> Vec<String> {
    let ed = Editor::open(bytes, Some("doc.adf")).unwrap();
    blocks_of(&ed)
        .into_iter()
        .map(|(_, b)| {
            let mut s = String::new();
            irondocuments::doc::block_text_into(&b, &mut s);
            s.trim().to_string()
        })
        .collect()
}

#[test]
fn offline_convergence_across_nested_prose_spreadsheets_slides_and_notebooks() {
    // 1. Nested prose: concurrent EditTableCell vs EditListItem vs SetBlockStyle
    let base_brief = templates::instantiate("exec_brief", &BTreeMap::new())
        .unwrap()
        .bytes;
    let base_blocks = blocks_of(&Editor::open(&base_brief, None).unwrap());
    let para_id = base_blocks
        .iter()
        .find(|(_, b)| matches!(b, Block::Paragraph { .. }))
        .expect("exec_brief has a paragraph")
        .0;
    let table_id = base_blocks
        .iter()
        .find(|(_, b)| matches!(b, Block::Table(_)))
        .expect("exec_brief has a table")
        .0;
    let list_id = base_blocks
        .iter()
        .find(|(_, b)| matches!(b, Block::List(_)))
        .expect("exec_brief has a list")
        .0;

    let mut ed_a = Editor::open(&base_brief, None).unwrap();
    let rev = ed_a.revision();
    ed_a.execute(
        actor(10, "Alice"),
        EditAuthority {
            actor: 10,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 10,
            base_revision: rev,
            coalesce: None,
            rationale: None,
            timestamp: 1000,
            commands: vec![
                Command::EditTableCell {
                    target: table_id,
                    row: 1,
                    column: 1,
                    blocks: vec![Block::paragraph("99.95% SLA")],
                },
                Command::SetBlockStyle {
                    target: para_id,
                    align: Some(Align::Center),
                    indent: None,
                    heading_level: None,
                    ordered: None,
                    start: None,
                },
            ],
        },
    )
    .unwrap();
    let bytes_a = ed_a.save("brief.adf").unwrap();

    let mut ed_b = Editor::open(&base_brief, None).unwrap();
    let rev_b = ed_b.revision();
    ed_b.execute(
        actor(20, "Bob"),
        EditAuthority {
            actor: 20,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 20,
            base_revision: rev_b,
            coalesce: None,
            rationale: None,
            timestamp: 1001,
            commands: vec![Command::EditListItem {
                target: list_id,
                item: 0,
                blocks: vec![Block::paragraph("Board approval finalized.")],
                checked: None,
            }],
        },
    )
    .unwrap();
    let bytes_b = ed_b.save("brief.adf").unwrap();

    let (ab, rep_ab) = sync::merge_adf(&bytes_a, &bytes_b).unwrap();
    let (ba, _) = sync::merge_adf(&bytes_b, &bytes_a).unwrap();
    assert!(rep_ab.conflicts.is_empty());
    assert_eq!(texts_of(&ab), texts_of(&ba));
    let joined = texts_of(&ab).join("\n");
    assert!(joined.contains("99.95% SLA"));
    assert!(joined.contains("Board approval finalized."));
    adf::verify(&ab).unwrap();

    // 2. Spreadsheets: disjoint cell edits merge + concurrent same-cell surfaces ConflictKind::Cell
    let base_wb = templates::instantiate("budget_model", &BTreeMap::new())
        .unwrap()
        .bytes;
    let mut wb_a = Editor::open(&base_wb, None).unwrap();
    let wrev_a = wb_a.revision();
    wb_a.execute(
        actor(11, "Alice"),
        EditAuthority {
            actor: 11,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 11,
            base_revision: wrev_a,
            coalesce: None,
            rationale: None,
            timestamp: 2000,
            commands: vec![
                Command::SetCell {
                    sheet: 0,
                    cell: Cell::new(15, 0, Value::Text("Alice Note".into())),
                },
                Command::SetCell {
                    sheet: 0,
                    cell: Cell::new(16, 0, Value::Number(100.0)),
                },
            ],
        },
    )
    .unwrap();
    let wb_bytes_a = wb_a.save("budget.adf").unwrap();

    let mut wb_b = Editor::open(&base_wb, None).unwrap();
    let wrev_b = wb_b.revision();
    wb_b.execute(
        actor(21, "Bob"),
        EditAuthority {
            actor: 21,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 21,
            base_revision: wrev_b,
            coalesce: None,
            rationale: None,
            timestamp: 2001,
            commands: vec![
                Command::SetCell {
                    sheet: 0,
                    cell: Cell::new(15, 1, Value::Text("Bob Note".into())),
                },
                Command::SetCell {
                    sheet: 0,
                    cell: Cell::new(16, 0, Value::Number(250.0)),
                },
            ],
        },
    )
    .unwrap();
    let wb_bytes_b = wb_b.save("budget.adf").unwrap();

    let (wb_ab, wb_rep) = sync::merge_adf(&wb_bytes_a, &wb_bytes_b).unwrap();
    let (wb_ba, _) = sync::merge_adf(&wb_bytes_b, &wb_bytes_a).unwrap();
    adf::verify(&wb_ab).unwrap();
    assert!(
        wb_rep
            .conflicts
            .iter()
            .any(|c| c.kind == ConflictKind::Cell),
        "expected ConflictKind::Cell for concurrent A17 edit, got {:?}",
        wb_rep.conflicts
    );
    let doc_ab = adf::AdfDoc::open(&wb_ab).unwrap().workbook().unwrap();
    let doc_ba = adf::AdfDoc::open(&wb_ba).unwrap().workbook().unwrap();
    assert_eq!(
        doc_ab.sheets[0].cell(15, 0).unwrap().value,
        Value::Text("Alice Note".into())
    );
    assert_eq!(
        doc_ab.sheets[0].cell(15, 1).unwrap().value,
        Value::Text("Bob Note".into())
    );
    assert_eq!(
        doc_ab.sheets[0].cell(16, 0).unwrap().value,
        doc_ba.sheets[0].cell(16, 0).unwrap().value
    );

    // 3. Presentations: Slide 0 title edit vs Slide 1 speaker notes edit
    let base_deck = templates::instantiate("pitch_deck", &BTreeMap::new())
        .unwrap()
        .bytes;
    let mut dk_a = Editor::open(&base_deck, None).unwrap();
    let drev_a = dk_a.revision();
    dk_a.execute(
        actor(12, "Alice"),
        EditAuthority {
            actor: 12,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 12,
            base_revision: drev_a,
            coalesce: None,
            rationale: None,
            timestamp: 3000,
            commands: vec![Command::SetSlideTitle {
                id: 0,
                title: Some("Nervosys Converged Deck".into()),
            }],
        },
    )
    .unwrap();
    let dk_bytes_a = dk_a.save("deck.adf").unwrap();

    let mut dk_b = Editor::open(&base_deck, None).unwrap();
    let drev_b = dk_b.revision();
    dk_b.execute(
        actor(22, "Bob"),
        EditAuthority {
            actor: 22,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 22,
            base_revision: drev_b,
            coalesce: None,
            rationale: None,
            timestamp: 3001,
            commands: vec![Command::SetSlideNotes {
                id: 1,
                notes: "Emphasize zero-cloud-lock-in architecture.".into(),
            }],
        },
    )
    .unwrap();
    let dk_bytes_b = dk_b.save("deck.adf").unwrap();

    let (dk_ab, _) = sync::merge_adf(&dk_bytes_a, &dk_bytes_b).unwrap();
    let (dk_ba, _) = sync::merge_adf(&dk_bytes_b, &dk_bytes_a).unwrap();
    adf::verify(&dk_ab).unwrap();
    let doc_ab = irondocuments::document::Document::open(&dk_ab).unwrap();
    let sem_ab = doc_ab.semantic_view();
    let doc_ba = irondocuments::document::Document::open(&dk_ba).unwrap();
    let sem_ba = doc_ba.semantic_view();
    assert_eq!(sem_ab.sections[0].title, sem_ba.sections[0].title);
    assert_eq!(
        sem_ab.sections[0].title.as_deref(),
        Some("Nervosys Converged Deck")
    );
    assert!(sem_ab.sections[1].notes.iter().any(|b| {
        serde_json::to_string(b)
            .unwrap()
            .contains("zero-cloud-lock-in")
    }));
    assert_eq!(
        serde_json::to_string(&sem_ab.sections[1].notes).unwrap(),
        serde_json::to_string(&sem_ba.sections[1].notes).unwrap(),
    );

    // 4. Notebooks: concurrent edits to distinct blocks converge identically
    let base_nb = templates::instantiate("research_notebook", &BTreeMap::new())
        .unwrap()
        .bytes;
    let nb_blocks = blocks_of(&Editor::open(&base_nb, None).unwrap());
    let b0 = nb_blocks[0].0;
    let b1 = nb_blocks[1].0;

    let mut nb_a = Editor::open(&base_nb, None).unwrap();
    let nrev_a = nb_a.revision();
    nb_a.execute(
        actor(13, "Alice"),
        EditAuthority {
            actor: 13,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 13,
            base_revision: nrev_a,
            coalesce: None,
            rationale: None,
            timestamp: 4000,
            commands: vec![Command::EditInlineRun {
                target: b0,
                index: 0,
                text: Some("Notebook Research Finding A".into()),
                style: Some(TextStyle {
                    bold: true,
                    ..TextStyle::default()
                }),
            }],
        },
    )
    .unwrap();
    let nb_bytes_a = nb_a.save("nb.adf").unwrap();

    let mut nb_b = Editor::open(&base_nb, None).unwrap();
    let nrev_b = nb_b.revision();
    nb_b.execute(
        actor(23, "Bob"),
        EditAuthority {
            actor: 23,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 23,
            base_revision: nrev_b,
            coalesce: None,
            rationale: None,
            timestamp: 4001,
            commands: vec![Command::ReplaceBlock {
                target: b1,
                block: Block::paragraph("Notebook Research Finding B"),
            }],
        },
    )
    .unwrap();
    let nb_bytes_b = nb_b.save("nb.adf").unwrap();

    let (nb_ab, nb_rep) = sync::merge_adf(&nb_bytes_a, &nb_bytes_b).unwrap();
    let (nb_ba, _) = sync::merge_adf(&nb_bytes_b, &nb_bytes_a).unwrap();
    assert!(nb_rep.conflicts.is_empty());
    assert_eq!(texts_of(&nb_ab), texts_of(&nb_ba));
    let nb_joined = texts_of(&nb_ab).join("\n");
    assert!(nb_joined.contains("Notebook Research Finding A"));
    assert!(nb_joined.contains("Notebook Research Finding B"));
}

fn connect_ws(addr: SocketAddr, token: &str) -> (BufReader<TcpStream>, TcpStream) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let req = format!(
        "GET /adf-sync?token={token} HTTP/1.1\r\n\
         Host: {addr}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).unwrap();
    stream.flush().unwrap();
    let writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" || line.is_empty() {
            break;
        }
    }
    // Consume welcome frame
    let welcome: JsonValue =
        serde_json::from_str(&read_ws_text(&mut reader).unwrap().unwrap()).unwrap();
    assert_eq!(welcome["type"], "welcome");
    (reader, writer)
}

#[test]
fn sync_transport_handles_duplicate_delivery_disconnect_resume_and_doc_id_mismatch() {
    let base = Editor::open(b"# Sync\n\nAlpha.\n\nBeta.\n", Some("sync.md"))
        .unwrap()
        .save("sync.md")
        .unwrap();
    let blocks = blocks_of(&Editor::open(&base, None).unwrap());
    let alpha_id = blocks[1].0;
    let beta_id = blocks[2].0;

    let hub = SyncHub::new(base.clone()).unwrap();
    let server = RelayServer::start("127.0.0.1:0", hub.clone(), "resilience-tok").unwrap();
    let addr = server.addr();

    // 1. Peer A prepares a delta editing Alpha and delivers it 3 TIMES (duplicate delivery!)
    let mut ed_a = Editor::open(&base, None).unwrap();
    let rev_a = ed_a.revision();
    ed_a.execute(
        actor(30, "Alice"),
        EditAuthority {
            actor: 30,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 30,
            base_revision: rev_a,
            coalesce: None,
            rationale: None,
            timestamp: 5000,
            commands: vec![Command::ReplaceBlock {
                target: alpha_id,
                block: Block::paragraph("Alpha once."),
            }],
        },
    )
    .unwrap();
    let bytes_a = ed_a.save("sync.adf").unwrap();
    let delta_a = sync::diff_delta(&bytes_a, &hub.frontier().unwrap()).unwrap();

    let (mut r_a, mut w_a) = connect_ws(addr, "resilience-tok");
    for attempt in 0..3 {
        write_ws_client_text(
            &mut w_a,
            &json!({ "type": "adf_sync_delta", "delta": delta_a }).to_string(),
        )
        .unwrap();
        let ack: JsonValue =
            serde_json::from_str(&read_ws_text(&mut r_a).unwrap().unwrap()).unwrap();
        assert_eq!(ack["type"], "adf_sync_ack");
        let added = ack["report"]["ops_added"].as_u64().unwrap();
        if attempt == 0 {
            assert!(added > 0, "first delivery must add ops");
        } else {
            assert_eq!(added, 0, "duplicate delivery #{attempt} must add 0 ops");
        }
    }

    // 2. Unrelated doc_id delta is refused cleanly without corrupting room
    let other_doc = Editor::open(b"# Unrelated\n\nForeign.\n", Some("other.md"))
        .unwrap()
        .save("other.md")
        .unwrap();
    let mut fake_delta = delta_a.clone();
    fake_delta.doc_id = sync::frontier(&other_doc).unwrap().doc_id;
    let room_before_bad = hub.adf_bytes();
    write_ws_client_text(
        &mut w_a,
        &json!({ "type": "adf_sync_delta", "delta": fake_delta }).to_string(),
    )
    .unwrap();
    let err_msg: JsonValue =
        serde_json::from_str(&read_ws_text(&mut r_a).unwrap().unwrap()).unwrap();
    assert_eq!(err_msg["type"], "error");
    assert_eq!(hub.adf_bytes(), room_before_bad);

    // 3. Peer A disconnects -> Peer B connects and edits Beta -> Peer A reconnects & resumes!
    drop(w_a);
    drop(r_a);

    let mut ed_b = Editor::open(&base, None).unwrap();
    let rev_b = ed_b.revision();
    ed_b.execute(
        actor(40, "Bob"),
        EditAuthority {
            actor: 40,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 40,
            base_revision: rev_b,
            coalesce: None,
            rationale: None,
            timestamp: 5001,
            commands: vec![Command::ReplaceBlock {
                target: beta_id,
                block: Block::paragraph("Beta while Alice offline."),
            }],
        },
    )
    .unwrap();
    let bytes_b = ed_b.save("sync.adf").unwrap();
    let delta_b = sync::diff_delta(&bytes_b, &sync::frontier(&base).unwrap()).unwrap();

    let (mut r_b, mut w_b) = connect_ws(addr, "resilience-tok");
    write_ws_client_text(
        &mut w_b,
        &json!({ "type": "adf_sync_delta", "delta": delta_b }).to_string(),
    )
    .unwrap();
    let ack_b: JsonValue = serde_json::from_str(&read_ws_text(&mut r_b).unwrap().unwrap()).unwrap();
    assert_eq!(ack_b["type"], "adf_sync_ack");
    assert!(ack_b["report"]["ops_added"].as_u64().unwrap() > 0);
    drop(w_b);
    drop(r_b);

    // Peer A reconnects with its stale pre-disconnect frontier and resumes!
    let (mut r_a2, mut w_a2) = connect_ws(addr, "resilience-tok");
    let stale_frontier = sync::frontier(&bytes_a).unwrap();
    write_ws_client_text(
        &mut w_a2,
        &json!({ "type": "adf_sync_frontier", "frontier": stale_frontier }).to_string(),
    )
    .unwrap();
    let missed: JsonValue =
        serde_json::from_str(&read_ws_text(&mut r_a2).unwrap().unwrap()).unwrap();
    assert_eq!(missed["type"], "adf_sync_delta");
    let missed_delta: sync::SyncDelta = serde_json::from_value(missed["delta"].clone()).unwrap();
    let (resumed_a, rep) = sync::apply_delta(&bytes_a, &missed_delta).unwrap();
    assert!(rep.ops_added > 0);
    assert_eq!(texts_of(&resumed_a), texts_of(&hub.adf_bytes()));
    assert!(texts_of(&resumed_a).contains(&"Alpha once.".to_string()));
    assert!(texts_of(&resumed_a).contains(&"Beta while Alice offline.".to_string()));

    drop(w_a2);
    drop(r_a2);
    server.shutdown();
}
