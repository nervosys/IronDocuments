// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stage 6 cross-shell runtime parity & unified multi-document exit-gate tests.
//!
//! Automatically diffs Desktop, Web (WASM), Android (JNI and Kotlin), iOS (C ABI,
//! header, and Swift), and Expo Go mobile bridge exports/declarations on every
//! `cargo test` run so JNI/FFI/WASM drift is caught immediately. Also proves
//! the Stage 6 exit gate in one unified `TabStrip` across prose, workbook,
//! presentation deck, and fixed-layout PDF.

use std::collections::BTreeSet;
use std::path::PathBuf;

use irondoc_reader::actions;
use irondoc_reader::ontology::{RUNTIME_API_SCHEMA, RUNTIME_API_VERSION, capabilities};
use irondoc_reader::session::Session;
use irondoc_reader::tabs::{DIRTY_CLOSE_REFUSAL, Tab, TabStrip};
use serde_json::json;

fn reader_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn repo_root() -> PathBuf {
    reader_dir()
        .parent()
        .expect("apps/")
        .parent()
        .expect("irondocuments-rs/")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn extract_ident_after(source: &str, prefix: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut rest = source;
    while let Some(idx) = rest.find(prefix) {
        rest = &rest[idx + prefix.len()..];
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if !name.is_empty() {
            found.insert(name);
        }
    }
    found
}

#[test]
fn desktop_web_android_ios_and_expo_call_one_versioned_runtime_without_drift() {
    // 1. Capabilities advertise explicit versioned runtime interface metadata.
    let caps = capabilities();
    assert_eq!(caps["runtime_api_version"], RUNTIME_API_VERSION);
    assert_eq!(caps["runtime_api_schema"], RUNTIME_API_SCHEMA);

    // 2. Android JNI parity: `src/android.rs` <-> `android/.../Reader.kt` (bidirectional).
    let android_rs =
        std::fs::read_to_string(reader_dir().join("src/android.rs")).expect("read src/android.rs");
    let reader_kt = std::fs::read_to_string(
        reader_dir().join("android/app/src/main/java/ai/nervosys/irondoc/Reader.kt"),
    )
    .expect("read Reader.kt");
    let jni_exports = extract_ident_after(&android_rs, "Java_ai_nervosys_irondoc_Reader_");
    let kt_externals = extract_ident_after(&reader_kt, "private external fun ");
    assert!(
        !jni_exports.is_empty(),
        "Android JNI exports must not be empty"
    );
    assert_eq!(
        jni_exports, kt_externals,
        "Android JNI drift between src/android.rs and Reader.kt"
    );

    // 2b. Android PageView decodes page images off the UI thread.
    let page_view_kt = std::fs::read_to_string(
        reader_dir().join("android/app/src/main/java/ai/nervosys/irondoc/PageView.kt"),
    )
    .expect("read PageView.kt");
    assert!(
        page_view_kt.contains("decodeExecutor") && page_view_kt.contains("decodeGlyphTileOffUi"),
        "Android PageView must decode page recordings and large bitmaps off the UI thread"
    );

    // 3. iOS C ABI parity: `src/apple.rs` <-> `ios/Reader/irondoc.h` <-> `Reader.swift`.
    let apple_rs =
        std::fs::read_to_string(reader_dir().join("src/apple.rs")).expect("read src/apple.rs");
    let header_h =
        std::fs::read_to_string(reader_dir().join("ios/Reader/irondoc.h")).expect("read irondoc.h");
    let reader_swift = std::fs::read_to_string(reader_dir().join("ios/Reader/Reader.swift"))
        .expect("read Reader.swift");

    let mut apple_exports = BTreeSet::new();
    for line in apple_rs.lines() {
        let trimmed = line.trim();
        if (trimmed.starts_with("pub extern \"C\" fn irondoc_")
            || trimmed.starts_with("pub unsafe extern \"C\" fn irondoc_"))
            && let Some(pos) = trimmed.find("irondoc_")
        {
            let name: String = trimmed[pos..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            apple_exports.insert(name);
        }
    }
    let header_decls: BTreeSet<String> = header_h
        .lines()
        .filter(|l| !l.trim_start().starts_with("//") && l.contains("irondoc_"))
        .filter_map(|l| {
            let pos = l.find("irondoc_")?;
            let name: String = l[pos..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            (!name.is_empty()).then_some(name)
        })
        .collect();
    assert!(
        !apple_exports.is_empty(),
        "iOS C ABI exports must not be empty"
    );
    assert_eq!(
        apple_exports, header_decls,
        "iOS C ABI drift between src/apple.rs and ios/Reader/irondoc.h"
    );
    for symbol in &header_decls {
        if symbol == "irondoc_save" {
            // Reader.swift uses token-bearing prepareSave (`execute("prepare_save")`)
            // while irondoc_save remains in the header for legacy C callers.
            continue;
        }
        assert!(
            reader_swift.contains(symbol),
            "iOS Reader.swift does not reference declared C symbol {symbol}"
        );
    }

    // 4. Web WASM parity: `src/web.rs` exports cover every method called by
    //    `web/index.html` and `apps/mobile/src/engine/bridgeHtml.ts`.
    let web_rs = std::fs::read_to_string(reader_dir().join("src/web.rs")).expect("read src/web.rs");
    let web_exports: BTreeSet<String> = web_rs
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let rest = trimmed.strip_prefix("pub fn ")?;
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            (!name.is_empty() && name != "new").then_some(name)
        })
        .collect();
    for required in [
        "open",
        "execute",
        "execute_user",
        "render_page",
        "set_device_pixel_ratio",
        "forget_images",
        "page",
        "page_count",
        "is_dirty",
        "save",
        "save_token",
        "capabilities",
    ] {
        assert!(
            web_exports.contains(required),
            "WebReader missing required runtime export `{required}`"
        );
    }

    let expo_bridge =
        std::fs::read_to_string(repo_root().join("apps/mobile/src/engine/bridgeHtml.ts"))
            .expect("read Expo Go bridgeHtml.ts");
    let mut expo_calls = BTreeSet::new();
    let bytes = expo_bridge.as_bytes();
    let needle = b"reader.";
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let rest = &expo_bridge[i + needle.len()..];
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() && rest[name.len()..].starts_with('(') {
                expo_calls.insert(name);
            }
        }
        i += 1;
    }
    assert!(!expo_calls.is_empty());
    for called in &expo_calls {
        assert!(
            web_exports.contains(called),
            "Expo Go bridgeHtml.ts calls `reader.{called}` which is not exported by src/web.rs"
        );
    }
}

