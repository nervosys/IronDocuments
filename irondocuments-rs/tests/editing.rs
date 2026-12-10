// SPDX-License-Identifier: AGPL-3.0-or-later
use irondocuments::{
    command::EditAuthority,
    doc::Block,
    document::Document,
    editing::{self, Editor},
};
use serde_json::json;

fn change(state: &serde_json::Value, text: &str) -> serde_json::Value {
    json!({"base_revision":state["revision"],"commands":[{"command":"replace_block","target":state["blocks"][1][0],"block":Block::paragraph(text)}]})
}
fn authority() -> EditAuthority {
    EditAuthority {
        actor: editing::AGENT_ACTOR,
        can_edit: true,
    }
}

#[test]
fn durable_retry_returns_original_ids_without_reapplying_after_later_edit_or_undo() {
    let mut editor = Editor::open(b"Original.\n", Some("report.md")).unwrap();
    let state = editor.state();
    let value = json!({"idempotency_key":"insert-001","base_revision":state["revision"],"commands":[{"command":"insert_block","after":null,"block":Block::paragraph("Added.")}]});
    let request = editing::request(&value, editing::AGENT_ACTOR, 1).unwrap();
    let first = editor
        .execute(editing::agent(), authority(), request)
        .unwrap();
    assert!(!first.replayed);
    editor = Editor::open(&editor.save("report.md").unwrap(), None).unwrap();
    run(
        &mut editor,
        json!([{"command":"insert_block","after":null,"block":Block::paragraph("Unrelated.")}]),
        2,
    );
    let before = editor.state();
    let retry = editing::request(&value, editing::AGENT_ACTOR, 900).unwrap();
    let preview = editor
        .preview(editing::agent(), authority(), retry.clone())
        .unwrap();
    assert!(preview.receipt.replayed);
    assert!(preview.diff.is_empty());
    let repeated = editor
        .execute(editing::agent(), authority(), retry)
        .unwrap();
    assert!(repeated.replayed);
    assert_eq!(repeated.transaction, first.transaction);
    assert_eq!(repeated.operations, first.operations);
    assert_eq!(repeated.changed_nodes, first.changed_nodes);
    assert_eq!(
        serde_json::to_value(repeated.revision).unwrap(),
        before["revision"]
    );
    assert_eq!(editor.state(), before);
    run(
        &mut editor,
        json!([{"command":"undo","transaction":first.transaction}]),
        3,
    );
    let undone = editor.state();
    let retry = editing::request(&value, editing::AGENT_ACTOR, 901).unwrap();
    assert!(
        editor
            .execute(editing::agent(), authority(), retry)
            .unwrap()
            .replayed
    );
    assert_eq!(editor.state(), undone);
}

#[test]
fn retry_key_refuses_changed_payload_base_and_authority_without_mutation() {
    let mut editor = Editor::open(b"Original.\n", Some("report.md")).unwrap();
    let value = json!({"idempotency_key":"same-key","base_revision":editor.state()["revision"],"commands":[{"command":"insert_block","after":null,"block":Block::paragraph("Added.")}]});
    editor
        .execute(
            editing::agent(),
            authority(),
            editing::request(&value, editing::AGENT_ACTOR, 1).unwrap(),
        )
        .unwrap();
    let before = editor.state();
    for field in ["commands", "base_revision"] {
        let mut changed = value.clone();
        changed[field] = if field == "commands" {
            json!([{"command":"insert_block","after":null,"block":Block::paragraph("Different.")}])
        } else {
            before["revision"].clone()
        };
        let error = editor
            .execute(
                editing::agent(),
                authority(),
                editing::request(&changed, editing::AGENT_ACTOR, 2).unwrap(),
            )
            .unwrap_err();
        assert!(error.because.contains("different request"));
        assert_eq!(editor.state(), before);
    }
    let mut denied = authority();
    denied.can_edit = false;
    assert!(
        editor
            .execute(
                editing::agent(),
                denied,
                editing::request(&value, editing::AGENT_ACTOR, 2).unwrap()
            )
            .is_err()
    );
    assert_eq!(editor.state(), before);
}

