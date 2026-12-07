// SPDX-License-Identifier: AGPL-3.0-or-later

//! The slides of a presentation as a list the op log can change.
//!
//! A slide's identity is its index in the imported file, which is also the
//! parent its blocks hang under (`section_parent`). Its position is separate:
//! the log holds [`SlideEdit`]s that add, remove and move slides and set their
//! title and notes, and replaying them over the imported list gives the current
//! order. A removed slide keeps its blocks in the log, so an undo that adds the
//! same identity back gets them with it. See
//! `docs/implementation/SLIDE_STRUCTURE_OPS.md`.

use serde::{Deserialize, Serialize};

use crate::adf::oplog::{Change, OpLog};

/// A slide as the imported file had it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlideMeta {
    pub title: Option<String>,
    /// Speaker notes as plain text, one paragraph per line.
    pub notes: String,
}

/// A slide in the current order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Slide {
    pub id: u32,
    pub title: Option<String>,
    pub notes: String,
}

/// One change to the slide list. Stored in the op log under its own tag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "edit", rename_all = "snake_case")]
pub enum SlideEdit {
    /// Put slide `id` at position `at`. A new slide takes an unused identity;
    /// an undo of a removal names the removed one, and gets its blocks back.
    Add {
        id: u32,
        at: u32,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        notes: String,
    },
    Remove {
        id: u32,
    },
    Move {
        id: u32,
        to: u32,
    },
    SetTitle {
        id: u32,
        title: Option<String>,
    },
    SetNotes {
        id: u32,
        notes: String,
    },
}

fn position(slides: &[Slide], id: u32) -> Result<usize, &'static str> {
    slides
        .iter()
        .position(|slide| slide.id == id)
        .ok_or("that slide does not exist")
}

/// Apply `edit` to `slides` and return the edit that undoes it.
pub fn apply(slides: &mut Vec<Slide>, edit: &SlideEdit) -> Result<SlideEdit, &'static str> {
    match edit {
        SlideEdit::Add {
            id,
            at,
            title,
            notes,
        } => {
            if slides.iter().any(|slide| slide.id == *id) {
                return Err("that slide identity is already in use");
            }
            if *at as usize > slides.len() {
                return Err("the position is past the end of the deck");
            }
            slides.insert(
                *at as usize,
                Slide {
                    id: *id,
                    title: title.clone(),
                    notes: notes.clone(),
                },
            );
            Ok(SlideEdit::Remove { id: *id })
        }
        SlideEdit::Remove { id } => {
            let at = position(slides, *id)?;
            if slides.len() == 1 {
                return Err("the last slide of a deck cannot be removed");
            }
            let gone = slides.remove(at);
            Ok(SlideEdit::Add {
                id: *id,
                at: at as u32,
                title: gone.title,
                notes: gone.notes,
            })
        }
        SlideEdit::Move { id, to } => {
            let from = position(slides, *id)?;
            if *to as usize >= slides.len() {
                return Err("the position is past the end of the deck");
            }
            let slide = slides.remove(from);
            slides.insert(*to as usize, slide);
            Ok(SlideEdit::Move {
                id: *id,
                to: from as u32,
            })
        }
        SlideEdit::SetTitle { id, title } => {
            let at = position(slides, *id)?;
            let old = std::mem::replace(&mut slides[at].title, title.clone());
            Ok(SlideEdit::SetTitle {
                id: *id,
                title: old,
            })
        }
        SlideEdit::SetNotes { id, notes } => {
            let at = position(slides, *id)?;
            let old = std::mem::replace(&mut slides[at].notes, notes.clone());
            Ok(SlideEdit::SetNotes {
                id: *id,
                notes: old,
            })
        }
    }
}

/// The slides after every edit in `log`, over the imported list `base`. An edit
/// that cannot apply is skipped, so replicas that replay the same log agree.
pub fn replay(base: &[SlideMeta], log: &OpLog) -> Vec<Slide> {
    let mut slides: Vec<Slide> = base
        .iter()
        .enumerate()
        .map(|(index, meta)| Slide {
            id: index as u32,
            title: meta.title.clone(),
            notes: meta.notes.clone(),
        })
        .collect();
    for operation in log.ops() {
        if let Change::SlideStructure { edit } = &operation.change {
            let _ = apply(&mut slides, edit);
        }
    }
    slides
}

