// SPDX-License-Identifier: AGPL-3.0-or-later
//! Agent actions, routed into the same session the user interface drives.
//!
//! Dewey's protocol gives an agent `query_ontology` to learn what exists and
//! `execute_action` to do something about it. This module is the second half.
//!
//! The rule it enforces: **every action here calls
//! [`Session`](crate::session::Session)** — the same methods the buttons call.
//! Nothing is reimplemented for agents. That is what keeps the ontology honest
//! as the app grows, because a capability cannot drift from its description
//! when there is only one implementation of it.
//!
//! Errors come back as data, not as a transport failure: an agent that asks for
//! page 900 of a 10-page document should be told the document has 10 pages, not
//! handed a protocol error it cannot interpret.

use serde_json::{Value, json};

use crate::session::{Hit, Session};
use irondocuments::adf::oplog::OpId;
use irondocuments::doc::Block;

/// Every action name the app answers to.
///
/// Listed as data so `ontology::capabilities` and the dispatcher below cannot
/// disagree about what exists — a test asserts they match.
pub const ACTIONS: &[&str] = &[
    "create",
    "list_templates",
    "create_from_template",
    "open",
    "open_bytes",
    "search",
    "search_similar",
    "find_replace",
    "verify",
    "inspect_macros",
    "inspect_links",
    "get_blocks",
    "get_slides",
    "get_pdf_annotations",
    "get_notebook",
    "search_notebook",
    "get_cell_author",
    "get_revision",
    "get_workbook",
    "get_cell_region",
    "evaluate_formula",
    "execute_transaction",
    "preview_transaction",
    "preview_block_edit",
    "undo",
    "redo",
    "insert_block",
    "replace_block",
    "delete_block",
    "goto_page",
    "save",
    "prepare_save",
    "acknowledge_save",
    "cancel_save",
    "recovery_snapshot",
    "restore_recovery",
    "recover_file",
    "compact",
    "preview_export",
    "export",
    "preview_source",
    "list_proposals",
    "preview_proposal",
    "repreview_stale_proposal",
    "propose_transaction",
    "set_style",
    "accept_proposal",
    "reject_proposal",
    "withdraw_proposal",
    "list_comments",
    "add_comment",
    "reply_comment",
    "resolve_comment",
    "reopen_comment",
    "evaluate_policy",
    "history_conflicts",
    "capabilities",
    "list_tabs",
    "switch_tab",
    "close",
];

/// Which matches to replace, counting them in document order as they are met.
#[derive(Default)]
struct Pick {
    /// Replace only this match, numbered from 1; every match when `None`.
    only: Option<usize>,
    found: usize,
}

/// Replace `find` with `replace` inside `text` where `pick` says to, returning
/// the number replaced. ASCII case folding keeps byte offsets stable, so a
/// match never straddles a multi-byte character.
fn replace_in(
    text: &str,
    find: &str,
    replace: &str,
    case_sensitive: bool,
    pick: &mut Pick,
) -> (String, usize) {
    let (haystack, needle) = if case_sensitive {
        (text.to_owned(), find.to_owned())
    } else {
        (text.to_ascii_lowercase(), find.to_ascii_lowercase())
    };
    let mut out = String::with_capacity(text.len());
    let (mut from, mut count) = (0, 0);
    while let Some(at) = haystack[from..].find(&needle) {
        out.push_str(&text[from..from + at]);
        pick.found += 1;
        if pick.only.is_none_or(|only| only == pick.found) {
            out.push_str(replace);
            count += 1;
        } else {
            out.push_str(&text[from + at..from + at + needle.len()]);
        }
        from += at + needle.len();
    }
    out.push_str(&text[from..]);
    (out, count)
}

/// Replace inside each run of a block's inlines, returning the match count.
fn replace_inlines(
    content: &mut [irondocuments::doc::Inline],
    find: &str,
    replace: &str,
    case_sensitive: bool,
    pick: &mut Pick,
) -> usize {
    use irondocuments::doc::Inline;
    let mut total = 0;
    for inline in content {
        let runs: &mut [irondocuments::doc::Run] = match inline {
            Inline::Run(run) => std::slice::from_mut(run),
            Inline::Link { runs, .. } => runs,
            _ => continue,
        };
        for run in runs {
            let (text, count) = replace_in(&run.text, find, replace, case_sensitive, pick);
            if count > 0 {
                run.text = text;
                total += count;
            }
        }
    }
    total
}

/// What a find-and-replace would change, computed without changing anything.
pub struct FindReplacePlan {
    pub commands: Vec<irondocuments::command::Command>,
    pub matches: usize,
    /// Matches split across differently styled runs, which are left alone.
    pub skipped: usize,
    pub blocks: Vec<Value>,
}

/// How many matches come before `block`, so a person can replace the first one
/// at or after the selection.
pub fn matches_before(open: &Session, block: OpId, find: &str) -> usize {
    let mut before = 0;
    for (id, content) in open.blocks() {
        if id == block {
            return before;
        }
        let mut one = Pick::default();
        match content.clone() {
            Block::Code { text, .. } => {
                replace_in(&text, find, find, true, &mut one);
            }
            Block::Paragraph {
                content: mut inlines,
                ..
            }
            | Block::Heading {
                content: mut inlines,
                ..
            } => {
                replace_inlines(&mut inlines, find, find, true, &mut one);
            }
            _ => {}
        }
        before += one.found;
    }
    0
}

/// Plan a find and replace across the prose of a document. Each match must sit
/// inside one run of one paragraph, heading or code block: a match split across
/// runs of different styles is counted as skipped, never half-replaced. Every
/// changed block becomes one `replace_block`, so applying the plan as one
/// transaction makes "replace all" one undo step for a person and one proposal
/// for an agent.
pub fn find_replace_plan(
    open: &Session,
    find: &str,
    replace: &str,
    case_sensitive: bool,
    only: Option<usize>,
) -> FindReplacePlan {
    let mut pick = Pick { only, found: 0 };
    let mut commands = Vec::new();
    let (mut matches, mut skipped) = (0usize, 0usize);
    let mut changed = Vec::new();
    for (id, block) in open.blocks() {
        let mut edited = block.clone();
        let found_before = pick.found;
        let count = match &mut edited {
            Block::Code { text, .. } => {
                let (next, count) = replace_in(text, find, replace, case_sensitive, &mut pick);
                *text = next;
                count
            }
            Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
                replace_inlines(content, find, replace, case_sensitive, &mut pick)
            }
            _ => 0,
        };
        // A match that spans runs is in the block's text but in no single run.
        if matches!(block, Block::Paragraph { .. } | Block::Heading { .. }) {
            let mut whole = String::new();
            irondocuments::doc::block_text_into(&block, &mut whole);
            let in_text = replace_in(&whole, find, "", case_sensitive, &mut Pick::default()).1;
            skipped += in_text.saturating_sub(pick.found - found_before);
        }
        matches += pick.found - found_before;
        if count > 0 {
            changed.push(op_id_to_json(id));
            commands.push(irondocuments::command::Command::ReplaceBlock {
                target: id,
                block: edited,
            });
        }
    }
    FindReplacePlan {
        commands,
        matches,
        skipped,
        blocks: changed,
    }
}

fn find_replace(session: &mut Option<Session>, params: &Value, actor_id: u64) -> Value {
    let Some(open) = session.as_ref() else {
        return error("open a document first");
    };
    let Some(find) = params
        .get("find")
        .and_then(Value::as_str)
        .filter(|f| !f.is_empty())
    else {
        return error("find_replace requires a non-empty 'find' string");
    };
    let Some(replace) = params.get("replace").and_then(Value::as_str) else {
        return error("find_replace requires a 'replace' string (use an empty string to delete)");
    };
    let case_sensitive = params
        .get("case_sensitive")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let dry_run = params
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let occurrence = match params.get("occurrence") {
        None => None,
        Some(value) => match value.as_u64().filter(|n| *n > 0) {
            Some(n) => Some(n as usize),
            None => return error("find_replace 'occurrence' must be a match number, from 1"),
        },
    };
    let FindReplacePlan {
        commands,
        matches,
        skipped,
        blocks: changed,
    } = find_replace_plan(open, find, replace, case_sensitive, occurrence);
    if occurrence.is_some_and(|n| n > matches) {
        return error(&format!(
            "there are {matches} matches of '{find}'; 'occurrence' is past the last"
        ));
    }
    if dry_run || commands.is_empty() {
        return json!({
            "matches": matches,
            "blocks": changed,
            "skipped_across_runs": skipped,
            "applied": false,
        });
    }
    let mut request = json!({
        "base_revision": irondocuments::command::revision(open.log()),
        "commands": commands,
        "rationale": format!("Replace \"{find}\" with \"{replace}\""),
    });
    if let Some(key) = params.get("idempotency_key") {
        request["idempotency_key"] = key.clone();
    }
    let inner = if irondocuments::replica::is_person(actor_id) {
        "execute_transaction"
    } else {
        "propose_transaction"
    };
    let mut result = execute_as(session, inner, &request, actor_id);
    let failed = result.get("error").is_some();
    if let Some(object) = result.as_object_mut() {
        object.insert("matches".into(), json!(matches));
        object.insert("blocks".into(), json!(changed));
        object.insert("skipped_across_runs".into(), json!(skipped));
        object.insert(
            "applied".into(),
            json!(inner == "execute_transaction" && !failed),
        );
    }
    result
}

/// Run an action against the session, returning the agent's result.
///
/// `session` is `None` before a document is open; actions needing one say so
/// rather than silently doing nothing.
pub fn execute(session: &mut Option<Session>, action: &str, params: &Value) -> Value {
    execute_as(session, action, params, crate::session::agent())
}

/// Run an action as the person at the window. The ribbon's buttons come here:
/// the same dispatcher an agent uses, attributed to the person, so a human
/// write is recorded as theirs. Agents keep [`execute`], which proposes.
pub fn execute_for_person(session: &mut Option<Session>, action: &str, params: &Value) -> Value {
    execute_as(session, action, params, crate::session::person())
}

