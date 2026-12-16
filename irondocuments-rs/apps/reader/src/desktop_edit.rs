// SPDX-License-Identifier: AGPL-3.0-or-later
//! Text entry for the desktop shell. A draft becomes one shared transaction.
use super::{Activity, App, BODY_TEXT, Msg, Session};
use dewey::prelude::*;
use irondocuments::adf::oplog::OpId;
use irondocuments::command::{self, Command, Revision};
use irondocuments::doc::{Block, Inline, Run};
use irondocuments::sheet::{Cell, Value};
use irondocuments::sheet_edit::Axis;

#[derive(Clone)]
enum Target {
    Block {
        section: u32,
        node: Option<OpId>,
        after: Option<OpId>,
        block: Block,
    },
    /// A promoted list item or table cell edited in place by node id.
    Child {
        node: OpId,
        kind: irondocuments::adf::oplog::ChildKind,
        block: Block,
    },
    Cell {
        sheet: usize,
        cell: Cell,
    },
    Calculator {
        sheet: usize,
        row: u32,
        column: u32,
    },
    WorkbookCommands,
    /// First line: the text to find. Second line: its replacement.
    /// Every match, or only the first at or after the block `from`.
    FindReplace {
        one: bool,
        from: Option<irondocuments::adf::oplog::OpId>,
    },
    /// The new name of the worksheet at this index.
    RenameSheet(usize),
    /// Set the height of `count` rows, or the width of columns, from `at`.
    Resize {
        sheet: usize,
        axis: Axis,
        at: u32,
        count: u32,
    },
    /// Show a hidden worksheet, named in the field.
    Unhide,
    /// The title of the slide with this id.
    SlideTitle(u32),
    NoteTask(u32),
    PdfNote {
        id: Option<OpId>,
        page: usize,
        anchor: [f64; 2],
    },
    NoteTitle {
        id: u32,
        section: bool,
    },
    /// The speaker notes of the slide with this id, one paragraph per line.
    SlideNotes(u32),
    /// The words of a text box, one paragraph per line.
    FrameText(OpId, irondocuments::doc::Frame),
    /// A frame's position and size, typed as four numbers.
    FrameGeometry(OpId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct InlineTarget {
    pub section: u32,
    pub block: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct InlineCaret {
    pub offset: usize,
    pub prefer_earlier: bool,
    pub buffered: bool,
}

#[derive(Clone)]
pub(super) struct Draft {
    target: Target,
    pub inline: Option<InlineTarget>,
    typing_group: Option<String>,
    pub live_error: bool,
    revision: Option<Revision>,
    original: String,
    text: String,
    start: usize,
    cursor: usize,
    prefer_earlier: bool,
    pub line_column: Option<f32>,
}

impl Draft {
    fn new(target: Target, revision: Option<Revision>, original: String) -> Self {
        Self {
            target,
            inline: None,
            typing_group: None,
            live_error: false,
            revision,
            cursor: original.len(),
            start: 0,
            prefer_earlier: false,
            line_column: None,
            text: original.clone(),
            original,
        }
    }

    fn label(&self) -> String {
        match &self.target {
            Target::Block {
                block: Block::Code { .. },
                ..
            } => "Edit source".into(),
            Target::Block { node: Some(_), .. } => "Edit text".into(),
            Target::Block { .. } => "Add paragraph".into(),
            Target::Child {
                kind: irondocuments::adf::oplog::ChildKind::ListItem,
                ..
            } => "Edit list item".into(),
            Target::Child {
                kind: irondocuments::adf::oplog::ChildKind::TableCell,
                ..
            } => "Edit table cell".into(),
            Target::Child {
                kind: irondocuments::adf::oplog::ChildKind::TableRow,
                ..
            } => "Edit table row".into(),
            Target::Cell { cell, .. } => format!("Edit {}", cell.reference()),
            Target::Calculator { .. } => "Formula calculator".into(),
            Target::WorkbookCommands => "Workbook commands (JSON)".into(),
            Target::FindReplace { .. } => "Find and replace".into(),
            Target::RenameSheet(_) => "Rename sheet".into(),
            Target::Resize {
                axis: Axis::Row, ..
            } => "Row height".into(),
            Target::Resize {
                axis: Axis::Column, ..
            } => "Column width".into(),
            Target::Unhide => "Unhide sheet".into(),
            Target::SlideTitle(_) => "Slide title".into(),
            Target::NoteTask(_) => "New task".into(),
            Target::PdfNote { .. } => "PDF note".into(),
            Target::NoteTitle { section: true, .. } => "Notebook section title".into(),
            Target::NoteTitle { .. } => "Note page title".into(),
            Target::SlideNotes(_) => "Speaker notes".into(),
            Target::FrameText(..) => "Text box".into(),
            Target::FrameGeometry(_) => "Left, top, width, height (points)".into(),
        }
    }

    pub(super) fn changed(&self) -> bool {
        self.text != self.original
    }

    pub(super) fn inline_text(&self) -> &str {
        &self.text
    }

    pub(super) fn buffered_caret(&self) -> (usize, InlineCaret) {
        (
            self.start,
            InlineCaret {
                offset: self.cursor,
                prefer_earlier: self.prefer_earlier,
                buffered: true,
            },
        )
    }

    pub(super) fn base_caret(&self) -> (usize, InlineCaret) {
        if !self.changed() {
            let (anchor, mut caret) = self.buffered_caret();
            caret.buffered = false;
            return (anchor, caret);
        }
        let (from, to) = changed_span(&self.text, &self.original);
        (
            map_offset(self.start, &from, &to),
            InlineCaret {
                offset: map_offset(self.cursor, &from, &to),
                prefer_earlier: self.prefer_earlier,
                buffered: false,
            },
        )
    }

    pub(super) fn move_inline_caret(&mut self, caret: InlineCaret) {
        let offset = if caret.buffered || !self.changed() {
            caret.offset
        } else {
            let (from, to) = changed_span(&self.original, &self.text);
            map_offset(caret.offset, &from, &to)
        };
        self.move_caret(offset);
        self.prefer_earlier = caret.prefer_earlier;
    }

    pub(super) fn rebase_inline(&mut self, session: &Session, submitted: &Draft) -> bool {
        let Target::Block { section, node, .. } = &submitted.target else {
            return false;
        };
        let (index, id, block) = if let Some(id) = node {
            // A replacement keeps the same node and position. Only an
            // insertion needs to discover a newly allocated node.
            let Some(index) = submitted.inline.and_then(|target| target.block) else {
                return false;
            };
            let Some(block) = submitted.edited_block() else {
                return false;
            };
            (index, *id, block)
        } else {
            let Some(mut blocks) = session.editable_blocks(*section) else {
                return false;
            };
            let Some((id, block)) = blocks.pop() else {
                return false;
            };
            (blocks.len(), id, block)
        };
        self.inline = Some(InlineTarget {
            section: *section,
            block: Some(index),
        });
        self.target = Target::Block {
            section: *section,
            node: Some(id),
            after: None,
            block,
        };
        self.original.clone_from(&submitted.text);
        self.revision = command::revision(session.log());
        true
    }

    pub(super) fn move_caret(&mut self, offset: usize) {
        self.line_column = None;
        if self.text.is_char_boundary(offset) {
            self.start = offset;
            self.cursor = offset;
            self.prefer_earlier = false;
        }
    }

    pub(super) fn insert(&mut self, text: &str) {
        self.line_column = None;
        self.live_error = false;
        let start = self.start.min(self.cursor);
        self.text
            .replace_range(start..self.start.max(self.cursor), text);
        self.cursor = start + text.len();
        self.start = self.cursor;
        self.prefer_earlier = !text.is_empty();
    }

    pub(super) fn key(&mut self, key: KeyCode) {
        self.line_column = None;
        let left = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
        let right = self.cursor
            + self.text[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
        match key {
            KeyCode::Char('a') => {
                self.start = 0;
                self.cursor = self.text.len();
                return;
            }
            KeyCode::Backspace | KeyCode::Delete => {
                if self.start == self.cursor {
                    self.start = if key == KeyCode::Backspace {
                        left
                    } else {
                        right
                    };
                }
                self.insert("");
            }
            KeyCode::Left => {
                self.prefer_earlier = false;
                self.cursor = if self.start == self.cursor {
                    left
                } else {
                    self.start.min(self.cursor)
                }
            }
            KeyCode::Right => {
                self.prefer_earlier = true;
                self.cursor = if self.start == self.cursor {
                    right
                } else {
                    self.start.max(self.cursor)
                }
            }
            KeyCode::Home => self.cursor = self.line_start(),
            KeyCode::End => self.cursor = self.line_end(),
            KeyCode::Up if !self.single_line() => self.cursor = self.vertical_cursor(false),
            KeyCode::Down if !self.single_line() => self.cursor = self.vertical_cursor(true),
            KeyCode::Enter if !self.single_line() => self.insert("\n"),
            _ => return,
        }
        self.start = self.cursor;
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor]
            .rfind('\n')
            .map_or(0, |line| line + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |line| self.cursor + line)
    }

    fn vertical_cursor(&self, down: bool) -> usize {
        let start = self.line_start();
        let end = self.line_end();
        let column = self.text[start..self.cursor].chars().count();
        let (target_start, target_end) = if down {
            if end == self.text.len() {
                return self.cursor;
            }
            let next = end + 1;
            (
                next,
                self.text[next..]
                    .find('\n')
                    .map_or(self.text.len(), |line| next + line),
            )
        } else {
            if start == 0 {
                return self.cursor;
            }
            let previous_end = start - 1;
            (
                self.text[..previous_end]
                    .rfind('\n')
                    .map_or(0, |line| line + 1),
                previous_end,
            )
        };
        self.text[target_start..target_end]
            .char_indices()
            .nth(column)
            .map_or(target_end, |(offset, _)| target_start + offset)
    }

    pub(super) fn edited_block(&self) -> Option<Block> {
        let mut block = match &self.target {
            Target::Block { block, .. } => block.clone(),
            Target::Child { block, .. } => {
                let mut block = block.clone();
                let blocks = match &mut block {
                    Block::List(list) if list.items.len() == 1 => &mut list.items[0].blocks,
                    Block::Table(table)
                        if table.rows.len() == 1 && table.rows[0].cells.len() == 1 =>
                    {
                        &mut table.rows[0].cells[0].blocks
                    }
                    _ => return None,
                };
                if blocks.is_empty() {
                    blocks.push(Block::paragraph(&self.text));
                } else if blocks.len() == 1 {
                    match &mut blocks[0] {
                        Block::Code { text, .. } => text.clone_from(&self.text),
                        Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
                            replace_runs(content, &self.original, &self.text);
                        }
                        _ => return None,
                    }
                } else {
                    return None;
                }
                return Some(block);
            }
            _ => return None,
        };
        match &mut block {
            Block::Code { text, .. } => text.clone_from(&self.text),
            Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
                replace_runs(content, &self.original, &self.text);
            }
            _ => return None,
        }
        Some(block)
    }

    fn command(&self) -> Option<Command> {
        if self.text == self.original {
            return None;
        }
        match &self.target {
            Target::Block {
                section,
                node,
                after,
                ..
            } => {
                let block = self.edited_block()?;
                Some(match node {
                    Some(target) => Command::ReplaceBlock {
                        target: *target,
                        block,
                    },
                    None => Command::InsertBlock {
                        after: *after,
                        block,
                        section: Some(*section),
                    },
                })
            }
            Target::Child { node, .. } => {
                let block = self.edited_block()?;
                Some(Command::ReplaceBlock {
                    target: *node,
                    block,
                })
            }
            Target::Cell { sheet, cell } => {
                let sheet = *sheet as u32;
                if self.text.is_empty() {
                    return Some(Command::ClearCell {
                        sheet,
                        row: cell.row,
                        column: cell.column,
                    });
                }
                let mut cell = cell.clone();
                cell.formula = None;
                cell.value = if let Some(formula) = self.text.strip_prefix('=') {
                    cell.formula = Some(formula.to_owned());
                    Value::Empty
                } else if let Some(literal) = self.text.strip_prefix('\'') {
                    Value::Text(literal.to_owned())
                } else if self.text.eq_ignore_ascii_case("true") {
                    Value::Bool(true)
                } else if self.text.eq_ignore_ascii_case("false") {
                    Value::Bool(false)
                } else if let Ok(number) = self.text.parse::<f64>()
                    && number.is_finite()
                {
                    Value::Number(number)
                } else {
                    Value::Text(self.text.clone())
                };
                Some(Command::SetCell { sheet, cell })
            }
            Target::Calculator { .. }
            | Target::WorkbookCommands
            | Target::FindReplace { .. }
            | Target::SlideTitle(_)
            | Target::NoteTask(_)
            | Target::PdfNote { .. }
            | Target::NoteTitle { .. }
            | Target::SlideNotes(_)
            | Target::RenameSheet(_)
            | Target::Resize { .. }
            | Target::FrameText(..)
            | Target::FrameGeometry(_)
            | Target::Unhide => None,
        }
    }

    fn single_line(&self) -> bool {
        matches!(
            self.target,
            Target::Cell { .. }
                | Target::Calculator { .. }
                | Target::SlideTitle(_)
                | Target::NoteTask(_)
                | Target::NoteTitle { .. }
                | Target::Resize { .. }
                | Target::Unhide
                | Target::FrameGeometry(_)
        )
    }

    fn activity(&self) -> Activity {
        if matches!(self.target, Target::Calculator { .. }) {
            Activity::Read
        } else {
            Activity::Edit
        }
    }

    pub(super) fn execute(&self, session: &mut Session) -> std::result::Result<String, String> {
        if !command::revision_matches(session.log(), self.revision) {
            return Err(
                "The document changed during editing. Cancel and reopen the editor to retry."
                    .into(),
            );
        }
        let (mut commands, label, recalculate) = match &self.target {
            Target::Calculator { sheet, row, column } => {
                let book = session.workbook().ok_or("Open a workbook first.")?;
                let answer = irondocuments::calc::evaluate(book, *sheet, *row, *column, &self.text)
                    .map_err(|error| format!("Formula error: {error}"))?;
                return Ok(format!("Result: {}", answer.to_text()));
            }
            Target::FindReplace { one, from } => {
                let (find, replace) = self.text.split_once('\n').unwrap_or((&self.text, ""));
                let (find, replace) = (find.trim_end_matches('\r'), replace.trim_end_matches('\r'));
                if find.is_empty() {
                    return Err("Type the text to find on the first line.".into());
                }
                let mut plan =
                    crate::actions::find_replace_plan(session, find, replace, true, None);
                if *one && plan.matches > 0 {
                    // The first match from the selected block on, wrapping to the top.
                    let before =
                        from.map_or(0, |id| crate::actions::matches_before(session, id, find));
                    let nth = if before < plan.matches { before + 1 } else { 1 };
                    plan =
                        crate::actions::find_replace_plan(session, find, replace, true, Some(nth));
                    plan.matches = plan.commands.len();
                }
                if plan.commands.is_empty() {
                    return Ok(format!("No matches for \"{find}\"."));
                }
                let skipped = match plan.skipped {
                    0 => String::new(),
                    n => format!(" {n} split across styles, left alone."),
                };
                let label = format!(
                    "Replaced {} match(es) in {} block(s).{skipped}",
                    plan.matches,
                    plan.commands.len()
                );
                (plan.commands, label, false)
            }
            Target::RenameSheet(sheet) => {
                let name = self.text.trim().to_owned();
                if name.is_empty() {
                    return Err("Type a name for the sheet.".into());
                }
                let label = format!("Renamed the sheet to {name}.");
                (
                    vec![Command::RenameSheet {
                        sheet: *sheet as u32,
                        name,
                        restore: None,
                    }],
                    label,
                    false,
                )
            }
            Target::Resize {
                sheet,
                axis,
                at,
                count,
            } => {
                let typed = self.text.trim();
                let size = if typed.is_empty() {
                    0.0
                } else {
                    typed
                        .parse::<f64>()
                        .map_err(|_| "Type a number, or nothing for the default.")?
                };
                let what = if *axis == Axis::Row {
                    "Row height"
                } else {
                    "Column width"
                };
                let label = if size == 0.0 {
                    format!("{what} returned to the default.")
                } else {
                    format!("{what} set to {size}.")
                };
                let sizes = vec![size; *count as usize];
                (
                    vec![Command::Resize {
                        sheet: *sheet as u32,
                        axis: *axis,
                        at: *at,
                        sizes,
                    }],
                    label,
                    false,
                )
            }
            Target::Unhide => {
                let name = self.text.trim();
                let sheet = session
                    .workbook()
                    .and_then(|book| {
                        book.sheets
                            .iter()
                            .position(|s| s.hidden && s.name.eq_ignore_ascii_case(name))
                    })
                    .ok_or_else(|| format!("No hidden sheet is called {name}."))?;
                (
                    vec![Command::SetSheetHidden {
                        sheet: sheet as u32,
                        hidden: false,
                    }],
                    format!("Sheet {name} is shown."),
                    false,
                )
            }
            Target::NoteTask(page) => {
                let text = self.text.trim();
                if text.is_empty() {
                    return Err("Enter the task text.".into());
                }
                let blocks = session
                    .editable_blocks(*page)
                    .ok_or("That note page is no longer open.")?;
                let block = irondocuments::notebook::task_block(text, false);
                (
                    vec![Command::InsertBlock {
                        section: Some(*page),
                        after: blocks.last().map(|(id, _)| *id),
                        block,
                    }],
                    "Task added.".into(),
                    false,
                )
            }
            Target::NoteTitle { id, section } => {
                use irondocuments::notebook::NotebookEdit;
                let title = self.text.trim().to_owned();
                let edit = if *section {
                    NotebookEdit::RenameSection { id: *id, title }
                } else {
                    NotebookEdit::RenamePage { id: *id, title }
                };
                (
                    vec![Command::EditNotebook { edit }],
                    "Title saved.".into(),
                    false,
                )
            }
            Target::SlideTitle(id) => {
                let title = self.text.trim().to_owned();
                let label = if title.is_empty() {
                    "Cleared the slide title.".to_owned()
                } else {
                    format!("Slide title set to {title}.")
                };
                (
                    vec![Command::SetSlideTitle {
                        id: *id,
                        title: (!title.is_empty()).then_some(title),
                    }],
                    label,
                    false,
                )
            }
            Target::FrameText(target, frame) => {
                let blocks = self
                    .text
                    .trim_end()
                    .split('\n')
                    .map(Block::paragraph)
                    .collect();
                let block = Block::Frame(irondocuments::doc::Frame {
                    blocks,
                    ..frame.clone()
                });
                (
                    vec![Command::ReplaceBlock {
                        target: *target,
                        block,
                    }],
                    "Text box updated. Undo reverts it.".to_owned(),
                    false,
                )
            }
            Target::FrameGeometry(target) => {
                let numbers: Vec<f64> = self
                    .text
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|part| !part.is_empty())
                    .map(str::parse)
                    .collect::<std::result::Result<Vec<f64>, _>>()
                    .map_err(|_| "Type four numbers: left, top, width, height.")?;
                let [x, y, width, height] = numbers[..] else {
                    return Err("Type four numbers: left, top, width, height.".into());
                };
                (
                    vec![Command::PlaceFrame {
                        target: *target,
                        x,
                        y,
                        width,
                        height,
                        z: None,
                    }],
                    "Frame placed. Undo reverts it.".to_owned(),
                    false,
                )
            }
            Target::SlideNotes(id) => (
                vec![Command::SetSlideNotes {
                    id: *id,
                    notes: self.text.trim_end().to_owned(),
                }],
                "Speaker notes saved. Undo reverts them.".to_owned(),
                false,
            ),
            Target::PdfNote { id, page, anchor } => (
                vec![Command::SetPdfAnnotation {
                    id: *id,
                    annotation: irondocuments::pdf_overlay::Annotation::Note {
                        page: *page,
                        anchor: *anchor,
                        text: self.text.trim().to_owned(),
                    },
                }],
                "PDF note saved in the overlay.".to_owned(),
                false,
            ),
            Target::WorkbookCommands => {
                let commands: Vec<Command> = serde_json::from_str(&self.text)
                    .map_err(|error| format!("Command JSON: {error}"))?;
                if commands.is_empty() {
                    return Err("Enter at least one workbook command.".into());
                }
                if session.workbook().is_none() {
                    return Err("Open a workbook first.".into());
                }
                let label = format!("Ran {} workbook command(s).", commands.len());
                (commands, label, true)
            }
            Target::Block { .. } => {
                let Some(command) = self.command() else {
                    return Ok("No changes.".into());
                };
                (vec![command], "Text updated.".into(), false)
            }
            Target::Child { kind, .. } => {
                let Some(command) = self.command() else {
                    return Ok("No changes.".into());
                };
                let label = match kind {
                    irondocuments::adf::oplog::ChildKind::ListItem => "List item updated.",
                    irondocuments::adf::oplog::ChildKind::TableCell => "Table cell updated.",
                    irondocuments::adf::oplog::ChildKind::TableRow => "Table row updated.",
                };
                (vec![command], label.into(), false)
            }
            Target::Cell { cell, .. } => {
                let Some(command) = self.command() else {
                    return Ok("No changes.".into());
                };
                (
                    vec![command],
                    format!("{} updated.", cell.reference()),
                    true,
                )
            }
        };
        if recalculate
            && !matches!(
                commands.last(),
                Some(Command::Recalculate | Command::Undo { .. } | Command::Redo { .. })
            )
        {
            commands.push(Command::Recalculate);
        }
        let coalesce = self
            .typing_group
            .as_ref()
            .filter(|_| matches!(commands.as_slice(), [Command::ReplaceBlock { .. }]))
            .map(|group| command::Coalesce {
                group: group.clone(),
                window_ms: None,
            });
        session
            .apply_commands_grouped(irondoc_reader::session::person(), commands, coalesce)
            .map_err(|refusal| refusal.because)?;
        Ok(label)
    }
}

