// SPDX-License-Identifier: AGPL-3.0-or-later
//! Fault injection for every write and every damaged file.
//!
//! The claims under test: an interrupted or failed write leaves the committed
//! file byte-identical with no temporary behind; a truncated ADF file never opens
//! as a shorter document; recovery returns only a file that opens and verifies,
//! holding a prefix of the operations that were written; and a byte altered in a
//! checked region is refused rather than read as a different document.
//!
//! Every file here lives in a scratch directory under the system temp dir.
//! Nothing is written into the repository.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use irondocuments::adf::oplog::{Actor, Change, OpId};
use irondocuments::adf::recover::{Outcome, recover};
use irondocuments::adf::write::append_ops;
use irondocuments::adf::{AdfDoc, Header};
use irondocuments::command::EditAuthority;
use irondocuments::doc::Block;
use irondocuments::editing::{self, Editor};
use irondocuments::file_io::{
    WriteGuard, create_atomic_checked, stage_atomic, staging_leftovers, verify_adf,
    write_atomic_checked,
};
use serde_json::{Value, json};

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A scratch directory, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let path = std::env::temp_dir().join(format!(
            "irondoc-faults-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Every entry in `dir`, by name, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    found.sort();
    found
}

fn authority() -> EditAuthority {
    EditAuthority {
        actor: editing::AGENT_ACTOR,
        can_edit: true,
    }
}

fn edit(editor: &mut Editor, commands: Value, at: u64) {
    let value = json!({"base_revision": editor.state()["revision"], "commands": commands});
    let request = editing::request(&value, editing::AGENT_ACTOR, at).unwrap();
    editor
        .execute(editing::agent(), authority(), request)
        .unwrap();
}

/// A small saved document whose log holds three operations in one segment.
fn small_document(extra_paragraph: &str) -> Vec<u8> {
    let mut editor = Editor::open(b"# Report\n\nAlpha.\n\nBeta.\n", Some("report.md")).unwrap();
    edit(
        &mut editor,
        json!([{"command": "insert_block", "after": null,
                "block": Block::paragraph(extra_paragraph)}]),
        1,
    );
    edit(
        &mut editor,
        json!([{"command": "insert_block", "after": null,
                "block": Block::paragraph("Gamma.")}]),
        2,
    );
    editor.save("report.md").unwrap()
}

/// Add a second log segment by appending two operations to a saved file.
fn with_second_segment(mut bytes: Vec<u8>) -> Vec<u8> {
    let mut log = AdfDoc::open(&bytes).unwrap().oplog().unwrap();
    log.register_actor(Actor {
        id: 9,
        name: "second".into(),
        is_agent: true,
    });
    for (index, text) in ["Delta.", "Epsilon."].iter().enumerate() {
        log.push(
            9,
            100 + index as u64,
            Change::Insert {
                parent: OpId::ROOT,
                left: None,
                block: Block::paragraph(*text),
            },
        );
    }
    append_ops(&mut bytes, &log, None);
    bytes
}

/// Operation IDs in the order the file stores them. In these fixtures the
/// counters increase along the file, so file order is also ID order.
fn op_ids(bytes: &[u8]) -> Vec<OpId> {
    AdfDoc::open(bytes)
        .unwrap()
        .oplog()
        .unwrap()
        .ops()
        .map(|op| op.id)
        .collect()
}

fn long_markdown(paragraphs: usize) -> Vec<u8> {
    let mut text = String::from("# Long report\n\n");
    for index in 0..paragraphs {
        text.push_str(&format!(
            "Paragraph {index} discusses revenue, margin and the quarterly outlook in enough \
             detail that the document carries realistic prose volume for this pass.\n\n"
        ));
    }
    text.into_bytes()
}

/// Replace `target` with `new`, but fail the write step after `written` bytes:
/// with an error, or, when `lie` is set, by reporting success for a short write.
fn faulty_replace(
    target: &Path,
    new: &[u8],
    written: usize,
    lie: bool,
    verify: bool,
) -> io::Result<()> {
    let write = move |file: &mut File, bytes: &[u8]| -> io::Result<()> {
        file.write_all(&bytes[..written])?;
        if lie {
            Ok(())
        } else {
            Err(io::Error::other("injected write failure"))
        }
    };
    let verifier: &dyn Fn(&[u8]) -> io::Result<()> = &verify_adf;
    let staged = stage_atomic(target, new, &write, verify.then_some(verifier), false)?;
    staged.commit(|| Ok(()))
}

/// Whether two files hold the same document: every chunk payload and the
/// decoded log agree. A file that does not open is different.
fn same_content(original: &[u8], changed: &[u8]) -> bool {
    let (Ok(before), Ok(after)) = (AdfDoc::open(original), AdfDoc::open(changed)) else {
        return false;
    };
    let (Ok(before_log), Ok(after_log)) = (before.oplog(), after.oplog()) else {
        return false;
    };
    before.chunks().len() == after.chunks().len()
        && before
            .chunks()
            .iter()
            .all(|entry| before.chunk(entry.kind, entry.id) == after.chunk(entry.kind, entry.id))
        && before_log.encode() == after_log.encode()
}

/// Byte positions that no check covers: the header's profile word, and padding
/// between payloads and before the chunk table. Every other byte is inside a
/// payload hash, the header checksum, or the footer.
fn uncovered_positions(bytes: &[u8]) -> BTreeSet<usize> {
    let header = Header::read(bytes).unwrap();
    let mut covered = BTreeSet::new();
    covered.extend(0..60); // header checksum covers bytes 0..56 and the checksum 56..60
    let table = header.chunk_table_offset as usize;
    let table_end = table + 32 * header.chunk_count as usize;
    covered.extend(table..table_end);
    if header.oplog_len > 0 {
        let log = header.oplog_offset as usize;
        covered.extend(log..log + header.oplog_len as usize);
    }
    let footer = irondocuments::adf::footer_offset(&header).unwrap();
    covered.extend(footer..footer + 8);
    let open = AdfDoc::open(bytes).unwrap();
    for entry in open.chunks() {
        let start = entry.offset as usize;
        covered.extend(start..start + entry.len as usize);
    }
    (0..bytes.len()).filter(|i| !covered.contains(i)).collect()
}

// ---------------------------------------------------------------------------
// 1. Writes
// ---------------------------------------------------------------------------

#[test]
fn an_error_after_any_number_of_bytes_leaves_the_committed_file_identical() {
    let scratch = Scratch::new("error-at-offset");
    let target = scratch.file("document.adf");
    let committed = small_document("Committed.");
    let replacement = small_document("Replacement, which never commits.");
    fs::write(&target, &committed).unwrap();

    // Every byte boundary of the replacement, from none of it to all of it.
    for written in 0..=replacement.len() {
        assert!(
            faulty_replace(&target, &replacement, written, false, false).is_err(),
            "failure after {written} bytes should not commit"
        );
        assert_eq!(
            fs::read(&target).unwrap(),
            committed,
            "target changed after an error at byte {written}"
        );
        assert_eq!(
            names(&scratch.0),
            vec!["document.adf".to_string()],
            "a temporary survived an error at byte {written}"
        );
    }
}

#[test]
fn a_short_write_reported_as_success_is_caught_by_read_back_at_every_offset() {
    let scratch = Scratch::new("lying-writer");
    let target = scratch.file("document.adf");
    let committed = small_document("Committed.");
    let replacement = small_document("Replacement, which never commits.");
    fs::write(&target, &committed).unwrap();

    for written in 0..replacement.len() {
        assert!(
            faulty_replace(&target, &replacement, written, true, true).is_err(),
            "a short write to {written} bytes was accepted"
        );
        assert_eq!(fs::read(&target).unwrap(), committed);
        assert_eq!(names(&scratch.0), vec!["document.adf".to_string()]);
    }

    // Without read-back the same short write commits a truncated file. This is
    // the gap verification closes, and it is why native saves always verify.
    faulty_replace(&target, &replacement, replacement.len() / 2, true, false).unwrap();
    assert!(AdfDoc::open(&fs::read(&target).unwrap()).is_err());
}

#[test]
fn a_verifier_refusal_leaves_the_target_and_no_temporary() {
    let scratch = Scratch::new("verifier-refuses");
    let target = scratch.file("document.adf");
    fs::write(&target, b"committed bytes").unwrap();
    let refuse = |_: &[u8]| Err(io::Error::other("refused"));
    assert!(write_atomic_checked(&target, b"replacement", &refuse).is_err());
    assert_eq!(fs::read(&target).unwrap(), b"committed bytes");
    assert_eq!(names(&scratch.0), vec!["document.adf".to_string()]);
}

#[test]
fn a_replacement_that_verifies_commits_completely() {
    let scratch = Scratch::new("commit");
    let target = scratch.file("document.adf");
    let first = small_document("First.");
    let second = small_document("Second.");
    write_atomic_checked(&target, &first, &verify_adf).unwrap();
    write_atomic_checked(&target, &second, &verify_adf).unwrap();
    assert_eq!(fs::read(&target).unwrap(), second);
    assert_eq!(names(&scratch.0), vec!["document.adf".to_string()]);
}

#[test]
fn a_guarded_write_refuses_a_target_changed_during_staging() {
    let scratch = Scratch::new("guard-conflict");
    let target = scratch.file("document.adf");
    fs::write(&target, small_document("Committed.")).unwrap();
    let guard = WriteGuard::acquire(&target).unwrap();
    let external = small_document("Written by someone else.");
    fs::write(&target, &external).unwrap();
    let error = guard
        .write_checked(&small_document("Ours."), &verify_adf)
        .unwrap_err();
    assert!(error.to_string().contains("changed on disk"), "{error}");
    assert_eq!(fs::read(&target).unwrap(), external);
    assert_eq!(
        names(&scratch.0),
        vec![
            ".document.adf.irondocuments.lock".to_string(),
            "document.adf".to_string()
        ]
    );
}

#[test]
fn create_only_writes_never_replace_an_existing_file() {
    let scratch = Scratch::new("create-only");
    let existing = scratch.file("report.recovered.adf");
    fs::write(&existing, b"someone's file").unwrap();
    assert!(create_atomic_checked(&existing, &small_document("x"), &verify_adf).is_err());
    assert_eq!(fs::read(&existing).unwrap(), b"someone's file");
    assert_eq!(names(&scratch.0), vec!["report.recovered.adf".to_string()]);
}

// ---------------------------------------------------------------------------
// 2. Crash between write and rename
// ---------------------------------------------------------------------------

#[test]
fn a_crash_after_staging_leaves_the_committed_file_authoritative() {
    let scratch = Scratch::new("crash-complete");
    let target = scratch.file("document.adf");
    let committed = small_document("Committed.");
    let replacement = small_document("Staged, never committed.");
    fs::write(&target, &committed).unwrap();

    // The process dies after the temporary is synced and verified, before the
    // rename. Forgetting the value skips its drop, which is what a crash does.
    let staged = stage_atomic(
        &target,
        &replacement,
        &|file: &mut File, bytes: &[u8]| file.write_all(bytes),
        Some(&verify_adf),
        false,
    )
    .unwrap();
    let leftover = staged.temporary().to_path_buf();
    std::mem::forget(staged);

    assert_eq!(fs::read(&target).unwrap(), committed);
    assert_eq!(op_ids(&fs::read(&target).unwrap()), op_ids(&committed));
    assert_eq!(staging_leftovers(&target).unwrap(), vec![leftover.clone()]);
    // The leftover is complete, yet nothing prefers it over the committed file.
    assert_eq!(fs::read(&leftover).unwrap(), replacement);

    // The next save succeeds and does not depend on the leftover.
    write_atomic_checked(&target, &replacement, &verify_adf).unwrap();
    assert_eq!(fs::read(&target).unwrap(), replacement);
}

#[test]
fn a_crash_mid_write_leaves_a_partial_temporary_that_nothing_reads() {
    let scratch = Scratch::new("crash-partial");
    let target = scratch.file("document.adf");
    let committed = small_document("Committed.");
    let replacement = small_document("Interrupted.");
    fs::write(&target, &committed).unwrap();

    // The writer stops a third of the way through and reports success, so the
    // temporary is short and staging returns. The process then dies.
    let staged = stage_atomic(
        &target,
        &replacement,
        &|file: &mut File, bytes: &[u8]| file.write_all(&bytes[..bytes.len() / 3]),
        None,
        false,
    )
    .unwrap();
    let leftover = staged.temporary().to_path_buf();
    std::mem::forget(staged);

    assert_eq!(fs::read(&target).unwrap(), committed);
    assert!(AdfDoc::open(&fs::read(&leftover).unwrap()).is_err());
    assert_eq!(staging_leftovers(&target).unwrap(), vec![leftover]);
    assert_eq!(names(&scratch.0).len(), 2);
}

// ---------------------------------------------------------------------------
// 3. Truncation
// ---------------------------------------------------------------------------

/// The checks every truncation applies to one prefix of `full`.
fn check_truncation(full: &[u8], cut: usize, full_ops: &[OpId], table_end: usize) {
    let prefix = &full[..cut];
    assert!(
        AdfDoc::open(prefix).is_err(),
        "a file cut to {cut} of {} bytes opened as a document",
        full.len()
    );
    match recover(prefix) {
        Err(error) => assert!(
            cut < table_end,
            "recovery refused a cut at {cut}, which keeps the whole snapshot: {error}"
        ),
        Ok(recovered) => {
            assert!(
                cut >= table_end,
                "recovery accepted a cut at {cut}, inside the snapshot"
            );
            let reopened = AdfDoc::open(&recovered.bytes).unwrap_or_else(|error| {
                panic!("recovered file at cut {cut} does not open: {error}")
            });
            let kept: Vec<OpId> = reopened.oplog().unwrap().ops().map(|op| op.id).collect();
            assert_eq!(
                kept,
                full_ops[..kept.len()],
                "recovered operations at cut {cut} are not a prefix of the written log"
            );
            assert_eq!(recovered.report.recovered as usize, kept.len());
            // A truncated log does not say how many operations it held, so the
            // loss is a lower bound. It must never overstate what was lost.
            let report = &recovered.report;
            assert!(report.declared_at_least as usize <= full_ops.len());
            assert!(kept.len() + report.lost_at_least as usize <= full_ops.len());
            if report.outcome == Outcome::Intact {
                assert!(report.exact);
                assert_eq!(kept.len(), full_ops.len());
                assert_eq!(report.lost_at_least, 0);
            }
        }
    }
}

fn table_end(bytes: &[u8]) -> usize {
    let header = Header::read(bytes).unwrap();
    header.chunk_table_offset as usize + 32 * header.chunk_count as usize
}

#[test]
fn a_truncated_file_never_opens_and_recovery_keeps_a_verified_prefix_at_every_offset() {
    let full = with_second_segment(small_document("Committed."));
    let full_ops = op_ids(&full);
    assert!(full_ops.len() >= 5, "the fixture needs several operations");
    assert!(AdfDoc::open(&full).unwrap().is_checksummed());
    let table_end = table_end(&full);

    let mut kept_before = 0;
    for cut in 0..full.len() {
        check_truncation(&full, cut, &full_ops, table_end);
        if cut >= 4 {
            // Through the document front door as well: nothing opens it short.
            assert!(
                Editor::open(&full[..cut], None).is_err(),
                "the editor opened a file cut to {cut} bytes"
            );
        }
        if cut >= table_end {
            let kept = op_ids(&recover(&full[..cut]).unwrap().bytes).len();
            assert!(
                kept >= kept_before,
                "recovery kept fewer operations at a longer cut"
            );
            kept_before = kept;
        }
    }
    // The last cut removes only the footer, so every operation survives.
    assert_eq!(kept_before, full_ops.len());
}

#[test]
fn a_large_document_is_truncated_at_every_chunk_boundary_and_at_sampled_offsets() {
    let mut editor = Editor::open(&long_markdown(400), Some("long.md")).unwrap();
    edit(
        &mut editor,
        json!([{"command": "insert_block", "after": null,
                "block": Block::paragraph("Inserted near the top.")}]),
        1,
    );
    let full = with_second_segment(editor.save("long.md").unwrap());
    let full_ops = op_ids(&full);
    let header = Header::read(&full).unwrap();
    let table_end = table_end(&full);

    let mut cuts = BTreeSet::new();
    let open = AdfDoc::open(&full).unwrap();
    for entry in open.chunks() {
        let start = entry.offset as usize;
        let end = start + entry.len as usize;
        for point in [start, end] {
            for cut in point.saturating_sub(1)..=point + 1 {
                cuts.insert(cut);
            }
        }
    }
    for cut in [
        table_end - 1,
        table_end,
        table_end + 1,
        header.oplog_offset as usize,
        header.oplog_offset as usize + 1,
        full.len() - 1,
    ] {
        cuts.insert(cut);
    }
    cuts.extend((0..full.len()).step_by(997));
    cuts.retain(|cut| *cut < full.len());
    assert!(
        cuts.len() > 40,
        "expected many cut points, got {}",
        cuts.len()
    );

    for cut in cuts {
        check_truncation(&full, cut, &full_ops, table_end);
    }
}

#[test]
fn cutting_only_the_footer_is_restored_with_the_same_content() {
    let full = with_second_segment(small_document("Committed."));
    let header = Header::read(&full).unwrap();
    let footer = irondocuments::adf::footer_offset(&header).unwrap();
    for cut in [footer, footer + 3] {
        let recovered = recover(&full[..cut]).unwrap();
        assert_eq!(recovered.report.outcome, Outcome::Intact);
        assert!(recovered.report.footer_restored);
        assert!(recovered.report.exact);
        assert_eq!(recovered.report.lost_at_least, 0);
        assert!(
            same_content(&full, &recovered.bytes),
            "cut {cut} changed the content"
        );
        assert_eq!(
            recovered.bytes, full,
            "cut {cut} did not rebuild the original bytes"
        );
    }
}

// ---------------------------------------------------------------------------
// 4. Damage that is not truncation
// ---------------------------------------------------------------------------

#[test]
fn a_flipped_byte_is_refused_or_changes_nothing_at_every_offset() {
    let full = small_document("Committed.");
    let uncovered = uncovered_positions(&full);
    let mut undetected = Vec::new();
    for index in 0..full.len() {
        let mut flipped = full.clone();
        flipped[index] ^= 0xFF;
        let refused = AdfDoc::open(&flipped).is_err();
        if !refused {
            assert!(
                same_content(&full, &flipped),
                "a flip at byte {index} opened as a different document"
            );
            undetected.push(index);
        }
    }
    // Only bytes no check covers may pass unnoticed: the header's profile word,
    // and padding. Everything else is refused.
    for index in &undetected {
        assert!(
            uncovered.contains(index),
            "byte {index} is covered by a check yet a flip there was accepted"
        );
    }
    assert!(
        !undetected.is_empty(),
        "the profile word must be among the gaps"
    );
    assert!(
        undetected
            .iter()
            .all(|index| (60..64).contains(index) || uncovered.contains(index))
    );
}

#[test]
fn a_flipped_byte_anywhere_in_the_log_is_refused() {
    let full = with_second_segment(small_document("Committed."));
    let header = Header::read(&full).unwrap();
    let start = header.oplog_offset as usize;
    for index in start..start + header.oplog_len as usize {
        let mut flipped = full.clone();
        flipped[index] ^= 0x01;
        assert!(
            AdfDoc::open(&flipped).is_err(),
            "a flip in the op log at byte {index} was accepted"
        );
    }
}

#[test]
fn recovery_refuses_in_place_damage_rather_than_salvaging_it() {
    let full = with_second_segment(small_document("Committed."));
    let header = Header::read(&full).unwrap();
    let first_chunk = AdfDoc::open(&full).unwrap().chunks()[0].offset as usize;
    let table = header.chunk_table_offset as usize;
    let log = header.oplog_offset as usize;
    for (label, index) in [
        ("snapshot payload", first_chunk),
        ("chunk table", table + 9),
        ("op log", log + 5),
    ] {
        let mut damaged = full.clone();
        damaged[index] ^= 0xFF;
        assert!(
            recover(&damaged).is_err(),
            "recovery salvaged a file damaged in its {label}"
        );
    }
}

// ---------------------------------------------------------------------------
// 5. The command line
// ---------------------------------------------------------------------------

#[test]
fn the_cli_recovers_a_truncated_file_to_a_new_path_and_never_overwrites() {
    let scratch = Scratch::new("cli");
    let full = with_second_segment(small_document("Committed."));
    let header = Header::read(&full).unwrap();
    let cut = header.oplog_offset as usize + header.oplog_len as usize / 2;
    let damaged = scratch.file("report.adf");
    fs::write(&damaged, &full[..cut]).unwrap();
    let exe = env!("CARGO_BIN_EXE_irondoc");

    let run = Command::new(exe)
        .arg("recover")
        .arg(&damaged)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let report: Value = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(report["outcome"], "log_truncated");
    let kept = report["operations"]["recovered"].as_u64().unwrap();
    assert!(
        kept < op_ids(&full).len() as u64,
        "a cut log should lose operations"
    );

    let recovered_path = scratch.file("report.recovered.adf");
    assert_eq!(report["path"], recovered_path.display().to_string());
    let recovered = fs::read(&recovered_path).unwrap();
    assert_eq!(op_ids(&recovered).len() as u64, kept);

    // A second run into the same output is refused and changes nothing.
    let again = Command::new(exe)
        .arg("recover")
        .arg(&damaged)
        .arg("--output")
        .arg(&recovered_path)
        .output()
        .unwrap();
    assert!(!again.status.success());
    assert_eq!(fs::read(&recovered_path).unwrap(), recovered);
    // The damaged input is only ever read.
    assert_eq!(fs::read(&damaged).unwrap(), &full[..cut]);
}