/// Actor selection is supplied by the host, never by request parameters.
pub(crate) fn execute_as(
    session: &mut Option<Session>,
    action: &str,
    params: &Value,
    actor_id: u64,
) -> Value {
    if matches!(
        action,
        "create" | "create_from_template" | "open" | "open_bytes" | "restore_recovery"
    ) && session.as_ref().is_some_and(Session::is_dirty)
    {
        return error("save the current changes before opening or creating another document");
    }
    // Tabs are the window's: the strip holds every open document, and a call
    // that reaches here has no strip to act on. The window answers these
    // before it gets this far.
    if matches!(action, "list_tabs" | "switch_tab" | "close") {
        return error("tabs belong to the reader window; run this action in the reader");
    }
    // Recovery salvages a file that did not open, so it needs no session and
    // leaves the open one exactly as it is.
    if action == "recover_file" {
        return recover_file(params);
    }
    if action == "compact" {
        return compact(session.as_ref(), params);
    }
    if action == "find_replace" {
        return find_replace(session, params, actor_id);
    }
    if action == "list_templates" {
        return json!({ "templates": irondocuments::templates::list_templates() });
    }
    if action == "create_from_template" {
        let Some(template_id) = params.get("template_id").and_then(Value::as_str) else {
            return error("create_from_template requires a 'template_id' string");
        };
        let mut template_params = std::collections::BTreeMap::new();
        if let Some(obj) = params.get("params") {
            let Some(map) = obj.as_object() else {
                return error("create_from_template 'params' must be an object");
            };
            for (k, v) in map {
                let text = match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    _ => {
                        return error(&format!(
                            "template parameter '{k}' must be a string, number, or boolean"
                        ));
                    }
                };
                template_params.insert(k.clone(), text);
            }
        }
        return match Session::create_from_template(template_id, &template_params) {
            Ok((created, instantiated)) => {
                let mut summary = describe(&created);
                summary["template_id"] = json!(instantiated.template_id);
                summary["kind"] = json!(instantiated.kind);
                summary["doc_id"] = json!(instantiated.doc_id);
                summary["revision"] = json!(instantiated.revision);
                summary["slots"] = json!(instantiated.slots);
                *session = Some(created);
                summary
            }
            Err(why) => error(&why.to_string()),
        };
    }
    if action == "create" {
        let Some(kind) = params.get("kind").and_then(Value::as_str) else {
            return error("create requires document, spreadsheet, presentation or notebook kind");
        };
        return match Session::create(kind) {
            Ok(created) => {
                let summary = describe(&created);
                *session = Some(created);
                summary
            }
            Err(why) => error(&why.to_string()),
        };
    }
    // `open` is the only action that can run without a document.
    if action == "open" {
        let Some(path) = params.get("path").and_then(Value::as_str) else {
            return error("open requires a 'path' parameter");
        };
        return match open_document(path) {
            Ok(opened) => {
                let summary = describe(&opened);
                *session = Some(opened);
                summary
            }
            Err(why) => error(&why),
        };
    }
    // Opening from bytes works everywhere, and is the only way in on platforms
    // with no filesystem — a browser, or Android handing back a content URI.
    if matches!(action, "open_bytes" | "restore_recovery") {
        let Some(values) = params.get("bytes").and_then(Value::as_array) else {
            return error("open_bytes requires a 'bytes' array");
        };
        if action == "restore_recovery" && values.len() > crate::session::MAX_RECOVERY_BYTES {
            return error("recovery snapshot exceeds the 64 MiB limit");
        }
        let bytes: Vec<u8> = values
            .iter()
            .filter_map(|value| value.as_u64().and_then(|byte| u8::try_from(byte).ok()))
            .collect();
        if bytes.len() != values.len() {
            return error("'bytes' must contain only integers in 0..=255");
        }
        let opened = if action == "restore_recovery" {
            if params.get("schema").and_then(Value::as_u64) != Some(1) {
                return error("recovery schema must be 1");
            }
            let checksum = match params
                .get("sha256")
                .cloned()
                .and_then(|value| serde_json::from_value::<[u8; 32]>(value).ok())
            {
                Some(checksum) => checksum,
                None => return error("recovery requires a 32-byte SHA-256 checksum"),
            };
            let revision = match params
                .get("revision")
                .cloned()
                .map(serde_json::from_value::<Option<irondocuments::command::Revision>>)
            {
                Some(Ok(revision)) => revision,
                _ => return error("recovery requires a complete revision token or null"),
            };
            Session::restore_recovery(bytes, checksum, revision)
        } else {
            Session::open_with_hint(bytes, params.get("name").and_then(Value::as_str))
        };
        return match opened {
            Ok(opened) => {
                let summary = describe(&opened);
                *session = Some(opened);
                summary
            }
            Err(why) => error(&format!("could not open the supplied bytes: {why}")),
        };
    }
    if action == "capabilities" {
        return crate::ontology::capabilities();
    }

    if action == "preview_block_edit" {
        let Some(open) = session.as_ref() else {
            return error("no document is open");
        };
        let request = match block_edit_request(open, params, actor_id) {
            Ok(request) => request,
            Err(reason) => return error(&reason),
        };
        let mut result = execute_as(session, "preview_transaction", &request, actor_id);
        if result.get("error").is_none() {
            result["request"] = request;
        }
        return result;
    }

    let Some(session) = session.as_mut() else {
        return error("no document is open; call 'open' first");
    };

    match action {
        "get_cell_region" => {
            crate::workbook_view::query(session, params).unwrap_or_else(|reason| error(&reason))
        }
        "preview_source" => {
            let Some(format) = session.typesetting_source() else {
                return error("preview_source needs a Typst or LaTeX source document");
            };
            #[cfg_attr(
                any(target_arch = "wasm32", target_os = "android", target_os = "ios"),
                allow(unused_variables)
            )]
            let source = match session.export(format.id()) {
                Ok(text) => text,
                Err(why) => return error(&why.to_string()),
            };
            #[cfg(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))]
            return error("preview_source needs the desktop typesetting toolchain");
            #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
            match crate::desktop_source::compile(&source, format) {
                Ok(pdf) => {
                    let text = pdf.export("text").unwrap_or_default();
                    json!({
                        "format": format.id(),
                        "pages": pdf.page_count(),
                        "text": text,
                        "revision": irondocuments::command::revision(session.log()),
                    })
                }
                Err(why) => error(&why),
            }
        }
        "evaluate_formula" => {
            let Some(workbook) = session.workbook() else {
                return error("this document has no typed workbook");
            };
            let Some(formula) = params.get("formula").and_then(Value::as_str) else {
                return error("formula is required");
            };
            let sheet = params.get("sheet").map_or(Some(0), |v| {
                v.as_u64().and_then(|n| usize::try_from(n).ok())
            });
            let Some(sheet) = sheet.filter(|index| *index < workbook.sheets.len()) else {
                return error("sheet must be a zero-based index of an existing worksheet");
            };
            let (row, column) = match params.get("cell").and_then(Value::as_str) {
                None => (0, 0),
                Some(reference) => match irondocuments::sheet::parse_a1(reference) {
                    Some(position) => position,
                    None => return error("cell must be an A1 reference"),
                },
            };
            match irondocuments::calc::evaluate(workbook, sheet, row, column, formula) {
                Ok(value) => json!({
                    "formula": formula,
                    "sheet": workbook.sheets[sheet].name,
                    "cell": irondocuments::sheet::a1(row, column),
                    "result": value,
                    "text": value.to_text(),
                    "revision": irondocuments::command::revision(session.log()),
                }),
                Err(why) => error(&format!("formula error: {why}")),
            }
        }
        "get_workbook" => match session.workbook() {
            Some(workbook) => {
                json!({ "revision": irondocuments::command::revision(session.log()), "history": irondocuments::history::items(session.log()), "workbook": irondocuments::cell_style::workbook_json(workbook) })
            }
            None => error("this document has no typed workbook"),
        },
        "execute_transaction" | "preview_transaction" | "undo" | "redo" => {
            let generated = if matches!(action, "undo" | "redo") {
                if params.get("idempotency_key").is_some() && params.get("transaction").is_none() {
                    return error("idempotent undo/redo requires an explicit transaction id");
                }
                let Some(base) = params.get("base_revision") else {
                    return error("undo/redo requires base_revision from get_blocks/get_workbook");
                };
                let transaction = match params.get("transaction") {
                    Some(value) => match serde_json::from_value::<OpId>(value.clone()) {
                        Ok(id) => Some(id),
                        Err(_) => return error("transaction must be a transaction id"),
                    },
                    None => irondocuments::history::next(session.log(), action == "redo"),
                };
                let Some(transaction) = transaction else {
                    return error("no transaction is available for undo/redo");
                };
                let mut generated = json!({"base_revision":base,"commands":[if action=="undo" {irondocuments::command::Command::Undo {transaction}}else{irondocuments::command::Command::Redo {transaction}}]});
                if let Some(key) = params.get("idempotency_key") {
                    generated["idempotency_key"] = key.clone();
                }
                Some(generated)
            } else {
                None
            };
            let params = generated.as_ref().unwrap_or(params);
            let transaction =
                match irondocuments::editing::request(params, actor_id, crate::now_millis()) {
                    Ok(request) => request,
                    Err(refusal) => {
                        return json!({"error":refusal.because,"because":refusal.because});
                    }
                };
            let actor = actor_for(session, actor_id);
            if action == "preview_transaction" {
                return match session.preview_transaction(
                    actor,
                    irondocuments::command::EditAuthority {
                        actor: actor_id,
                        can_edit: true,
                    },
                    transaction,
                ) {
                    Ok(preview) => json!({"preview":preview}),
                    Err(refusal) => json!({"error":refusal.because,"because":refusal.because}),
                };
            }
            match session.execute_transaction(
                actor,
                irondocuments::command::EditAuthority {
                    actor: actor_id,
                    can_edit: true,
                },
                transaction,
            ) {
                Ok(receipt) => json!({ "receipt": receipt }),
                Err(refusal) => json!({ "error": refusal.because, "because": refusal.because }),
            }
        }
        "history_conflicts" => {
            let Some(value) = params.get("transaction") else {
                return error(
                    "history_conflicts requires transaction, the edit's id as {counter, actor}",
                );
            };
            match serde_json::from_value::<OpId>(value.clone()) {
                Ok(id) => {
                    match irondocuments::history::report(session.log(), session.workbook(), id) {
                        Ok(report) => json!(report),
                        Err(refusal) => {
                            json!({"error": refusal.because, "because": refusal.because})
                        }
                    }
                }
                Err(_) => error("transaction must be a transaction id as {counter, actor}"),
            }
        }
        "list_proposals" => json!({
            "proposals": session.proposals(),
            "queue_revision": irondocuments::proposal::queue_revision(session.log()),
        }),
        "preview_proposal" => match proposal_id_param(params) {
            Ok(id) => match session.preview_proposal(id) {
                Ok(preview) => json!({"preview": preview}),
                Err(refusal) => json!({"error": refusal.because, "because": refusal.because}),
            },
            Err(message) => error(message),
        },
        "repreview_stale_proposal" => match proposal_id_param(params) {
            Ok(id) => match session.repreview_stale_proposal(id) {
                Ok(check) => json!({"rebase": check}),
                Err(refusal) => json!({"error": refusal.because, "because": refusal.because}),
            },
            Err(message) => error(message),
        },
        // A proposal is made by the agent, which may not edit: the batch is
        // checked and recorded, and nothing is applied.
        // A style change is a proposal too: the same request, built from the
        // scope and look, goes through the same session method.
        "propose_transaction" | "set_style" => {
            let generated;
            let params = if action == "set_style" {
                generated = match style_request(params) {
                    Ok(request) => request,
                    Err(reason) => return error(&reason),
                };
                &generated
            } else {
                params
            };
            let transaction =
                match irondocuments::editing::request(params, actor_id, crate::now_millis()) {
                    Ok(request) => request,
                    Err(refusal) => {
                        return json!({"error": refusal.because, "because": refusal.because});
                    }
                };
            let rationale = params
                .get("rationale")
                .and_then(Value::as_str)
                .unwrap_or("");
            let actor = actor_for(session, actor_id);
            let authority = irondocuments::command::EditAuthority {
                actor: actor_id,
                can_edit: false,
            };
            match session.propose_transaction(actor, authority, transaction, rationale) {
                Ok(receipt) => json!({"proposal": receipt}),
                Err(refusal) => json!({"error": refusal.because, "because": refusal.because}),
            }
        }
        // The host grants editing authority to the human reviewer only. The
        // agent may accept or reject nothing, and may withdraw its own proposals.
        "accept_proposal" | "reject_proposal" | "withdraw_proposal" => {
            let id = match proposal_id_param(params) {
                Ok(id) => id,
                Err(message) => return error(message),
            };
            let actor = actor_for(session, actor_id);
            let authority = irondocuments::command::EditAuthority {
                actor: actor_id,
                can_edit: action != "withdraw_proposal"
                    && irondocuments::replica::is_person(actor_id),
            };
            let timestamp = crate::now_millis();
            let outcome = match action {
                "accept_proposal" => {
                    let subset = match params.get("selected_commands") {
                        None | Some(Value::Null) => None,
                        Some(Value::Array(items)) => {
                            let mut indices = Vec::with_capacity(items.len());
                            for item in items {
                                let Some(idx) = item.as_u64().and_then(|n| usize::try_from(n).ok())
                                else {
                                    return error(
                                        "selected_commands must contain nonnegative integers",
                                    );
                                };
                                indices.push(idx);
                            }
                            Some(indices)
                        }
                        Some(_) => {
                            return error("selected_commands must be an array of command indices");
                        }
                    };
                    match params.get("rebased_revision") {
                        Some(rebased) => {
                            let expected: Option<irondocuments::command::Revision> =
                                match serde_json::from_value(rebased.clone()) {
                                    Ok(rev) => rev,
                                    Err(_) => {
                                        return error(
                                            "rebased_revision must be a complete revision token or null",
                                        );
                                    }
                                };
                            session
                                .accept_repreviewed_proposal(
                                    actor,
                                    authority,
                                    id,
                                    expected,
                                    subset.as_deref(),
                                    timestamp,
                                )
                                .map(|acceptance| json!({"acceptance": acceptance}))
                        }
                        None => match subset {
                            Some(indices) => session
                                .accept_proposal_subset(actor, authority, id, &indices, timestamp)
                                .map(|acceptance| json!({"acceptance": acceptance})),
                            None => session
                                .accept_proposal(actor, authority, id, timestamp)
                                .map(|acceptance| json!({"acceptance": acceptance})),
                        },
                    }
                }
                "reject_proposal" => {
                    let reason = params.get("reason").and_then(Value::as_str).unwrap_or("");
                    session
                        .reject_proposal(actor, authority, id, reason, timestamp)
                        .map(|rejection| json!({"rejection": rejection}))
                }
                _ => session
                    .withdraw_proposal(actor, authority, id, timestamp)
                    .map(|withdrawal| json!({"withdrawal": withdrawal})),
            };
            match outcome {
                Ok(value) => value,
                Err(refusal) => json!({"error": refusal.because, "because": refusal.because}),
            }
        }
        "list_comments" => {
            let status_filter = params.get("status").and_then(Value::as_str);
            let mut threads = session.comments();
            if let Some(status) = status_filter {
                threads.retain(|t| {
                    matches!(
                        (status, t.status),
                        ("open", irondocuments::comments::ThreadStatus::Open)
                            | ("resolved", irondocuments::comments::ThreadStatus::Resolved)
                            | ("orphaned", irondocuments::comments::ThreadStatus::Orphaned)
                            | ("all", _)
                    )
                });
            }
            json!({
                "comments": threads,
                "comments_revision": session.comments_revision(),
            })
        }
        "add_comment" => {
            let Some(body) = params.get("body").and_then(Value::as_str) else {
                return error("add_comment requires a non-empty 'body' string");
            };
            let anchor = match params.get("anchor") {
                None | Some(Value::Null) => irondocuments::comments::CommentAnchor::Document,
                Some(value) => match serde_json::from_value(value.clone()) {
                    Ok(anchor) => anchor,
                    Err(why) => return error(&format!("invalid comment anchor: {why}")),
                },
            };
            let citations = match params.get("citations") {
                None | Some(Value::Null) => Vec::new(),
                Some(value) => match serde_json::from_value(value.clone()) {
                    Ok(list) => list,
                    Err(why) => return error(&format!("invalid citations: {why}")),
                },
            };
            let linked_proposal = match params.get("linked_proposal") {
                None | Some(Value::Null) => None,
                Some(value) => match op_id_from_json(value)
                    .or_else(|| value.as_str().and_then(irondocuments::comments::parse_id))
                {
                    Some(id) => Some(id),
                    None => {
                        return error(
                            "linked_proposal must be {counter, actor} or 'counter:actor'",
                        );
                    }
                },
            };
            let actor = actor_for(session, actor_id);
            let untrusted_data = params
                .get("untrusted_data")
                .and_then(Value::as_bool)
                .unwrap_or(actor.is_agent);
            match session.add_comment(
                actor,
                anchor,
                body,
                citations,
                linked_proposal,
                untrusted_data,
                crate::now_millis(),
            ) {
                Ok(thread) => json!({
                    "thread": thread,
                    "comments_revision": session.comments_revision(),
                }),
                Err(refusal) => json!({"error": refusal.because, "because": refusal.because}),
            }
        }
        "reply_comment" => {
            let Some(thread_id) = comment_thread_param(params) else {
                return error(
                    "reply_comment requires 'thread' as {counter, actor} or 'counter:actor'",
                );
            };
            let Some(body) = params.get("body").and_then(Value::as_str) else {
                return error("reply_comment requires a non-empty 'body' string");
            };
            let citations = match params.get("citations") {
                None | Some(Value::Null) => Vec::new(),
                Some(value) => match serde_json::from_value(value.clone()) {
                    Ok(list) => list,
                    Err(why) => return error(&format!("invalid citations: {why}")),
                },
            };
            let linked_proposal = match params.get("linked_proposal") {
                None | Some(Value::Null) => None,
                Some(value) => match op_id_from_json(value)
                    .or_else(|| value.as_str().and_then(irondocuments::comments::parse_id))
                {
                    Some(id) => Some(id),
                    None => {
                        return error(
                            "linked_proposal must be {counter, actor} or 'counter:actor'",
                        );
                    }
                },
            };
            let actor = actor_for(session, actor_id);
            let untrusted_data = params
                .get("untrusted_data")
                .and_then(Value::as_bool)
                .unwrap_or(actor.is_agent);
            match session.reply_comment(
                actor,
                thread_id,
                body,
                citations,
                linked_proposal,
                untrusted_data,
                crate::now_millis(),
            ) {
                Ok(thread) => json!({
                    "thread": thread,
                    "comments_revision": session.comments_revision(),
                }),
                Err(refusal) => json!({"error": refusal.because, "because": refusal.because}),
            }
        }
        "resolve_comment" | "reopen_comment" => {
            let Some(thread_id) = comment_thread_param(params) else {
                return error(
                    "this action requires 'thread' as {counter, actor} or 'counter:actor'",
                );
            };
            let actor = actor_for(session, actor_id);
            match session.set_comment_resolved(
                actor,
                thread_id,
                action == "resolve_comment",
                crate::now_millis(),
            ) {
                Ok(thread) => json!({
                    "thread": thread,
                    "comments_revision": session.comments_revision(),
                }),
                Err(refusal) => json!({"error": refusal.because, "because": refusal.because}),
            }
        }
        "evaluate_policy" => {
            let Some(target_action) = params.get("action").and_then(Value::as_str) else {
                return error("evaluate_policy requires an 'action' string");
            };
            let target_actor_id = params
                .get("actor_id")
                .and_then(Value::as_u64)
                .unwrap_or(actor_id);
            let role_name = params
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("drafting_agent");
            let role = match role_name.to_ascii_lowercase().as_str() {
                "viewer" => irondocuments::policy::Role::Viewer,
                "reviewer" => irondocuments::policy::Role::Reviewer,
                "research_agent" => irondocuments::policy::Role::ResearchAgent,
                "drafting_agent" => irondocuments::policy::Role::DraftingAgent,
                "formatting_agent" => irondocuments::policy::Role::FormattingAgent,
                other => {
                    return error(&format!(
                        "unknown role '{other}'; expected viewer, reviewer, research_agent, drafting_agent, or formatting_agent"
                    ));
                }
            };
            let is_agent = params
                .get("is_agent")
                .and_then(Value::as_bool)
                .unwrap_or(matches!(
                    role,
                    irondocuments::policy::Role::ResearchAgent
                        | irondocuments::policy::Role::DraftingAgent
                        | irondocuments::policy::Role::FormattingAgent
                ));
            let policy = match params.get("policy") {
                Some(v) if !v.is_null() => {
                    match serde_json::from_value::<irondocuments::policy::WorkspacePolicy>(
                        v.clone(),
                    ) {
                        Ok(p) => p,
                        Err(e) => return error(&format!("invalid policy JSON: {e}")),
                    }
                }
                _ => {
                    let mut p = irondocuments::policy::WorkspacePolicy::standard();
                    p.set_actor(target_actor_id, role, role.default_scope(), role_name);
                    p
                }
            };
            let subject = irondocuments::adf::oplog::Actor {
                id: target_actor_id,
                name: format!("actor-{target_actor_id}"),
                is_agent,
            };
            json!({ "decision": policy.evaluate_action(&subject, target_action) })
        }
        "search" => match params.get("query").and_then(Value::as_str) {
            Some(query) => {
                let use_opts = params.get("policy").is_some()
                    || params.get("offset").is_some()
                    || params.get("limit").is_some()
                    || params.get("expected_revision").is_some()
                    || params.get("expected_doc_id").is_some();
                if use_opts {
                    let policy = match params.get("policy").and_then(Value::as_str) {
                        Some(p) => match irondocuments::agent_ops::QueryPolicy::parse(p) {
                            Ok(policy) => policy,
                            Err(why) => return error(&why.to_string()),
                        },
                        None => irondocuments::agent_ops::QueryPolicy::Visible,
                    };
                    let offset = params.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let limit = params
                        .get("limit")
                        .and_then(Value::as_u64)
                        .map(|l| l as usize);
                    let expected_revision = match params.get("expected_revision") {
                        None | Some(Value::Null) => None,
                        Some(v) => match serde_json::from_value(v.clone()) {
                            Ok(rev) => Some(rev),
                            Err(why) => return error(&format!("invalid expected_revision: {why}")),
                        },
                    };
                    let expected_doc_id = params
                        .get("expected_doc_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let opts = irondocuments::agent_ops::QueryOptions {
                        policy,
                        offset,
                        limit,
                        expected_revision,
                        expected_doc_id,
                    };
                    match session.search_with_options(query, &opts) {
                        Ok(res) => res,
                        Err(why) => error(&why.to_string()),
                    }
                } else {
                    json!({ "hits": hits_to_json(&session.search(query)) })
                }
            }
            None => error("search requires a 'query' parameter"),
        },

        // The same question as `irondoc verify --node` and MCP `verify`, asked
        // of the open document, unsaved edits included. A node is the object a
        // search hit carries, so a citation is checked as search returned it.
        "verify" => {
            let Some(text) = params.get("text").and_then(Value::as_str) else {
                return error("verify requires a 'text' parameter");
            };
            let Some(node) = params.get("node").and_then(op_id_from_json) else {
                return error(
                    "verify requires a 'node' object, {\"counter\": n, \"actor\": n}, as search returns it",
                );
            };
            let expected_doc_id = match params.get("doc_id") {
                None | Some(Value::Null) => None,
                Some(Value::String(doc_id)) => Some(doc_id.as_str()),
                Some(_) => return error("verify 'doc_id' must be a 32-character hex string"),
            };
            let expected_revision = match params.get("expected_revision") {
                None | Some(Value::Null) => None,
                Some(v) => match serde_json::from_value(v.clone()) {
                    Ok(rev) => Some(rev),
                    Err(why) => return error(&format!("invalid expected_revision: {why}")),
                },
            };
            match session.verify_with_options(
                text,
                node,
                expected_doc_id,
                expected_revision.as_ref(),
            ) {
                Ok(verdict) => verdict,
                Err(why) => error(&why.to_string()),
            }
        }

        "inspect_macros" => match session.inspect_macros() {
            Ok(report) => report,
            Err(why) => error(&why.to_string()),
        },

        "inspect_links" => match session.inspect_links() {
            Ok(report) => report,
            Err(why) => error(&why.to_string()),
        },

        "search_similar" => {
            let Some(vector) = params.get("vector").and_then(Value::as_array) else {
                return error("search_similar requires a 'vector' parameter");
            };
            let vector: Vec<f32> = vector
                .iter()
                .filter_map(|value| value.as_f64().map(|v| v as f32))
                .collect();
            let limit = params
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(10)
                .min(1000) as usize;

            let hits = session.search_similar(&vector, limit);
            if hits.is_empty() {
                // Distinguish "nothing matched" from "this document has no
                // embeddings", because the fix differs completely.
                return json!({
                    "hits": [],
                    "note": "no matches, or this document carries no embeddings"
                });
            }
            json!({ "hits": hits_to_json(&hits) })
        }

        // `blocks` is still the first prose section, as it always was. Every
        // section, in document order, is under `sections`. Promoted lists and
        // tables also carry their live child ids under `children` (and on each
        // promoted block entry), omitted when nothing is promoted so unpromoted
        // documents report the exact JSON they always did.
        "get_blocks" => {
            let sections = session.prose_sections();
            let first = sections
                .first()
                .map(|section| section_blocks_json(session, &section.blocks))
                .unwrap_or_default();
            let mut answer = json!({
                "history": irondocuments::history::items(session.log()),
                "revision": irondocuments::command::revision(session.log()),
                "blocks": first,
                "sections": sections
                    .iter()
                    .map(|section| json!({
                        "section": section.section,
                        "editable": section.editable,
                        "reason": (!section.editable).then_some(irondocuments::command::UNLOGGED_SECTION_REFUSAL),
                        "blocks": section_blocks_json(session, &section.blocks),
                    }))
                    .collect::<Vec<_>>(),
            });
            if session.log().has_list_items() || session.log().has_table_cells() {
                let live_blocks: Vec<(OpId, Block)> = sections
                    .iter()
                    .filter(|section| section.editable)
                    .flat_map(|section| {
                        section
                            .blocks
                            .iter()
                            .filter_map(|(id, block)| id.map(|id| (id, block.clone())))
                    })
                    .collect();
                answer["children"] = json!(irondocuments::command::child_ids(
                    session.log(),
                    &live_blocks
                ));
            }
            answer
        }

        "insert_block" => {
            let after = params.get("after").and_then(op_id_from_json);
            // Blocks arrive as Markdown because that is what a model writes
            // fluently; parsing it here means an agent gets real headings,
            // lists and tables rather than one flat paragraph. A typed `block`
            // covers what Markdown cannot say, such as a page break.
            let blocks = match (
                params.get("markdown").and_then(Value::as_str),
                params.get("block"),
            ) {
                (Some(_), Some(_)) => {
                    return error("insert_block takes 'markdown' or 'block', not both");
                }
                (Some(markdown), None) => parse_markdown_blocks(markdown),
                (None, Some(block)) => match serde_json::from_value::<Block>(block.clone()) {
                    Ok(block) => vec![block],
                    Err(why) => return error(&format!("'block' is not a block: {why}")),
                },
                (None, None) => {
                    return error("insert_block requires a 'markdown' or 'block' parameter");
                }
            };
            if blocks.is_empty() {
                return error("'markdown' parsed to no blocks");
            }
            let section = match section_param(params) {
                Ok(section) => section,
                Err(why) => return error(&why),
            };

            let mut left = after;
            let mut counter = session
                .log()
                .ops()
                .next_back()
                .map_or(0, |op| op.id.counter);
            let mut commands = Vec::with_capacity(blocks.len());
            for block in blocks {
                commands.push(irondocuments::command::Command::InsertBlock {
                    after: left,
                    block,
                    section,
                });
                let Some(next) = counter.checked_add(1) else {
                    return error("the operation counter is exhausted");
                };
                counter = next;
                left = Some(OpId {
                    counter,
                    actor: actor_id,
                });
            }
            match session.apply_commands(actor_id, commands) {
                Ok(receipt) => {
                    json!({ "inserted": receipt.operations.into_iter().map(op_id_to_json).collect::<Vec<_>>() })
                }
                Err(refusal) => json!({ "error": refusal.because, "because": refusal.because }),
            }
        }

        "replace_block" => {
            let Some(target) = params.get("target").and_then(op_id_from_json) else {
                return error("replace_block requires a 'target' op id");
            };
            let Some(markdown) = params.get("markdown").and_then(Value::as_str) else {
                return error("replace_block requires a 'markdown' parameter");
            };
            let blocks = parse_markdown_blocks(markdown);
            if blocks.is_empty() {
                return error("'markdown' parsed to no blocks");
            }
            let block = match wrap_replacement_for_target(session, target, blocks, false) {
                Ok(block) => block,
                Err(reason) => return error(&reason),
            };
            match session.replace_block(actor_id, target, block) {
                Ok(id) => json!({ "replaced": op_id_to_json(id) }),
                Err(refusal) => json!({ "error": refusal.because, "because": refusal.because }),
            }
        }

        "delete_block" => match params.get("target").and_then(op_id_from_json) {
            Some(target) => match session.delete_block(actor_id, target) {
                Ok(id) => json!({ "deleted": op_id_to_json(id) }),
                Err(refusal) => json!({ "error": refusal.because, "because": refusal.because }),
            },
            None => error("delete_block requires a 'target' op id"),
        },

        "goto_page" => match params.get("page").and_then(Value::as_u64) {
            Some(page) => {
                session.go_to_page(page as usize);
                json!({ "page": session.page(), "page_count": session.page_count() })
            }
            None => error("goto_page requires a 'page' parameter"),
        },

        "get_cell_author" => {
            let number = |name: &str| {
                params
                    .get(name)
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
            };
            let (Some(sheet), Some(row), Some(column)) =
                (number("sheet"), number("row"), number("column"))
            else {
                return error("get_cell_author requires sheet, row and column, counted from 0");
            };
            match session.cell_author(sheet, row, column) {
                Ok(answer) => answer,
                Err(because) => error(&because),
            }
        }
        "get_notebook" => match session.notebook() {
            Some(notebook) => {
                json!({"revision":irondocuments::command::revision(session.log()),"notebook":notebook})
            }
            None => error("this document is not a notebook"),
        },
        "search_notebook" => {
            let Some(query) = params.get("query").and_then(Value::as_str) else {
                return error("search_notebook requires a query");
            };
            match session.search_notebook(query) {
                Ok(hits) => {
                    json!({"revision":irondocuments::command::revision(session.log()),"hits":hits})
                }
                Err(why) => error(why),
            }
        }
        "get_pdf_annotations" => match session.log().pdf_pages() {
            Some(pages) => json!({
                "revision": irondocuments::command::revision(session.log()),
                "pdf_pages": pages,
                "pdf_annotations": session.log().pdf_annotations(),
            }),
            None => error("this document has no PDF to annotate"),
        },
        "get_slides" => json!({
            "slides": session
                .slides()
                .iter()
                .map(|slide| json!({
                    "id": slide.id,
                    "page": slide.page,
                    "title": slide.title,
                    "blocks": slide.blocks,
                    "notes": slide.notes,
                    // Where each frame sits, in points from the top left.
                    "frames": session.frames(slide.id).iter().map(|(id, frame)| json!({
                        "id": id, "x": frame.x, "y": frame.y, "width": frame.width,
                        "height": frame.height, "z": frame.z,
                    })).collect::<Vec<_>>(),
                }))
                .collect::<Vec<_>>(),
            "page": session.page(),
        }),

        "get_revision" => {
            let mut revision = json!({"revision":irondocuments::command::revision(session.log()),"dirty":session.is_dirty()});
            // A queue change moves no revision, so a client that keys its
            // checkpoints on the revision alone would miss it. The queue digest
            // is listed only once a proposal exists.
            if session.log().has_proposals() {
                revision["queue_revision"] =
                    json!(irondocuments::proposal::queue_revision(session.log()));
            }
            if session.log().has_comments() {
                revision["comments_revision"] = json!(session.comments_revision());
            }
            revision
        }
        "recovery_snapshot" => match session.recovery_snapshot() {
            Ok(snapshot) => {
                json!({"schema":1,"revision":snapshot.revision,"sha256":snapshot.sha256,"bytes":snapshot.bytes,"byte_count":snapshot.bytes.len(),"title":session.title(),"dirty":session.is_dirty()})
            }
            Err(why) => error(&format!("could not checkpoint: {why}")),
        },
        "prepare_save" => match session.prepare_save() {
            Ok(delivery) => {
                json!({"token":delivery.token,"revision":delivery.revision,"sha256":delivery.sha256,"bytes":delivery.bytes,"byte_count":delivery.bytes.len(),"acknowledgement_required":true})
            }
            Err(why) => error(&format!("could not prepare save: {why}")),
        },
        "acknowledge_save" | "cancel_save" => {
            let Some(token) = params.get("token").and_then(Value::as_str) else {
                return error("save acknowledgement/cancellation requires a token");
            };
            let result = if action == "acknowledge_save" {
                session.acknowledge_save(token)
            } else {
                session.cancel_save(token)
            };
            match result {
                Ok(()) => {
                    json!({"token":token,"acknowledged":action=="acknowledge_save","dirty":session.is_dirty()})
                }
                Err(why) => error(&why.to_string()),
            }
        }
        "save" => {
            #[cfg(not(target_arch = "wasm32"))]
            {
                let path = params
                    .get("path")
                    .and_then(Value::as_str)
                    .map(std::path::Path::new);
                match session.save_file(path) {
                    Ok((path, length)) => json!({"path":path,"bytes":length}),
                    Err(why) => error(&format!("could not save: {why}")),
                }
            }
            #[cfg(target_arch = "wasm32")]
            {
                match session.prepare_save() {
                    Ok(delivery) => {
                        json!({"token":delivery.token,"revision":delivery.revision,"sha256":delivery.sha256,"bytes":delivery.bytes,"byte_count":delivery.bytes.len(),"acknowledgement_required":true})
                    }
                    Err(why) => error(&format!("could not prepare save: {why}")),
                }
            }
        }

        "preview_export" => {
            let Some(to) = params.get("to").and_then(Value::as_str) else {
                return error("preview_export requires a 'to' format");
            };
            let sheet = match params.get("sheet") {
                None | Some(Value::Null) => None,
                Some(value) => match value.as_u64().and_then(|n| usize::try_from(n).ok()) {
                    Some(index) => Some(index),
                    None => return error("sheet must be a nonnegative integer"),
                },
            };
            let preview = session.preview_export(to, sheet);
            json!({
                "format": preview.format,
                "deliverable": preview.deliverable,
                "losses": preview.losses,
                "warnings": preview.warnings,
                "revision": irondocuments::command::revision(session.log()),
            })
        }
        "export" => {
            let to = params
                .get("to")
                .and_then(Value::as_str)
                .unwrap_or("markdown");
            let scope = match irondocuments::notebook::ExportScope::from_parameters(params) {
                Ok(scope) => scope,
                Err(why) => return error(&why.to_string()),
            };
            if let Some(scope) = scope {
                return match session.export_note(scope, to) {
                    Ok(content) => json!({"format":to,"content":content,
                        "revision":irondocuments::command::revision(session.log())}),
                    Err(why) => error(&why.to_string()),
                };
            }
            if to.eq_ignore_ascii_case("csv") {
                let sheet = match params.get("sheet") {
                    None => 0,
                    Some(value) => match value.as_u64().and_then(|n| usize::try_from(n).ok()) {
                        Some(index) => index,
                        None => return error("CSV sheet must be a nonnegative integer"),
                    },
                };
                let Some(workbook) = session.workbook() else {
                    return error("this document has no typed workbook");
                };
                return match irondocuments::writer::csv(workbook, sheet) {
                    Ok(content) => {
                        let preview = session.preview_export("csv", Some(sheet));
                        let mut warnings = vec!["CSV contains one visible worksheet, excludes hidden rows and columns, and uses cached formula values. Types, formatting, links, workbook structure and edit history are not preserved.".to_string()];
                        warnings.extend(preview.warnings);
                        json!({"format":"csv","sheet":sheet,"content":content,
                            "revision":irondocuments::command::revision(session.log()),
                            "losses": preview.losses,
                            "warnings": warnings})
                    }
                    Err(why) => error(&why.to_string()),
                };
            }
            if to.eq_ignore_ascii_case("xlsx")
                || to.eq_ignore_ascii_case("docx")
                || to.eq_ignore_ascii_case("ods")
                || to.eq_ignore_ascii_case("pptx")
                || to.eq_ignore_ascii_case("pdf")
                || to.eq_ignore_ascii_case("odt")
                || to.eq_ignore_ascii_case("odp")
            {
                let result = if to.eq_ignore_ascii_case("xlsx") {
                    session.export_xlsx()
                } else if to.eq_ignore_ascii_case("ods") {
                    session.export_ods()
                } else if to.eq_ignore_ascii_case("pptx") {
                    session.export_pptx()
                } else if to.eq_ignore_ascii_case("pdf") {
                    session.export_pdf()
                } else if to.eq_ignore_ascii_case("odt") {
                    session.export_odt()
                } else if to.eq_ignore_ascii_case("odp") {
                    session.export_odp()
                } else {
                    session.export_docx()
                };
                return match result {
                    Ok(bytes) => {
                        let preview = session.preview_export(to, None);
                        let mut warnings = if to.eq_ignore_ascii_case("ods") {
                            vec!["ODS exports typed cells, formulas, links, visibility, column widths, row heights, validated merge ranges, frozen panes, workbook-scoped names and number formats built from digit places, grouping, percent signs, literal text, currency symbols and date or time fields; other number formats (conditions, colours, fractions, scientific notation, elapsed time, text formats), built-in xlsx format ids, error cells and sheet-scoped names are refused. Supported literal ODS reopens as a typed editable workbook; unsupported features retain document reading only. Native history and unsupported source package objects are not preserved.".to_string()]
                        } else {
                            vec!["Exports modeled content only; original package parts and unsupported features are not preserved.".to_string()]
                        };
                        warnings.extend(preview.warnings);
                        json!({ "format": to, "bytes": bytes,
                            "revision": irondocuments::command::revision(session.log()),
                            "losses": preview.losses,
                            "warnings": warnings })
                    }
                    Err(why) => error(&why.to_string()),
                };
            }
            match session.export(to) {
                Ok(text) => {
                    let preview = session.preview_export(to, None);
                    json!({ "format": to, "content": text,
                        "revision": irondocuments::command::revision(session.log()),
                        "losses": preview.losses,
                        "warnings": preview.warnings })
                }
                Err(why) => error(&why.to_string()),
            }
        }

        other => error(&format!(
            "unknown action '{other}'; call 'capabilities' for the list"
        )),
    }
}