fn changed_span(before: &str, after: &str) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
    let prefix: usize = before
        .chars()
        .zip(after.chars())
        .take_while(|(a, b)| a == b)
        .map(|(ch, _)| ch.len_utf8())
        .sum();
    let suffix: usize = before[prefix..]
        .chars()
        .rev()
        .zip(after[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(ch, _)| ch.len_utf8())
        .sum();
    (prefix..before.len() - suffix, prefix..after.len() - suffix)
}

fn map_offset(offset: usize, from: &std::ops::Range<usize>, to: &std::ops::Range<usize>) -> usize {
    if offset <= from.start {
        offset
    } else if offset >= from.end {
        to.end + (offset - from.end)
    } else {
        to.start
    }
}

fn editable_text(block: &Block) -> Option<String> {
    match block {
        Block::Code { text, .. } => Some(text.clone()),
        Block::Paragraph { content, .. } | Block::Heading { content, .. } => content
            .iter()
            .map(|inline| match inline {
                Inline::Run(run) if !run.style.hidden => Some(run.text.as_str()),
                _ => None,
            })
            .collect::<Option<String>>(),
        _ => None,
    }
}

fn editable_child_text(block: &Block) -> Option<String> {
    let blocks = match block {
        Block::List(list) if list.items.len() == 1 => &list.items[0].blocks,
        Block::Table(table) if table.rows.len() == 1 && table.rows[0].cells.len() == 1 => {
            &table.rows[0].cells[0].blocks
        }
        _ => return None,
    };
    match blocks.as_slice() {
        [] => Some(String::new()),
        [single] => editable_text(single),
        _ => None,
    }
}