#[test]
fn stage6_exit_gate_moves_between_prose_workbook_deck_and_pdf_in_one_workspace() {
    let mut strip = TabStrip::new();

    // Tab 0: Prose Markdown document -> edit a block.
    let prose = Session::open(b"# Quarterly Brief\n\nInitial draft paragraph.\n".to_vec())
        .expect("open prose");
    strip.push(Tab::new(prose, "tab-prose".into()));

    // Tab 1: Native Spreadsheet workbook -> set cells + formula + recalculate.
    let sheet = Session::create("spreadsheet").expect("create spreadsheet");
    strip.push(Tab::new(sheet, "tab-sheet".into()));

    // Tab 2: Native Presentation deck -> add a slide & speaker notes.
    let deck = Session::create("presentation").expect("create presentation");
    strip.push(Tab::new(deck, "tab-deck".into()));

    // Tab 3: Fixed-layout PDF exported directly from our pure-Rust PDF writer -> propose annotation.
    let pdf_bytes = {
        let mut temp = Some(
            Session::open(b"# Board Summary\n\nApproved budget allocation.\n".to_vec())
                .expect("open source for pdf"),
        );
        let exported = actions::execute_for_person(&mut temp, "export", &json!({ "to": "pdf" }));
        assert!(
            exported.get("error").is_none(),
            "export pdf failed: {exported}"
        );
        exported["bytes"]
            .as_array()
            .expect("pdf bytes")
            .iter()
            .map(|v| v.as_u64().expect("byte") as u8)
            .collect::<Vec<u8>>()
    };
    let pdf = Session::open(pdf_bytes).expect("open pdf");
    strip.push(Tab::new(pdf, "tab-pdf".into()));
    assert_eq!(strip.len(), 4);

    // Helper to execute an action against the currently active tab in `strip`.
    let run_active =
        |strip: &mut TabStrip, action: &str, params: serde_json::Value, as_user: bool| {
            let mut sess = strip.active_mut().expect("active tab").take_session();
            let res = if as_user {
                actions::execute_for_person(&mut sess, action, &params)
            } else {
                actions::execute(&mut sess, action, &params)
            };
            strip.active_mut().expect("active tab").put_session(sess);
            res
        };

    // 1. Edit Prose (Tab 0)
    assert!(strip.activate(0));
    let prose_blocks = run_active(&mut strip, "get_blocks", json!({}), true);
    let rev0 = prose_blocks["revision"].clone();
    let first_id = prose_blocks["blocks"][0]["id"].clone();
    let edit_prose = run_active(
        &mut strip,
        "execute_transaction",
        json!({
            "base_revision": rev0,
            "commands": [{
                "command": "insert_block",
                "after": first_id,
                "block": { "block": "paragraph", "content": [{ "inline": "run", "text": "Prose updated in unified workspace." }] }
            }]
        }),
        true,
    );
    assert!(
        edit_prose.get("error").is_none(),
        "prose edit: {edit_prose}"
    );
    assert!(strip.active().unwrap().is_dirty());

    // 2. Switch to Workbook (Tab 1) -> write A1=25, B1==A1*4 -> verify 100 calculated
    assert!(strip.activate(1));
    let wb = run_active(&mut strip, "get_workbook", json!({}), true);
    let rev1 = wb["revision"].clone();
    let edit_sheet = run_active(
        &mut strip,
        "execute_transaction",
        json!({
            "base_revision": rev1,
            "commands": [
                {
                    "command": "set_cell",
                    "sheet": 0,
                    "cell": { "row": 0, "column": 0, "value": { "type": "number", "value": 25.0 }, "formula": null }
                },
                {
                    "command": "set_cell",
                    "sheet": 0,
                    "cell": { "row": 0, "column": 1, "value": { "type": "empty" }, "formula": "A1*4" }
                },
                { "command": "recalculate" }
            ]
        }),
        true,
    );
    assert!(
        edit_sheet.get("error").is_none(),
        "sheet edit: {edit_sheet}"
    );
    let eval = run_active(
        &mut strip,
        "evaluate_formula",
        json!({ "formula": "=B1+5" }),
        true,
    );
    assert_eq!(eval["text"], "105");
    assert!(strip.active().unwrap().is_dirty());

    // 3. Switch to Presentation (Tab 2) -> add slide + set speaker notes
    assert!(strip.activate(2));
    let slides_before = run_active(&mut strip, "get_slides", json!({}), true);
    let slide_rev = run_active(&mut strip, "get_revision", json!({}), true)["revision"].clone();
    let edit_deck = run_active(
        &mut strip,
        "execute_transaction",
        json!({
            "base_revision": slide_rev,
            "commands": [
                { "command": "add_slide", "title": "Q4 Roadmap" },
                { "command": "set_slide_notes", "id": slides_before["slides"][0]["id"], "notes": "Highlight revenue velocity." }
            ]
        }),
        true,
    );
    assert!(edit_deck.get("error").is_none(), "deck edit: {edit_deck}");
    let slides_after = run_active(&mut strip, "get_slides", json!({}), true);
    assert_eq!(slides_after["slides"].as_array().unwrap().len(), 2);

    // 4. Switch to PDF (Tab 3) -> propose page-anchored highlight & accept it
    assert!(strip.activate(3));
    let pdf_ann = run_active(&mut strip, "get_pdf_annotations", json!({}), true);
    assert!(pdf_ann.get("error").is_none(), "pdf annotations: {pdf_ann}");
    let pdf_rev = pdf_ann["revision"].clone();
    let pdf_prop = run_active(
        &mut strip,
        "propose_transaction",
        json!({
            "base_revision": pdf_rev,
            "rationale": "Highlight approved budget line",
            "commands": [{
                "command": "set_pdf_annotation",
                "annotation": {
                    "kind": "highlight",
                    "page": 1,
                    "bounds": [0.1, 0.7, 0.8, 0.78]
                }
            }]
        }),
        false,
    );
    assert!(pdf_prop.get("error").is_none(), "pdf proposal: {pdf_prop}");
    let accepted = run_active(
        &mut strip,
        "accept_proposal",
        json!({ "proposal": pdf_prop["proposal"]["id"] }),
        true,
    );
    assert!(
        accepted.get("error").is_none(),
        "accept pdf proposal: {accepted}"
    );
    let pdf_ann_after = run_active(&mut strip, "get_pdf_annotations", json!({}), true);
    assert_eq!(
        pdf_ann_after["pdf_annotations"].as_array().unwrap().len(),
        1
    );

    // 5. Verify every tab remained isolated and dirty-close refusal holds across the workspace
    assert!(strip.activate(0));
    let check_prose = run_active(
        &mut strip,
        "search",
        json!({ "query": "unified workspace" }),
        true,
    );
    assert_eq!(check_prose["hits"].as_array().unwrap().len(), 1);
    let refused = strip.close(0);
    assert_eq!(refused.err(), Some(DIRTY_CLOSE_REFUSAL));
    assert_eq!(strip.len(), 4);
    assert!(strip.discard(0).is_some());
    assert_eq!(strip.len(), 3);
}