/// Compact the open document's history into a new native file. The session is
/// not changed. Browser hosts receive the bytes; native hosts receive a path
/// written create-only, by default `<stem>.compacted.adf` beside the document.
/// Nothing is written when the history is already within `keep_last`.
fn compact(session: Option<&Session>, params: &Value) -> Value {
    let Some(session) = session else {
        return error("no document is open; open or create one first");
    };
    let keep_last = match params.get("keep_last") {
        None | Some(Value::Null) => irondocuments::compaction::DEFAULT_KEEP_LAST,
        Some(value) => match value.as_u64().and_then(|n| usize::try_from(n).ok()) {
            Some(n) => n,
            None => return error("'keep_last' must be a non-negative integer"),
        },
    };
    let (bytes, report) = match session.compact_copy(keep_last) {
        Ok(done) => done,
        Err(why) => return error(&format!("could not compact: {why}")),
    };
    if !report.changed {
        return json!({"report": report, "written": false});
    }
    compact_output(session, params, bytes, report)
}

#[cfg(not(target_arch = "wasm32"))]
fn compact_output(
    session: &Session,
    params: &Value,
    bytes: Vec<u8>,
    report: irondocuments::compaction::Report,
) -> Value {
    let output = match params.get("output").and_then(Value::as_str) {
        Some(output) => std::path::PathBuf::from(output),
        None => {
            let Some(source) = session.save_path() else {
                return error("compact needs an 'output' path: this document has no file yet");
            };
            let stem = match source.file_stem().and_then(|stem| stem.to_str()) {
                Some(stem) => stem,
                None => return error("the document's path has no file name"),
            };
            source.with_file_name(format!("{stem}.compacted.adf"))
        }
    };
    match write_recovered(&output, &bytes) {
        Ok(()) => json!({"report": report, "path": output, "byte_count": bytes.len()}),
        Err(why) => error(&why),
    }
}