pub(super) struct EditorRow {
    pub area: Rect,
    pub points: Vec<(f32, usize)>,
}

impl EditorRow {
    pub(super) fn caret(&self, position: Position) -> Option<usize> {
        if !self.area.contains(position) {
            return None;
        }
        self.points
            .iter()
            .min_by(|(a, _), (b, _)| (a - position.x).abs().total_cmp(&(b - position.x).abs()))
            .map(|(_, offset)| *offset)
    }
}

/// Preserve the styles outside the changed span and use the insertion point's
/// run style for the new text.
fn replace_runs(content: &mut Vec<Inline>, before: &str, after: &str) {
    if let [Inline::Run(run)] = content.as_mut_slice() {
        run.text = after.to_owned();
        return;
    }
    if content.is_empty() {
        *content = vec![Inline::Run(Run::plain(after))];
        return;
    }
    let (removed, added) = changed_span(before, after);
    let prefix = removed.start;
    let before_end = removed.end;
    let insert = &after[added];

    let mut output = Vec::new();
    let mut offset = 0;
    let mut inserted = false;
    for inline in content.iter() {
        let Inline::Run(run) = inline else {
            unreachable!("only editable runs reach this function");
        };
        let end = offset + run.text.len();
        let kept = prefix.saturating_sub(offset).min(run.text.len());
        if kept > 0 {
            output.push(Inline::Run(Run::styled(
                &run.text[..kept],
                run.style.clone(),
            )));
        }
        if !inserted && (offset..=end).contains(&prefix) {
            if !insert.is_empty() {
                output.push(Inline::Run(Run::styled(insert, run.style.clone())));
            }
            inserted = true;
        }
        if end > before_end {
            let from = before_end.saturating_sub(offset);
            output.push(Inline::Run(Run::styled(
                &run.text[from..],
                run.style.clone(),
            )));
        }
        offset = end;
    }
    *content = output;
}