/// An identity no slide has had: past the imported list and every added slide.
pub fn next_id(log: &OpLog) -> u32 {
    let base = log.slide_base().map_or(0, |base| base.len() as u32);
    log.ops()
        .filter_map(|operation| match &operation.change {
            Change::SlideStructure {
                edit: SlideEdit::Add { id, .. },
            } => Some(id + 1),
            _ => None,
        })
        .fold(base, u32::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deck(n: u32) -> Vec<Slide> {
        (0..n)
            .map(|id| Slide {
                id,
                title: Some(format!("S{id}")),
                notes: String::new(),
            })
            .collect()
    }

    fn order(slides: &[Slide]) -> Vec<u32> {
        slides.iter().map(|slide| slide.id).collect()
    }

    #[test]
    fn every_edit_returns_the_edit_that_undoes_it() {
        let edits = [
            SlideEdit::Add {
                id: 9,
                at: 1,
                title: Some("New".into()),
                notes: "n".into(),
            },
            SlideEdit::Remove { id: 1 },
            SlideEdit::Move { id: 0, to: 2 },
            SlideEdit::SetTitle { id: 2, title: None },
            SlideEdit::SetNotes {
                id: 2,
                notes: "spoken".into(),
            },
        ];
        for edit in edits {
            let mut slides = deck(3);
            let undo = apply(&mut slides, &edit).unwrap();
            assert_ne!(slides, deck(3), "{edit:?} changed nothing");
            apply(&mut slides, &undo).unwrap();
            assert_eq!(slides, deck(3), "undo of {edit:?} did not restore the deck");
        }
    }

    #[test]
    fn refusals_name_the_reason_and_change_nothing() {
        let mut slides = deck(2);
        assert!(apply(&mut slides, &SlideEdit::Remove { id: 7 }).is_err());
        assert!(apply(&mut slides, &SlideEdit::Move { id: 0, to: 2 }).is_err());
        let add = |id, at| SlideEdit::Add {
            id,
            at,
            title: None,
            notes: String::new(),
        };
        assert!(apply(&mut slides, &add(1, 0)).is_err(), "identity in use");
        assert!(apply(&mut slides, &add(5, 3)).is_err(), "past the end");
        assert_eq!(slides, deck(2));
        let mut one = deck(1);
        assert_eq!(
            apply(&mut one, &SlideEdit::Remove { id: 0 }),
            Err("the last slide of a deck cannot be removed")
        );
    }

    #[test]
    fn a_removed_slide_comes_back_where_it_was_with_its_identity() {
        let mut slides = deck(4);
        let undo = apply(&mut slides, &SlideEdit::Remove { id: 2 }).unwrap();
        assert_eq!(order(&slides), [0, 1, 3]);
        apply(&mut slides, &undo).unwrap();
        assert_eq!(order(&slides), [0, 1, 2, 3]);
    }

    use crate::command::EditAuthority;
    use crate::editing::{self, Editor};
    use serde_json::{Value, json};

    fn deck_editor() -> Editor {
        let path = format!(
            "{}/tests/cross_surface/deck.pptx",
            env!("CARGO_MANIFEST_DIR")
        );
        Editor::open(&std::fs::read(path).unwrap(), Some("deck.pptx")).unwrap()
    }

    fn run(editor: &mut Editor, commands: Value) -> Result<crate::command::ChangeSet, String> {
        let revision = editor.state()["revision"].clone();
        let request = json!({"base_revision": revision, "commands": commands});
        let transaction =
            editing::request(&request, editing::USER_ACTOR, 1).map_err(|r| r.because)?;
        editor
            .execute(
                crate::adf::oplog::Actor {
                    id: editing::USER_ACTOR,
                    name: "user".into(),
                    is_agent: false,
                },
                EditAuthority {
                    actor: editing::USER_ACTOR,
                    can_edit: true,
                },
                transaction,
            )
            .map_err(|r| r.because)
    }

    fn titles(editor: &Editor) -> Vec<Option<String>> {
        editor
            .slides()
            .into_iter()
            .map(|slide| slide.title)
            .collect()
    }

    #[test]
    fn a_deck_opens_with_its_slides_and_notes() {
        let editor = deck_editor();
        let slides = editor.slides();
        assert_eq!(slides.len(), 2);
        assert_eq!(slides[0].title.as_deref(), Some("Quarterly Review"));
        assert_eq!(slides[1].notes, "Mention the lambda tolerance.");
    }

    #[test]
    fn each_slide_command_is_one_undo_step() {
        let editor = deck_editor();
        let original = titles(&editor);
        for command in [
            json!({"command":"add_slide","at":1,"title":"Inserted"}),
            json!({"command":"remove_slide","id":0}),
            json!({"command":"move_slide","id":0,"to":1}),
            json!({"command":"set_slide_title","id":1,"title":"Renamed"}),
            json!({"command":"set_slide_notes","id":0,"notes":"New notes"}),
        ] {
            let mut editor = deck_editor();
            let before = editor.slides();
            let receipt = run(&mut editor, json!([command.clone()])).unwrap();
            let transaction = receipt.transaction.unwrap();
            assert_ne!(editor.slides(), before, "{command} changed nothing");
            run(
                &mut editor,
                json!([{"command":"undo","transaction":transaction}]),
            )
            .unwrap();
            assert_eq!(editor.slides(), before, "undo of {command}");
            run(
                &mut editor,
                json!([{"command":"redo","transaction":transaction}]),
            )
            .unwrap();
            assert_ne!(editor.slides(), before, "redo of {command}");
        }
        assert_eq!(titles(&editor), original);
    }

    #[test]
    fn a_removed_slide_undoes_to_its_place_and_the_last_slide_stays() {
        let mut editor = deck_editor();
        let receipt = run(&mut editor, json!([{"command":"remove_slide","id":0}])).unwrap();
        assert_eq!(editor.slides().len(), 1);
        let refused = run(&mut editor, json!([{"command":"remove_slide","id":1}])).unwrap_err();
        assert!(refused.contains("last slide"), "{refused}");
        run(
            &mut editor,
            json!([{"command":"undo","transaction":receipt.transaction.unwrap()}]),
        )
        .unwrap();
        assert_eq!(
            editor.slides().iter().map(|s| s.id).collect::<Vec<_>>(),
            [0, 1]
        );
    }

    #[test]
    fn a_new_slide_takes_an_unused_identity() {
        let mut editor = deck_editor();
        run(&mut editor, json!([{"command":"add_slide"}])).unwrap();
        run(&mut editor, json!([{"command":"add_slide"}])).unwrap();
        assert_eq!(
            editor.slides().iter().map(|s| s.id).collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
    }

    #[test]
    fn slide_commands_are_refused_for_a_document_that_is_not_a_deck() {
        let mut editor = Editor::open(b"# Title\n\nBody.\n", Some("a.md")).unwrap();
        let refused = run(&mut editor, json!([{"command":"add_slide"}])).unwrap_err();
        assert!(refused.contains("not a presentation"), "{refused}");
    }

    #[test]
    fn slide_edits_survive_a_save_and_reopen_and_an_old_reader_refuses_them() {
        let mut editor = deck_editor();
        run(&mut editor, json!([{"command":"move_slide","id":0,"to":1}])).unwrap();
        run(
            &mut editor,
            json!([{"command":"set_slide_title","id":1,"title":"Moved"}]),
        )
        .unwrap();
        let expected = editor.slides();
        let bytes = editor.save("deck.pptx").unwrap();
        let reopened = Editor::open(&bytes, Some("deck.adf")).unwrap();
        assert_eq!(reopened.slides(), expected);
        let adf = crate::adf::AdfDoc::open(&bytes).unwrap();
        assert_eq!(
            adf.header().version_minor,
            crate::adf::MINOR_WITH_SLIDE_STRUCTURE
        );
    }

    #[test]
    fn a_log_without_slide_edits_keeps_its_older_minor() {
        let editor = deck_editor();
        let bytes = editor.save("deck.pptx").unwrap();
        let adf = crate::adf::AdfDoc::open(&bytes).unwrap();
        assert!(adf.header().version_minor < crate::adf::MINOR_WITH_SLIDE_STRUCTURE);
    }
}