#[cfg(target_arch = "wasm32")]
fn compact_output(
    _session: &Session,
    params: &Value,
    bytes: Vec<u8>,
    report: irondocuments::compaction::Report,
) -> Value {
    if params.get("output").is_some() {
        return error("this platform has no filesystem; the compacted bytes are returned instead");
    }
    json!({"report": report, "bytes": bytes, "byte_count": bytes.len()})
}

/// Salvage a damaged ADF file. Takes `bytes` (any platform: returns the
/// recovered bytes for the host to store) or, on native platforms, `path`
/// (writes `<stem>.recovered.adf` beside it, or the explicit `output`, which
/// must not already exist). Either way the report says what was kept and what
/// was lost. The input is only read.
fn recover_file(params: &Value) -> Value {
    let (source, origin) = if let Some(value) = params.get("bytes") {
        let Some(values) = value.as_array() else {
            return error("recover_file 'bytes' must be an array of integers");
        };
        let bytes: Vec<u8> = values
            .iter()
            .filter_map(|value| value.as_u64().and_then(|byte| u8::try_from(byte).ok()))
            .collect();
        if bytes.len() != values.len() {
            return error("'bytes' must contain only integers in 0..=255");
        }
        (bytes, None)
    } else {
        match native_recovery_source(params) {
            Ok(found) => found,
            Err(why) => return error(&why),
        }
    };
    let (recovered, report) = match irondocuments::agent_ops::recover(&source) {
        Ok(done) => done,
        Err(why) => return error(&format!("could not recover: {why}")),
    };
    match origin {
        None => json!({"report":report,"bytes":recovered,"byte_count":recovered.len()}),
        Some(output) => match write_recovered(&output, &recovered) {
            Ok(()) => json!({"report":report,"path":output,"byte_count":recovered.len()}),
            Err(why) => error(&why),
        },
    }
}

// Path-based I/O is the only part of this module that is not portable, so it is
// isolated to these two functions rather than spread through the dispatcher. A
// browser has no paths and Android hands back content URIs, so on those
// platforms the shell reads and writes, and the core moves bytes.

#[cfg(not(target_arch = "wasm32"))]
fn open_document(path: &str) -> Result<Session, String> {
    Session::open_file(std::path::Path::new(path))
        .map_err(|why| format!("could not open {path}: {why}"))
}

#[cfg(target_arch = "wasm32")]
fn open_document(_path: &str) -> Result<Session, String> {
    Err("this platform has no filesystem; use 'open_bytes' instead".to_string())
}

#[cfg(not(target_arch = "wasm32"))]
fn native_recovery_source(params: &Value) -> Result<(Vec<u8>, Option<std::path::PathBuf>), String> {
    let Some(path) = params.get("path").and_then(Value::as_str) else {
        return Err("recover_file requires 'bytes' or a 'path'".into());
    };
    let input = std::path::Path::new(path);
    let bytes = std::fs::read(input).map_err(|why| format!("could not read {path}: {why}"))?;
    let output = match params.get("output").and_then(Value::as_str) {
        Some(output) => std::path::PathBuf::from(output),
        None => {
            let stem = input
                .file_stem()
                .and_then(|stem| stem.to_str())
                .ok_or("recover_file path has no file name")?;
            input.with_file_name(format!("{stem}.recovered.adf"))
        }
    };
    Ok((bytes, Some(output)))
}

#[cfg(target_arch = "wasm32")]
fn native_recovery_source(
    _params: &Value,
) -> Result<(Vec<u8>, Option<std::path::PathBuf>), String> {
    Err("this platform has no filesystem; send 'bytes' instead of 'path'".into())
}

/// Create-only and verified: the output must not exist, and it is read back
/// and checked as ADF before it is accepted.
#[cfg(not(target_arch = "wasm32"))]
fn write_recovered(output: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    irondocuments::file_io::create_atomic_checked(
        output,
        bytes,
        &irondocuments::file_io::verify_adf,
    )
    .map_err(|why| format!("could not write {}: {why}", output.display()))
}

#[cfg(target_arch = "wasm32")]
fn write_recovered(_output: &std::path::Path, _bytes: &[u8]) -> Result<(), String> {
    Err("this platform has no filesystem; recovered bytes are returned instead".into())
}

fn block_edit_request(session: &Session, params: &Value, actor: u64) -> Result<Value, String> {
    use irondocuments::command::Command;
    let base = params
        .get("base_revision")
        .ok_or("block preview requires base_revision")?;
    let revision: Option<irondocuments::command::Revision> =
        serde_json::from_value(base.clone())
            .map_err(|_| "block preview requires a complete revision token or null".to_string())?;
    let operation = params["operation"]
        .as_str()
        .ok_or("choose insert, replace or delete")?;
    let target = || {
        params
            .get("target")
            .and_then(op_id_from_json)
            .ok_or_else(|| "a valid target block ID is required".to_string())
    };
    let mut commands = Vec::new();
    if operation == "delete" {
        commands.push(Command::DeleteBlock { target: target()? });
    } else {
        let markdown = params["markdown"]
            .as_str()
            .ok_or("Markdown content is required")?;
        if markdown.len() > 1024 * 1024 {
            return Err("block draft exceeds the 1 MiB limit".into());
        }
        let blocks = parse_markdown_blocks(markdown);
        if blocks.is_empty() {
            return Err("write at least one Markdown block".into());
        }
        if blocks.len() > 256 {
            return Err("block draft exceeds the 256-block limit".into());
        }
        if operation == "replace" {
            let target = target()?;
            let block = wrap_replacement_for_target(session, target, blocks, true)?;
            commands.push(Command::ReplaceBlock { target, block });
        } else if operation == "insert" {
            let section = section_param(params)?;
            let mut after = match params.get("after") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    Some(op_id_from_json(value).ok_or("after must be a valid block ID or null")?)
                }
            };
            // Predicted insertion IDs derive from the requested base so an
            // identical keyed preview remains identical after commit/reopen.
            let mut counter = revision.map_or(0, |revision| revision.head.counter);
            for block in blocks {
                commands.push(Command::InsertBlock {
                    after,
                    block,
                    section,
                });
                counter = counter
                    .checked_add(1)
                    .ok_or("the operation counter is exhausted")?;
                after = Some(OpId { counter, actor });
            }
        } else {
            return Err("choose insert, replace or delete".into());
        }
    }
    let mut request = json!({"base_revision":base,"commands":commands});
    if let Some(key) = params.get("idempotency_key") {
        request["idempotency_key"] = key.clone();
    }
    // Undo units are opt-in: the caller names a group, and the engine decides
    // whether this edit joins the previous one (see `history::plan_coalescing`).
    if let Some(coalesce) = params.get("coalesce") {
        request["coalesce"] = coalesce.clone();
    }
    Ok(request)
}

/// Parse Markdown into blocks, reusing the engine's own reader.
fn parse_markdown_blocks(markdown: &str) -> Vec<Block> {
    irondocuments::formats::text::parse_markdown(markdown.as_bytes())
        .sections
        .into_iter()
        .flat_map(|section| section.blocks)
        .collect()
}

fn describe(session: &Session) -> Value {
    json!({
        "title": session.title(),
        "format": session.format().id(),
        "pages": session.page_count(),
        "blocks": session.blocks().len(),
    })
}

fn hits_to_json(hits: &[Hit]) -> Vec<Value> {
    hits.iter()
        .map(|hit| {
            json!({
                "section": hit.section,
                "block": hit.block,
                "node": hit.node.map(|id| json!({ "counter": id.counter, "actor": id.actor })),
                "page": hit.page,
                "text": hit.text,
                "score": hit.score,
            })
        })
        .collect()
}

/// The optional `section` argument of an insert. Absent means section 0, as
/// it always was; a section with an anchor is decided by the anchor instead.
fn section_param(params: &Value) -> Result<Option<u32>, String> {
    match params.get("section") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
            .map(Some)
            .ok_or_else(|| "'section' must be a non-negative integer".to_string()),
    }
}

/// Wrap parsed Markdown blocks as the replacement payload `Command::ReplaceBlock`
/// expects for `target`: a single block for top-level targets, a one-item list
/// for promoted list items (preserving task checkbox state), or a one-cell table
/// for promoted table cells (preserving cell spans).
fn wrap_replacement_for_target(
    session: &Session,
    target: OpId,
    blocks: Vec<Block>,
    require_single_top_level: bool,
) -> Result<Block, String> {
    use irondocuments::adf::oplog::{self, ChildKind};
    let Some(place) = session.log().child_place(target) else {
        if require_single_top_level && blocks.len() != 1 {
            return Err(
                "replace requires exactly one Markdown block; insert additional blocks separately"
                    .into(),
            );
        }
        return Ok(blocks.into_iter().next().unwrap());
    };
    match place.kind {
        ChildKind::ListItem => {
            let old_checked = session
                .log()
                .child_block(target)
                .and_then(|(_, block)| oplog::block_item(&block).and_then(|item| item.checked));
            let item = if blocks.len() == 1
                && let Block::List(list) = &blocks[0]
                && list.items.len() == 1
            {
                let mut item = list.items[0].clone();
                if item.checked.is_none() {
                    item.checked = old_checked;
                }
                item
            } else {
                irondocuments::doc::ListItem {
                    blocks,
                    checked: old_checked,
                }
            };
            Ok(oplog::item_block(item))
        }
        ChildKind::TableCell => {
            let (col_span, row_span) = session
                .log()
                .child_block(target)
                .and_then(|(_, block)| {
                    oplog::block_cell(&block).map(|cell| (cell.col_span, cell.row_span))
                })
                .unwrap_or((1, 1));
            Ok(oplog::cell_block(irondocuments::doc::Cell {
                blocks,
                col_span,
                row_span,
            }))
        }
        ChildKind::TableRow => {
            Err("a table row holds only its cells; replace or edit those".into())
        }
    }
}

/// Blocks as the reader lists them. A read-only section's blocks have no id.
fn section_blocks_json(
    session: &Session,
    blocks: &[(Option<OpId>, irondocuments::doc::Block)],
) -> Vec<Value> {
    let attribution = |id: OpId| {
        session
            .attribution(id)
            .map(|(name, is_agent, _)| (name, is_agent))
            .unwrap_or_else(|| ("unknown".to_string(), false))
    };
    let blocks_text = |items: &[Block]| {
        let mut text = String::new();
        for block in items {
            irondocuments::doc::block_text_into(block, &mut text);
        }
        text.trim().to_string()
    };
    blocks
        .iter()
        .enumerate()
        .map(|(index, (id, block))| {
            let mut text = String::new();
            irondocuments::doc::block_text_into(block, &mut text);
            let (author, is_agent) = id
                .map(attribution)
                .unwrap_or_else(|| ("unknown".to_string(), false));
            let mut entry = json!({
                "index": index,
                "id": id.map(op_id_to_json),
                "text": text.trim(),
                "author": author,
                "by_agent": is_agent,
            });
            if let Some(block_id) = *id {
                match block {
                    Block::List(_) => {
                        if let Some(items) = session.log().list_items(block_id) {
                            let items: Vec<Value> = items
                                .into_iter()
                                .enumerate()
                                .map(|(item_index, (item_id, item))| {
                                    let (author, by_agent) = attribution(item_id);
                                    json!({
                                        "index": item_index,
                                        "id": op_id_to_json(item_id),
                                        "text": blocks_text(&item.blocks),
                                        "checked": item.checked,
                                        "author": author,
                                        "by_agent": by_agent,
                                    })
                                })
                                .collect();
                            entry["children"] = json!({ "kind": "list", "items": items });
                        }
                    }
                    Block::Table(_) => {
                        if let Some(rows) = session.log().table_rows(block_id) {
                            let rows: Vec<Value> = rows
                                .into_iter()
                                .enumerate()
                                .map(|(row_index, (row_id, cells))| {
                                    let cells: Vec<Value> = cells
                                        .into_iter()
                                        .enumerate()
                                        .map(|(col_index, (cell_id, cell))| {
                                            let (author, by_agent) = attribution(cell_id);
                                            json!({
                                                "row": row_index,
                                                "column": col_index,
                                                "id": op_id_to_json(cell_id),
                                                "text": blocks_text(&cell.blocks),
                                                "author": author,
                                                "by_agent": by_agent,
                                            })
                                        })
                                        .collect();
                                    json!({
                                        "row": row_index,
                                        "id": op_id_to_json(row_id),
                                        "cells": cells,
                                    })
                                })
                                .collect();
                            entry["children"] = json!({ "kind": "table", "rows": rows });
                        }
                    }
                    _ => {}
                }
            }
            entry
        })
        .collect()
}