fn cell_input(cell: &Cell) -> String {
    if let Some(formula) = &cell.formula {
        return format!("={}", formula.trim_start_matches('='));
    }
    match &cell.value {
        Value::Text(text)
            if text.starts_with(['=', '\''])
                || text.eq_ignore_ascii_case("true")
                || text.eq_ignore_ascii_case("false")
                || text.parse::<f64>().is_ok_and(f64::is_finite) =>
        {
            format!("'{text}")
        }
        value => value.to_exact_text(),
    }
}

impl App {
    pub(super) fn begin_block_edit(&mut self, insert: bool) {
        let Some(session) = self.session() else {
            return;
        };
        if session.is_pdf() {
            self.status = "PDF pages are read-only.".into();
            return;
        }
        let section = self.prose_section();
        let Some(blocks) = session.editable_blocks(section) else {
            self.status = "This section has no editable text blocks.".into();
            return;
        };
        let (target, text) = if insert {
            let block = Block::Paragraph {
                content: Vec::new(),
                align: Default::default(),
                indent: 0.0,
            };
            let after = self
                .selected_owning_block()
                .map(|(id, _)| id)
                .or_else(|| blocks.last().map(|(id, _)| *id));
            (
                Target::Block {
                    section,
                    node: None,
                    after,
                    block,
                },
                String::new(),
            )
        } else if let Some((id, place, block)) = self.selected_child() {
            let Some(text) = editable_child_text(&block) else {
                self.status = "This item contains mixed formatting or multiple blocks.".into();
                return;
            };
            (
                Target::Child {
                    node: id,
                    kind: place.kind,
                    block,
                },
                text,
            )
        } else if let Some((id, block)) = self.selected_block() {
            let Some(text) = editable_text(&block) else {
                self.status = "This block contains mixed formatting or embedded content. You can add a paragraph beside it.".into();
                return;
            };
            (
                Target::Block {
                    section,
                    node: Some(id),
                    after: None,
                    block,
                },
                text,
            )
        } else {
            self.status = if self.selected_node().is_some() {
                "Edit text: the selected block is gone.".into()
            } else {
                "Select a text block in the outline.".into()
            };
            return;
        };
        self.draft = Some(Draft::new(target, command::revision(session.log()), text));
    }