#[test]
fn invalid_and_noop_retry_keys_are_refused_atomically() {
    let mut editor = Editor::open(b"Original.\n", Some("report.md")).unwrap();
    let before = editor.state();
    for key in [
        json!(""),
        json!("bad\nkey"),
        json!("x".repeat(257)),
        json!(7),
        json!(null),
    ] {
        let value = json!({"idempotency_key":key,"base_revision":before["revision"],"commands":[{"command":"insert_block","after":null,"block":Block::paragraph("Added.")}]});
        let result = editing::request(&value, editing::AGENT_ACTOR, 1)
            .and_then(|request| editor.execute(editing::agent(), authority(), request));
        assert!(result.is_err());
        assert_eq!(editor.state(), before);
    }
    let value = json!({"idempotency_key":"noop","base_revision":before["revision"],"commands":[]});
    assert!(
        editor
            .execute(
                editing::agent(),
                authority(),
                editing::request(&value, editing::AGENT_ACTOR, 1).unwrap()
            )
            .is_err()
    );
    assert_eq!(editor.state(), before);
}

#[test]
fn preview_diff_reports_net_block_changes_and_undo_inverts_them() {
    let mut editor = Editor::open(b"# Report\n\nOriginal.\n\nTail.\n", Some("report.md")).unwrap();
    let state = editor.state();
    let body = state["blocks"][1][0].clone();
    let tail = state["blocks"][2][0].clone();
    let request = editing::request(
        &json!({"base_revision":state["revision"],"commands":[
            {"command":"replace_block","target":body,"block":Block::paragraph("Intermediate.")},
            {"command":"replace_block","target":body,"block":Block::paragraph("Final.")},
            {"command":"delete_block","target":tail},
            {"command":"insert_block","after":null,"block":Block::paragraph("New.")}
        ]}),
        editing::AGENT_ACTOR,
        7,
    )
    .unwrap();
    let preview = editor
        .preview(editing::agent(), authority(), request.clone())
        .unwrap();
    assert_eq!(editor.state(), state);
    let diff = serde_json::to_value(&preview.diff).unwrap();
    assert_eq!(diff.as_array().unwrap().len(), 3);
    assert_eq!(diff[0]["target"], body);
    assert_eq!(diff[0]["before"], state["blocks"][1][1]);
    assert_eq!(diff[0]["after"], json!(Block::paragraph("Final.")));
    assert_eq!(diff[0]["before_index"], 1);
    assert_eq!(diff[1]["target"], tail);
    assert!(diff[1]["after"].is_null());
    assert!(diff[2]["before"].is_null());
    let receipt = editor
        .execute(editing::agent(), authority(), request)
        .unwrap();
    editor = Editor::open(&editor.save("report.md").unwrap(), None).unwrap();
    let undo = editing::request(&json!({"base_revision":editor.state()["revision"],"commands":[{"command":"undo","transaction":receipt.transaction}]}),editing::AGENT_ACTOR,8).unwrap();
    let reverse = editor.preview(editing::agent(), authority(), undo).unwrap();
    let reverse = serde_json::to_value(reverse.diff).unwrap();
    for (forward, backward) in diff
        .as_array()
        .unwrap()
        .iter()
        .zip(reverse.as_array().unwrap())
    {
        assert_eq!(forward["target"], backward["target"]);
        assert_eq!(forward["before"], backward["after"]);
        assert_eq!(forward["after"], backward["before"]);
    }
}

#[test]
fn preview_diff_omits_restored_content_but_keeps_operation_receipts() {
    let editor = Editor::open(b"Original.\n", Some("report.md")).unwrap();
    let state = editor.state();
    let target = state["blocks"][0][0].clone();
    let request = editing::request(
        &json!({"base_revision":state["revision"],"commands":[
            {"command":"replace_block","target":target,"block":Block::paragraph("Temporary.")},
            {"command":"replace_block","target":target,"block":state["blocks"][0][1]}
        ]}),
        editing::AGENT_ACTOR,
        1,
    )
    .unwrap();
    let preview = editor
        .preview(editing::agent(), authority(), request)
        .unwrap();
    assert!(preview.diff.is_empty());
    assert_eq!(preview.receipt.operations.len(), 2);
    assert_eq!(editor.state(), state);
}

