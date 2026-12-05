// SPDX-License-Identifier: AGPL-3.0-or-later
//! The command palette: one searchable list of everything the window can do.
//!
//! The list is built from two sources and nothing else. The first is the window
//! command registry ([`ontology::CHROME_COMMANDS`]), which is what the menus
//! show. The second is the agent vocabulary ([`actions::ACTIONS`]): an action
//! with no menu item still appears here as "run it", so the palette cannot
//! offer less than an agent can ask for. An action that needs arguments a
//! palette cannot supply is listed in [`EXCLUDED`] with the reason, never
//! dropped silently. The test `every_action_is_in_the_palette_or_excluded`
//! holds that to the code in both directions.

use crate::actions::ACTIONS;
use crate::ontology::{Binding, CHROME_COMMANDS};
use crate::ribbon;

/// What choosing an entry does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Run a window command by its registry id.
    Command(&'static str),
    /// Run an agent action with no arguments, through the same path an agent
    /// uses.
    Agent(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub label: String,
    /// The key that triggers it, or empty.
    pub shortcut: &'static str,
    pub target: Target,
}

/// Agent actions the palette does not offer, each with the reason. Every
/// action that needs an argument a palette cannot supply is here, and so is any
/// action whose output is only meaningful to a program.
pub const EXCLUDED: &[(&str, &str)] = &[
    ("search_similar", "needs an embedding vector"),
    (
        "search_notebook",
        "needs a search query; use Find or Search",
    ),
    ("verify", "needs a quotation and a node"),
    (
        "execute_transaction",
        "needs a typed transaction; edit in the outline",
    ),
    ("preview_transaction", "needs a typed transaction"),
    ("preview_block_edit", "needs an operation and its text"),
    ("insert_block", "needs the text of a block; use the outline"),
    (
        "replace_block",
        "needs a block and its new text; use the outline",
    ),
    (
        "open_bytes",
        "needs file bytes; the window opens files by path",
    ),
    (
        "restore_recovery",
        "needs a checkpoint; use Restore last session",
    ),
    ("compact", "needs an output path and a retention count"),
    ("history_conflicts", "needs a transaction id"),
    (
        "get_pdf_annotations",
        "returns PDF annotation IDs and coordinates for an agent",
    ),
    ("preview_proposal", "needs a proposal id"),
    ("propose_transaction", "needs a typed transaction"),
    ("set_style", "needs a sheet scope and a look"),
    (
        "accept_proposal",
        "needs a proposal id; a reviewer accepts from the queue",
    ),
    ("reject_proposal", "needs a proposal id and a reason"),
    ("withdraw_proposal", "needs a proposal id"),
    ("acknowledge_save", "needs a save token from a browser host"),
    ("cancel_save", "needs a save token from a browser host"),
    ("prepare_save", "returns bytes for a browser host"),
    (
        "recovery_snapshot",
        "returns checkpoint bytes for a program",
    ),
    (
        "capabilities",
        "returns the full ontology for an agent to read",
    ),
];

/// Every entry the palette offers, in menu order, then the ribbon-only buttons,
/// then the agent-only actions. A planned control is never offered: it is drawn
/// disabled on the ribbon and runs nothing.
pub fn entries() -> Vec<Entry> {
    let mut entries: Vec<Entry> = CHROME_COMMANDS
        .iter()
        .filter(|command| !matches!(command.binding, Binding::Planned { .. }))
        .map(|command| Entry {
            label: command.label.to_string(),
            shortcut: command.shortcut,
            target: Target::Command(command.id),
        })
        .collect();
    for button in ribbon::runnable_buttons() {
        let known = CHROME_COMMANDS
            .iter()
            .any(|command| command.id == button.id)
            || entries
                .iter()
                .any(|entry| entry.target == Target::Command(button.id));
        if !known {
            entries.push(Entry {
                label: button.label.to_string(),
                shortcut: button.shortcut,
                target: Target::Command(button.id),
            });
        }
    }
    for action in ACTIONS {
        if bound_by_a_command(action) || EXCLUDED.iter().any(|(name, _)| name == action) {
            continue;
        }
        entries.push(Entry {
            label: humanise(action),
            shortcut: "",
            target: Target::Agent(action),
        });
    }
    entries
}

/// Whether a window command already offers this action.
fn bound_by_a_command(action: &str) -> bool {
    CHROME_COMMANDS
        .iter()
        .any(|command| matches!(command.binding, Binding::Action(name) if name == action))
}

/// `get_blocks` reads as "Get blocks".
fn humanise(action: &str) -> String {
    let spaced = action.replace('_', " ");
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => spaced,
    }
}