    pub(super) fn begin_source_edit(&mut self) {
        if self
            .session()
            .and_then(Session::typesetting_source)
            .is_none()
        {
            self.status = "Open a Typst or LaTeX source document first.".into();
            return;
        }
        self.begin_inline_edit(InlineTarget {
            section: 0,
            block: Some(0),
        });
    }

    pub(super) fn begin_inline_edit(&mut self, target: InlineTarget) {
        self.begin_inline_edit_at(target, None);
    }

    pub(super) fn begin_inline_edit_at(
        &mut self,
        target: InlineTarget,
        caret: Option<InlineCaret>,
    ) {
        if self.session().is_none_or(Session::is_pdf) {
            return;
        }
        let selected = target
            .block
            .and_then(|index| self.block_id_at(target.section, index));
        if let Some(tab) = self.tabs.active_mut() {
            tab.prose_section = target.section;
            tab.selected = selected;
        }
        self.begin_block_edit(target.block.is_none());
        if let Some(draft) = &mut self.draft {
            draft.inline = Some(target);
            draft.typing_group = Some(crate::RecoveryStore::new_id());
            if let Some(caret) = caret {
                draft.move_inline_caret(caret);
            } else {
                draft.move_caret(draft.text.len());
            }
            self.pane = crate::Pane::Page;
            self.caret_blink_started = std::time::Instant::now();
        }
    }