/// Op ids cross the wire as a pair, not a string.
///
/// A string would need parsing on the way back, and a malformed one would be
/// indistinguishable from a node that no longer exists.
/// The `proposal` parameter, as a `{counter, actor}` id.
/// The `propose_transaction` request a `set_style` action stands for: one
/// `set_style` command at the base revision the caller read.
fn style_request(params: &Value) -> Result<Value, String> {
    let base = params
        .get("base_revision")
        .cloned()
        .ok_or("set_style requires base_revision from get_workbook")?;
    let scope = params
        .get("scope")
        .ok_or("set_style requires scope, such as {\"scope\":\"cells\",\"range\":\"A1:B2\"}")?;
    let sheet = params.get("sheet").and_then(Value::as_u64).unwrap_or(0);
    let mut command = json!({"command":"set_style","sheet":sheet,"scope":scope});
    if let Some(look) = params.get("look").filter(|look| !look.is_null()) {
        command["look"] = look.clone();
    }
    let mut request = json!({"base_revision":base,"commands":[command]});
    if let Some(rationale) = params.get("rationale") {
        request["rationale"] = rationale.clone();
    }
    Ok(request)
}

fn proposal_id_param(params: &Value) -> Result<OpId, &'static str> {
    params
        .get("proposal")
        .and_then(op_id_from_json)
        .ok_or("this action requires a 'proposal' id, as {counter, actor}")
}

fn comment_thread_param(params: &Value) -> Option<OpId> {
    params.get("thread").and_then(|value| {
        op_id_from_json(value)
            .or_else(|| value.as_str().and_then(irondocuments::comments::parse_id))
    })
}

/// The identity a session action acts as. A recorded actor keeps its name; an
/// unseen one takes the host's default for its role.
fn actor_for(session: &Session, actor_id: u64) -> irondocuments::adf::oplog::Actor {
    session
        .log()
        .actor(actor_id)
        .cloned()
        .unwrap_or_else(|| crate::session::default_actor(actor_id))
}

fn op_id_to_json(id: OpId) -> Value {
    json!({ "counter": id.counter, "actor": id.actor })
}

fn op_id_from_json(value: &Value) -> Option<OpId> {
    Some(OpId {
        counter: value.get("counter")?.as_u64()?,
        actor: value.get("actor")?.as_u64()?,
    })
}