fn run(
    editor: &mut Editor,
    commands: serde_json::Value,
    time: u64,
) -> irondocuments::command::ChangeSet {
    let request = editing::request(
        &json!({"base_revision":editor.state()["revision"],"commands":commands}),
        editing::AGENT_ACTOR,
        time,
    )
    .unwrap();
    editor
        .execute(editing::agent(), authority(), request)
        .unwrap()
}

#[test]
fn grouped_undo_redo_survives_reopen_and_preserves_original_block_ids() {
    let mut editor =
        Editor::open(b"# Report\n\nOriginal body.\n\nTail.\n", Some("report.md")).unwrap();
    let original = editor.state();
    let body = original["blocks"][1][0].clone();
    let tail = original["blocks"][2][0].clone();
    let receipt = run(
        &mut editor,
        json!([{"command":"insert_block","after":null,"block":Block::paragraph("Inserted.")},{"command":"replace_block","target":body,"block":Block::paragraph("Edited body.")},{"command":"delete_block","target":tail}]),
        1,
    );
    let transaction = receipt.transaction.unwrap();
    let edited = editor.state()["blocks"].clone();
    editor = Editor::open(&editor.save("report.md").unwrap(), None).unwrap();
    let undo = json!([{"command":"undo","transaction":transaction}]);
    let proposed = editor
        .preview(
            editing::agent(),
            authority(),
            editing::request(
                &json!({"base_revision":editor.state()["revision"],"commands":undo}),
                editing::AGENT_ACTOR,
                2,
            )
            .unwrap(),
        )
        .unwrap();
    assert_eq!(
        serde_json::to_value(proposed.blocks).unwrap(),
        original["blocks"]
    );
    run(&mut editor, undo, 2);
    assert_eq!(editor.state()["blocks"], original["blocks"]);
    editor = Editor::open(&editor.save("report.adf").unwrap(), None).unwrap();
    run(
        &mut editor,
        json!([{"command":"redo","transaction":transaction}]),
        3,
    );
    assert_eq!(editor.state()["blocks"], edited);
    assert!(editor.state()["history"].as_array().unwrap().len() >= 3);
}

#[test]
fn successive_undo_and_redo_restore_each_intermediate_state() {
    let mut editor = Editor::open(b"# Report\n\nOriginal.\n", Some("report.md")).unwrap();
    let body = editor.state()["blocks"][1][0].clone();
    let a = run(
        &mut editor,
        json!([{"command":"replace_block","target":body,"block":Block::paragraph("First.")}]),
        1,
    )
    .transaction
    .unwrap();
    let b = run(
        &mut editor,
        json!([{"command":"replace_block","target":body,"block":Block::paragraph("Second.")}]),
        2,
    )
    .transaction
    .unwrap();
    for (command, transaction, text) in [
        ("undo", b, "First."),
        ("undo", a, "Original."),
        ("redo", a, "First."),
        ("redo", b, "Second."),
    ] {
        run(
            &mut editor,
            json!([{"command":command,"transaction":transaction}]),
            3,
        );
        let bytes = editor.save("report.md").unwrap();
        assert!(
            Document::open(&bytes)
                .unwrap()
                .extract_text()
                .contains(text)
        );
        editor = Editor::open(&bytes, None).unwrap();
    }
}