    pub(super) fn begin_cell_edit(&mut self, typed: Option<&str>) {
        let Some((sheet, row, column)) = self.active_cell() else {
            return;
        };
        let Some(session) = self.session() else {
            return;
        };
        let Some(book) = session.workbook() else {
            return;
        };
        let cell = book.sheets[sheet]
            .cell(row, column)
            .cloned()
            .unwrap_or_else(|| Cell::new(row, column, Value::Empty));
        let original = cell_input(&cell);
        let mut draft = Draft::new(
            Target::Cell { sheet, cell },
            command::revision(session.log()),
            original,
        );
        if let Some(text) = typed {
            draft.insert(text);
        }
        self.draft = Some(draft);
    }

    pub(super) fn begin_calculator(&mut self) {
        let Some((sheet, row, column)) = self.active_cell() else {
            self.status = "Open a visible worksheet first.".into();
            return;
        };
        let Some(session) = self.session() else {
            return;
        };
        self.draft = Some(Draft::new(
            Target::Calculator { sheet, row, column },
            command::revision(session.log()),
            "=SUM(2, 3) * 4".into(),
        ));
    }

    pub(super) fn begin_rename_sheet(&mut self) {
        let Some((sheet, _, _)) = self.active_cell() else {
            self.status = "Open a visible worksheet first.".into();
            return;
        };
        let Some(session) = self.session() else {
            return;
        };
        let name = session
            .workbook()
            .and_then(|book| book.sheets.get(sheet))
            .map(|sheet| sheet.name.clone())
            .unwrap_or_default();
        self.draft = Some(Draft::new(
            Target::RenameSheet(sheet),
            command::revision(session.log()),
            name,
        ));
    }

    /// Ask for the height of the selected rows, or the width of the columns.
    pub(super) fn begin_resize(&mut self, axis: Axis) {
        let Some((sheet, range)) = self.selection_range() else {
            self.status = "Open a visible worksheet first.".into();
            return;
        };
        let Some(session) = self.session() else {
            return;
        };
        let Some(book) = session.workbook() else {
            return;
        };
        let (at, last, sizes) = match axis {
            Axis::Row => (
                range.first_row,
                range.last_row,
                &book.sheets[sheet].row_heights,
            ),
            Axis::Column => (
                range.first_column,
                range.last_column,
                &book.sheets[sheet].column_widths,
            ),
        };
        let current = sizes
            .get(at as usize)
            .filter(|size| **size > 0.0)
            .map_or_else(String::new, |size| size.to_string());
        let target = Target::Resize {
            sheet,
            axis,
            at,
            count: last - at + 1,
        };
        self.draft = Some(Draft::new(
            target,
            command::revision(session.log()),
            current,
        ));
    }

    pub(super) fn begin_unhide(&mut self) {
        let hidden = self
            .session()
            .and_then(|session| session.workbook())
            .and_then(|book| book.sheets.iter().find(|sheet| sheet.hidden))
            .map(|sheet| sheet.name.clone());
        let Some(name) = hidden else {
            self.status = "No sheet is hidden.".into();
            return;
        };
        let Some(session) = self.session() else {
            return;
        };
        self.draft = Some(Draft::new(
            Target::Unhide,
            command::revision(session.log()),
            name,
        ));
    }

    /// Edit the words of the picked text box, one paragraph per line.
    pub(super) fn begin_frame_edit(&mut self) {
        let Some((id, frame)) = self.picked_frame() else {
            self.status = "Pick a text box first.".into();
            return;
        };
        // Lines cannot carry styles, lists or pictures, so a box with any of
        // those is left alone rather than flattened.
        let Some(text) = super::desktop_frames::plain_lines(&frame) else {
            self.status = "This box has formatting that editing here would lose.".into();
            return;
        };
        let Some(session) = self.session() else {
            return;
        };
        let revision = command::revision(session.log());
        self.draft = Some(Draft::new(Target::FrameText(id, frame), revision, text));
    }

    /// Type the picked frame's position and size.
    pub(super) fn begin_frame_geometry(&mut self) {
        let Some((id, frame)) = self.picked_frame() else {
            self.status = "Pick a frame first.".into();
            return;
        };
        let Some(session) = self.session() else {
            return;
        };
        let text = format!("{} {} {} {}", frame.x, frame.y, frame.width, frame.height);
        let revision = command::revision(session.log());
        self.draft = Some(Draft::new(Target::FrameGeometry(id), revision, text));
    }

    /// Start editing the title or the speaker notes of the slide on screen.
    pub(super) fn begin_slide_edit(&mut self, notes: bool) {
        let Some(session) = self.session() else {
            return;
        };
        let slides = session.slides();
        let Some(slide) = slides.get(session.page().saturating_sub(1)) else {
            self.status = "Open a slide deck first.".into();
            return;
        };
        let (target, text) = if notes {
            (Target::SlideNotes(slide.id), slide.notes.clone())
        } else {
            (
                Target::SlideTitle(slide.id),
                slide.title.clone().unwrap_or_default(),
            )
        };
        let revision = command::revision(session.log());
        self.draft = Some(Draft::new(target, revision, text));
    }

    pub(super) fn begin_pdf_note(
        &mut self,
        id: Option<OpId>,
        page: usize,
        anchor: [f64; 2],
        text: String,
    ) {
        let Some(session) = self
            .session()
            .filter(|session| session.is_pdf() && session.page() == page)
        else {
            return;
        };
        self.draft = Some(Draft::new(
            Target::PdfNote { id, page, anchor },
            command::revision(session.log()),
            text,
        ));
    }

    pub(super) fn begin_note_task(&mut self) {
        let Some(session) = self.session() else {
            return;
        };
        let page = self.prose_section();
        if !session.is_notebook() || session.editable_blocks(page).is_none() {
            self.status = "Open a note page first.".into();
            return;
        }
        self.draft = Some(Draft::new(
            Target::NoteTask(page),
            command::revision(session.log()),
            String::new(),
        ));
    }