fn error(message: &str) -> Value {
    json!({ "error": message })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_markdown_preview_commits_exact_batch_with_user_attribution() {
        let mut session = opened();
        let state = execute(&mut session, "get_blocks", &json!({}));
        let before = session.as_ref().unwrap().log().encode();
        let params = json!({"operation":"insert","after":state["blocks"][1]["id"],"markdown":"## Human heading\n\nHuman paragraph","base_revision":state["revision"],"idempotency_key":"human-draft"});
        let preview = execute_as(
            &mut session,
            "preview_block_edit",
            &params,
            crate::session::ACTOR_USER,
        );
        assert!(preview.get("preview").is_some(), "{preview}");
        assert_eq!(preview["preview"]["diff"].as_array().unwrap().len(), 2);
        assert_eq!(session.as_ref().unwrap().log().encode(), before);
        assert!(!session.as_ref().unwrap().is_dirty());
        let committed = execute_as(
            &mut session,
            "execute_transaction",
            &preview["request"],
            crate::session::ACTOR_USER,
        );
        assert!(committed.get("receipt").is_some(), "{committed}");
        assert_eq!(
            committed["receipt"]["operations"][0]["actor"],
            crate::session::ACTOR_USER
        );
        let repeated = execute_as(
            &mut session,
            "execute_transaction",
            &preview["request"],
            crate::session::ACTOR_USER,
        );
        assert_eq!(repeated["receipt"]["replayed"], true);
        let regenerated = execute_as(
            &mut session,
            "preview_block_edit",
            &params,
            crate::session::ACTOR_USER,
        );
        assert_eq!(regenerated["request"], preview["request"]);
        assert_eq!(regenerated["preview"]["receipt"]["replayed"], true);
        assert_eq!(regenerated["preview"]["diff"], json!([]));
        let blocks = execute(&mut session, "get_blocks", &json!({}));
        let human = blocks["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|block| block["text"] == "Human heading")
            .unwrap();
        assert_eq!(human["by_agent"], false);
    }

    #[test]
    fn block_preview_refuses_stale_multi_replacement_and_invalid_anchor_without_mutation() {
        let mut session = opened();
        let state = execute(&mut session, "get_blocks", &json!({}));
        let before = session.as_ref().unwrap().log().encode();
        for params in [
            json!({"operation":"replace","target":state["blocks"][1]["id"],"markdown":"First\n\nSecond","base_revision":state["revision"]}),
            json!({"operation":"insert","after":{"counter":"bad"},"markdown":"Draft","base_revision":state["revision"]}),
            json!({"operation":"insert","markdown":"Draft"}),
            json!({"operation":"delete","target":state["blocks"][1]["id"],"base_revision":null}),
            json!({"operation":"insert","markdown":"a\n\n".repeat(257),"base_revision":state["revision"]}),
            json!({"operation":"insert","markdown":"a".repeat(1024*1024+1),"base_revision":state["revision"]}),
        ] {
            let result = execute(&mut session, "preview_block_edit", &params);
            assert!(result.get("error").is_some(), "{result}");
            assert_eq!(session.as_ref().unwrap().log().encode(), before);
        }
    }

    #[test]
    fn recovery_action_validates_schema_and_cannot_replace_pending_work() {
        let mut source = opened();
        execute(
            &mut source,
            "insert_block",
            &json!({"markdown":"Recovery action."}),
        );
        let snapshot = execute(&mut source, "recovery_snapshot", &json!({}));
        let mut restored = None;
        let mut wrong = snapshot.clone();
        wrong["schema"] = json!(2);
        assert!(
            execute(&mut restored, "restore_recovery", &wrong)
                .get("error")
                .is_some()
        );
        assert!(restored.is_none());
        let result = execute(&mut restored, "restore_recovery", &snapshot);
        assert!(result.get("error").is_none(), "{result}");
        assert!(restored.as_ref().unwrap().is_dirty());
        let before = restored.as_ref().unwrap().log().encode();
        assert!(
            execute(&mut restored, "restore_recovery", &snapshot)
                .get("error")
                .is_some()
        );
        assert_eq!(restored.as_ref().unwrap().log().encode(), before);
    }

    #[test]
    fn save_delivery_actions_expose_snapshot_and_require_matching_acknowledgement() {
        let mut session = opened();
        execute(
            &mut session,
            "insert_block",
            &json!({"markdown":"To deliver."}),
        );
        let delivery = execute(&mut session, "prepare_save", &json!({}));
        assert_eq!(delivery["acknowledgement_required"], true);
        assert!(delivery["bytes"].as_array().is_some());
        assert_eq!(delivery["sha256"].as_array().unwrap().len(), 32);
        assert!(session.as_ref().unwrap().is_dirty());
        assert!(
            execute(&mut session, "acknowledge_save", &json!({}))
                .get("error")
                .is_some()
        );
        assert!(
            execute(
                &mut session,
                "acknowledge_save",
                &json!({"token":"unknown"})
            )
            .get("error")
            .is_some()
        );
        let ack = execute(
            &mut session,
            "acknowledge_save",
            &json!({"token":delivery["token"]}),
        );
        assert_eq!(ack["dirty"], false);
        let pending = execute(&mut session, "prepare_save", &json!({}));
        let cancelled = execute(
            &mut session,
            "cancel_save",
            &json!({"token":pending["token"]}),
        );
        assert_eq!(cancelled["acknowledged"], false);
    }

    #[test]
    fn lifecycle_actions_refuse_to_discard_unsaved_edits() {
        let mut session = opened();
        execute(
            &mut session,
            "insert_block",
            &json!({"markdown":"Pending work."}),
        );
        let before = session.as_ref().unwrap().log().encode();
        for (action, params) in [
            ("create", json!({"kind":"document"})),
            ("open", json!({"path":"other.adf"})),
            ("open_bytes", json!({"bytes":b"Replacement."})),
        ] {
            let refused = execute(&mut session, action, &params);
            assert!(
                refused["error"]
                    .as_str()
                    .unwrap()
                    .contains("save the current changes")
            );
            assert_eq!(session.as_ref().unwrap().log().encode(), before);
            assert!(session.as_ref().unwrap().is_dirty());
        }
    }

    fn opened() -> Option<Session> {
        Some(
            Session::open(b"# Report\n\nRevenue grew across EMEA.\n\n- Hiring on plan\n".to_vec())
                .unwrap(),
        )
    }

    /// Native only: the action writes a file. Create-only, refuses an existing
    /// output, leaves the session as it was, and writes a file that verifies and
    /// says what the session says, unsaved edits included.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn compact_writes_a_new_verified_file_and_leaves_the_session_alone() {
        use std::fs;
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("irondoc-compact-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();

        // A native ADF file with an import and no edits, then five unsaved edits.
        let source = dir.join("doc.adf");
        let editor =
            irondocuments::editing::Editor::open(b"# Report\n\nAlpha.\n\nBeta.\n", Some("doc.md"))
                .unwrap();
        fs::write(&source, editor.save("doc.md").unwrap()).unwrap();
        let mut session = Some(Session::open_file(&source).unwrap());
        for n in 0..5 {
            let edit = execute(
                &mut session,
                "insert_block",
                &json!({"markdown": format!("Edit {n}.")}),
            );
            assert!(edit.get("error").is_none(), "{edit}");
        }
        let log_before = session.as_ref().unwrap().log().encode();
        let dirty_before = session.as_ref().unwrap().is_dirty();
        let output = dir.join("doc.compacted.adf");

        // An existing output is refused, and its bytes are kept.
        fs::write(&output, b"sentinel").unwrap();
        let refused = execute(&mut session, "compact", &json!({"keep_last": 2}));
        assert!(refused.get("error").is_some(), "{refused}");
        assert_eq!(fs::read(&output).unwrap(), b"sentinel");
        assert_eq!(session.as_ref().unwrap().log().encode(), log_before);
        fs::remove_file(&output).unwrap();

        // The compacted copy is written beside the document, named by the stem.
        let done = execute(&mut session, "compact", &json!({"keep_last": 2}));
        assert!(done.get("error").is_none(), "{done}");
        assert_eq!(done["report"]["changed"], true);
        assert_eq!(done["report"]["keep_last"], 2);
        assert!(done["report"]["transactions_dropped"].as_u64().unwrap() > 0);
        let written = std::path::PathBuf::from(done["path"].as_str().unwrap());
        assert_eq!(written.file_name().unwrap(), "doc.compacted.adf");
        assert_eq!(
            done["byte_count"].as_u64().unwrap(),
            fs::metadata(&written).unwrap().len()
        );

        // The session is unchanged: same history, same saved mark.
        assert_eq!(session.as_ref().unwrap().log().encode(), log_before);
        assert_eq!(session.as_ref().unwrap().is_dirty(), dirty_before);

        // The file verifies, and reads back the text the session holds.
        let bytes = fs::read(&written).unwrap();
        irondocuments::adf::verify(&bytes).unwrap();
        let texts = |session: &mut Option<Session>| -> Vec<Value> {
            execute(session, "get_blocks", &json!({}))["blocks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|block| block["text"].clone())
                .collect()
        };
        let expected = texts(&mut session);
        assert!(expected.contains(&json!("Edit 4.")));
        let mut reopened = Some(Session::open(bytes).unwrap());
        assert_eq!(texts(&mut reopened), expected);

        // Within keep_last there is nothing to write, and no file appears.
        fs::remove_file(&written).unwrap();
        let unchanged = execute(&mut session, "compact", &json!({"keep_last": 1000}));
        assert_eq!(unchanged["written"], false, "{unchanged}");
        assert!(!written.exists());

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn preview_keeps_session_clean_and_commit_uses_the_same_commands() {
        let mut session = opened();
        let state = execute(&mut session, "get_blocks", &json!({}));
        let before = session.as_ref().unwrap().log().encode();
        let request = json!({"base_revision":state["revision"],"commands":[{"command":"replace_block","target":state["blocks"][1]["id"],"block":Block::paragraph("Previewed forecast")}]});
        let proposed = execute(&mut session, "preview_transaction", &request);
        assert_eq!(proposed["preview"]["diff"][0]["kind"], "block");
        assert_eq!(
            proposed["preview"]["diff"][0]["target"],
            state["blocks"][1]["id"]
        );
        assert!(
            proposed["preview"]["receipt"]["operations"]
                .as_array()
                .is_some()
        );
        assert_eq!(before, session.as_ref().unwrap().log().encode());
        assert!(!session.as_ref().unwrap().is_dirty());
        assert!(
            !session
                .as_ref()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Previewed forecast")
        );
        let committed = execute(&mut session, "execute_transaction", &request);
        assert!(committed.get("receipt").is_some());
        assert!(session.as_ref().unwrap().is_dirty());
        assert!(
            session
                .as_ref()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Previewed forecast")
        );
        let stale = execute(&mut session, "preview_transaction", &request);
        assert!(stale["because"].as_str().unwrap().contains("revision"));
    }

    #[test]
    fn persisted_retry_keeps_reader_clean_and_preview_has_no_new_diff() {
        let mut session = opened();
        let state = execute(&mut session, "get_blocks", &json!({}));
        let request = json!({"idempotency_key":"reader-edit","base_revision":state["revision"],"commands":[{"command":"replace_block","target":state["blocks"][1]["id"],"block":Block::paragraph("Retry forecast.")}]});
        let first = execute(&mut session, "execute_transaction", &request);
        let bytes = session.as_mut().unwrap().save().unwrap();
        let before = session.as_ref().unwrap().log().encode();
        let repeated = execute(&mut session, "execute_transaction", &request);
        assert_eq!(repeated["receipt"]["replayed"], true);
        assert_eq!(
            repeated["receipt"]["transaction"],
            first["receipt"]["transaction"]
        );
        assert!(!session.as_ref().unwrap().is_dirty());
        assert_eq!(session.as_ref().unwrap().log().encode(), before);
        assert_eq!(session.as_mut().unwrap().save().unwrap(), bytes);
        let preview = execute(&mut session, "preview_transaction", &request);
        assert_eq!(preview["preview"]["receipt"]["replayed"], true);
        assert!(preview["preview"]["diff"].as_array().unwrap().is_empty());
        let undo = json!({"idempotency_key":"reader-undo","base_revision":first["receipt"]["revision"],"transaction":first["receipt"]["transaction"]});
        let undone = execute(&mut session, "undo", &undo);
        assert_eq!(undone["receipt"]["replayed"], false);
        let bytes = session.as_mut().unwrap().save().unwrap();
        let repeated = execute(&mut session, "undo", &undo);
        assert_eq!(repeated["receipt"]["replayed"], true);
        assert!(!session.as_ref().unwrap().is_dirty());
        assert_eq!(session.as_mut().unwrap().save().unwrap(), bytes);
    }

    #[test]
    fn agent_undo_redo_requires_revisions_and_restores_content() {
        let mut session = opened();
        let before = execute(&mut session, "get_blocks", &json!({}));
        let request = json!({"base_revision":before["revision"],"commands":[{"command":"replace_block","target":before["blocks"][1]["id"],"block":Block::paragraph("Undoable forecast.")}]});
        let receipt = execute(&mut session, "execute_transaction", &request);
        assert!(receipt["receipt"]["transaction"].is_object());
        assert!(
            execute(&mut session, "undo", &json!({}))
                .get("error")
                .is_some()
        );
        assert!(
            execute(
                &mut session,
                "undo",
                &json!({"base_revision":before["revision"]})
            )
            .get("error")
            .is_some()
        );
        let current = execute(&mut session, "get_blocks", &json!({}));
        let undo = execute(
            &mut session,
            "undo",
            &json!({"base_revision":current["revision"]}),
        );
        assert!(undo.get("receipt").is_some());
        assert!(
            session
                .as_ref()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Revenue grew")
        );
        let current = execute(&mut session, "get_blocks", &json!({}));
        let redo = execute(
            &mut session,
            "redo",
            &json!({"base_revision":current["revision"]}),
        );
        assert!(redo.get("receipt").is_some());
        assert!(
            session
                .as_ref()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Undoable forecast.")
        );
    }

    #[test]
    fn agent_transactions_are_atomic_and_revision_aware() {
        let mut session = opened();
        let blocks = execute(&mut session, "get_blocks", &json!({}));
        let target = blocks["blocks"][1]["id"].clone();
        let request = json!({
            "base_revision": blocks["revision"],
            "commands": [{ "command": "replace_block", "target": target,
                "block": irondocuments::doc::Block::paragraph("Changed forecast") }]
        });
        let response = execute(&mut session, "execute_transaction", &request);
        assert_eq!(response["receipt"]["changed_nodes"][0], target);
        let stale = execute(&mut session, "execute_transaction", &request);
        assert!(stale["because"].as_str().unwrap().contains("revision"));
        let current = execute(&mut session, "get_blocks", &json!({}));
        let failed = execute(
            &mut session,
            "execute_transaction",
            &json!({
                "base_revision": current["revision"],
                "commands": [
                    { "command": "delete_block", "target": target },
                    { "command": "delete_block", "target": { "counter": 0, "actor": 0 } }
                ]
            }),
        );
        assert!(failed["because"].is_string());
        assert_eq!(current, execute(&mut session, "get_blocks", &json!({})));
    }

    /// The agent proposes and withdraws its own proposals; only the person
    /// accepts or rejects. Nothing is applied until the person accepts.
    #[test]
    fn proposals_are_made_by_the_agent_and_resolved_only_by_the_person() {
        let mut session = opened();
        let state = execute(&mut session, "get_blocks", &json!({}));
        let proposal = execute(
            &mut session,
            "propose_transaction",
            &json!({
                "base_revision": state["revision"],
                "commands": [{"command": "insert_block", "after": null, "block": Block::paragraph("Queued.")}],
                "rationale": "Adds a line."
            }),
        );
        assert!(proposal.get("proposal").is_some(), "{proposal}");
        let id = proposal["proposal"]["id"].clone();
        assert!(
            session.as_ref().unwrap().is_dirty(),
            "the queue is saved with the file"
        );
        assert!(
            !session
                .as_ref()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Queued.")
        );

        let listed = execute(&mut session, "list_proposals", &json!({}));
        assert_eq!(listed["proposals"][0]["state"], "pending");
        assert_eq!(listed["proposals"][0]["rationale"], "Adds a line.");

        // The agent cannot accept, whatever it asks for.
        let refused = execute(&mut session, "accept_proposal", &json!({"proposal": id}));
        assert!(
            refused["because"]
                .as_str()
                .unwrap()
                .contains("editing authority"),
            "{refused}"
        );
        assert!(
            !session
                .as_ref()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Queued.")
        );

        // The person accepts it, and the change is applied.
        let accepted = execute_as(
            &mut session,
            "accept_proposal",
            &json!({"proposal": id}),
            crate::session::ACTOR_USER,
        );
        assert!(accepted.get("acceptance").is_some(), "{accepted}");
        assert!(
            session
                .as_ref()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Queued.")
        );

        // A second proposal: rejected only by the person, with a reason; withdrawn only by its proposer.
        let base = execute(&mut session, "get_blocks", &json!({}));
        let second = execute(
            &mut session,
            "propose_transaction",
            &json!({
                "base_revision": base["revision"],
                "commands": [{"command": "insert_block", "after": null, "block": Block::paragraph("Second.")}]
            }),
        );
        let second_id = second["proposal"]["id"].clone();
        let by_agent_reject = execute(
            &mut session,
            "reject_proposal",
            &json!({"proposal": second_id, "reason": "Not wanted."}),
        );
        assert!(by_agent_reject.get("error").is_some(), "{by_agent_reject}");
        let by_person_withdraw = execute_as(
            &mut session,
            "withdraw_proposal",
            &json!({"proposal": second_id}),
            crate::session::ACTOR_USER,
        );
        assert!(
            by_person_withdraw.get("error").is_some(),
            "{by_person_withdraw}"
        );
        let rejected = execute_as(
            &mut session,
            "reject_proposal",
            &json!({"proposal": second_id, "reason": "Not wanted."}),
            crate::session::ACTOR_USER,
        );
        assert!(rejected.get("rejection").is_some(), "{rejected}");
        let after = execute(&mut session, "list_proposals", &json!({}));
        assert_eq!(after["proposals"][1]["state"], "rejected");
        assert_eq!(after["proposals"][1]["reason"], "Not wanted.");
        assert!(
            !session
                .as_ref()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Second.")
        );
    }

    /// The apps edit as their device's replica, not as ids 1 and 2. Who may
    /// edit, accept and withdraw follows the actor's role and identity, so it
    /// holds on any replica: an agent proposes, any person accepts, and only
    /// the proposing agent withdraws.
    #[test]
    fn authority_follows_the_role_on_any_replica() {
        use irondocuments::replica::{agent, person};
        let (here, there) = (7, 9);
        let mut session = opened();
        let propose = |session: &mut Option<Session>, text: &str, actor: u64| {
            let base = execute(session, "get_revision", &json!({}))["revision"].clone();
            execute_as(
                session,
                "propose_transaction",
                &json!({
                    "base_revision": base,
                    "commands": [{"command": "insert_block", "after": null, "block": Block::paragraph(text)}]
                }),
                actor,
            )
        };

        let first = propose(&mut session, "From this device.", agent(here));
        assert!(first.get("proposal").is_some(), "{first}");
        let id = first["proposal"]["id"].clone();
        let refused = execute_as(
            &mut session,
            "accept_proposal",
            &json!({"proposal": id}),
            agent(here),
        );
        assert!(
            refused.get("error").is_some(),
            "an agent never accepts: {refused}"
        );
        let accepted = execute_as(
            &mut session,
            "accept_proposal",
            &json!({"proposal": id}),
            person(there),
        );
        assert!(accepted.get("acceptance").is_some(), "{accepted}");
        let blocks = execute(&mut session, "get_blocks", &json!({}));
        let applied = blocks["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|block| block["text"] == "From this device.")
            .unwrap_or_else(|| panic!("{blocks}"));
        assert_eq!(
            applied["by_agent"], false,
            "applied by the person: {applied}"
        );

        let second = propose(&mut session, "Withdrawn.", agent(here));
        let id = second["proposal"]["id"].clone();
        let by_other = execute_as(
            &mut session,
            "withdraw_proposal",
            &json!({"proposal": id}),
            agent(there),
        );
        assert!(by_other.get("error").is_some(), "{by_other}");
        let withdrawn = execute_as(
            &mut session,
            "withdraw_proposal",
            &json!({"proposal": id}),
            agent(here),
        );
        assert!(withdrawn.get("error").is_none(), "{withdrawn}");

        // A person's find and replace applies; an agent's is proposed.
        let by_person = execute_as(
            &mut session,
            "find_replace",
            &json!({"find": "From this device", "replace": "Edited here"}),
            person(here),
        );
        assert_eq!(by_person["applied"], true, "{by_person}");
        let by_agent = execute_as(
            &mut session,
            "find_replace",
            &json!({"find": "Edited here", "replace": "Agent text"}),
            agent(there),
        );
        assert_eq!(by_agent["applied"], false, "{by_agent}");
        assert!(by_agent.get("proposal").is_some(), "{by_agent}");

        for (actor, is_agent) in [(person(there), false), (agent(here), true), (0, true)] {
            let named = crate::session::default_actor(actor);
            assert_eq!((named.id, named.is_agent), (actor, is_agent));
        }
    }

    /// The look `tests/set_style_surfaces.rs` expects from the CLI and MCP for
    /// the same change. The reader must read it back the same.
    fn expected_look() -> Value {
        let edge = json!({"style": "thin", "color": "#102030"});
        json!({
            "font": {"name": null, "size": 0, "bold": true, "italic": false,
                     "underline": "none", "strike": false, "color": "auto", "script": "baseline"},
            "fill": {"pattern": 1, "fg": "#FFEE00", "bg": "auto"},
            "border": {"left": edge, "right": edge, "top": edge, "bottom": edge},
            "align": {"horizontal": "center", "vertical": "bottom", "wrap": false,
                      "indent": 0, "rotation": 0}
        })
    }

    #[test]
    fn a_style_is_proposed_by_the_agent_applied_by_the_person_and_read_back_the_same() {
        let mut session = None;
        assert!(
            execute(&mut session, "create", &json!({"kind": "spreadsheet"}))
                .get("error")
                .is_none()
        );
        let state = execute(&mut session, "get_workbook", &json!({}));
        let typed = execute(
            &mut session,
            "execute_transaction",
            &json!({"base_revision": state["revision"], "commands": [
                {"command": "set_cell", "sheet": 0,
                 "cell": {"row": 0, "column": 0, "value": {"type": "text", "value": "Label"}}}
            ]}),
        );
        assert!(typed.get("receipt").is_some(), "{typed}");

        let base = execute(&mut session, "get_workbook", &json!({}));
        let proposed = execute(
            &mut session,
            "set_style",
            &json!({
                "base_revision": base["revision"],
                "sheet": 0,
                "scope": {"scope": "cells", "range": "A1:B2"},
                "look": expected_look(),
                "rationale": "Highlight the totals"
            }),
        );
        assert!(proposed.get("proposal").is_some(), "{proposed}");
        let region = execute(
            &mut session,
            "get_cell_region",
            &json!({"rows": 2, "columns": 2}),
        );
        assert!(
            region["cells"][0].get("style").is_none(),
            "a proposal changes no content"
        );

        // The agent cannot accept its own proposal; the person can.
        let id = proposed["proposal"]["id"].clone();
        let refused = execute(&mut session, "accept_proposal", &json!({"proposal": id}));
        assert!(refused.get("error").is_some(), "{refused}");
        let accepted = execute_as(
            &mut session,
            "accept_proposal",
            &json!({"proposal": id}),
            crate::session::ACTOR_USER,
        );
        assert!(accepted.get("acceptance").is_some(), "{accepted}");

        let region = execute(
            &mut session,
            "get_cell_region",
            &json!({"rows": 2, "columns": 2}),
        );
        assert_eq!(region["cells"][0]["style"], expected_look());
        assert_eq!(
            region["cells"][1]["style"],
            expected_look(),
            "B1 is style-only"
        );
        let book = execute(&mut session, "get_workbook", &json!({}));
        assert_eq!(
            book["workbook"]["sheets"][0]["cells"][0]["style"],
            expected_look()
        );

        // Saved and reopened, the look is the same.
        let bytes = session.as_mut().unwrap().save().unwrap();
        let mut reopened = Some(Session::open(bytes).unwrap());
        let book = execute(&mut reopened, "get_workbook", &json!({}));
        assert_eq!(
            book["workbook"]["sheets"][0]["cells"][0]["style"],
            expected_look()
        );

        // An undo of the accepted change restores the default look exactly.
        let base = execute(&mut reopened, "get_workbook", &json!({}));
        let undone = execute(
            &mut reopened,
            "undo",
            &json!({"base_revision": base["revision"], "transaction": accepted["acceptance"]["transaction"]}),
        );
        assert!(undone.get("receipt").is_some(), "{undone}");
        let region = execute(
            &mut reopened,
            "get_cell_region",
            &json!({"rows": 2, "columns": 2}),
        );
        assert!(region["cells"][0].get("style").is_none(), "{region}");
        assert!(region["cells"][1].get("style").is_none(), "{region}");
    }

    #[test]
    fn set_style_names_what_it_lacks_before_anything_is_proposed() {
        let mut session = None;
        execute(&mut session, "create", &json!({"kind": "spreadsheet"}));
        let no_scope = execute(&mut session, "set_style", &json!({"base_revision": null}));
        assert!(
            no_scope["error"].as_str().unwrap().contains("scope"),
            "{no_scope}"
        );
        let no_revision = execute(
            &mut session,
            "set_style",
            &json!({"scope": {"scope": "cells", "range": "A1"}}),
        );
        assert!(
            no_revision["error"]
                .as_str()
                .unwrap()
                .contains("base_revision"),
            "{no_revision}"
        );
        let listed = execute(&mut session, "list_proposals", &json!({}));
        assert_eq!(listed["proposals"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn open_bytes_rejects_values_larger_than_a_byte() {
        let mut session = None;
        assert!(
            execute(&mut session, "open_bytes", &json!({ "bytes": [256] }))["error"].is_string()
        );
        assert!(session.is_none());
    }

    #[test]
    fn actions_needing_a_document_say_so_instead_of_doing_nothing() {
        let mut none = None;
        let result = execute(&mut none, "search", &json!({ "query": "x" }));
        assert!(result["error"].as_str().unwrap().contains("no document"));
    }

    #[test]
    fn a_document_can_be_opened_from_bytes_on_any_platform() {
        let mut none = None;
        let bytes: Vec<serde_json::Value> = b"# Title

Body text.
"
        .iter()
        .map(|b| json!(b))
        .collect();

        let result = execute(&mut none, "open_bytes", &json!({ "bytes": bytes }));
        assert_eq!(result["title"], "Title");
        assert_eq!(result["format"], "markdown");
        assert!(none.is_some(), "the session was not opened");
    }

    #[test]
    fn open_bytes_rejects_a_non_byte_array() {
        let mut none = None;
        let result = execute(&mut none, "open_bytes", &json!({ "bytes": [1, "two", 3] }));
        assert!(result["error"].as_str().unwrap().contains("integers"));
    }

    #[test]
    fn capabilities_answers_without_a_document() {
        let mut none = None;
        let result = execute(&mut none, "capabilities", &json!({}));
        assert_eq!(result["application"], "irondoc-reader");
    }

    #[test]
    fn an_unknown_action_names_the_way_to_discover_the_real_ones() {
        let mut session = opened();
        let result = execute(&mut session, "frobnicate", &json!({}));
        assert!(result["error"].as_str().unwrap().contains("capabilities"));
    }

    #[test]
    fn a_missing_parameter_is_reported_rather_than_defaulted() {
        let mut session = opened();
        for (action, params) in [
            ("search", json!({})),
            ("insert_block", json!({})),
            ("goto_page", json!({})),
            ("delete_block", json!({})),
        ] {
            let result = execute(&mut session, action, &params);
            assert!(
                result.get("error").is_some(),
                "{action} accepted missing parameters"
            );
        }
    }

    #[test]
    fn search_returns_citable_hits() {
        let mut session = opened();
        let result = execute(&mut session, "search", &json!({ "query": "revenue emea" }));

        let hits = result["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0]["text"].as_str().unwrap().contains("EMEA"));
        assert!(hits[0]["block"].is_number(), "a hit must name its block");
    }

    #[test]
    fn an_agent_inserts_real_structure_not_flat_text() {
        let mut session = opened();
        let result = execute(
            &mut session,
            "insert_block",
            &json!({ "markdown": "## New Section\n\n- one\n- two\n" }),
        );

        // A heading and a list, not a single paragraph of literal Markdown.
        assert_eq!(result["inserted"].as_array().unwrap().len(), 2);
        let exported = session.as_ref().unwrap().export("markdown").unwrap();
        assert!(exported.contains("## New Section"));
        assert!(exported.contains("- one"));
    }

    #[test]
    fn an_agents_edits_are_attributed_to_it_in_get_blocks() {
        let mut session = opened();
        execute(
            &mut session,
            "insert_block",
            &json!({ "markdown": "written by a model" }),
        );

        let blocks = execute(&mut session, "get_blocks", &json!({}));
        let blocks = blocks["blocks"].as_array().unwrap();
        let agent_written: Vec<_> = blocks.iter().filter(|b| b["by_agent"] == true).collect();

        assert_eq!(agent_written.len(), 1);
        assert_eq!(agent_written[0]["author"], "agent");
    }

    #[test]
    fn a_block_can_be_addressed_replaced_and_deleted_by_its_id() {
        let mut session = opened();
        let blocks = execute(&mut session, "get_blocks", &json!({}));
        let target = blocks["blocks"][0]["id"].clone();

        let replaced = execute(
            &mut session,
            "replace_block",
            &json!({ "target": target, "markdown": "replaced heading" }),
        );
        assert!(replaced["replaced"].is_object());
        assert!(
            session
                .as_ref()
                .unwrap()
                .export("markdown")
                .unwrap()
                .contains("replaced heading")
        );

        let before = session.as_ref().unwrap().blocks().len();
        execute(&mut session, "delete_block", &json!({ "target": target }));
        assert_eq!(session.as_ref().unwrap().blocks().len(), before - 1);
    }

    fn sectioned(html: &str) -> Option<Session> {
        Some(Session::open_with_hint(html.as_bytes().to_vec(), Some("report.html")).unwrap())
    }

    #[test]
    fn every_prose_section_lists_inserts_replaces_deletes_and_undoes_by_id() {
        let mut session = sectioned(
            "<section><p>Alpha</p></section><section><p>Bravo</p></section><section><p>Charlie</p></section>",
        );
        let state = execute(&mut session, "get_blocks", &json!({}));
        let sections = state["sections"].as_array().unwrap().clone();
        assert_eq!(sections.len(), 3);
        assert!(
            sections
                .iter()
                .all(|s| s["editable"] == true && s["reason"].is_null())
        );
        assert_eq!(state["blocks"], sections[0]["blocks"]);
        assert_eq!(sections[2]["blocks"][0]["text"], "Charlie");
        let bravo = sections[1]["blocks"][0]["id"].clone();
        let charlie = sections[2]["blocks"][0]["id"].clone();

        // Replacing by id reaches section 3, and the edit shows in export.
        let replaced = execute(
            &mut session,
            "replace_block",
            &json!({"target": charlie, "markdown": "Charlie revised"}),
        );
        assert!(replaced["replaced"].is_object(), "{replaced}");
        assert!(
            session
                .as_ref()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Charlie revised")
        );

        // An after anchor decides the section, so no section argument is needed.
        let inserted = execute(
            &mut session,
            "insert_block",
            &json!({"after": bravo, "markdown": "Bravo two"}),
        );
        assert!(inserted["inserted"].is_array(), "{inserted}");
        // Naming a section with no anchor opens it.
        let opened = execute(
            &mut session,
            "insert_block",
            &json!({"section": 2, "markdown": "Delta opens three"}),
        );
        assert!(opened["inserted"].is_array(), "{opened}");

        let state = execute(&mut session, "get_blocks", &json!({}));
        let texts = |state: &Value, section: usize| -> Vec<String> {
            state["sections"][section]["blocks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|block| block["text"].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(texts(&state, 1), ["Bravo", "Bravo two"]);
        assert_eq!(texts(&state, 2), ["Delta opens three", "Charlie revised"]);
        assert_eq!(texts(&state, 0), ["Alpha"]);

        // A disagreeing section beside an anchor is refused and changes nothing.
        let refused = execute(
            &mut session,
            "insert_block",
            &json!({"after": bravo, "section": 2, "markdown": "Wrong place"}),
        );
        assert!(
            refused["error"].as_str().unwrap().contains("anchor"),
            "{refused}"
        );
        assert_eq!(
            execute(&mut session, "get_blocks", &json!({}))["revision"],
            state["revision"]
        );

        // Delete in section 2, then undo brings it back in order.
        let deleted = execute(&mut session, "delete_block", &json!({"target": bravo}));
        assert!(deleted["deleted"].is_object(), "{deleted}");
        let after_delete = execute(&mut session, "get_blocks", &json!({}));
        assert_eq!(texts(&after_delete, 1), ["Bravo two"]);
        let undone = execute(
            &mut session,
            "undo",
            &json!({"base_revision": after_delete["revision"]}),
        );
        assert!(undone.get("error").is_none(), "{undone}");
        assert_eq!(
            texts(&execute(&mut session, "get_blocks", &json!({})), 1),
            ["Bravo", "Bravo two"]
        );
        assert!(
            session
                .as_ref()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Delta opens three")
        );
    }

    #[test]
    fn a_search_hit_names_the_node_get_blocks_lists_for_that_block() {
        let mut session =
            sectioned("<section><p>Alpha</p></section><section><p>Bravo</p></section>");
        let hits = execute(&mut session, "search", &json!({"query": "Bravo"}));
        let hit = hits["hits"][0].clone();
        assert_eq!(
            (hit["section"].as_u64(), hit["block"].as_u64()),
            (Some(1), Some(0)),
            "{hit}"
        );
        let node = hit["node"].clone();
        assert!(node["counter"].is_u64() && node["actor"].is_u64(), "{hit}");

        let state = execute(&mut session, "get_blocks", &json!({}));
        assert_eq!(state["sections"][1]["blocks"][0]["id"], node);

        // An insertion above the block moves its position, not its node.
        let inserted = execute(
            &mut session,
            "insert_block",
            &json!({"section": 1, "markdown": "Inserted first"}),
        );
        assert!(inserted["inserted"].is_array(), "{inserted}");
        let moved = execute(&mut session, "search", &json!({"query": "Bravo"}));
        assert_eq!(moved["hits"][0]["block"], 1, "{moved}");
        assert_eq!(moved["hits"][0]["node"], node);
    }

    #[test]
    fn a_section_empty_at_import_takes_its_first_block_by_number() {
        let mut session = sectioned(
            "<section><p>Alpha</p></section><section></section><section><p>Charlie</p></section>",
        );
        let state = execute(&mut session, "get_blocks", &json!({}));
        let sections = state["sections"].as_array().unwrap().clone();
        assert_eq!(sections.len(), 3);
        assert_eq!(sections[1]["editable"], true);
        assert!(sections[1]["reason"].is_null());
        assert!(sections[1]["blocks"].as_array().unwrap().is_empty());

        let inserted = execute(
            &mut session,
            "insert_block",
            &json!({"section": 1, "markdown": "Delta opens two"}),
        );
        assert_eq!(
            inserted["inserted"].as_array().map(Vec::len),
            Some(1),
            "{inserted}"
        );
        let refused = execute(
            &mut session,
            "insert_block",
            &json!({"section": 7, "markdown": "Nope"}),
        );
        assert_eq!(
            refused["error"],
            irondocuments::command::UNLOGGED_SECTION_REFUSAL
        );
        let malformed = execute(
            &mut session,
            "insert_block",
            &json!({"section": "two", "markdown": "Nope"}),
        );
        assert!(malformed["error"].as_str().unwrap().contains("section"));

        // The section after it still takes edits by id.
        let charlie = sections[2]["blocks"][0]["id"].clone();
        let replaced = execute(
            &mut session,
            "replace_block",
            &json!({"target": charlie, "markdown": "Charlie again"}),
        );
        assert!(replaced["replaced"].is_object(), "{replaced}");
        assert!(
            session
                .as_ref()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Charlie again")
        );
    }

    #[test]
    fn navigation_reports_where_it_actually_landed() {
        let mut session = opened();
        let result = execute(&mut session, "goto_page", &json!({ "page": 9999 }));
        // Clamped, and the agent is told the real number rather than its ask.
        assert_eq!(result["page"], result["page_count"]);
    }

    #[test]
    fn export_rejects_a_format_the_app_cannot_write() {
        let mut session = opened();
        let ok = execute(&mut session, "export", &json!({ "to": "markdown" }));
        assert!(ok["content"].as_str().unwrap().contains("Report"));

        let docx = execute(&mut session, "export", &json!({ "to": "docx" }));
        assert!(docx["bytes"].as_array().is_some());
        let bad = execute(&mut session, "export", &json!({ "to": "pptx" }));
        assert!(bad.get("error").is_some());
    }

    fn markdown(session: &Option<Session>) -> String {
        session.as_ref().unwrap().export("markdown").unwrap()
    }

    #[test]
    fn an_agent_find_replace_is_a_proposal_and_changes_nothing_until_accepted() {
        let mut session = opened();
        let before = markdown(&session);
        let revision = execute(&mut session, "get_revision", &json!({}))["revision"].clone();

        let result = execute(
            &mut session,
            "find_replace",
            &json!({"find": "revenue", "replace": "Sales", "case_sensitive": false}),
        );
        assert_eq!(result["matches"], 1, "{result}");
        assert_eq!(result["applied"], false);
        assert!(
            result.get("proposal").is_some(),
            "an agent proposes: {result}"
        );
        assert_eq!(markdown(&session), before, "the document is untouched");
        assert_eq!(
            execute(&mut session, "get_revision", &json!({}))["revision"],
            revision
        );

        // A reviewer (the person) accepts it, and only then does the text change.
        let id = result["proposal"]["id"].clone();
        let accepted =
            execute_for_person(&mut session, "accept_proposal", &json!({"proposal": id}));
        assert!(accepted.get("error").is_none(), "{accepted}");
        assert!(markdown(&session).contains("Sales grew across EMEA"));
    }

    #[test]
    fn find_replace_can_take_one_numbered_match() {
        let mut session =
            Some(Session::open_with_hint(b"fish fish\n\nfish\n".to_vec(), Some("f.md")).unwrap());
        let one = execute_for_person(
            &mut session,
            "find_replace",
            &json!({"find": "fish", "replace": "crab", "occurrence": 2}),
        );
        assert_eq!(one["matches"], 3, "{one}");
        let text = session.as_ref().unwrap().export("markdown").unwrap();
        assert_eq!(
            text.split_whitespace().collect::<Vec<_>>(),
            ["fish", "crab", "fish"],
            "{text}"
        );
        for bad in [json!(0), json!(9)] {
            let refused = execute(
                &mut session,
                "find_replace",
                &json!({"find": "fish", "replace": "x", "occurrence": bad}),
            );
            assert!(refused.get("error").is_some(), "{refused}");
        }
    }

    #[test]
    fn a_person_find_replace_is_one_undo_step() {
        let mut session =
            Some(Session::open(b"alpha beta\n\nbeta gamma\n\nnothing here\n".to_vec()).unwrap());
        let base = execute(&mut session, "get_revision", &json!({}))["revision"].clone();
        let result = execute_for_person(
            &mut session,
            "find_replace",
            &json!({"find": "beta", "replace": "BETA"}),
        );
        assert_eq!(result["matches"], 2, "{result}");
        assert_eq!(result["applied"], true, "{result}");
        let text = markdown(&session);
        assert!(text.contains("alpha BETA") && text.contains("BETA gamma"));

        // One undo restores both paragraphs.
        let after = execute(&mut session, "get_revision", &json!({}))["revision"].clone();
        assert_ne!(after, base);
        let undone = execute_for_person(&mut session, "undo", &json!({"base_revision": after}));
        assert!(undone.get("error").is_none(), "{undone}");
        let text = markdown(&session);
        assert!(
            text.contains("alpha beta") && text.contains("beta gamma"),
            "{text}"
        );
    }

    #[test]
    fn find_replace_dry_run_and_refusals_change_nothing() {
        let mut session = opened();
        let before = markdown(&session);
        let dry = execute(
            &mut session,
            "find_replace",
            &json!({"find": "EMEA", "replace": "APAC", "dry_run": true}),
        );
        assert_eq!(dry["matches"], 1);
        assert_eq!(dry["applied"], false);
        assert!(
            dry.get("proposal").is_none(),
            "a dry run proposes nothing: {dry}"
        );
        for params in [
            json!({"find": "", "replace": "x"}),
            json!({"find": "x"}),
            json!({}),
        ] {
            assert!(
                execute(&mut session, "find_replace", &params)
                    .get("error")
                    .is_some()
            );
        }
        let miss = execute(
            &mut session,
            "find_replace",
            &json!({"find": "zzz", "replace": "x"}),
        );
        assert_eq!(miss["matches"], 0);
        assert_eq!(markdown(&session), before);
        assert!(
            execute(
                &mut None,
                "find_replace",
                &json!({"find": "a", "replace": "b"})
            )
            .get("error")
            .is_some()
        );
    }

    #[test]
    fn docx_export_keeps_a_page_break_and_refuses_a_divider_by_name() {
        let mut session = opened();
        for block in ["page_break", "divider"] {
            let inserted = execute_for_person(
                &mut session,
                "insert_block",
                &json!({"after": null, "block": {"block": block}}),
            );
            assert!(inserted.get("error").is_none(), "{inserted}");
            let docx = execute(&mut session, "export", &json!({"to": "docx"}));
            if block == "page_break" {
                assert!(docx["bytes"].is_array(), "{docx}");
            } else {
                let why = docx["error"].as_str().unwrap_or_default();
                assert!(
                    why.contains("dividers") && why.contains("refused"),
                    "{docx}"
                );
            }
        }
        // The refusal changed nothing: Markdown still exports.
        assert!(
            execute(&mut session, "export", &json!({"to": "markdown"}))
                .get("error")
                .is_none()
        );
    }

    #[test]
    fn insert_block_takes_a_typed_block_such_as_a_page_break() {
        let mut session = opened();
        let result = execute_for_person(
            &mut session,
            "insert_block",
            &json!({"after": null, "block": {"block": "page_break"}}),
        );
        assert!(result.get("error").is_none(), "{result}");
        let first = session
            .as_ref()
            .unwrap()
            .blocks()
            .into_iter()
            .next()
            .unwrap()
            .1;
        assert!(matches!(first, Block::PageBreak), "{first:?}");
        for params in [
            json!({"markdown": "x", "block": {"block": "divider"}}),
            json!({"block": {"block": "nonsense"}}),
            json!({}),
        ] {
            assert!(
                execute_for_person(&mut session, "insert_block", &params)
                    .get("error")
                    .is_some()
            );
        }
    }

    #[test]
    fn preview_source_refuses_a_document_that_is_not_typesetting_source() {
        let mut session = opened();
        let refused = execute(&mut session, "preview_source", &json!({}));
        assert!(refused.get("error").is_some(), "{refused}");
        let mut none = None;
        assert!(
            execute(&mut none, "preview_source", &json!({}))
                .get("error")
                .is_some()
        );
    }

    #[test]
    #[ignore = "requires typst on PATH"]
    fn preview_source_compiles_typst_and_leaves_the_document_alone() {
        let source = "= Agent Preview
The equation is $x^2$.";
        let mut session =
            Some(Session::open_with_hint(source.as_bytes().to_vec(), Some("example.typ")).unwrap());
        let before = execute(&mut session, "get_revision", &json!({}))["revision"].clone();
        let answer = execute(&mut session, "preview_source", &json!({}));
        assert_eq!(answer["format"], "typst", "{answer}");
        assert_eq!(answer["pages"], 1);
        assert!(answer["text"].as_str().unwrap().contains("Agent Preview"));
        assert_eq!(
            execute(&mut session, "get_revision", &json!({}))["revision"],
            before
        );
    }

    #[test]
    fn evaluate_formula_reads_the_workbook_and_changes_nothing() {
        use irondocuments::{
            adf::write::AdfWriter,
            doc::SemanticDoc,
            sheet::{Cell, Sheet, Value as CellValue, Workbook},
        };
        let mut sheet = Sheet::new("Ledger");
        sheet.set(Cell::new(0, 0, CellValue::Number(2.0)));
        sheet.set(Cell::new(1, 0, CellValue::Number(5.0)));
        let bytes = AdfWriter::new().write_workbook(
            &Workbook {
                sheets: vec![sheet],
                ..Default::default()
            },
            &SemanticDoc::default(),
            "adf",
        );
        let mut session = Some(Session::open(bytes).unwrap());
        let before = execute(&mut session, "get_revision", &json!({}))["revision"].clone();

        let answer = execute(
            &mut session,
            "evaluate_formula",
            &json!({"formula": "=SUM(A1:A2)*2"}),
        );
        assert_eq!(
            answer["result"],
            json!({"type": "number", "value": 14.0}),
            "{answer}"
        );
        assert_eq!(answer["text"], "14");
        assert_eq!(answer["revision"], before);
        assert_eq!(
            execute(&mut session, "get_revision", &json!({}))["revision"],
            before,
            "evaluating writes nothing"
        );
        assert!(
            execute(
                &mut session,
                "evaluate_formula",
                &json!({"formula": "=SUM("})
            )
            .get("error")
            .is_some()
        );
        assert!(
            execute(
                &mut session,
                "evaluate_formula",
                &json!({"formula": "=1", "sheet": 9})
            )
            .get("error")
            .is_some()
        );
        assert!(
            execute(&mut session, "evaluate_formula", &json!({}))
                .get("error")
                .is_some()
        );
    }

    #[test]
    fn csv_export_selects_a_sheet_without_mutating_history_or_delivery() {
        use irondocuments::{
            adf::write::AdfWriter,
            doc::SemanticDoc,
            sheet::{Cell, Sheet, Value as CellValue, Workbook},
        };
        let mut first = Sheet::new("First");
        first.set(Cell::new(0, 0, CellValue::Text("First value".into())));
        let mut second = Sheet::new("Second");
        second.set(Cell::new(0, 0, CellValue::Number(7.0)));
        let mut hidden = Sheet::new("Hidden");
        hidden.hidden = true;
        let bytes = AdfWriter::new().write_workbook(
            &Workbook {
                sheets: vec![first, second, hidden],
                ..Default::default()
            },
            &SemanticDoc::default(),
            "adf",
        );
        let mut session = Some(Session::open(bytes).unwrap());
        let revision = execute(&mut session, "get_revision", &json!({}))["revision"].clone();
        let edited = execute(
            &mut session,
            "execute_transaction",
            &json!({"base_revision":revision,"commands":[{"command":"set_cell","sheet":1,"cell":{"row":0,"column":0,"value":{"type":"number","value":8.0}}}]}),
        );
        assert!(edited.get("error").is_none(), "{edited}");
        let delivery = execute(&mut session, "prepare_save", &json!({}));
        let before = session.as_ref().unwrap().log().encode();
        let result = execute(&mut session, "export", &json!({"to":"CSV","sheet":1}));
        assert_eq!(result["content"], "8\r\n");
        assert_eq!(result["sheet"], 1);
        assert!(!result["warnings"].as_array().unwrap().is_empty());
        for sheet in [json!(-1), json!(1.5), json!("1"), json!(2), json!(99)] {
            assert!(
                execute(&mut session, "export", &json!({"to":"csv","sheet":sheet}))
                    .get("error")
                    .is_some()
            );
        }
        assert!(execute(&mut session, "export", &json!({"to":"xlsx"}))["bytes"].is_array());
        assert_eq!(session.as_ref().unwrap().log().encode(), before);
        assert!(session.as_ref().unwrap().is_dirty());
        assert!(
            execute(
                &mut session,
                "acknowledge_save",
                &json!({"token":delivery["token"]})
            )["acknowledged"]
                .as_bool()
                .unwrap()
        );
        assert!(!session.as_ref().unwrap().is_dirty());
    }

    #[test]
    fn semantic_search_distinguishes_no_matches_from_no_embeddings() {
        let mut session = opened();
        let result = execute(
            &mut session,
            "search_similar",
            &json!({ "vector": [1.0, 0.0, 0.0], "limit": 5 }),
        );
        // Markdown carries no embeddings; the answer must say so rather than
        // implying the document was searched and found wanting.
        assert!(result["note"].as_str().unwrap().contains("no embeddings"));
    }

    #[test]
    fn recover_file_salvages_a_truncated_adf_and_reports_the_loss() {
        let mut none: Option<Session> = None;
        let mut session = Session::create("document").unwrap();
        session
            .insert_block(
                crate::session::ACTOR_USER,
                None,
                irondocuments::doc::Block::paragraph("Kept."),
            )
            .unwrap();
        let whole = session.prepare_save().unwrap().bytes;

        let intact = execute(&mut none, "recover_file", &json!({"bytes": whole}));
        assert_eq!(intact["report"]["outcome"], "intact", "{intact}");
        assert_eq!(intact["byte_count"], whole.len());

        // Eight bytes are the footer; one more cuts into the operation log.
        let cut = &whole[..whole.len() - 9];
        let damaged = execute(&mut none, "recover_file", &json!({"bytes": cut}));
        assert_eq!(damaged["report"]["outcome"], "log_truncated", "{damaged}");
        assert_eq!(damaged["report"]["exact"], false);
        let recovered: Vec<u8> = serde_json::from_value(damaged["bytes"].clone()).unwrap();
        assert!(Session::open(recovered).is_ok());

        // Nothing to recover from, and a non-ADF input is refused with the reason.
        let missing = execute(&mut none, "recover_file", &json!({}));
        assert!(missing.get("error").is_some());
        let refused = execute(&mut none, "recover_file", &json!({"bytes": b"not adf"}));
        assert!(
            refused["error"].as_str().unwrap().contains("ADF"),
            "{refused}"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn recover_file_writes_a_new_sibling_and_never_overwrites() {
        let mut none: Option<Session> = None;
        let directory =
            std::env::temp_dir().join(format!("irondoc-recover-action-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let input = directory.join("damaged.adf");
        let mut session = Session::create("document").unwrap();
        session
            .insert_block(
                crate::session::ACTOR_USER,
                None,
                irondocuments::doc::Block::paragraph("Kept."),
            )
            .unwrap();
        let whole = session.prepare_save().unwrap().bytes;
        std::fs::write(&input, &whole[..whole.len() - 9]).unwrap();

        let written = execute(
            &mut none,
            "recover_file",
            &json!({"path": input.to_str().unwrap()}),
        );
        assert_eq!(written["report"]["outcome"], "log_truncated", "{written}");
        let output = directory.join("damaged.recovered.adf");
        assert!(output.exists());
        assert_eq!(std::fs::read(&input).unwrap(), whole[..whole.len() - 9]);

        let again = execute(
            &mut none,
            "recover_file",
            &json!({"path": input.to_str().unwrap()}),
        );
        assert!(
            again.get("error").is_some(),
            "second recovery must not overwrite"
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    /// The id of the first block in section 0 whose text is `text`.
    fn block_id_with_text(session: &mut Option<Session>, text: &str) -> Value {
        let state = execute(session, "get_blocks", &json!({}));
        state["sections"][0]["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|block| block["text"].as_str().is_some_and(|t| t.contains(text)))
            .map(|block| block["id"].clone())
            .unwrap_or(Value::Null)
    }

    #[test]
    fn verify_answers_for_a_search_hit_node_and_refuses_what_has_no_provenance() {
        // Markdown carries no provenance, so it gets the refusal every surface gives.
        let mut markdown = opened();
        let refused = execute(
            &mut markdown,
            "verify",
            &json!({"text": "x", "node": {"counter": 1, "actor": 1}}),
        );
        assert!(
            refused["error"]
                .as_str()
                .unwrap()
                .contains("only ADF documents carry provenance"),
            "{refused}"
        );

        // A saved ADF: the node a hit returns verifies as matched.
        let mut created = Session::create("document").unwrap();
        for text in ["Alpha paragraph.", "Bravo paragraph."] {
            created
                .insert_block(
                    crate::session::ACTOR_USER,
                    None,
                    irondocuments::doc::Block::paragraph(text),
                )
                .unwrap();
        }
        let saved = created.prepare_save().unwrap().bytes;
        let mut session = Some(Session::open(saved).unwrap());
        let hit = execute(&mut session, "search", &json!({"query": "Bravo"}))["hits"][0].clone();
        let node = hit["node"].clone();
        assert!(
            node.is_object(),
            "a saved ADF hit must name its node: {hit}"
        );

        let matched = execute(
            &mut session,
            "verify",
            &json!({"text": "Bravo paragraph.", "node": node}),
        );
        assert_eq!(matched["status"], "matched", "{matched}");
        assert_eq!(matched["node"], node, "{matched}");

        // Text that is not what the node says is drifted, never matched.
        let drifted = execute(
            &mut session,
            "verify",
            &json!({"text": "Bravo was changed.", "node": node}),
        );
        assert_eq!(drifted["status"], "drifted", "{drifted}");

        // An unsaved edit is what the document says now, so it verifies.
        execute(
            &mut session,
            "insert_block",
            &json!({"section": 0, "markdown": "Unsaved edit."}),
        );
        let unsaved_node = block_id_with_text(&mut session, "Unsaved edit.");
        let unsaved = execute(
            &mut session,
            "verify",
            &json!({"text": "Unsaved edit.", "node": unsaved_node}),
        );
        assert_eq!(unsaved["status"], "matched", "{unsaved}");

        // A node the history never had is unknown, and a deleted one is deleted:
        // both are answers, not refusals.
        let absent = execute(
            &mut session,
            "verify",
            &json!({"text": "x", "node": {"counter": 999, "actor": 1}}),
        );
        assert_eq!(absent["status"], "unknown_node", "{absent}");
        execute(&mut session, "delete_block", &json!({"target": node}));
        let deleted = execute(
            &mut session,
            "verify",
            &json!({"text": "Bravo paragraph.", "node": node}),
        );
        assert_eq!(deleted["status"], "deleted", "{deleted}");

        // Missing or malformed arguments are refused, and say what is missing.
        for params in [
            json!({"node": {"counter": 1, "actor": 1}}),
            json!({"text": "x"}),
            json!({"text": "x", "node": {"counter": "one"}}),
        ] {
            let result = execute(&mut session, "verify", &params);
            assert!(
                result["error"].is_string(),
                "{params} should be refused: {result}"
            );
        }
    }

    #[test]
    fn get_blocks_and_block_edits_address_promoted_list_items_and_table_cells() {
        let mut session = Some(
            Session::open_with_hint(
                b"Plan.\n\n| Region | Lead |\n|---|---|\n| north | Ana |\n| south | Bo |\n\n- milk\n- eggs\n"
                    .to_vec(),
                Some("plan.md"),
            )
            .unwrap(),
        );
        // Unpromoted documents report no `children` anywhere.
        let unpromoted = execute(&mut session, "get_blocks", &json!({}));
        assert!(unpromoted.get("children").is_none(), "{unpromoted}");
        assert!(unpromoted["blocks"][1].get("children").is_none());
        assert!(unpromoted["blocks"][2].get("children").is_none());

        let table_id = unpromoted["blocks"][1]["id"].clone();
        let list_id = unpromoted["blocks"][2]["id"].clone();
        let promoted = execute_for_person(
            &mut session,
            "execute_transaction",
            &json!({
                "base_revision": unpromoted["revision"],
                "commands": [
                    {"command": "edit_table_cell", "target": table_id, "row": 1, "column": 1, "blocks": [irondocuments::doc::Block::paragraph("Ana Diaz")]},
                    {"command": "edit_list_item", "target": list_id, "item": 0, "blocks": [irondocuments::doc::Block::paragraph("oat milk")]}
                ]
            }),
        );
        assert!(promoted.get("error").is_none(), "{promoted}");

        let state = execute(&mut session, "get_blocks", &json!({}));
        assert_eq!(state["children"].as_array().unwrap().len(), 2, "{state}");
        assert_eq!(state["blocks"][1]["children"]["kind"], "table");
        assert_eq!(state["blocks"][2]["children"]["kind"], "list");

        let bo_cell = state["blocks"][1]["children"]["rows"][2]["cells"][1]["id"].clone();
        let row_id = state["blocks"][1]["children"]["rows"][2]["id"].clone();
        let eggs_item = state["blocks"][2]["children"]["items"][1]["id"].clone();

        // Preview and apply a cell edit by child node id: produces a diff and
        // leaves sibling cells untouched.
        let preview = execute_for_person(
            &mut session,
            "preview_block_edit",
            &json!({
                "operation": "replace",
                "target": bo_cell,
                "markdown": "Bo Li",
                "base_revision": state["revision"],
            }),
        );
        assert!(preview.get("error").is_none(), "{preview}");
        assert_eq!(
            preview["preview"]["diff"].as_array().unwrap().len(),
            1,
            "child replace preview must report the table diff: {preview}"
        );
        let applied = execute_for_person(&mut session, "execute_transaction", &preview["request"]);
        assert!(applied.get("error").is_none(), "{applied}");

        // Direct replace_block works on a promoted list item too.
        let replaced = execute_for_person(
            &mut session,
            "replace_block",
            &json!({ "target": eggs_item, "markdown": "farm eggs" }),
        );
        assert!(replaced.get("error").is_none(), "{replaced}");

        // Replacing a table row directly is refused cleanly.
        let refused_row = execute_for_person(
            &mut session,
            "replace_block",
            &json!({ "target": row_id, "markdown": "nope" }),
        );
        assert!(
            refused_row["error"].as_str().unwrap().contains("table row"),
            "{refused_row}"
        );

        let after = execute(&mut session, "get_blocks", &json!({}));
        assert_eq!(
            after["blocks"][1]["children"]["rows"][1]["cells"][1]["text"],
            "Ana Diaz"
        );
        assert_eq!(
            after["blocks"][1]["children"]["rows"][2]["cells"][1]["text"],
            "Bo Li"
        );
        assert_eq!(
            after["blocks"][2]["children"]["items"][0]["text"],
            "oat milk"
        );
        assert_eq!(
            after["blocks"][2]["children"]["items"][1]["text"],
            "farm eggs"
        );

        // Preview and apply delete of a promoted list item by child id.
        let delete_preview = execute_for_person(
            &mut session,
            "preview_block_edit",
            &json!({
                "operation": "delete",
                "target": eggs_item,
                "base_revision": after["revision"],
            }),
        );
        assert!(delete_preview.get("error").is_none(), "{delete_preview}");
        assert_eq!(
            delete_preview["preview"]["diff"].as_array().unwrap().len(),
            1,
            "{delete_preview}"
        );
        let deleted = execute_for_person(
            &mut session,
            "execute_transaction",
            &delete_preview["request"],
        );
        assert!(deleted.get("error").is_none(), "{deleted}");
        let final_state = execute(&mut session, "get_blocks", &json!({}));
        assert_eq!(
            final_state["blocks"][2]["children"]["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn every_advertised_action_is_dispatchable() {
        // The guard against the ontology describing an app that does not exist.
        let mut session = opened();
        for action in ACTIONS {
            let result = execute(&mut session, action, &json!({}));
            if let Some(message) = result.get("error").and_then(Value::as_str) {
                assert!(
                    !message.contains("unknown action"),
                    "{action} is advertised but not dispatchable"
                );
            }
        }
    }
}