#[test]
fn selective_undo_keeps_unrelated_edits_and_refuses_conflicting_state() {
    let mut editor = Editor::open(b"# Report\n\nOne.\n\nTwo.\n", Some("report.md")).unwrap();
    let state = editor.state();
    let one = state["blocks"][1][0].clone();
    let two = state["blocks"][2][0].clone();
    let a = run(
        &mut editor,
        json!([{"command":"replace_block","target":one,"block":Block::paragraph("Changed one.")}]),
        1,
    )
    .transaction
    .unwrap();
    run(
        &mut editor,
        json!([{"command":"replace_block","target":two,"block":Block::paragraph("Changed two.")}]),
        2,
    );
    run(&mut editor, json!([{"command":"undo","transaction":a}]), 3);
    let text = Document::open(&editor.save("report.md").unwrap())
        .unwrap()
        .extract_text();
    assert!(text.contains("One."));
    assert!(text.contains("Changed two."));
    run(&mut editor, json!([{"command":"redo","transaction":a}]), 4);
    run(
        &mut editor,
        json!([{"command":"replace_block","target":one,"block":Block::paragraph("Subsequent work.")}]),
        5,
    );
    let before = editor.state();
    let request=editing::request(&json!({"base_revision":before["revision"],"commands":[{"command":"undo","transaction":a}]}),editing::AGENT_ACTOR,6).unwrap();
    assert!(
        editor
            .execute(editing::agent(), authority(), request)
            .unwrap_err()
            .because
            .contains("subsequent work")
    );
    assert_eq!(before, editor.state());
}

#[test]
fn workbook_undo_removes_new_cells_and_restores_formula_caches_after_reopen() {
    use irondocuments::sheet::{Cell, Sheet, Value, Workbook};
    let mut sheet = Sheet::new("Budget");
    sheet.set(Cell::computed(0, 1, "A1*2", Value::Number(0.0)));
    let bytes = irondocuments::writer::xlsx(&Workbook {
        styles: Default::default(),
        sheets: vec![sheet],
        defined_names: vec![],
        import_notes: Vec::new(),
        date_1904: false,
    })
    .unwrap();
    let mut editor = Editor::open(&bytes, Some("budget.xlsx")).unwrap();
    let original = editor.state()["workbook"].clone();
    let receipt = run(
        &mut editor,
        json!([{"command":"set_cell","sheet":0,"cell":Cell::new(0,0,Value::Number(5.0))},{"command":"recalculate"}]),
        1,
    );
    let transaction = receipt.transaction.unwrap();
    let edited = editor.state()["workbook"].clone();
    editor = Editor::open(&editor.save("budget.xlsx").unwrap(), None).unwrap();
    run(
        &mut editor,
        json!([{"command":"undo","transaction":transaction}]),
        2,
    );
    assert_eq!(editor.state()["workbook"], original);
    editor = Editor::open(&editor.save("budget.adf").unwrap(), None).unwrap();
    assert_eq!(editor.state()["workbook"], original);
    run(
        &mut editor,
        json!([{"command":"redo","transaction":transaction}]),
        3,
    );
    assert_eq!(editor.state()["workbook"], edited);
}

#[test]
fn native_undo_restores_exact_floating_point_cell_values() {
    use irondocuments::{
        adf::{AdfDoc, AdfWriter},
        doc::SemanticDoc,
        sheet::{Cell, Sheet, Value, Workbook},
    };
    let mut seed = 0x1234_5678_9abc_def0_u64;
    for index in 0..64 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let number = f64::from_bits(0x3ff0_0000_0000_0000 | (seed & 0x000f_ffff_ffff_ffff));
        let mut sheet = Sheet::new("Precision");
        sheet.set(Cell::new(0, 0, Value::Number(number)));
        let bytes = AdfWriter::new().write_workbook(
            &Workbook {
                styles: Default::default(),
                sheets: vec![sheet],
                defined_names: vec![],
                import_notes: Vec::new(),
                date_1904: false,
            },
            &SemanticDoc::default(),
            "adf",
        );
        let mut editor = Editor::open(&bytes, None).unwrap();
        let transaction = run(
            &mut editor,
            json!([{"command":"set_cell","sheet":0,"cell":Cell::new(0,0,Value::Number(0.0))}]),
            1,
        )
        .transaction
        .unwrap();
        editor = Editor::open(&editor.save("precision.adf").unwrap(), None).unwrap();
        run(
            &mut editor,
            json!([{"command":"undo","transaction":transaction}]),
            2,
        );
        let saved = editor.save("precision.adf").unwrap();
        let restored = AdfDoc::open(&saved).unwrap().workbook().unwrap();
        assert_eq!(
            restored.sheets[0].cell(0, 0).unwrap().value,
            Value::Number(number),
            "precision sample {index}"
        );
    }
}