    pub(super) fn begin_note_title(&mut self, id: u32, section: bool) {
        let Some(session) = self.session() else {
            return;
        };
        let Some(notebook) = session.notebook() else {
            return;
        };
        let title = if section {
            notebook
                .sections
                .iter()
                .find(|entry| entry.id == id)
                .map(|entry| &entry.title)
        } else {
            notebook
                .pages()
                .find(|entry| entry.id == id)
                .map(|entry| &entry.title)
        };
        if let Some(title) = title {
            self.draft = Some(Draft::new(
                Target::NoteTitle { id, section },
                command::revision(session.log()),
                title.clone(),
            ));
        }
    }

    pub(super) fn begin_find_replace(&mut self) {
        let Some(session) = self.session() else {
            self.status = "Open a document first.".into();
            return;
        };
        self.draft = Some(Draft::new(
            Target::FindReplace {
                one: false,
                from: None,
            },
            command::revision(session.log()),
            String::new(),
        ));
    }

    pub(super) fn begin_workbook_commands(&mut self) {
        if self.active_cell().is_none() {
            self.status = "Open a visible worksheet first.".into();
            return;
        }
        let Some(session) = self.session() else {
            return;
        };
        let example = serde_json::json!([{ "command": "recalculate" }]);
        self.draft = Some(Draft::new(
            Target::WorkbookCommands,
            command::revision(session.log()),
            serde_json::to_string_pretty(&example).expect("the example contains only JSON values"),
        ));
    }