/// The entries whose label or id matches every word of `query`, ignoring case.
/// An empty query matches everything, in list order.
pub fn filter(query: &str) -> Vec<Entry> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    entries()
        .into_iter()
        .filter(|entry| {
            let label = entry.label.to_lowercase();
            let id = match entry.target {
                Target::Command(id) | Target::Agent(id) => id,
            };
            words
                .iter()
                .all(|word| label.contains(word) || id.contains(word))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_is_in_the_palette_or_excluded_with_a_reason() {
        let offered = entries();
        for action in ACTIONS {
            let in_palette = offered.iter().any(|entry| match entry.target {
                Target::Command(id) => CHROME_COMMANDS.iter().any(|c| {
                    c.id == id && matches!(c.binding, Binding::Action(name) if name == *action)
                }),
                Target::Agent(name) => name == *action,
            });
            let excluded = EXCLUDED
                .iter()
                .any(|(name, reason)| name == action && !reason.trim().is_empty());
            assert!(
                in_palette || excluded,
                "{action} is neither in the command palette nor on the exclusion list"
            );
        }
    }

    #[test]
    fn every_exclusion_names_a_real_action_and_is_not_also_offered() {
        for (name, reason) in EXCLUDED {
            assert!(
                ACTIONS.contains(name),
                "{name} is excluded but is not an action"
            );
            assert!(!reason.trim().is_empty());
            assert!(
                !entries().iter().any(|e| e.target == Target::Agent(name)),
                "{name} is both excluded and offered"
            );
        }
    }

    #[test]
    fn every_window_command_is_in_the_palette() {
        let offered = entries();
        for command in CHROME_COMMANDS {
            if matches!(command.binding, Binding::Planned { .. }) {
                continue;
            }
            assert!(
                offered
                    .iter()
                    .any(|e| e.target == Target::Command(command.id)),
                "{} is missing from the palette",
                command.id
            );
        }
    }

    #[test]
    fn planned_controls_are_skipped_by_the_palette() {
        let offered = entries();
        for command in CHROME_COMMANDS {
            if matches!(command.binding, Binding::Planned { .. }) {
                assert!(
                    !offered
                        .iter()
                        .any(|e| e.target == Target::Command(command.id)),
                    "planned {} is offered",
                    command.id
                );
            }
        }
        for button in ribbon::all_buttons() {
            if matches!(button.binding, Binding::Planned { .. }) {
                assert!(
                    !offered
                        .iter()
                        .any(|e| e.target == Target::Command(button.id)),
                    "planned ribbon button {} is offered",
                    button.id
                );
            }
        }
        assert!(
            filter("thesaurus").is_empty(),
            "a planned control is found by search"
        );
        assert!(filter("insert table").is_empty());
    }

    #[test]
    fn runnable_ribbon_buttons_are_offered_once_under_their_own_id() {
        let offered = entries();
        for button in ribbon::runnable_buttons() {
            let count = offered
                .iter()
                .filter(|e| e.target == Target::Command(button.id))
                .count();
            assert_eq!(count, 1, "{} is offered {count} times", button.id);
        }
    }

    #[test]
    fn the_palette_finds_commands_by_every_word_ignoring_case() {
        let found: Vec<String> = filter("SAVE AS").into_iter().map(|e| e.label).collect();
        assert!(found.iter().any(|label| label == "Save As..."), "{found:?}");
        assert!(filter("zzz-no-such-command").is_empty());
        assert_eq!(filter("").len(), entries().len());
    }

    #[test]
    fn agent_only_actions_are_labelled_readably() {
        assert_eq!(humanise("get_blocks"), "Get blocks");
    }
}