#[test]
fn headless_preview_commit_reopen_preserves_import_evidence() {
    let source = b"# Report\n\nOriginal revenue.\n";
    let mut editor = Editor::open(source, Some("report.md")).unwrap();
    let state = editor.state();
    let request =
        editing::request(&change(&state, "Updated revenue."), editing::AGENT_ACTOR, 1).unwrap();
    let preview = editor
        .preview(editing::agent(), authority(), request.clone())
        .unwrap();
    assert_eq!(state, editor.state());
    let receipt = editor
        .execute(editing::agent(), authority(), request)
        .unwrap();
    assert_eq!(preview.receipt, receipt);
    let bytes = editor.save("report.md").unwrap();
    let doc = Document::open(&bytes).unwrap();
    assert!(doc.extract_text().contains("Updated revenue."));
    assert!(!doc.extract_text().contains("Original revenue."));
    assert_eq!(
        irondocuments::agent_ops::verify(&bytes, "Updated revenue.", 0, 1).unwrap()["status"],
        "drifted"
    );
    let reopened = Editor::open(&bytes, None).unwrap();
    assert_eq!(editor.state(), reopened.state());
}

#[test]
fn successive_native_edits_keep_history_and_refuse_stale_requests() {
    let mut editor = Editor::open(b"# Report\n\nOriginal.\n", Some("report.md")).unwrap();
    let old = change(&editor.state(), "First edit.");
    editor
        .execute(
            editing::agent(),
            authority(),
            editing::request(&old, editing::AGENT_ACTOR, 1).unwrap(),
        )
        .unwrap();
    let first = editor.save("report.md").unwrap();
    let mut reopened = Editor::open(&first, None).unwrap();
    assert!(
        reopened
            .execute(
                editing::agent(),
                authority(),
                editing::request(&old, editing::AGENT_ACTOR, 2).unwrap()
            )
            .is_err()
    );
    let request = change(&reopened.state(), "Second edit.");
    reopened
        .execute(
            editing::agent(),
            authority(),
            editing::request(&request, editing::AGENT_ACTOR, 3).unwrap(),
        )
        .unwrap();
    let second = reopened.save("report.adf").unwrap();
    assert!(second.len() > first.len());
    assert_eq!(second, reopened.save("report.adf").unwrap());
    assert!(
        Document::open(&second)
            .unwrap()
            .extract_text()
            .contains("Second edit.")
    );
}

#[test]
fn headless_workbook_commands_preserve_formulas_and_calculated_values() {
    use irondocuments::sheet::{Cell, Sheet, Value, Workbook};
    let mut sheet = Sheet::new("Budget");
    sheet.set(Cell::computed(0, 1, "A1*2", Value::Number(0.0)));
    let book = Workbook {
        styles: Default::default(),
        sheets: vec![sheet],
        defined_names: vec![],
        import_notes: Vec::new(),
        date_1904: false,
    };
    let source = irondocuments::writer::xlsx(&book).unwrap();
    let mut editor = Editor::open(&source, Some("budget.xlsx")).unwrap();
    let value = json!({"idempotency_key":"budget-edit","base_revision":editor.state()["revision"],"commands":[{"command":"set_cell","sheet":0,"cell":Cell::new(0,0,Value::Number(5.0))},{"command":"recalculate"}]});
    editor
        .execute(
            editing::agent(),
            authority(),
            editing::request(&value, editing::AGENT_ACTOR, 1).unwrap(),
        )
        .unwrap();
    let bytes = editor.save("budget.xlsx").unwrap();
    let native = irondocuments::adf::AdfDoc::open(&bytes).unwrap();
    let restored = native.workbook().unwrap();
    assert_eq!(
        restored.sheets[0].cell(0, 1).unwrap().formula.as_deref(),
        Some("A1*2")
    );
    assert_eq!(
        restored.sheets[0].cell(0, 1).unwrap().value,
        Value::Number(10.0)
    );
    assert_eq!(editor.state(), Editor::open(&bytes, None).unwrap().state());
    let mut reopened = Editor::open(&bytes, None).unwrap();
    let retry = reopened
        .execute(
            editing::agent(),
            authority(),
            editing::request(&value, editing::AGENT_ACTOR, 100).unwrap(),
        )
        .unwrap();
    assert!(retry.replayed);
    assert_eq!(retry.changed_cells, vec![(0, 0, 0), (0, 0, 1)]);
    assert_eq!(reopened.state(), editor.state());
    assert_eq!(reopened.save("budget.adf").unwrap(), bytes);
}