    pub(super) fn paste_draft(&mut self) {
        let Some(draft) = &mut self.draft else { return };
        match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text()) {
            Ok(text) if draft.single_line() => draft.insert(&text.replace(['\r', '\n'], " ")),
            Ok(text) => draft.insert(&text.replace("\r\n", "\n")),
            Err(error) => self.status = format!("Could not paste text: {error}"),
        }
    }

    /// Commit the find and replace dialog for one match, from the selection on.
    pub(super) fn replace_one(&mut self) {
        let from = self.selected_owning_block().map(|(id, _)| id);
        if let Some(draft) = &mut self.draft
            && matches!(draft.target, Target::FindReplace { .. })
        {
            draft.target = Target::FindReplace { one: true, from };
            self.commit_draft();
        }
    }

    pub(super) fn commit_draft(&mut self) {
        let Some(draft) = self.draft.take() else {
            return;
        };
        let Some(index) = self.tabs.active_index() else {
            return;
        };
        if self.backend.is_some() {
            let activity = draft.activity();
            self.submit_tab(index, activity, Some(draft), |session, draft| {
                draft.expect("a draft was submitted").execute(session)
            });
            return;
        }
        let Some(session) = self.session_mut() else {
            return;
        };
        self.status = match draft.execute(session) {
            Ok(message) => message,
            Err(error) => {
                self.draft = Some(draft);
                error
            }
        };
    }

    /// Enter and Tab apply the cell being typed and move, Shift reversing them.
    pub(super) fn cell_commit_key(&self, key: KeyCode, shift: bool) -> Option<Msg> {
        if !matches!(self.draft.as_ref()?.target, Target::Cell { .. }) {
            return None;
        }
        let step = if shift { -1 } else { 1 };
        match key {
            KeyCode::Enter => Some(Msg::CommitCell(step, 0)),
            KeyCode::Tab => Some(Msg::CommitCell(0, step)),
            KeyCode::BackTab => Some(Msg::CommitCell(0, -1)),
            _ => None,
        }
    }

    /// Move first, while the session is here to say where the merges are: the
    /// draft names its own cell. A refused edit puts the selection back.
    pub(super) fn commit_cell(&mut self, down: i32, right: i32) {
        let before = self.tabs.active().map(|tab| (tab.cell, tab.extent));
        self.move_cell(down, right);
        self.commit_draft();
        if self.draft.is_some()
            && let (Some((cell, extent)), Some(tab)) = (before, self.tabs.active_mut())
        {
            tab.cell = cell;
            tab.extent = extent;
        }
    }

    pub(super) fn draft_key(&self, key: KeyCode, ctrl: bool) -> Option<Msg> {
        let draft = self.draft.as_ref()?;
        match key {
            KeyCode::Esc => Some(Msg::CancelDraft),
            KeyCode::Enter if ctrl || draft.single_line() => Some(Msg::CommitDraft),
            KeyCode::Char('a') if ctrl => Some(Msg::DraftKey(key)),
            KeyCode::Char('v') if ctrl => Some(Msg::PasteDraft),
            KeyCode::Char('s') if ctrl && draft.inline.is_some() => {
                Some(Msg::FinishInline(Some(Box::new(Msg::Save))))
            }
            KeyCode::Char('z') if ctrl && draft.inline.is_some() => {
                Some(Msg::FinishInline(Some(Box::new(Msg::Undo))))
            }
            KeyCode::Char('y') if ctrl && draft.inline.is_some() => {
                Some(Msg::FinishInline(Some(Box::new(Msg::Redo))))
            }
            KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::Enter
                if !ctrl =>
            {
                Some(Msg::DraftKey(key))
            }
            _ => None,
        }
    }

    pub(super) fn view_draft(&self, window: Rect, frame: &mut Frame<'_>) {
        let Some(draft) = &self.draft else { return };
        if draft.inline.is_some() {
            return;
        }
        drop(frame.take_nodes());
        let palette = self.palette();
        let width = (window.width - 32.0).clamp(100.0, 620.0);
        let height = if draft.single_line() {
            152.0
        } else {
            (window.height - 48.0).clamp(180.0, 480.0)
        };
        let card = Rect::new(
            window.x + (window.width - width) / 2.0,
            window.y + (window.height - height) / 2.0,
            width,
            height,
        );
        frame
            .painter()
            .fill_rect(window, Color::rgba(0.07, 0.09, 0.15, 0.5), 0.0);
        frame.painter().fill_rect(card, palette.surface, 12.0);
        frame.painter().stroke_rect(card, palette.border, 1.0, 12.0);
        let x = card.x + 18.0;
        frame.register_widget(
            UiNode::new("DraftDialog", SemanticRole::Modal)
                .with_id("draft_dialog")
                .with_label(draft.label())
                .with_bounds(card.into()),
        );
        Label::new(draft.label())
            .fg(palette.text)
            .text_size(17.0)
            .render(Rect::new(x, card.y + 8.0, width - 36.0, 32.0), frame);
        let field = Rect::new(x, card.y + 48.0, width - 36.0, height - 112.0);
        self.draw_editor(draft, field, frame);
        let y = card.bottom() - 46.0;
        let (hint, button) = match &draft.target {
            Target::Calculator { .. } => ("Enter to calculate", "Calculate"),
            Target::WorkbookCommands => ("Ctrl+Enter to run  ·  Ctrl+V to paste", "Run"),
            Target::RenameSheet(_) => ("Enter to rename", "Rename"),
            Target::Resize {
                axis: Axis::Row, ..
            } => ("Points. Empty for the default.", "Set"),
            Target::Resize { .. } => ("Characters. Empty for the default.", "Set"),
            Target::Unhide => ("Name of the hidden sheet", "Unhide"),
            Target::SlideTitle(_) | Target::NoteTask(_) | Target::NoteTitle { .. } => {
                ("Enter to apply", "Apply")
            }
            Target::SlideNotes(_) => ("One paragraph per line  ·  Ctrl+Enter to save", "Save"),
            Target::FrameText(..) => ("One paragraph per line  ·  Ctrl+Enter to save", "Save"),
            Target::FrameGeometry(_) => ("Enter to place", "Place"),
            Target::FindReplace { .. } => (
                "Line 1: find  ·  line 2: replace  ·  Ctrl+Enter",
                "Replace all",
            ),
            Target::Cell { .. } => ("Enter or Tab applies and moves", "Apply"),
            _ => ("Ctrl+Enter to apply", "Apply"),
        };
        Label::new(hint)
            .fg(palette.text_muted)
            .text_size(BODY_TEXT)
            .render(Rect::new(x, y, (width - 215.0).max(0.0), 30.0), frame);
        if matches!(draft.target, Target::FindReplace { .. }) {
            self.button(
                "Replace one",
                "draft_replace_one",
                Msg::ReplaceOne,
                Rect::new(card.right() - 18.0 - 262.0, y, 92.0, 30.0),
                frame,
            );
        }
        self.draft_buttons(button, card.right() - 18.0, y, frame);
    }

    fn draw_editor(&self, draft: &Draft, field: Rect, frame: &mut Frame<'_>) {
        let palette = self.palette();
        frame.painter().fill_rect(field, palette.panel, 4.0);
        frame
            .painter()
            .stroke_rect(field, palette.focus_ring, 1.0, 4.0);
        frame.register_widget(
            UiNode::new("TextArea", SemanticRole::Input)
                .with_id("edit_draft")
                .with_label(draft.label())
                .with_accessibility(dewey::ontology::Accessibility {
                    value_text: Some(draft.text.clone()),
                    ..Default::default()
                })
                .with_bounds(field.into()),
        );
        frame.painter().push_clip(field);
        let style = Style::new()
            .fg(palette.text)
            .text_size(15.0)
            .resolved_text();
        let cursor_line = draft.text[..draft.cursor]
            .bytes()
            .filter(|&byte| byte == b'\n')
            .count();
        let visible = ((field.height - 12.0) / 22.0).floor().max(1.0) as usize;
        let first_line = (cursor_line + 1).saturating_sub(visible);
        let mut offset = 0;
        for (index, line) in draft.text.split('\n').enumerate() {
            if index >= first_line + visible {
                break;
            }
            let end = offset + line.len();
            if (first_line..first_line + visible).contains(&index) {
                let y = field.y + 6.0 + (index - first_line) as f32 * 22.0;
                let cursor_here = (offset..=end).contains(&draft.cursor);
                let caret = if cursor_here {
                    frame
                        .painter()
                        .measure_text(&draft.text[offset..draft.cursor], &style)
                        .width
                } else {
                    0.0
                };
                let left = field.x + 8.0 - (caret - field.width + 16.0).max(0.0);
                let start = draft.cursor.min(draft.start).max(offset);
                let stop = draft.cursor.max(draft.start).min(end);
                if start < stop {
                    let a = frame
                        .painter()
                        .measure_text(&draft.text[offset..start], &style)
                        .width;
                    let b = frame
                        .painter()
                        .measure_text(&draft.text[offset..stop], &style)
                        .width;
                    frame.painter().fill_rect(
                        Rect::new(left + a, y, b - a, 22.0),
                        palette.selection,
                        0.0,
                    );
                }
                frame.painter().text(Position::new(left, y), line, &style);
                let mut points = vec![(left, offset)];
                let mut x = left;
                for (byte, glyph) in line.char_indices() {
                    let next = byte + glyph.len_utf8();
                    x += frame
                        .painter()
                        .measure_text(&line[byte..next], &style)
                        .width;
                    points.push((x, offset + next));
                    if x > field.right() {
                        break;
                    }
                }
                self.editor_rows.borrow_mut().push(EditorRow {
                    area: Rect::new(field.x, y, field.width, 22.0),
                    points,
                });
                if cursor_here {
                    frame.painter().line(
                        Position::new(left + caret, y),
                        Position::new(left + caret, y + 19.0),
                        palette.accent,
                        1.5,
                    );
                }
            }
            offset = end + 1;
        }
        frame.painter().pop_clip();
    }

    fn draft_buttons(&self, button: &str, right: f32, y: f32, frame: &mut Frame<'_>) {
        let palette = self.palette();
        self.button(
            "Cancel",
            "draft_cancel",
            Msg::CancelDraft,
            Rect::new(right - 162.0, y, 76.0, 30.0),
            frame,
        );
        self.chip(
            button,
            "draft_apply",
            Msg::CommitDraft,
            Rect::new(right - 76.0, y, 76.0, 30.0),
            palette.accent,
            palette.accent_text,
            frame,
        );
    }
}