#[cfg(feature = "cli")]
#[test]
fn cli_state_preview_and_atomic_commit_use_the_headless_runtime() {
    let dir = std::env::temp_dir().join(format!("irondocuments-cli-edit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("source.md");
    let request = dir.join("request.json");
    let output = dir.join("result.adf");
    std::fs::write(&source, b"# Report\n\nOriginal revenue.\n").unwrap();
    let executable = env!("CARGO_BIN_EXE_irondoc");
    let state = std::process::Command::new(executable)
        .arg("state")
        .arg(&source)
        .output()
        .unwrap();
    assert!(state.status.success());
    let state: serde_json::Value = serde_json::from_slice(&state.stdout).unwrap();
    let mut keyed = change(&state, "CLI forecast.");
    keyed["idempotency_key"] = json!("cli-forecast");
    std::fs::write(&request, serde_json::to_vec(&keyed).unwrap()).unwrap();
    let preview = std::process::Command::new(executable)
        .arg("transaction")
        .arg(&source)
        .arg("--request")
        .arg(&request)
        .arg("--preview")
        .output()
        .unwrap();
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    assert!(!output.exists());
    let reviewed: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(reviewed["preview"]["diff"][0]["kind"], "block");
    assert_eq!(
        std::fs::read(&source).unwrap(),
        b"# Report\n\nOriginal revenue.\n"
    );
    assert!(!dir.join(".result.adf.irondocuments.lock").exists());
    let held = irondocuments::file_io::WriteGuard::acquire(&output).unwrap();
    let blocked = std::process::Command::new(executable)
        .arg("transaction")
        .arg(&source)
        .arg("--request")
        .arg(&request)
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("lock output"));
    assert!(!output.exists());
    drop(held);
    let committed = std::process::Command::new(executable)
        .arg("transaction")
        .arg(&source)
        .arg("--request")
        .arg(&request)
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        committed.status.success(),
        "{}",
        String::from_utf8_lossy(&committed.stderr)
    );
    assert!(
        Document::open(&std::fs::read(&output).unwrap())
            .unwrap()
            .extract_text()
            .contains("CLI forecast.")
    );
    let response: serde_json::Value = serde_json::from_slice(&committed.stdout).unwrap();
    let saved = std::fs::read(&output).unwrap();
    let retry = std::process::Command::new(executable)
        .arg("transaction")
        .arg(&output)
        .arg("--request")
        .arg(&request)
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        retry.status.success(),
        "{}",
        String::from_utf8_lossy(&retry.stderr)
    );
    let repeated: serde_json::Value = serde_json::from_slice(&retry.stdout).unwrap();
    assert_eq!(repeated["receipt"]["replayed"], true);
    assert_eq!(
        repeated["receipt"]["transaction"],
        response["receipt"]["transaction"]
    );
    assert_eq!(std::fs::read(&output).unwrap(), saved);
    let undo = json!({"base_revision":response["receipt"]["revision"],"commands":[{"command":"undo","transaction":response["receipt"]["transaction"]}]});
    std::fs::write(&request, serde_json::to_vec(&undo).unwrap()).unwrap();
    let undone = std::process::Command::new(executable)
        .arg("transaction")
        .arg(&output)
        .arg("--request")
        .arg(&request)
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        undone.status.success(),
        "{}",
        String::from_utf8_lossy(&undone.stderr)
    );
    assert!(
        Document::open(&std::fs::read(&output).unwrap())
            .unwrap()
            .extract_text()
            .contains("Original revenue.")
    );
    std::fs::remove_file(source).unwrap();
    std::fs::remove_file(request).unwrap();
    std::fs::remove_file(output).unwrap();
    std::fs::remove_file(dir.join(".result.adf.irondocuments.lock")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}
